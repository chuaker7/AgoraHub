//! 任务 DAG、步骤提示词热编辑与节点级独占派发 HTTP 接口（Admin 鉴权）。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::auth::require_admin;
use crate::domain::{NewTaskInput, UpdateTaskPromptInput};
use crate::error::AppResult;
use crate::service::{artifact, dag, dispatch};
use crate::state::AppState;

#[derive(Deserialize)]
#[serde(untagged)]
pub enum CreateTasksReq {
    Single(Box<NewTaskInput>),
    Batch { tasks: Vec<NewTaskInput> },
}

/// `GET /api/projects/{id}/tasks` — 获取项目任务 DAG 与最新产出清单。
pub async fn list_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
) -> AppResult<Json<Value>> {
    require_admin(&headers, &state)?;
    let tasks = dag::list_tasks(&state, &project_id).await?;
    let artifacts = artifact::list_latest_artifacts(&state, &project_id).await?;
    Ok(Json(json!({
        "ok": true,
        "data": {
            "tasks": tasks,
            "artifacts": artifacts,
        }
    })))
}

/// `POST /api/projects/{id}/tasks` — 新建或批量拆解任务节点（含环检测）。
pub async fn create_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Json(req): Json<CreateTasksReq>,
) -> AppResult<(StatusCode, Json<Value>)> {
    require_admin(&headers, &state)?;
    let created = match req {
        CreateTasksReq::Single(item) => vec![dag::create_task(&state, &project_id, *item).await?],
        CreateTasksReq::Batch { tasks } => {
            dag::propose_subtasks(&state, &project_id, tasks).await?
        }
    };
    Ok((
        StatusCode::CREATED,
        Json(json!({ "ok": true, "data": created })),
    ))
}

/// `PATCH /api/projects/{id}/tasks/{task_id}` — 编辑/补充步骤提示词并递增版本。
pub async fn update_task_prompt(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((project_id, task_id)): Path<(String, String)>,
    Json(req): Json<UpdateTaskPromptInput>,
) -> AppResult<Json<Value>> {
    require_admin(&headers, &state)?;
    let updated = dispatch::update_task_prompt(&state, &project_id, &task_id, req).await?;
    Ok(Json(json!({ "ok": true, "data": updated })))
}

/// `DELETE /api/projects/{id}/tasks/{task_id}` — 删除步骤节点并自动桥接上下游依赖。
pub async fn delete_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((project_id, task_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    require_admin(&headers, &state)?;
    let updated_task_ids = dag::delete_task(&state, &project_id, &task_id).await?;
    Ok(Json(json!({
        "ok": true,
        "data": {
            "deleted_task_id": task_id,
            "updated_task_ids": updated_task_ids,
        }
    })))
}

/// `POST /api/projects/{id}/tasks/{task_id}/dispatch` — 节点级独占派发 / 换人重派（轮换令牌）。
pub async fn dispatch_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((project_id, task_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    require_admin(&headers, &state)?;
    let res = dispatch::dispatch_task(&state, &project_id, &task_id).await?;
    Ok(Json(json!({ "ok": true, "data": res })))
}

/// `DELETE /api/projects/{id}/tasks/{task_id}/dispatch` — 手动释放节点独占状态。
pub async fn release_dispatch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((project_id, task_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    require_admin(&headers, &state)?;
    let task = dispatch::release_dispatch(&state, &project_id, &task_id).await?;
    Ok(Json(json!({ "ok": true, "data": task })))
}
