//! 自描述 Markdown 指南接口（项目级规划入口 + 节点级执行入口）。

use axum::extract::{Path, Query, State};
use axum::http::header::{CONTENT_TYPE, HOST};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::api::auth::{extract_bearer, require_project_token};
use crate::error::{AppError, AppResult};
use crate::service::agent_guide;
use crate::state::AppState;

#[derive(Deserialize)]
pub struct GuideQuery {
    pub token: Option<String>,
}

fn infer_base_url(headers: &HeaderMap, state: &AppState) -> String {
    if let Some(host) = headers.get(HOST).and_then(|v| v.to_str().ok()) {
        return format!("http://{host}");
    }
    format!("http://{}", state.config.bind)
}

fn markdown_response(body: String) -> Response {
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "text/markdown; charset=utf-8")],
        body,
    )
        .into_response()
}

/// `GET /p/{project_id}/agent-guide?token=xxx` — 项目级自描述指南。
pub async fn project_guide(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Query(q): Query<GuideQuery>,
) -> AppResult<Response> {
    require_project_token(&state, &project_id, &headers, q.token.as_deref()).await?;
    let base_url = infer_base_url(&headers, &state);
    let md = agent_guide::render_project_guide(&state, &project_id, &base_url).await?;
    Ok(markdown_response(md))
}

/// `GET /p/{project_id}/t/{task_id}/guide?token=xxx` — 节点级自描述指南（含独占令牌校验）。
pub async fn task_guide(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((project_id, task_id)): Path<(String, String)>,
    Query(q): Query<GuideQuery>,
) -> AppResult<Response> {
    let token = extract_bearer(&headers)
        .or(q.token.as_deref())
        .ok_or_else(|| AppError::Unauthorized("缺少节点派发令牌".into()))?;
    let base_url = infer_base_url(&headers, &state);
    let md =
        agent_guide::render_task_guide(&state, &project_id, &task_id, token, &base_url).await?;
    Ok(markdown_response(md))
}
