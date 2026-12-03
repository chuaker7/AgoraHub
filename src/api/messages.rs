//! 人机协同会话流 HTTP 接口（Admin 鉴权）。

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::auth::require_admin;
use crate::domain::{MessageType, SenderType};
use crate::error::{AppError, AppResult};
use crate::service::chat::{self, PostMessageInput};
use crate::state::AppState;

#[derive(Deserialize)]
pub struct ListMessagesQuery {
    pub task_id: Option<String>,
    pub msg_type: Option<String>,
    pub after_id: Option<i64>,
    pub limit: Option<i64>,
}

#[derive(Deserialize)]
pub struct AdminPostMessageReq {
    pub task_id: Option<String>,
    pub reply_to_id: Option<i64>,
    #[serde(default = "default_admin_name")]
    pub sender_name: String,
    pub content: String,
}

fn default_admin_name() -> String {
    "admin".to_string()
}

/// `GET /api/projects/{id}/messages` — 拉取会话与过程日志。
pub async fn list_messages(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Query(q): Query<ListMessagesQuery>,
) -> AppResult<Json<Value>> {
    require_admin(&headers, &state)?;
    let msg_type = match q.msg_type.as_deref() {
        Some(raw) => Some(
            MessageType::parse(raw)
                .ok_or_else(|| AppError::BadRequest(format!("未知 msg_type：{raw}")))?,
        ),
        None => None,
    };

    let msgs = chat::list_messages(
        &state,
        &project_id,
        q.task_id.as_deref(),
        msg_type,
        q.after_id,
        q.limit.unwrap_or(100),
    )
    .await?;

    Ok(Json(json!({ "ok": true, "data": msgs })))
}

/// `POST /api/projects/{id}/messages` — 人类管理员发言、引用回复并解除 WAITING_HUMAN 挂起。
pub async fn post_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Json(req): Json<AdminPostMessageReq>,
) -> AppResult<(StatusCode, Json<Value>)> {
    require_admin(&headers, &state)?;
    let msg = chat::post_message(
        &state,
        &project_id,
        PostMessageInput {
            task_id: req.task_id,
            reply_to_id: req.reply_to_id,
            sender_type: SenderType::Human,
            sender_name: req.sender_name,
            content: req.content,
            need_human: false,
        },
    )
    .await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({ "ok": true, "data": msg })),
    ))
}
