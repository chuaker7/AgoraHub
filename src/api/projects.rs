//! 项目管理与章程 HTTP 接口（Admin 鉴权）。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::auth::require_admin;
use crate::error::AppResult;
use crate::service::charter;
use crate::state::AppState;

#[derive(Deserialize)]
pub struct CreateProjectReq {
    pub name: String,
    #[serde(default)]
    pub charter_content: String,
}

#[derive(Deserialize)]
pub struct UpdateCharterReq {
    pub charter_content: String,
    #[serde(default = "default_editor")]
    pub editor_name: String,
}

fn default_editor() -> String {
    "HUMAN:admin".to_string()
}

/// `POST /api/projects` — 创建新的独立协同项目。
pub async fn create_project(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateProjectReq>,
) -> AppResult<(StatusCode, Json<Value>)> {
    require_admin(&headers, &state)?;
    let project = charter::create_project(&state, &req.name, &req.charter_content).await?;
    let guide_path = format!(
        "/p/{}/agent-guide?token={}",
        project.id, project.access_token
    );
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "ok": true,
            "data": {
                "project": project,
                "guide_path": guide_path,
            }
        })),
    ))
}

/// `GET /api/projects` — 列出所有独立项目摘要。
pub async fn list_projects(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    require_admin(&headers, &state)?;
    let list = charter::list_projects(&state).await?;
    Ok(Json(json!({ "ok": true, "data": list })))
}

/// `GET /api/projects/{id}` — 获取项目详情与章程修订历史。
pub async fn get_project(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    require_admin(&headers, &state)?;
    let project = charter::get_project(&state, &id).await?;
    let revisions = charter::list_revisions(&state, &id).await?;
    Ok(Json(json!({
        "ok": true,
        "data": {
            "project": project,
            "revisions": revisions,
        }
    })))
}

/// `PATCH /api/projects/{id}/charter` — 保存并广播项目章程。
pub async fn update_charter(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<UpdateCharterReq>,
) -> AppResult<Json<Value>> {
    require_admin(&headers, &state)?;
    let project =
        charter::update_charter(&state, &id, &req.charter_content, &req.editor_name).await?;
    Ok(Json(json!({ "ok": true, "data": project })))
}
