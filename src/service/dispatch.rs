//! 节点级独占派发、换人重派防脑裂（lock_epoch 轮换）与步骤提示词热编辑。

use uuid::Uuid;

use crate::domain::{
    DispatchResult, MessageType, SenderType, Task, TaskStatus, UpdateTaskPromptInput,
};
use crate::error::{AppError, AppResult};
use crate::repo::task_repo::UpdatePromptRow;
use crate::repo::{message_repo, task_repo};
use crate::state::{AppState, ServerEvent};

/// 构造节点指南相对路径与开箱即用的 Agent 启动 Prompt。
pub fn format_launch_prompt(
    project_id: &str,
    task_id: &str,
    dispatch_token: &str,
) -> (String, String) {
    let guide_path = format!("/p/{project_id}/t/{task_id}/guide?token={dispatch_token}");
    let prompt = format!(
        "请先访问节点任务指南 {guide_path} 阅读项目章程、步骤说明、人工补充提示词与前置产物，\
         完成后按指南中的 MCP 工具（report_progress / submit_result）或 REST 接口上报过程与最终结果。"
    );
    (guide_path, prompt)
}

/// 节点级定向派发 / 换人重派：
/// 原子生成新 `dispatch_token` 并递增 `lock_epoch`，原令牌即刻作废（防旧模型脑裂覆盖）。
pub async fn dispatch_task(
    state: &AppState,
    project_id: &str,
    task_id: &str,
) -> AppResult<DispatchResult> {
    let now = state.now_ms();
    let new_token = format!("dsp_{}", Uuid::new_v4().simple());

    let (task, prev_epoch) = {
        let _guard = state.write_lock.lock().await;
        let existing = task_repo::find_by_id(&state.db, project_id, task_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("任务 {task_id} 不存在")))?;

        if existing.status == TaskStatus::Blocked {
            return Err(AppError::Conflict(format!(
                "任务 {task_id} 处于 BLOCKED 状态（前置依赖尚未完成），暂不可派发"
            )));
        }

        let prev_epoch = existing.lock_epoch;
        let rotated = task_repo::dispatch_rotate(&state.db, project_id, task_id, &new_token, now)
            .await?
            .ok_or_else(|| AppError::Conflict(format!("任务 {task_id} 当前状态不允许派发")))?;

        let msg = if prev_epoch == 0 {
            format!(
                "节点 {} 已生成独占派发地址（EPOCH #{}），等待指定模型接入。",
                rotated.id, rotated.lock_epoch
            )
        } else {
            format!(
                "人工触发「换人重派」，旧独占令牌已作废，签发 EPOCH #{} 新链接。",
                rotated.lock_epoch
            )
        };
        let _ = message_repo::insert_message(
            &state.db,
            project_id,
            Some(task_id),
            None,
            SenderType::System,
            "AgoraHub",
            MessageType::Directive,
            &msg,
            now,
        )
        .await?;

        (rotated, prev_epoch)
    };

    let _ = prev_epoch;
    state.publish_event(ServerEvent::TaskUpdated {
        project_id: task.project_id.clone(),
        task_id: task.id.clone(),
        status: task.status.as_str().to_string(),
        assignee: task.assignee.clone(),
        lock_epoch: task.lock_epoch,
    });

    let (guide_path, launch_prompt) = format_launch_prompt(project_id, task_id, &new_token);

    Ok(DispatchResult {
        project_id: project_id.to_string(),
        task_id: task_id.to_string(),
        dispatch_token: new_token,
        lock_epoch: task.lock_epoch,
        guide_path,
        launch_prompt,
    })
}

/// 手动释放节点独占状态，回退为 READY。
pub async fn release_dispatch(
    state: &AppState,
    project_id: &str,
    task_id: &str,
) -> AppResult<Task> {
    let now = state.now_ms();
    let task = {
        let _guard = state.write_lock.lock().await;
        let existing = task_repo::find_by_id(&state.db, project_id, task_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("任务 {task_id} 不存在")))?;

        let updated = task_repo::release_dispatch(&state.db, project_id, task_id, now)
            .await?
            .ok_or_else(|| {
                AppError::Conflict(format!(
                    "任务 {task_id} 当前状态为 {}，无法释放独占",
                    existing.status.as_str()
                ))
            })?;

        let _ = message_repo::insert_message(
            &state.db,
            project_id,
            Some(task_id),
            None,
            SenderType::System,
            "AgoraHub",
            MessageType::Directive,
            &format!("人工已释放节点 {} 的独占锁定，恢复为 READY。", updated.id),
            now,
        )
        .await?;

        updated
    };

    state.publish_event(ServerEvent::TaskUpdated {
        project_id: task.project_id.clone(),
        task_id: task.id.clone(),
        status: task.status.as_str().to_string(),
        assignee: task.assignee.clone(),
        lock_epoch: task.lock_epoch,
    });

    Ok(task)
}

/// 编辑或补充步骤提示词，递增 `instruction_version` 并通过系统消息与事件通知。
pub async fn update_task_prompt(
    state: &AppState,
    project_id: &str,
    task_id: &str,
    patch: UpdateTaskPromptInput,
) -> AppResult<Task> {
    let now = state.now_ms();
    let task = {
        let _guard = state.write_lock.lock().await;
        let existing = task_repo::find_by_id(&state.db, project_id, task_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("任务 {task_id} 不存在")))?;

        let title = patch
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.title);
        let instruction = patch
            .instruction
            .as_deref()
            .unwrap_or(&existing.instruction);
        let human_prompt = patch
            .human_prompt
            .as_deref()
            .unwrap_or(&existing.human_prompt);
        let role_hint = patch.role_hint.or(existing.role_hint.clone());
        let scope_hint = patch.scope_hint.or(existing.scope_hint.clone());

        let updated = task_repo::update_prompt(
            &state.db,
            project_id,
            task_id,
            UpdatePromptRow {
                title,
                instruction,
                human_prompt,
                role_hint: role_hint.as_deref(),
                scope_hint: scope_hint.as_deref(),
            },
            now,
        )
        .await?
        .ok_or_else(|| AppError::NotFound(format!("任务 {task_id} 不存在")))?;

        let _ = message_repo::insert_message(
            &state.db,
            project_id,
            Some(task_id),
            None,
            SenderType::System,
            "AgoraHub",
            MessageType::Directive,
            &format!(
                "步骤 {} 提示词已更新至 Prompt v{}，请重新拉取最新要求。",
                updated.id, updated.instruction_version
            ),
            now,
        )
        .await?;

        updated
    };

    state.publish_event(ServerEvent::TaskUpdated {
        project_id: task.project_id.clone(),
        task_id: task.id.clone(),
        status: task.status.as_str().to_string(),
        assignee: task.assignee.clone(),
        lock_epoch: task.lock_epoch,
    });

    Ok(task)
}

/// 校验 Agent 对指定任务节点的操作权（防止旧独占令牌脑裂覆盖，或未认领越权提交）。
pub fn verify_task_access(
    task: &Task,
    provided_dispatch_token: Option<&str>,
    agent_name: Option<&str>,
) -> AppResult<()> {
    if let Some(active_token) = task.dispatch_token.as_deref() {
        match provided_dispatch_token {
            Some(tok) if tok == active_token => return Ok(()),
            _ => {
                return Err(AppError::TokenRevoked(format!(
                    "任务 {} 的独占派发令牌已失效或已换人重派（当前 EPOCH #{}）",
                    task.id, task.lock_epoch
                )));
            }
        }
    }

    // 若任务曾被定向派发过（lock_epoch > 0）后又被释放，携带旧 dispatch_token 同样必须被拒绝
    if let Some(tok) = provided_dispatch_token
        && !tok.is_empty()
    {
        return Err(AppError::TokenRevoked(format!(
            "任务 {} 的独占状态已被释放或变更，提供的令牌无效",
            task.id
        )));
    }

    // 自由抢占模式：校验是否已被某个 Agent 认领
    match (&task.assignee, agent_name) {
        (Some(owner), Some(caller)) if owner == caller => Ok(()),
        (Some(owner), _) => Err(AppError::Conflict(format!(
            "任务 {} 当前由 {owner} 执行中，无法越权操作",
            task.id
        ))),
        (None, _) => Err(AppError::Conflict(format!(
            "任务 {} 尚未认领或派发，请先认领后再执行",
            task.id
        ))),
    }
}
