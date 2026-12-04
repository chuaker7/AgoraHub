//! HTTP 接口层（axum）。
//!
//! 本层只做「HTTP 概念 ↔ service/domain」的转换，不含业务判断。

pub mod agent_guide;
pub mod agent_rest;
pub mod auth;
pub mod events;
pub mod health;
pub mod messages;
pub mod projects;
pub mod tasks;

use axum::Router;
use axum::routing::{get, patch, post};
use tower_http::trace::TraceLayer;

use crate::state::AppState;

/// 组装应用路由。
pub fn router(state: AppState) -> Router {
    let mcp_routes = crate::mcp::router(state.clone());

    Router::new()
        .route("/healthz", get(health::healthz))
        // 管理端会话登录
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/me", get(auth::me))
        // 管理端项目与章程接口
        .route(
            "/api/projects",
            post(projects::create_project).get(projects::list_projects),
        )
        .route("/api/projects/{id}", get(projects::get_project))
        .route(
            "/api/projects/{id}/charter",
            patch(projects::update_charter),
        )
        // 管理端任务 DAG、提示词编辑与节点派发接口
        .route(
            "/api/projects/{id}/tasks",
            get(tasks::list_tasks).post(tasks::create_tasks),
        )
        .route(
            "/api/projects/{id}/tasks/{task_id}",
            patch(tasks::update_task_prompt).delete(tasks::delete_task),
        )
        .route(
            "/api/projects/{id}/tasks/{task_id}/dispatch",
            post(tasks::dispatch_task).delete(tasks::release_dispatch),
        )
        // 管理端人机协同会话接口
        .route(
            "/api/projects/{id}/messages",
            get(messages::list_messages).post(messages::post_message),
        )
        // SSE 实时事件流与自描述 Markdown 指南入口
        .route("/p/{project_id}/events", get(events::project_events))
        .route(
            "/p/{project_id}/agent-guide",
            get(agent_guide::project_guide),
        )
        .route(
            "/p/{project_id}/t/{task_id}/guide",
            get(agent_guide::task_guide),
        )
        // 极简 Agent REST 兜底端点
        .route(
            "/api/agent/projects/{id}/subtasks",
            post(agent_rest::propose_subtasks),
        )
        .route(
            "/api/agent/projects/{id}/messages",
            post(agent_rest::post_message),
        )
        .route(
            "/api/agent/tasks/{task_id}/claim",
            post(agent_rest::claim_task),
        )
        .route(
            "/api/agent/tasks/{task_id}/progress",
            post(agent_rest::report_progress),
        )
        .route(
            "/api/agent/tasks/{task_id}/submit",
            post(agent_rest::submit_result),
        )
        .merge(mcp_routes)
        .merge(crate::web::router())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
