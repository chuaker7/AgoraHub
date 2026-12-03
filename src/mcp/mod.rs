//! MCP 适配层（收敛全部 rmcp 3.12 协议细节）。
//!
//! ## 核心机制：per-request 上下文注入与全局一次配置复用
//!
//! 1. axum 中间件把 `ProjectCtx`（含可选的 `project_id` / `token` / `agent_name`）
//!    写入 **HTTP request 的 extensions**；
//! 2. rmcp 把拆出的 `http::request::Parts` 注入 JSON-RPC 请求的 extensions；
//! 3. 工具与资源处理器经 `project_from_ctx(&ctx)` 取回上下文；
//! 4. 支持在客户端全局一次配置 `POST /mcp`（不带 `?project_id=`），
//!    调用工具时通过 `dispatch_token` / `token` 自动定位并严格隔离所属项目。

pub mod auth;
pub mod server;

use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::Response;
use rmcp::RoleServer;
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::mcp::server::AgoraServer;
use crate::state::AppState;

/// 由中间件解析并注入 HTTP request extensions 的项目与凭证上下文。
#[derive(Clone, Debug)]
pub struct ProjectCtx {
    /// 目标项目 ID（可选：全局 `/mcp` 配置时可不传，由令牌反查）。
    pub project_id: Option<String>,
    /// Bearer 或 query 中携带的令牌（可选：也可在工具参数里传）。
    pub token: Option<String>,
    /// 调用方声明的 Agent 名（可选）。
    pub agent_name: Option<String>,
}

/// 从工具或资源执行上下文里取回注入的项目与凭证上下文。
pub fn project_from_ctx(ctx: &RequestContext<RoleServer>) -> Option<ProjectCtx> {
    let parts = ctx.extensions.get::<axum::http::request::Parts>()?;
    parts.extensions.get::<ProjectCtx>().cloned()
}

/// 解析 HTTP query 与请求头中的项目 ID、令牌与 Agent 名，注入 request extensions。
async fn inject_project_ctx(mut req: Request, next: Next) -> Response {
    let query = req.uri().query().unwrap_or("");
    let mut project_id: Option<String> = None;
    let mut token: Option<String> = None;
    let mut agent_name: Option<String> = None;

    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let v = v.replace("%20", " ").replace('+', " ");
        if v.is_empty() {
            continue;
        }
        match k {
            "project_id" => project_id = Some(v),
            "token" => token = Some(v),
            "agent" => agent_name = Some(v),
            _ => {}
        }
    }

    if project_id.is_none()
        && let Some(h) = req
            .headers()
            .get("X-Agora-Project")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        project_id = Some(h.to_string());
    }

    if agent_name.is_none()
        && let Some(h) = req
            .headers()
            .get("X-Agora-Agent")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        agent_name = Some(h.to_string());
    }

    if let Some(bearer) = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| {
            raw.strip_prefix("Bearer ")
                .or_else(|| raw.strip_prefix("bearer "))
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        token = Some(bearer.to_string());
    }

    if project_id.is_some() || token.is_some() || agent_name.is_some() {
        req.extensions_mut().insert(ProjectCtx {
            project_id,
            token,
            agent_name,
        });
    }

    next.run(req).await
}

/// 组装 MCP 路由（挂载于 `/mcp`）。
pub fn router(state: AppState) -> Router<AppState> {
    let server = AgoraServer::new(Arc::new(state.clone()));

    let config = StreamableHttpServerConfig::default()
        .with_json_response(true)
        .with_legacy_session_mode(false)
        .with_allowed_hosts(state.config.allowed_hosts.clone());

    let service = StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(NeverSessionManager::default()),
        config,
    );

    Router::new()
        .nest_service("/mcp", service)
        .layer(axum::middleware::from_fn(inject_project_ctx))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn 项目上下文可从请求上下文取回() {
        let builder = axum::http::Request::builder().uri("/mcp");
        let (mut parts, _) = builder.body(()).unwrap().into_parts();
        parts.extensions.insert(ProjectCtx {
            project_id: Some("proj-123".into()),
            token: Some("prj_tok".into()),
            agent_name: Some("Claude-Coder-01".into()),
        });

        let exts = parts.extensions.clone();
        assert_eq!(
            exts.get::<ProjectCtx>()
                .and_then(|p| p.project_id.as_deref()),
            Some("proj-123")
        );
    }
}
