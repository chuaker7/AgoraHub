//! Piggyback 顺带通知（Alerts）信封组装服务。

use crate::domain::Alerts;
use crate::error::{AppError, AppResult};
use crate::repo::{agent_repo, message_repo, project_repo, task_repo};
use crate::state::AppState;

/// 组装发往 Agent 的 `alerts` 顺带通知信封，并更新该 Agent 的已读游标与最后活跃时间。
pub async fn build_alerts(
    state: &AppState,
    project_id: &str,
    agent_name: Option<&str>,
    seen_msg_id: Option<i64>,
    seen_charter_ver: Option<i64>,
    task_id: Option<&str>,
    seen_instruction_ver: Option<i64>,
) -> AppResult<Alerts> {
    let project = project_repo::find_by_id(&state.db, project_id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("项目 {project_id} 不存在")))?;

    let cursor = if let Some(name) = agent_name.map(str::trim).filter(|s| !s.is_empty()) {
        agent_repo::get_cursor(&state.db, project_id, name).await?
    } else {
        None
    };

    let last_msg_id = seen_msg_id
        .or_else(|| cursor.as_ref().map(|c| c.last_seen_msg_id))
        .unwrap_or(0);
    let last_charter_ver = seen_charter_ver
        .or_else(|| cursor.as_ref().map(|c| c.last_seen_charter_ver))
        .unwrap_or(project.charter_version);

    let unread_messages =
        message_repo::list_unread_for_agent(&state.db, project_id, last_msg_id, 50).await?;
    let pending_questions = message_repo::count_pending_questions(&state.db, project_id).await?;

    let (task_instruction_version, task_instruction_changed) = if let Some(tid) = task_id {
        if let Some(task) = task_repo::find_by_id(&state.db, project_id, tid).await? {
            let changed = seen_instruction_ver
                .map(|v| task.instruction_version > v)
                .unwrap_or(false);
            (Some(task.instruction_version), changed)
        } else {
            (None, false)
        }
    } else {
        (None, false)
    };

    // 刷新游标到本次已下发的最新水位，防止重复推送
    if let Some(name) = agent_name.map(str::trim).filter(|s| !s.is_empty()) {
        let max_msg_id = unread_messages.last().map(|m| m.id).unwrap_or(last_msg_id);
        let now = state.now_ms();
        let _guard = state.write_lock.lock().await;
        agent_repo::touch_agent(&state.db, project_id, name, "AGENT", now).await?;
        agent_repo::upsert_cursor(
            &state.db,
            project_id,
            name,
            max_msg_id,
            project.charter_version,
            now,
        )
        .await?;
    }

    Ok(Alerts {
        charter_version: project.charter_version,
        charter_changed: project.charter_version > last_charter_ver,
        task_instruction_version,
        task_instruction_changed,
        unread_messages,
        pending_questions,
    })
}
