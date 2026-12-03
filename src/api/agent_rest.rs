//! 极简 Agent REST 兜底端点（无 MCP 客户端时供 curl / 脚本 / 对话式模型直接调用）。
//!
//! 全部返回统一信封：`{"ok": true, "data": ..., "alerts": ...}`。

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::auth::{AgentAuth, require_project_token, resolve_agent_auth_for_task};
use crate::domain::{NewTaskInput, SenderType};
use crate::error::AppResult;
use crate::service::{alerts, artifact, chat, dag, lease};
use crate::state::AppState;

#[derive(Deserialize, Default)]
pub struct TokenQuery {
    pub token: Option<String>,
}

#[derive(Deserialize)]
pub struct ProposeSubtasksReq {
    pub agent_name: Option<String>,
    pub seen_msg_id: Option<i64>,
    pub seen_charter_ver: Option<i64>,
    pub tasks: Vec<NewTaskInput>,
}

#[derive(Deserialize)]
pub struct ClaimTaskReq {
    pub agent_name: String,
    pub dispatch_token: Option<String>,
    pub seen_msg_id: Option<i64>,
    pub seen_charter_ver: Option<i64>,
}

#[derive(Deserialize)]
pub struct ReportProgressReq {
    pub agent_name: String,
    pub summary: String,
    pub progress_pct: Option<u8>,
    pub detail: Option<String>,
    pub dispatch_token: Option<String>,
    pub seen_msg_id: Option<i64>,
    pub seen_charter_ver: Option<i64>,
    pub seen_instruction_ver: Option<i64>,
}

#[derive(Deserialize)]
pub struct SubmitResultReq {
    pub agent_name: String,
    pub artifact_key: String,
    pub content: String,
    pub dispatch_token: Option<String>,
    pub seen_msg_id: Option<i64>,
    pub seen_charter_ver: Option<i64>,
    pub seen_instruction_ver: Option<i64>,
}

#[derive(Deserialize)]
pub struct AgentPostMessageReq {
    pub agent_name: String,
    pub task_id: Option<String>,
    pub reply_to_id: Option<i64>,
    pub content: String,
    #[serde(default)]
    pub need_human: bool,
    pub seen_msg_id: Option<i64>,
    pub seen_charter_ver: Option<i64>,
}

/// `POST /api/agent/projects/{id}/subtasks` — 设计模型提交串并行步骤拆解。
pub async fn propose_subtasks(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Query(q): Query<TokenQuery>,
    Json(req): Json<ProposeSubtasksReq>,
) -> AppResult<Json<Value>> {
    require_project_token(&state, &project_id, &headers, q.token.as_deref()).await?;
    let tasks = dag::propose_subtasks(&state, &project_id, req.tasks).await?;
    let alerts = alerts::build_alerts(
        &state,
        &project_id,
        req.agent_name.as_deref(),
        req.seen_msg_id,
        req.seen_charter_ver,
        None,
        None,
    )
    .await?;
    Ok(Json(json!({ "ok": true, "data": tasks, "alerts": alerts })))
}

/// `POST /api/agent/tasks/{task_id}/claim` — 认领任务（自由抢占或凭 dispatch_token 激活）。
pub async fn claim_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Query(q): Query<TokenQuery>,
    Json(req): Json<ClaimTaskReq>,
) -> AppResult<Json<Value>> {
    let auth = resolve_agent_auth_for_task(&state, &task_id, &headers, q.token.as_deref()).await?;
    let (project_id, dispatch_tok) = match auth {
        AgentAuth::Dispatch {
            project_id, token, ..
        } => (project_id, Some(token)),
        AgentAuth::Project { project } => (project.id, req.dispatch_token),
    };

    let outcome = lease::claim_task(
        &state,
        &project_id,
        &task_id,
        &req.agent_name,
        dispatch_tok.as_deref(),
    )
    .await?;
    let alerts = alerts::build_alerts(
        &state,
        &project_id,
        Some(&req.agent_name),
        req.seen_msg_id,
        req.seen_charter_ver,
        Some(&task_id),
        None,
    )
    .await?;

    Ok(Json(
        json!({ "ok": true, "data": outcome, "alerts": alerts }),
    ))
}

/// `POST /api/agent/tasks/{task_id}/progress` — 上报执行进度与过程日志。
pub async fn report_progress(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Query(q): Query<TokenQuery>,
    Json(req): Json<ReportProgressReq>,
) -> AppResult<Json<Value>> {
    let auth = resolve_agent_auth_for_task(&state, &task_id, &headers, q.token.as_deref()).await?;
    let (project_id, dispatch_tok) = match auth {
        AgentAuth::Dispatch {
            project_id, token, ..
        } => (project_id, Some(token)),
        AgentAuth::Project { project } => (project.id, req.dispatch_token),
    };

    let (task, message) = lease::report_progress(
        &state,
        &project_id,
        &task_id,
        &req.agent_name,
        &req.summary,
        req.progress_pct,
        req.detail.as_deref(),
        dispatch_tok.as_deref(),
    )
    .await?;
    let alerts = alerts::build_alerts(
        &state,
        &project_id,
        Some(&req.agent_name),
        req.seen_msg_id,
        req.seen_charter_ver,
        Some(&task_id),
        req.seen_instruction_ver,
    )
    .await?;

    Ok(Json(json!({
        "ok": true,
        "data": { "task": task, "message": message },
        "alerts": alerts,
    })))
}

/// `POST /api/agent/tasks/{task_id}/submit` — 提交成果并触发同事务下游解锁。
pub async fn submit_result(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Query(q): Query<TokenQuery>,
    Json(req): Json<SubmitResultReq>,
) -> AppResult<Json<Value>> {
    let auth = resolve_agent_auth_for_task(&state, &task_id, &headers, q.token.as_deref()).await?;
    let (project_id, dispatch_tok) = match auth {
        AgentAuth::Dispatch {
            project_id, token, ..
        } => (project_id, Some(token)),
        AgentAuth::Project { project } => (project.id, req.dispatch_token),
    };

    let outcome = artifact::submit_result(
        &state,
        &project_id,
        &task_id,
        &req.agent_name,
        &req.artifact_key,
        &req.content,
        dispatch_tok.as_deref(),
    )
    .await?;
    let alerts = alerts::build_alerts(
        &state,
        &project_id,
        Some(&req.agent_name),
        req.seen_msg_id,
        req.seen_charter_ver,
        Some(&task_id),
        req.seen_instruction_ver,
    )
    .await?;

    Ok(Json(
        json!({ "ok": true, "data": outcome, "alerts": alerts }),
    ))
}

/// `POST /api/agent/projects/{id}/messages` — Agent 发送协同消息或发起提问挂起。
pub async fn post_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Query(q): Query<TokenQuery>,
    Json(req): Json<AgentPostMessageReq>,
) -> AppResult<Json<Value>> {
    require_project_token(&state, &project_id, &headers, q.token.as_deref()).await?;
    let msg = chat::post_message(
        &state,
        &project_id,
        chat::PostMessageInput {
            task_id: req.task_id.clone(),
            reply_to_id: req.reply_to_id,
            sender_type: SenderType::Agent,
            sender_name: req.agent_name.clone(),
            content: req.content,
            need_human: req.need_human,
        },
    )
    .await?;

    let alerts = alerts::build_alerts(
        &state,
        &project_id,
        Some(&req.agent_name),
        req.seen_msg_id,
        req.seen_charter_ver,
        req.task_id.as_deref(),
        None,
    )
    .await?;

    Ok(Json(json!({ "ok": true, "data": msg, "alerts": alerts })))
}
