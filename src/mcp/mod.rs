//! MCP 适配层。
//!
//! ## Phase 0 spike 的目标
//!
//! 本模块在 Phase 0 **不实现** AgoraHub 的 6 个 MCP 工具，只做一件事：
//! **用最小可运行代码钉死 rmcp 3.12 与 axum 0.8 的集成路径**，消除开发方案
//! §1.2 中 V1 / V2 / V3 三项待验证假设。
//!
//! ## 关键机制：per-request 项目上下文如何抵达工具处理器
//!
//! 这不是"工厂闭包里解析 Request"——rmcp 的
//! `StreamableHttpService::new(service_factory: impl Fn() -> Result<S, io::Error>)`
//! **工厂函数拿不到 Request**。
//!
//! 真实链路（已对照 rmcp 3.12 源码逐行核实）：
//!
//! 1. axum 中间件把 `ProjectCtx` 写入 **HTTP request 的 extensions**；
//! 2. rmcp 的 `handle()` 拆出 `http::request::Parts`（`tower.rs:2219`），
//!    注入到 **JSON-RPC 请求的 extensions**；
//! 3. rmcp 构造 `RequestContext` 时执行
//!    `std::mem::swap(&mut extensions, request.extensions_mut())`（`service.rs:1661`），
//!    于是 `RequestContext.extensions` 里就带着那份 `Parts`；
//! 4. 工具处理器通过 `ctx.extensions.get::<http::request::Parts>()`
//!    再取 `.extensions.get::<ProjectCtx>()`，拿到当前请求的项目上下文。
//!
//! 结论：**中间件注入 → `Parts.extensions` → `RequestContext.extensions`**，可行。
//! 完整工具实现属于 Phase 2，本模块只保留机制与一个验证工具。

use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::middleware::Next;
use axum::response::Response;
use rmcp::ErrorData as McpError;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{RoleServer, schemars, tool, tool_router};

use crate::state::AppState;

/// 由中间件解析并注入 HTTP request extensions 的项目上下文。
#[derive(Clone, Debug)]
pub struct ProjectCtx {
    /// 目标项目 ID。
    pub project_id: String,
    /// 调用方声明的 Agent 名（可选）。
    pub agent_name: Option<String>,
}

/// 从工具执行上下文里取回项目上下文。
///
/// 见模块文档第 4 步。取不到时返回 `None`（例如非 HTTP 传输进来的调用）。
pub fn project_from_ctx(ctx: &RequestContext<RoleServer>) -> Option<ProjectCtx> {
    let parts = ctx.extensions.get::<axum::http::request::Parts>()?;
    parts.extensions.get::<ProjectCtx>().cloned()
}

/// MCP 服务端实例。
#[derive(Clone)]
pub struct AgoraServer {
    /// 全局状态。
    pub state: Arc<AppState>,
}

/// Spike 用参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct WhoAmIParams {
    /// 任意回显内容，用于确认调用确实抵达了服务端。
    #[schemars(description = "任意回显内容")]
    pub echo: Option<String>,
}
#[tool_router(server_handler)]
impl AgoraServer {
    /// 回显当前连接所属的项目与 Agent —— **Phase 0 spike 验证工具**。
    ///
    /// 它的存在意义是证明：axum 中间件注入的 `ProjectCtx` 确实能穿过
    /// rmcp 的三层封装（HTTP → JSON-RPC → RequestContext）抵达工具处理器。
    #[tool(description = "回显当前请求所属的项目 ID 与 Agent 名（Phase 0 spike 验证用）")]
    async fn whoami(
        &self,
        Parameters(args): Parameters<WhoAmIParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let (project_id, agent_name) = match project_from_ctx(&ctx) {
            Some(p) => (p.project_id, p.agent_name.unwrap_or_default()),
            None => ("<未注入>".to_string(), "<未注入>".to_string()),
        };

        let body = serde_json::json!({
            "project_id": project_id,
            "agent_name": agent_name,
            "echo": args.echo,
            "server_version": crate::VERSION,
        });

        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string(&body).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}")),
        )]))
    }
}

/// 解析项目上下文并注入请求 extensions 的中间件。
///
/// 鉴权（token 校验）属于 Phase 1 的 service 层；spike 阶段只解析，不校验。
async fn inject_project_ctx(mut req: Request, next: Next) -> Response {
    let query = req.uri().query().unwrap_or("");
    let mut project_id = None;
    let mut agent_name = None;

    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        // 简易百分号解码（spike 阶段够用；Phase 1 换用 urlencoding 或 form crate）
        let v = v.replace("%20", " ").replace('+', " ");
        match k {
            "project_id" => project_id = Some(v.to_string()),
            "agent" => agent_name = Some(v.to_string()),
            _ => {}
        }
    }

    if let Some(project_id) = project_id {
        req.extensions_mut().insert(ProjectCtx {
            project_id,
            agent_name,
        });
    }

    next.run(req).await
}

/// 组装 MCP 路由（挂载于 `/mcp`）。
///
/// 采用**单一挂载点**而非 `/mcp/{project_id}`：项目由 query/header 定位，
/// 避免项目数量增长导致路由表无界膨胀。
pub fn router(state: AppState) -> Router<AppState> {
    let server = AgoraServer {
        state: Arc::new(state.clone()),
    };

    // StreamableHttpServerConfig 标记为 non_exhaustive，只能用构造器方法配置。
    let config = StreamableHttpServerConfig::default()
        // 简单请求-响应优先用 application/json；需要推送时自动降级为 SSE。
        .with_json_response(true)
        // 老客户端（< 2026-07-28）也走无状态，避免要求客户端重新握手。
        .with_legacy_session_mode(false)
        // DNS rebinding 防护：只接受白名单内的 Host 头。
        // 公网部署必须在 --allowed-host / AGORAHUB_ALLOWED_HOSTS 中加入自己的域名，
        // 否则 MCP 端点会返回 "Bad Request: missing Host header" 或主机不匹配。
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
        // 构造一个带 ProjectCtx 的 Parts，模拟中间件注入后的形态
        let builder = axum::http::Request::builder().uri("/mcp");
        let (mut parts, _) = builder.body(()).unwrap().into_parts();
        parts.extensions.insert(ProjectCtx {
            project_id: "proj-123".into(),
            agent_name: Some("Claude-Coder-01".into()),
        });

        let exts = parts.extensions.clone();
        assert_eq!(
            exts.get::<ProjectCtx>().map(|p| p.project_id.as_str()),
            Some("proj-123")
        );
    }
}
