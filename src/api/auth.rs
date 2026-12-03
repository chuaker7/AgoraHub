//! HTTP 鉴权辅助：Admin 令牌（Header / HttpOnly Cookie 登录）与跨项目隔离校验。

use axum::Json;
use axum::extract::State;
use axum::http::header::{AUTHORIZATION, COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::domain::Project;
use crate::error::{AppError, AppResult};
use crate::repo::task_repo;
use crate::service::charter;
use crate::state::AppState;

#[derive(Deserialize)]
pub struct LoginReq {
    pub token: String,
}

/// `POST /api/auth/login` — 校验 admin_token 并写入 HttpOnly Cookie。
pub async fn login(
    State(state): State<AppState>,
    Json(req): Json<LoginReq>,
) -> AppResult<Response> {
    if req.token.trim() != state.config.admin_token {
        return Err(AppError::Unauthorized("管理端令牌不正确".into()));
    }

    let cookie_val = format!(
        "agora_admin={}; HttpOnly; SameSite=Lax; Path=/; Max-Age=604800",
        state.config.admin_token
    );
    let mut resp = (
        StatusCode::OK,
        Json(json!({ "ok": true, "data": { "authenticated": true } })),
    )
        .into_response();
    if let Ok(hv) = HeaderValue::from_str(&cookie_val) {
        resp.headers_mut().insert(SET_COOKIE, hv);
    }
    Ok(resp)
}

/// `POST /api/auth/logout` — 清除管理端 Cookie。
pub async fn logout() -> Response {
    let mut resp = (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    resp.headers_mut().insert(
        SET_COOKIE,
        HeaderValue::from_static("agora_admin=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0"),
    );
    resp
}

/// `GET /api/auth/me` — 检查当前会话是否已登录。
pub async fn me(State(state): State<AppState>, headers: HeaderMap) -> AppResult<Json<Value>> {
    require_admin(&headers, &state)?;
    Ok(Json(json!({
        "ok": true,
        "data": { "authenticated": true }
    })))
}

/// 从请求头（`Authorization: Bearer <token>` 或 `Cookie: agora_admin=<token>`）校验管理员身份。
pub fn require_admin(headers: &HeaderMap, state: &AppState) -> AppResult<()> {
    let bearer = extract_bearer(headers);
    let cookie = extract_cookie(headers, "agora_admin");

    match bearer.or(cookie) {
        Some(tok) if tok == state.config.admin_token => Ok(()),
        _ => Err(AppError::Unauthorized("缺少或无效的管理端令牌".into())),
    }
}

/// 校验项目级访问令牌，确保严格绑定到路径指定的 `project_id`（严防跨项目越权）。
pub async fn require_project_token(
    state: &AppState,
    project_id: &str,
    headers: &HeaderMap,
    query_token: Option<&str>,
) -> AppResult<Project> {
    let token = extract_bearer(headers)
        .or(query_token)
        .ok_or_else(|| AppError::Unauthorized("缺少项目访问令牌".into()))?;

    let project = charter::get_project(state, project_id).await?;
    if project.access_token != token {
        return Err(AppError::Forbidden(
            "令牌与当前项目不匹配，已拒绝跨项目访问".into(),
        ));
    }
    Ok(project)
}

/// Agent 凭证解析结果：要么是节点级独占令牌，要么是项目级全局令牌。
pub enum AgentAuth {
    Dispatch { project_id: String, token: String },
    Project { project: Project },
}

/// 解析极简 REST 端点上的 Agent 凭证（支持 `dispatch_token` 或 `project_token`）。
pub async fn resolve_agent_auth_for_task(
    state: &AppState,
    task_id: &str,
    headers: &HeaderMap,
    query_token: Option<&str>,
) -> AppResult<AgentAuth> {
    let token = extract_bearer(headers)
        .or(query_token)
        .ok_or_else(|| AppError::Unauthorized("缺少 Agent 令牌".into()))?;

    if token.starts_with("dsp_") {
        if let Some(task) = task_repo::find_by_dispatch_token(&state.db, token).await? {
            if task.id != task_id {
                return Err(AppError::Forbidden("独占令牌与目标任务不匹配".into()));
            }
            return Ok(AgentAuth::Dispatch {
                project_id: task.project_id,
                token: token.to_string(),
            });
        }
        return Err(AppError::TokenRevoked(
            "节点独占令牌已失效或已换人重派".into(),
        ));
    }

    // 回退到项目级 token：按任务归属校验（避免跨项目泄漏）
    let project = charter::find_by_token(state, token)
        .await?
        .ok_or_else(|| AppError::Unauthorized("无效的访问令牌".into()))?;
    let task = task_repo::find_by_id(&state.db, &project.id, task_id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("任务 {task_id} 不存在")))?;

    if task.dispatch_token.is_some() {
        return Err(AppError::TokenRevoked(format!(
            "任务 {} 处于节点独占锁定状态（EPOCH #{}），必须使用该节点的 dispatch_token",
            task.id, task.lock_epoch
        )));
    }

    Ok(AgentAuth::Project { project })
}

/// 从 `Authorization: Bearer <tok>` 提取令牌。
pub fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| {
            raw.strip_prefix("Bearer ")
                .or_else(|| raw.strip_prefix("bearer "))
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn extract_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let raw = headers.get(COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let (k, v) = part.trim().split_once('=')?;
        if k.trim() == name {
            let val = v.trim();
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}
