//! 人机线程化会话服务（含提问挂起冻结与人类回复自动恢复）。

use crate::domain::{Message, MessageType, SenderType, TaskStatus};
use crate::error::{AppError, AppResult};
use crate::repo::{agent_repo, message_repo, project_repo, task_repo};
use crate::state::{AppState, ServerEvent};

/// 发送消息的参数。
#[derive(Debug, Clone)]
pub struct PostMessageInput {
    pub task_id: Option<String>,
    pub reply_to_id: Option<i64>,
    pub sender_type: SenderType,
    pub sender_name: String,
    pub content: String,
    pub need_human: bool,
}

/// 发送协同消息：
/// - Agent 设 `need_human=true` 且绑定 `task_id` → 同事务写入 `QUESTION` 并挂起任务为 `WAITING_HUMAN`（冻结自由租约）
/// - 人类回复一条未解决的 `QUESTION`（`reply_to_id`）→ 同事务标记 `is_resolved=1` 并恢复任务为 `RUNNING`
pub async fn post_message(
    state: &AppState,
    project_id: &str,
    input: PostMessageInput,
) -> AppResult<Message> {
    let content = input.content.trim();
    if content.is_empty() {
        return Err(AppError::BadRequest("消息内容不能为空".into()));
    }
    let sender_name = input.sender_name.trim();
    if sender_name.is_empty() {
        return Err(AppError::BadRequest("sender_name 不能为空".into()));
    }

    let now = state.now_ms();
    let mut resumed_task_id: Option<(String, Option<String>, i64)> = None;
    let mut suspended_task_id: Option<(String, Option<String>, i64)> = None;

    let message = {
        let _guard = state.write_lock.lock().await;

        project_repo::find_by_id(&state.db, project_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("项目 {project_id} 不存在")))?;

        let kind = match input.sender_type {
            SenderType::Human => "HUMAN",
            _ => "AGENT",
        };
        if input.sender_type != SenderType::System {
            agent_repo::touch_agent(&state.db, project_id, sender_name, kind, now).await?;
        }

        let mut target_task_id = input.task_id.clone();

        // 若引用回复，校验被引用消息属于同一项目（严格防跨项目引用）
        let reply_target = if let Some(rid) = input.reply_to_id {
            let m = message_repo::find_by_id(&state.db, project_id, rid)
                .await?
                .ok_or_else(|| AppError::NotFound(format!("引用的消息 #{rid} 不存在")))?;
            if target_task_id.is_none() {
                target_task_id = m.task_id.clone();
            }
            Some(m)
        } else {
            None
        };

        if let Some(tid) = target_task_id.as_deref() {
            task_repo::find_by_id(&state.db, project_id, tid)
                .await?
                .ok_or_else(|| AppError::NotFound(format!("任务 {tid} 不存在")))?;
        }

        let msg_type = if input.need_human {
            MessageType::Question
        } else if input.sender_type == SenderType::Human {
            MessageType::Directive
        } else {
            MessageType::Chat
        };

        let mut tx = state.db.begin().await?;

        let msg = message_repo::insert_message_tx(
            &mut tx,
            project_id,
            target_task_id.as_deref(),
            input.reply_to_id,
            input.sender_type,
            sender_name,
            msg_type,
            content,
            now,
        )
        .await?;

        // Agent 提问挂起
        if input.need_human
            && let Some(tid) = target_task_id.as_deref()
            && task_repo::freeze_for_human_tx(&mut tx, project_id, tid, now).await?
        {
            suspended_task_id = Some((tid.to_string(), Some(sender_name.to_string()), 0));
        }

        // 人类回复未解决的 QUESTION → 标记解决并恢复对应任务
        if input.sender_type == SenderType::Human
            && let Some(ref q) = reply_target
            && q.msg_type == MessageType::Question
            && !q.is_resolved
        {
            message_repo::mark_question_resolved_tx(&mut tx, project_id, q.id).await?;
            if let Some(tid) = q.task_id.as_deref()
                && task_repo::resume_from_human_tx(&mut tx, project_id, tid, now).await?
            {
                resumed_task_id = Some((tid.to_string(), None, 0));
            }
        }

        tx.commit().await?;

        // 读取最新的任务信息以便广播准确的 assignee 与 lock_epoch
        if let Some((ref tid, _, _)) = suspended_task_id
            && let Some(t) = task_repo::find_by_id(&state.db, project_id, tid).await?
        {
            suspended_task_id = Some((t.id, t.assignee, t.lock_epoch));
        }
        if let Some((ref tid, _, _)) = resumed_task_id
            && let Some(t) = task_repo::find_by_id(&state.db, project_id, tid).await?
        {
            resumed_task_id = Some((t.id, t.assignee, t.lock_epoch));
        }

        msg
    };

    state.publish_event(ServerEvent::MessagePosted {
        project_id: project_id.to_string(),
        message_id: message.id,
        task_id: message.task_id.clone(),
        sender_type: message.sender_type.as_str().to_string(),
        msg_type: message.msg_type.as_str().to_string(),
    });

    if let Some((tid, assignee, lock_epoch)) = suspended_task_id {
        state.publish_event(ServerEvent::TaskUpdated {
            project_id: project_id.to_string(),
            task_id: tid,
            status: TaskStatus::WaitingHuman.as_str().to_string(),
            assignee,
            lock_epoch,
        });
    }

    if let Some((tid, assignee, lock_epoch)) = resumed_task_id {
        state.publish_event(ServerEvent::TaskUpdated {
            project_id: project_id.to_string(),
            task_id: tid,
            status: TaskStatus::Running.as_str().to_string(),
            assignee,
            lock_epoch,
        });
    }

    Ok(message)
}

/// 查询项目内的消息列表（可按任务、消息类型、游标过滤）。
pub async fn list_messages(
    state: &AppState,
    project_id: &str,
    task_id: Option<&str>,
    msg_type: Option<MessageType>,
    after_id: Option<i64>,
    limit: i64,
) -> AppResult<Vec<Message>> {
    project_repo::find_by_id(&state.db, project_id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("项目 {project_id} 不存在")))?;
    let limit = limit.clamp(1, 200);
    Ok(
        message_repo::list_messages(&state.db, project_id, task_id, msg_type, after_id, limit)
            .await?,
    )
}
