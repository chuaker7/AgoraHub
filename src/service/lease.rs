//! 双轨任务认领、MCP 过程上报（report_progress）与租约巡检服务。

use tokio::task::JoinHandle;
use tokio::time::{Duration, interval};

use crate::domain::{Artifact, Message, MessageType, SenderType, Task, TaskStatus};
use crate::error::{AppError, AppResult};
use crate::repo::{agent_repo, artifact_repo, message_repo, task_repo};
use crate::service::dispatch::verify_task_access;
use crate::state::{AppState, ServerEvent};

/// 认领返回结果：包含任务详情与前置依赖的产物列表。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ClaimOutcome {
    pub task: Task,
    pub upstream_artifacts: Vec<Artifact>,
}

/// 认领任务（双轨）：
/// - 轨道 A：携带匹配的 `dispatch_token` → 激活定向派发节点（`LOCKED → RUNNING`）
/// - 轨道 B：未携带 `dispatch_token` → 原子抢占未被定向锁定的 `READY` 节点；冲突时推荐下一个可用任务
pub async fn claim_task(
    state: &AppState,
    project_id: &str,
    task_id: &str,
    agent_name: &str,
    dispatch_token: Option<&str>,
) -> AppResult<ClaimOutcome> {
    let agent_name = agent_name.trim();
    if agent_name.is_empty() {
        return Err(AppError::BadRequest("agent_name 不能为空".into()));
    }

    let now = state.now_ms();
    let lease_ms = (state.config.lease_seconds as i64) * 1_000;
    let lease_until = now + lease_ms;

    let task = {
        let _guard = state.write_lock.lock().await;
        agent_repo::touch_agent(&state.db, project_id, agent_name, "AGENT", now).await?;

        let existing = task_repo::find_by_id(&state.db, project_id, task_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("任务 {task_id} 不存在")))?;

        if let Some(active_token) = existing.dispatch_token.as_deref() {
            match dispatch_token {
                Some(tok) if tok == active_token => {
                    if !matches!(existing.status, TaskStatus::Locked | TaskStatus::Running) {
                        return Err(AppError::Conflict(format!(
                            "任务 {task_id} 当前状态为 {}，无法激活",
                            existing.status.as_str()
                        )));
                    }
                    let ok = task_repo::activate_dispatched(
                        &state.db, project_id, task_id, tok, agent_name, now,
                    )
                    .await?;
                    if !ok {
                        return Err(AppError::Conflict(format!("任务 {task_id} 激活失败")));
                    }
                }
                _ => {
                    return Err(AppError::TokenRevoked(format!(
                        "任务 {task_id} 已被人工定向锁定（EPOCH #{}），不允许其他模型抢占或使用旧令牌接入",
                        existing.lock_epoch
                    )));
                }
            }
        } else {
            if dispatch_token.is_some_and(|t| !t.is_empty()) {
                return Err(AppError::TokenRevoked(format!(
                    "任务 {task_id} 的独占派发令牌已失效或已释放"
                )));
            }

            let claimed = task_repo::claim_ready_atomic(
                &state.db,
                project_id,
                task_id,
                agent_name,
                lease_until,
                lease_ms,
                now,
            )
            .await?;

            if !claimed {
                let next_ready = task_repo::list_ready_available(&state.db, project_id, 3).await?;
                let hint = next_ready
                    .first()
                    .map(|t| format!("；推荐认领下一个就绪任务：{}（{}）", t.id, t.title))
                    .unwrap_or_default();
                return Err(AppError::Conflict(format!(
                    "任务 {task_id} 已被抢占或当前不可认领（状态：{}）{hint}",
                    existing.status.as_str()
                )));
            }
        }

        task_repo::find_by_id(&state.db, project_id, task_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("任务 {task_id} 不存在")))?
    };

    let upstream_artifacts =
        artifact_repo::list_latest_for_tasks(&state.db, project_id, &task.deps).await?;

    state.publish_event(ServerEvent::TaskUpdated {
        project_id: task.project_id.clone(),
        task_id: task.id.clone(),
        status: task.status.as_str().to_string(),
        assignee: task.assignee.clone(),
        lock_epoch: task.lock_epoch,
    });

    Ok(ClaimOutcome {
        task,
        upstream_artifacts,
    })
}

/// 结构化过程上报（对应 MCP `report_progress` 与极简 REST `/progress`）。
///
/// 行为：
/// 1. 校验访问权限（旧 `dispatch_token` 立即返回 `409 token_revoked`）；
/// 2. 若节点仍处于 `LOCKED`，自动激活为 `RUNNING` 并登记 `assignee`；
/// 3. 若为自由抢占模式，顺带延长租约；
/// 4. 写入一条 `PROGRESS` 消息，供流程图节点时间线实时展示。
#[allow(clippy::too_many_arguments)]
pub async fn report_progress(
    state: &AppState,
    project_id: &str,
    task_id: &str,
    agent_name: &str,
    summary: &str,
    progress_pct: Option<u8>,
    detail: Option<&str>,
    dispatch_token: Option<&str>,
) -> AppResult<(Task, Message)> {
    let agent_name = agent_name.trim();
    if agent_name.is_empty() {
        return Err(AppError::BadRequest("agent_name 不能为空".into()));
    }
    let summary = summary.trim();
    if summary.is_empty() {
        return Err(AppError::BadRequest("进度摘要 summary 不能为空".into()));
    }

    let now = state.now_ms();
    let new_lease_until = now + (state.config.lease_seconds as i64) * 1_000;

    let (task, message) = {
        let _guard = state.write_lock.lock().await;
        agent_repo::touch_agent(&state.db, project_id, agent_name, "AGENT", now).await?;

        let existing = task_repo::find_by_id(&state.db, project_id, task_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("任务 {task_id} 不存在")))?;

        if existing.dispatch_token.is_some() {
            verify_task_access(&existing, dispatch_token, Some(agent_name))?;
            if !matches!(existing.status, TaskStatus::Locked | TaskStatus::Running) {
                return Err(AppError::Conflict(format!(
                    "任务 {task_id} 当前状态为 {}，无法上报进度",
                    existing.status.as_str()
                )));
            }
            if let Some(tok) = dispatch_token {
                task_repo::activate_dispatched(
                    &state.db, project_id, task_id, tok, agent_name, now,
                )
                .await?;
            }
        } else {
            verify_task_access(&existing, dispatch_token, Some(agent_name))?;
            if existing.status != TaskStatus::Running {
                return Err(AppError::Conflict(format!(
                    "任务 {task_id} 当前状态为 {}，无法上报进度",
                    existing.status.as_str()
                )));
            }
            task_repo::renew_lease(&state.db, project_id, task_id, new_lease_until, now).await?;
        }

        let formatted = match (
            progress_pct,
            detail.map(str::trim).filter(|d| !d.is_empty()),
        ) {
            (Some(pct), Some(d)) => format!("[{}%] {} — {}", pct.min(100), summary, d),
            (Some(pct), None) => format!("[{}%] {}", pct.min(100), summary),
            (None, Some(d)) => format!("{} — {}", summary, d),
            (None, None) => summary.to_string(),
        };

        let msg = message_repo::insert_message(
            &state.db,
            project_id,
            Some(task_id),
            None,
            SenderType::Agent,
            agent_name,
            MessageType::Progress,
            &formatted,
            now,
        )
        .await?;

        let updated = task_repo::find_by_id(&state.db, project_id, task_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("任务 {task_id} 不存在")))?;

        (updated, msg)
    };

    state.publish_event(ServerEvent::MessagePosted {
        project_id: task.project_id.clone(),
        message_id: message.id,
        task_id: message.task_id.clone(),
        sender_type: message.sender_type.as_str().to_string(),
        msg_type: message.msg_type.as_str().to_string(),
    });
    state.publish_event(ServerEvent::TaskUpdated {
        project_id: task.project_id.clone(),
        task_id: task.id.clone(),
        status: task.status.as_str().to_string(),
        assignee: task.assignee.clone(),
        lock_epoch: task.lock_epoch,
    });

    Ok((task, message))
}

/// 巡检并回收自由抢占模式下已过期的租约（定向派发节点永不自动回收）。
pub async fn reclaim_expired(state: &AppState) -> AppResult<usize> {
    let now = state.now_ms();
    let expired = {
        let _guard = state.write_lock.lock().await;
        task_repo::reclaim_expired_leases(&state.db, now).await?
    };

    let count = expired.len();
    for (project_id, task_id, lock_epoch) in expired {
        state.publish_event(ServerEvent::TaskUpdated {
            project_id,
            task_id,
            status: TaskStatus::Ready.as_str().to_string(),
            assignee: None,
            lock_epoch,
        });
    }

    Ok(count)
}

/// 启动后台租约巡检协程（每 30 秒执行一次）。
pub fn spawn_reaper(state: AppState) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(30));
        // 跳过立即触发的首次 tick
        ticker.tick().await;
        loop {
            ticker.tick().await;
            match reclaim_expired(&state).await {
                Ok(n) if n > 0 => tracing::info!(reclaimed = n, "后台巡检已回收过期租约任务"),
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "后台租约巡检失败"),
            }
        }
    })
}
