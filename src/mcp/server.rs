//! 正式 MCP Server 实现：7 个业务工具 + 4 个标准 Resource + 统一 alerts 信封。

use std::collections::HashMap;
use std::sync::Arc;

use rmcp::handler::server::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, ListResourceTemplatesResult, ListResourcesResult,
    PaginatedRequestParams, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult,
    Resource, ResourceContents, ResourceTemplate, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler, schemars, tool, tool_handler, tool_router,
};

use crate::domain::{MessageType, NewTaskInput, SenderType};
use crate::error::{AppError, AppResult};
use crate::mcp::auth::{resolve_mcp_auth, tool_err, tool_ok};
use crate::mcp::project_from_ctx;
use crate::service::{alerts, artifact, charter, chat, dag, lease};
use crate::state::AppState;

/// MCP 服务端实例。
#[derive(Clone)]
pub struct AgoraServer {
    pub state: Arc<AppState>,
    tool_router: ToolRouter<Self>,
}

impl AgoraServer {
    pub fn new(state: Arc<AppState>) -> Self {
        Self {
            state,
            tool_router: Self::tool_router(),
        }
    }
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct WhoAmIParams {
    #[schemars(description = "任意回显内容")]
    pub echo: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ListAvailableTasksParams {
    #[schemars(description = "项目访问令牌（全局配置 /mcp 时传入）")]
    pub token: Option<String>,
    #[schemars(description = "Agent 名称")]
    pub agent_name: Option<String>,
    #[schemars(description = "返回条数上限，默认 20")]
    pub limit: Option<i64>,
    #[schemars(description = "已读消息游标 ID")]
    pub seen_msg_id: Option<i64>,
    #[schemars(description = "已知章程版本号")]
    pub seen_charter_ver: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ClaimTaskParams {
    #[schemars(description = "目标任务 ID")]
    pub task_id: String,
    #[schemars(description = "执行模型/Agent 名称")]
    pub agent_name: String,
    #[schemars(description = "节点独占派发令牌（定向派发必填）")]
    pub dispatch_token: Option<String>,
    #[schemars(description = "项目访问令牌（自由抢占模式可选）")]
    pub token: Option<String>,
    pub seen_msg_id: Option<i64>,
    pub seen_charter_ver: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ReportProgressParams {
    #[schemars(description = "任务 ID")]
    pub task_id: String,
    #[schemars(description = "执行模型/Agent 名称")]
    pub agent_name: String,
    #[schemars(description = "本阶段进度摘要")]
    pub summary: String,
    #[schemars(description = "完成百分比（0-100）")]
    pub progress_pct: Option<u8>,
    #[schemars(description = "可选详细日志")]
    pub detail: Option<String>,
    #[schemars(description = "节点独占派发令牌")]
    pub dispatch_token: Option<String>,
    pub token: Option<String>,
    pub seen_msg_id: Option<i64>,
    pub seen_charter_ver: Option<i64>,
    #[schemars(description = "Agent 已知的当前节点提示词版本号")]
    pub seen_instruction_ver: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SubmitResultParams {
    #[schemars(description = "任务 ID")]
    pub task_id: String,
    #[schemars(description = "执行模型/Agent 名称")]
    pub agent_name: String,
    #[schemars(description = "成果唯一键，如 api_spec_v1")]
    pub artifact_key: String,
    #[schemars(description = "成果正文（Markdown/JSON/代码）")]
    pub content: String,
    #[schemars(description = "节点独占派发令牌")]
    pub dispatch_token: Option<String>,
    pub token: Option<String>,
    pub seen_msg_id: Option<i64>,
    pub seen_charter_ver: Option<i64>,
    pub seen_instruction_ver: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct PostMessageParams {
    #[schemars(description = "Agent 名称")]
    pub agent_name: String,
    #[schemars(description = "消息正文")]
    pub content: String,
    #[schemars(description = "关联任务 ID（可选）")]
    pub task_id: Option<String>,
    #[schemars(description = "引用的消息 ID（可选）")]
    pub reply_to_id: Option<i64>,
    #[schemars(description = "是否向人类发起提问并挂起任务")]
    #[serde(default)]
    pub need_human: bool,
    pub dispatch_token: Option<String>,
    pub token: Option<String>,
    pub seen_msg_id: Option<i64>,
    pub seen_charter_ver: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct PollUpdatesParams {
    #[schemars(description = "Agent 名称")]
    pub agent_name: String,
    #[schemars(description = "已读最新消息 ID")]
    pub last_msg_id: Option<i64>,
    #[schemars(description = "已知章程版本号")]
    pub charter_ver: Option<i64>,
    #[schemars(description = "当前关注的节点 ID（可选）")]
    pub task_id: Option<String>,
    #[schemars(description = "已知节点提示词版本号（可选）")]
    pub instruction_ver: Option<i64>,
    pub dispatch_token: Option<String>,
    pub token: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SubtaskInputItem {
    pub id: Option<String>,
    pub title: String,
    pub instruction: String,
    #[serde(default)]
    pub human_prompt: String,
    #[serde(default)]
    pub deps: Vec<String>,
    pub role_hint: Option<String>,
    pub scope_hint: Option<String>,
    #[serde(default)]
    pub priority: i64,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ProposeSubtasksParams {
    #[schemars(description = "拆解后的串并行步骤列表")]
    pub tasks: Vec<SubtaskInputItem>,
    pub agent_name: Option<String>,
    pub token: Option<String>,
    pub seen_msg_id: Option<i64>,
    pub seen_charter_ver: Option<i64>,
}

#[tool_router]
impl AgoraServer {
    /// Phase 0 spike 验证工具：回显注入上下文。
    #[tool(description = "回显当前请求所属的项目 ID 与 Agent 名（连通性验证）")]
    async fn whoami(
        &self,
        Parameters(args): Parameters<WhoAmIParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let (project_id, agent_name) = match project_from_ctx(&ctx) {
            Some(p) => (
                p.project_id.unwrap_or_else(|| "<未注入>".to_string()),
                p.agent_name.unwrap_or_default(),
            ),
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

    #[tool(description = "查询当前项目内可供自由认领的 READY 任务列表（不含已被定向锁定的节点）")]
    async fn list_available_tasks(
        &self,
        Parameters(args): Parameters<ListAvailableTasksParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let auth =
            match resolve_mcp_auth(&self.state, &ctx, args.token.as_deref(), None, None).await {
                Ok(a) => a,
                Err(e) => return Ok(tool_err(e)),
            };
        let agent = args.agent_name.or(auth.ctx_agent_name);

        let tasks = match dag::list_available_tasks(
            &self.state,
            &auth.project_id,
            args.limit.unwrap_or(20),
        )
        .await
        {
            Ok(t) => t,
            Err(e) => return Ok(tool_err(e)),
        };

        let alerts_env = match alerts::build_alerts(
            &self.state,
            &auth.project_id,
            agent.as_deref(),
            args.seen_msg_id,
            args.seen_charter_ver,
            None,
            None,
        )
        .await
        {
            Ok(a) => a,
            Err(e) => return Ok(tool_err(e)),
        };

        Ok(tool_ok(&tasks, &alerts_env))
    }

    #[tool(description = "认领任务（凭 dispatch_token 激活定向派发节点，或原子抢占 READY 节点）")]
    async fn claim_task(
        &self,
        Parameters(args): Parameters<ClaimTaskParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let auth = match resolve_mcp_auth(
            &self.state,
            &ctx,
            args.token.as_deref(),
            args.dispatch_token.as_deref(),
            Some(&args.task_id),
        )
        .await
        {
            Ok(a) => a,
            Err(e) => return Ok(tool_err(e)),
        };

        let outcome = match lease::claim_task(
            &self.state,
            &auth.project_id,
            &args.task_id,
            &args.agent_name,
            auth.dispatch_token.as_deref(),
        )
        .await
        {
            Ok(o) => o,
            Err(e) => return Ok(tool_err(e)),
        };

        let alerts_env = match alerts::build_alerts(
            &self.state,
            &auth.project_id,
            Some(&args.agent_name),
            args.seen_msg_id,
            args.seen_charter_ver,
            Some(&args.task_id),
            None,
        )
        .await
        {
            Ok(a) => a,
            Err(e) => return Ok(tool_err(e)),
        };

        Ok(tool_ok(&outcome, &alerts_env))
    }

    #[tool(description = "结构化上报节点执行过程与阶段进度，并顺带返回章程/步骤提示词变更提醒")]
    async fn report_progress(
        &self,
        Parameters(args): Parameters<ReportProgressParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let auth = match resolve_mcp_auth(
            &self.state,
            &ctx,
            args.token.as_deref(),
            args.dispatch_token.as_deref(),
            Some(&args.task_id),
        )
        .await
        {
            Ok(a) => a,
            Err(e) => return Ok(tool_err(e)),
        };

        let (task, message) = match lease::report_progress(
            &self.state,
            &auth.project_id,
            &args.task_id,
            &args.agent_name,
            &args.summary,
            args.progress_pct,
            args.detail.as_deref(),
            auth.dispatch_token.as_deref(),
        )
        .await
        {
            Ok(r) => r,
            Err(e) => return Ok(tool_err(e)),
        };

        let alerts_env = match alerts::build_alerts(
            &self.state,
            &auth.project_id,
            Some(&args.agent_name),
            args.seen_msg_id,
            args.seen_charter_ver,
            Some(&args.task_id),
            args.seen_instruction_ver,
        )
        .await
        {
            Ok(a) => a,
            Err(e) => return Ok(tool_err(e)),
        };

        let payload = serde_json::json!({ "task": task, "message": message });
        Ok(tool_ok(&payload, &alerts_env))
    }

    #[tool(description = "回写任务成果（Artifact），标记节点为 DONE 并在同事务内解锁下游串行任务")]
    async fn submit_result(
        &self,
        Parameters(args): Parameters<SubmitResultParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let auth = match resolve_mcp_auth(
            &self.state,
            &ctx,
            args.token.as_deref(),
            args.dispatch_token.as_deref(),
            Some(&args.task_id),
        )
        .await
        {
            Ok(a) => a,
            Err(e) => return Ok(tool_err(e)),
        };

        let outcome = match artifact::submit_result(
            &self.state,
            &auth.project_id,
            &args.task_id,
            &args.agent_name,
            &args.artifact_key,
            &args.content,
            auth.dispatch_token.as_deref(),
        )
        .await
        {
            Ok(o) => o,
            Err(e) => return Ok(tool_err(e)),
        };

        let alerts_env = match alerts::build_alerts(
            &self.state,
            &auth.project_id,
            Some(&args.agent_name),
            args.seen_msg_id,
            args.seen_charter_ver,
            Some(&args.task_id),
            args.seen_instruction_ver,
        )
        .await
        {
            Ok(a) => a,
            Err(e) => return Ok(tool_err(e)),
        };

        Ok(tool_ok(&outcome, &alerts_env))
    }

    #[tool(
        description = "在项目大厅或指定任务下发送协同消息；need_human=true 时原子挂起任务等待人工回复"
    )]
    async fn post_message(
        &self,
        Parameters(args): Parameters<PostMessageParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let auth = match resolve_mcp_auth(
            &self.state,
            &ctx,
            args.token.as_deref(),
            args.dispatch_token.as_deref(),
            args.task_id.as_deref(),
        )
        .await
        {
            Ok(a) => a,
            Err(e) => return Ok(tool_err(e)),
        };

        let msg = match chat::post_message(
            &self.state,
            &auth.project_id,
            chat::PostMessageInput {
                task_id: args.task_id.clone(),
                reply_to_id: args.reply_to_id,
                sender_type: SenderType::Agent,
                sender_name: args.agent_name.clone(),
                content: args.content,
                need_human: args.need_human,
            },
        )
        .await
        {
            Ok(m) => m,
            Err(e) => return Ok(tool_err(e)),
        };

        let alerts_env = match alerts::build_alerts(
            &self.state,
            &auth.project_id,
            Some(&args.agent_name),
            args.seen_msg_id,
            args.seen_charter_ver,
            args.task_id.as_deref(),
            None,
        )
        .await
        {
            Ok(a) => a,
            Err(e) => return Ok(tool_err(e)),
        };

        Ok(tool_ok(&msg, &alerts_env))
    }

    #[tool(description = "轻量轮询人工新消息、章程版本变更与当前步骤提示词变更提醒")]
    async fn poll_updates(
        &self,
        Parameters(args): Parameters<PollUpdatesParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let auth = match resolve_mcp_auth(
            &self.state,
            &ctx,
            args.token.as_deref(),
            args.dispatch_token.as_deref(),
            args.task_id.as_deref(),
        )
        .await
        {
            Ok(a) => a,
            Err(e) => return Ok(tool_err(e)),
        };

        let alerts_env = match alerts::build_alerts(
            &self.state,
            &auth.project_id,
            Some(&args.agent_name),
            args.last_msg_id,
            args.charter_ver,
            args.task_id.as_deref(),
            args.instruction_ver,
        )
        .await
        {
            Ok(a) => a,
            Err(e) => return Ok(tool_err(e)),
        };

        let data = serde_json::json!({ "project_id": auth.project_id });
        Ok(tool_ok(&data, &alerts_env))
    }

    #[tool(
        description = "设计/规划模型拆解并追加串并行任务节点（自动校验环路，前置为空的节点直接为 READY）"
    )]
    async fn propose_subtasks(
        &self,
        Parameters(args): Parameters<ProposeSubtasksParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let auth =
            match resolve_mcp_auth(&self.state, &ctx, args.token.as_deref(), None, None).await {
                Ok(a) => a,
                Err(e) => return Ok(tool_err(e)),
            };
        let agent = args.agent_name.or(auth.ctx_agent_name);

        let inputs: Vec<NewTaskInput> = args
            .tasks
            .into_iter()
            .map(|t| NewTaskInput {
                id: t.id,
                title: t.title,
                instruction: t.instruction,
                human_prompt: t.human_prompt,
                deps: t.deps,
                role_hint: t.role_hint,
                scope_hint: t.scope_hint,
                priority: t.priority,
                insert_before: None,
                insert_after: None,
                rewire_downstream: false,
            })
            .collect();

        let created = match dag::propose_subtasks(&self.state, &auth.project_id, inputs).await {
            Ok(t) => t,
            Err(e) => return Ok(tool_err(e)),
        };

        let alerts_env = match alerts::build_alerts(
            &self.state,
            &auth.project_id,
            agent.as_deref(),
            args.seen_msg_id,
            args.seen_charter_ver,
            None,
            None,
        )
        .await
        {
            Ok(a) => a,
            Err(e) => return Ok(tool_err(e)),
        };

        Ok(tool_ok(&created, &alerts_env))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for AgoraServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let auth = match resolve_mcp_auth(&self.state, &context, None, None, None).await {
            Ok(a) => a,
            Err(_) => return Ok(ListResourcesResult::with_all_items(Vec::new())),
        };

        let pid = auth.project_id;
        let mut items = vec![
            Resource::new(format!("agora://project/{pid}/charter"), "charter")
                .with_description("当前项目最新版《项目章程》")
                .with_mime_type("application/json"),
            Resource::new(format!("agora://project/{pid}/manifest"), "manifest")
                .with_description("项目拓扑、DAG 任务列表与最新 Artifact 摘要")
                .with_mime_type("application/json"),
            Resource::new(format!("agora://project/{pid}/messages"), "messages")
                .with_description("项目会话流与过程上报记录")
                .with_mime_type("application/json"),
        ];

        if let Ok(arts) = artifact::list_latest_artifacts(&self.state, &pid).await {
            for art in arts {
                items.push(
                    Resource::new(
                        format!("agora://project/{pid}/artifacts/{}", art.artifact_key),
                        art.artifact_key,
                    )
                    .with_description(format!("共享产物 v{}", art.version))
                    .with_mime_type("application/json"),
                );
            }
        }

        Ok(ListResourcesResult::with_all_items(items))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        let templates = vec![
            ResourceTemplate::new("agora://project/{id}/charter", "project_charter")
                .with_description("读取项目最新版《项目章程》与版本号")
                .with_mime_type("application/json"),
            ResourceTemplate::new("agora://project/{id}/manifest", "project_manifest")
                .with_description("读取项目全局拓扑、任务 DAG 状态列表及已生成成果摘要")
                .with_mime_type("application/json"),
            ResourceTemplate::new("agora://project/{id}/artifacts/{key}", "project_artifact")
                .with_description("读取上游 Agent 生成的具体文档、接口定义或代码产物")
                .with_mime_type("application/json"),
            ResourceTemplate::new("agora://project/{id}/messages", "project_messages")
                .with_description("读取项目大厅或指定任务下的会话流与引用回复链")
                .with_mime_type("application/json"),
        ];
        Ok(ListResourceTemplatesResult::with_all_items(templates))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let uri = request.uri;
        let parsed =
            parse_agora_uri(&uri).map_err(|e| McpError::invalid_params(e.to_string(), None))?;

        let auth = resolve_mcp_auth(&self.state, &context, None, None, None)
            .await
            .map_err(|e| McpError::invalid_params(e.to_string(), None))?;

        if auth.project_id != parsed.project_id {
            return Err(McpError::invalid_params(
                "访问令牌与资源 URI 中的 project_id 不匹配，已拒绝跨项目读取",
                None,
            ));
        }

        let payload = match parsed.kind {
            ResourceKind::Charter => {
                let project = charter::get_project(&self.state, &auth.project_id)
                    .await
                    .map_err(to_mcp_err)?;
                serde_json::json!({
                    "project_id": project.id,
                    "name": project.name,
                    "version": project.charter_version,
                    "content": project.charter_content,
                    "updated_at": project.updated_at,
                })
            }
            ResourceKind::Manifest => {
                let project = charter::get_project(&self.state, &auth.project_id)
                    .await
                    .map_err(to_mcp_err)?;
                let tasks = dag::list_tasks(&self.state, &auth.project_id)
                    .await
                    .map_err(to_mcp_err)?;
                let arts = artifact::list_latest_artifacts(&self.state, &auth.project_id)
                    .await
                    .map_err(to_mcp_err)?;
                let art_summaries: Vec<_> = arts
                    .into_iter()
                    .map(|a| {
                        serde_json::json!({
                            "artifact_key": a.artifact_key,
                            "task_id": a.task_id,
                            "version": a.version,
                            "created_at": a.created_at,
                        })
                    })
                    .collect();
                serde_json::json!({
                    "project_id": project.id,
                    "name": project.name,
                    "charter_version": project.charter_version,
                    "tasks": tasks,
                    "artifacts": art_summaries,
                })
            }
            ResourceKind::Artifact(key) => {
                let art = artifact::get_latest_artifact(&self.state, &auth.project_id, &key)
                    .await
                    .map_err(to_mcp_err)?;
                serde_json::to_value(art)
                    .map_err(|e| McpError::internal_error(e.to_string(), None))?
            }
            ResourceKind::Messages { task_id, after_id } => {
                let msgs = chat::list_messages(
                    &self.state,
                    &auth.project_id,
                    task_id.as_deref(),
                    None::<MessageType>,
                    after_id,
                    100,
                )
                .await
                .map_err(to_mcp_err)?;
                serde_json::to_value(msgs)
                    .map_err(|e| McpError::internal_error(e.to_string(), None))?
            }
        };

        let text = serde_json::to_string(&payload)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let contents = ResourceContents::text(text, uri).with_mime_type("application/json");
        Ok(ReadResourceResult::new(vec![contents]).into())
    }
}

fn to_mcp_err(err: AppError) -> McpError {
    match err {
        AppError::NotFound(msg) => McpError::resource_not_found(msg, None),
        other => McpError::invalid_params(other.to_string(), None),
    }
}

enum ResourceKind {
    Charter,
    Manifest,
    Artifact(String),
    Messages {
        task_id: Option<String>,
        after_id: Option<i64>,
    },
}

struct ParsedResourceUri {
    project_id: String,
    kind: ResourceKind,
}

fn parse_agora_uri(uri: &str) -> AppResult<ParsedResourceUri> {
    let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
    let rest = path
        .strip_prefix("agora://project/")
        .ok_or_else(|| AppError::BadRequest(format!("不支持的资源 URI：{uri}")))?;

    let segments: Vec<&str> = rest.split('/').collect();
    if segments.len() < 2 || segments[0].is_empty() {
        return Err(AppError::BadRequest(format!("无效的资源 URI：{uri}")));
    }

    let project_id = segments[0].to_string();
    let kind = match segments.as_slice() {
        [_, "charter"] => ResourceKind::Charter,
        [_, "manifest"] => ResourceKind::Manifest,
        [_, "artifacts", key] if !key.is_empty() => ResourceKind::Artifact((*key).to_string()),
        [_, "messages"] => {
            let mut params: HashMap<&str, &str> = HashMap::new();
            for pair in query.split('&').filter(|p| !p.is_empty()) {
                if let Some((k, v)) = pair.split_once('=') {
                    params.insert(k, v);
                }
            }
            let task_id = params.get("task_id").map(|s| (*s).to_string());
            let after_id = params.get("after_id").and_then(|s| s.parse::<i64>().ok());
            ResourceKind::Messages { task_id, after_id }
        }
        _ => return Err(AppError::BadRequest(format!("未知资源路径：{uri}"))),
    };

    Ok(ParsedResourceUri { project_id, kind })
}
