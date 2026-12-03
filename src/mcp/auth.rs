//! MCP 鉴权与统一响应信封辅助。

use rmcp::RoleServer;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::service::RequestContext;
use serde::Serialize;

use crate::domain::Alerts;
use crate::error::{AppError, AppResult};
use crate::mcp::project_from_ctx;
use crate::repo::task_repo;
use crate::service::charter;
use crate::state::AppState;

/// MCP 工具鉴权解析结果。
pub struct McpAuthContext {
    pub project_id: String,
    pub dispatch_token: Option<String>,
    pub ctx_agent_name: Option<String>,
}

/// 解析 MCP 调用归属的项目与令牌：
/// 1. 优先级：参数 `dispatch_token` > 参数 `token` > HTTP 上下文 `token`；
/// 2. 支持纯 `/mcp`（无 `?project_id=`）全局一次配置复用，凭 `dispatch_token` 或 `project_token` 自动定位项目；
/// 3. 若 HTTP 上下文声明了 `project_id`，则强制校验与令牌所属项目完全一致（跨项目直接返回 `Forbidden`）。
pub async fn resolve_mcp_auth(
    state: &AppState,
    ctx: &RequestContext<RoleServer>,
    param_token: Option<&str>,
    param_dispatch_token: Option<&str>,
    target_task_id: Option<&str>,
) -> AppResult<McpAuthContext> {
    let http_ctx = project_from_ctx(ctx);
    let ctx_project_id = http_ctx.as_ref().and_then(|c| c.project_id.as_deref());
    let ctx_token = http_ctx.as_ref().and_then(|c| c.token.as_deref());
    let ctx_agent_name = http_ctx.as_ref().and_then(|c| c.agent_name.clone());

    let effective_token = param_dispatch_token
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| param_token.map(str::trim).filter(|s| !s.is_empty()))
        .or_else(|| ctx_token.map(str::trim).filter(|s| !s.is_empty()))
        .ok_or_else(|| {
            AppError::Unauthorized(
                "缺少访问令牌：请在工具参数传入 token / dispatch_token 或在请求头提供 Authorization: Bearer".into(),
            )
        })?;

    // 分支 A：节点级独占令牌（dsp_ 前缀）
    if effective_token.starts_with("dsp_") {
        let task = task_repo::find_by_dispatch_token(&state.db, effective_token)
            .await?
            .ok_or_else(|| {
                AppError::TokenRevoked(
                    "节点独占令牌已失效或已换人重派，请向管理员获取新链接".into(),
                )
            })?;

        if let Some(pid) = ctx_project_id
            && pid != task.project_id
        {
            return Err(AppError::Forbidden(
                "节点令牌与请求头/参数中的 project_id 不匹配，已拒绝跨项目访问".into(),
            ));
        }

        if let Some(tid) = target_task_id
            && tid != task.id
        {
            return Err(AppError::Forbidden(format!(
                "节点独占令牌仅限操作任务 {}，无权操作 {}",
                task.id, tid
            )));
        }

        return Ok(McpAuthContext {
            project_id: task.project_id,
            dispatch_token: Some(effective_token.to_string()),
            ctx_agent_name,
        });
    }

    // 分支 B：项目级令牌（prj_ 前缀等）
    let project = charter::find_by_token(state, effective_token)
        .await?
        .ok_or_else(|| AppError::Unauthorized("无效的项目访问令牌".into()))?;

    if let Some(pid) = ctx_project_id
        && pid != project.id
    {
        return Err(AppError::Forbidden(
            "访问令牌与目标 project_id 不匹配，已拒绝跨项目访问".into(),
        ));
    }

    Ok(McpAuthContext {
        project_id: project.id,
        dispatch_token: param_dispatch_token
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        ctx_agent_name,
    })
}

/// 组装成功信封：`{"ok": true, "data": ..., "alerts": ...}`。
pub fn tool_ok<T: Serialize>(data: &T, alerts: &Alerts) -> CallToolResult {
    let body = serde_json::json!({
        "ok": true,
        "data": data,
        "alerts": alerts,
    });
    let text = serde_json::to_string(&body).unwrap_or_else(|e| {
        format!("{{\"ok\":false,\"error\":{{\"code\":\"serialize_error\",\"message\":\"{e}\"}}}}")
    });
    CallToolResult::success(vec![ContentBlock::text(text)])
}

/// 组装业务可见失败信封：`{"ok": false, "error": {"code": ..., "message": ...}}`。
///
/// 遵循 rmcp 最佳实践：业务/鉴权/冲突错误返回 `Ok(CallToolResult::error(...))`，
/// 确保 Agent 客户端看到清晰错误码与提示，而非不透明的协议级崩溃。
pub fn tool_err(err: AppError) -> CallToolResult {
    let body = serde_json::json!({
        "ok": false,
        "error": {
            "code": err.code(),
            "message": err.to_string(),
        }
    });
    let text = serde_json::to_string(&body).unwrap_or_else(|e| {
        format!("{{\"ok\":false,\"error\":{{\"code\":\"internal_error\",\"message\":\"{e}\"}}}}")
    });
    CallToolResult::error(vec![ContentBlock::text(text)])
}
