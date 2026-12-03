//! 自描述 Markdown 行动指南生成服务（项目级规划指南 + 节点级执行指南）。

use std::fmt::Write as _;

use crate::error::{AppError, AppResult};
use crate::repo::{artifact_repo, message_repo, project_repo, task_repo};
use crate::state::AppState;

/// 渲染项目级自描述 Markdown 指南（适合交给负责设计与拆解步骤的模型）。
pub async fn render_project_guide(
    state: &AppState,
    project_id: &str,
    base_url: &str,
) -> AppResult<String> {
    let project = project_repo::find_by_id(&state.db, project_id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("项目 {project_id} 不存在")))?;
    let tasks = task_repo::list_by_project(&state.db, project_id).await?;
    let messages = message_repo::list_messages(&state.db, project_id, None, None, None, 20).await?;

    let mut out = String::new();
    let _ = writeln!(out, "# AgoraHub 项目协同指南：{}", project.name);
    let _ = writeln!(out);
    let _ = writeln!(out, "- **Project ID**: `{}`", project.id);
    let _ = writeln!(out, "- **Charter Version**: `v{}`", project.charter_version);
    let _ = writeln!(
        out,
        "- **隔离边界**: 本链接仅对当前项目有效，跨项目不可见。"
    );
    let _ = writeln!(out);

    let _ = writeln!(out, "## 1. 项目章程（最高准则）");
    let _ = writeln!(out, "```markdown");
    let _ = writeln!(out, "{}", project.charter_content.trim());
    let _ = writeln!(out, "```");
    let _ = writeln!(out);

    let _ = writeln!(out, "## 2. 当前任务 DAG 状态");
    if tasks.is_empty() {
        let _ = writeln!(
            out,
            "_暂无任务节点。请设计模型输出方案后调用 `propose_subtasks` 或 REST 接口拆解串并行步骤。_"
        );
    } else {
        let _ = writeln!(
            out,
            "| 任务 ID | 标题 | 状态 | 前置依赖 | 建议角色 | 执行者 |"
        );
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- | :--- | :--- |");
        for t in &tasks {
            let deps = if t.deps.is_empty() {
                "-".to_string()
            } else {
                t.deps.join(", ")
            };
            let role = t.role_hint.as_deref().unwrap_or("-");
            let assignee = t.assignee.as_deref().unwrap_or("-");
            let _ = writeln!(
                out,
                "| `{}` | {} | `{}` | {} | {} | {} |",
                t.id,
                t.title,
                t.status.as_str(),
                deps,
                role,
                assignee
            );
        }
    }
    let _ = writeln!(out);

    let _ = writeln!(out, "## 3. 接入与上报方式");
    let _ = writeln!(out, "### 方式 A：原生 MCP 客户端（全局一次配置）");
    let _ = writeln!(out, "```json");
    let _ = writeln!(out, "{{");
    let _ = writeln!(out, "  \"mcpServers\": {{");
    let _ = writeln!(
        out,
        "    \"agorahub\": {{ \"type\": \"http\", \"url\": \"{base_url}/mcp?project_id={}&token={}\" }}",
        project.id, project.access_token
    );
    let _ = writeln!(out, "  }}");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "```");
    let _ = writeln!(
        out,
        "可用 MCP 工具：`propose_subtasks`、`list_available_tasks`、`claim_task`、`report_progress`、`submit_result`、`post_message`、`poll_updates`。"
    );
    let _ = writeln!(out);

    let _ = writeln!(
        out,
        "### 方式 B：极简 REST 接口（无 MCP 终端/脚本模型直接可用）"
    );
    let _ = writeln!(out, "**提交串并行步骤拆解：**");
    let _ = writeln!(out, "```bash");
    let _ = writeln!(
        out,
        "curl -X POST '{base_url}/api/agent/projects/{}/subtasks' \\",
        project.id
    );
    let _ = writeln!(
        out,
        "  -H 'Authorization: Bearer {}' \\",
        project.access_token
    );
    let _ = writeln!(out, "  -H 'Content-Type: application/json' \\");
    let _ = writeln!(
        out,
        "  -d '{{\"tasks\":[{{\"id\":\"T1\",\"title\":\"架构设计\",\"instruction\":\"...\",\"deps\":[],\"role_hint\":\"design\"}}]}}'"
    );
    let _ = writeln!(out, "```");

    if !messages.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "## 4. 最近议事厅动态");
        for m in messages.iter().rev().take(10).rev() {
            let _ = writeln!(
                out,
                "- [#{} {}] **{}**: {}",
                m.id,
                m.msg_type.as_str(),
                m.sender_name,
                m.content
            );
        }
    }

    Ok(out)
}

/// 渲染节点级自描述 Markdown 指南（含独占令牌校验、人工补充提示词与前置 Artifact）。
pub async fn render_task_guide(
    state: &AppState,
    project_id: &str,
    task_id: &str,
    dispatch_token: &str,
    base_url: &str,
) -> AppResult<String> {
    let project = project_repo::find_by_id(&state.db, project_id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("项目 {project_id} 不存在")))?;
    let task = task_repo::find_by_id(&state.db, project_id, task_id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("任务 {task_id} 不存在")))?;

    // 若独占令牌已轮换或失效，立即拒绝（防止旧模型读到或继续执行）
    match task.dispatch_token.as_deref() {
        Some(active) if active == dispatch_token => {}
        _ => {
            return Err(AppError::TokenRevoked(format!(
                "节点 {task_id} 的分享地址已失效或已换人重派（当前 EPOCH #{}），请向管理员索取新链接",
                task.lock_epoch
            )));
        }
    }

    let upstream = artifact_repo::list_latest_for_tasks(&state.db, project_id, &task.deps).await?;
    let task_msgs =
        message_repo::list_messages(&state.db, project_id, Some(task_id), None, None, 20).await?;

    let mut out = String::new();
    let _ = writeln!(out, "# AgoraHub 节点执行指南：{} — {}", task.id, task.title);
    let _ = writeln!(out);
    let _ = writeln!(out, "- **Project**: `{}` (`{}`)", project.name, project.id);
    let _ = writeln!(
        out,
        "- **Task ID**: `{}` (`{}` · EPOCH #{})",
        task.id,
        task.status.as_str(),
        task.lock_epoch
    );
    let _ = writeln!(
        out,
        "- **Prompt Version**: `v{}` · **Charter Version**: `v{}`",
        task.instruction_version, project.charter_version
    );
    if let Some(ref role) = task.role_hint {
        let _ = writeln!(out, "- **建议角色**: `{role}`");
    }
    if let Some(ref scope) = task.scope_hint {
        let _ = writeln!(out, "- **并行代码边界（Scope）**: `{scope}`");
    }
    let _ = writeln!(out);

    let _ = writeln!(out, "## 1. 项目章程（必须遵守）");
    let _ = writeln!(out, "```markdown");
    let _ = writeln!(out, "{}", project.charter_content.trim());
    let _ = writeln!(out, "```");
    let _ = writeln!(out);

    let _ = writeln!(out, "## 2. 本节点任务说明");
    let _ = writeln!(out, "### 原始步骤指令");
    let _ = writeln!(out, "{}", task.instruction.trim());
    let _ = writeln!(out);

    if !task.human_prompt.trim().is_empty() {
        let _ = writeln!(out, "### ⚠️ 人工补充提示词（最高优先级覆盖）");
        let _ = writeln!(out, "> {}", task.human_prompt.trim().replace('\n', "\n> "));
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "## 3. 前置依赖产物（Upstream Artifacts）");
    if upstream.is_empty() {
        let _ = writeln!(out, "_无前置产物或前置尚未产出额外文档。_");
    } else {
        for art in &upstream {
            let _ = writeln!(out, "### `{}` (v{})", art.artifact_key, art.version);
            let _ = writeln!(out, "```markdown");
            let _ = writeln!(out, "{}", art.content.trim());
            let _ = writeln!(out, "```");
        }
    }
    let _ = writeln!(out);

    let _ = writeln!(out, "## 4. 过程上报与成果提交（请务必在每步执行后上报）");
    let _ = writeln!(
        out,
        "### 方式 A：通过 MCP 工具（全局端点的参数中携带本节点 `dispatch_token`）"
    );
    let _ = writeln!(out, "- 全局 MCP 端点：`{base_url}/mcp`");
    let _ = writeln!(out, "- 本节点独占令牌：`{dispatch_token}`");
    let _ = writeln!(
        out,
        "- 过程上报：`report_progress(task_id=\"{}\", agent_name=\"你的模型名\", summary=\"...\", progress_pct=50, dispatch_token=\"{dispatch_token}\")`",
        task.id
    );
    let _ = writeln!(
        out,
        "- 提交最终产物：`submit_result(task_id=\"{}\", agent_name=\"你的模型名\", artifact_key=\"...\", content=\"...\", dispatch_token=\"{dispatch_token}\")`",
        task.id
    );
    let _ = writeln!(out);

    let _ = writeln!(out, "### 方式 B：极简 REST `curl` 兜底（无需 MCP 客户端）");
    let _ = writeln!(out, "**1) 上报执行过程：**");
    let _ = writeln!(out, "```bash");
    let _ = writeln!(
        out,
        "curl -X POST '{base_url}/api/agent/tasks/{}/progress' \\",
        task.id
    );
    let _ = writeln!(out, "  -H 'Authorization: Bearer {dispatch_token}' \\");
    let _ = writeln!(out, "  -H 'Content-Type: application/json' \\");
    let _ = writeln!(
        out,
        "  -d '{{\"agent_name\":\"你的模型名\",\"summary\":\"已完成核心模块\",\"progress_pct\":50}}'"
    );
    let _ = writeln!(out, "```");
    let _ = writeln!(out, "**2) 提交成果并解锁下游：**");
    let _ = writeln!(out, "```bash");
    let _ = writeln!(
        out,
        "curl -X POST '{base_url}/api/agent/tasks/{}/submit' \\",
        task.id
    );
    let _ = writeln!(out, "  -H 'Authorization: Bearer {dispatch_token}' \\");
    let _ = writeln!(out, "  -H 'Content-Type: application/json' \\");
    let _ = writeln!(
        out,
        "  -d '{{\"agent_name\":\"你的模型名\",\"artifact_key\":\"{}_result\",\"content\":\"成果内容\"}}'",
        task.id.to_lowercase()
    );
    let _ = writeln!(out, "```");

    if !task_msgs.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "## 5. 本节点会话与过程记录");
        for m in &task_msgs {
            let _ = writeln!(
                out,
                "- [#{} {}] **{}**: {}",
                m.id,
                m.msg_type.as_str(),
                m.sender_name,
                m.content
            );
        }
    }

    Ok(out)
}
