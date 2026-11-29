//! HTTP 接口层（axum）。
//!
//! 本层只做「HTTP 概念 ↔ service/domain」的转换，不含业务判断。
//! Phase 0 仅提供健康检查，用于验证 axum + 状态 + 数据库整条链路可用；
//! 项目 / 任务 / 会话端点在 Phase 1 补齐。

pub mod health;

use axum::Router;
use axum::routing::get;
use tower_http::trace::TraceLayer;

use crate::state::AppState;

/// 组装应用路由。
pub fn router(state: AppState) -> Router {
    let mcp_routes = crate::mcp::router(state.clone());

    Router::new()
        .route("/healthz", get(health::healthz))
        .merge(mcp_routes)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
