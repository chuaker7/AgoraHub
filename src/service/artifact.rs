//! 成果回写（Artifact）与同事务下游 DAG 解锁服务。

use crate::domain::{Artifact, Task, TaskStatus};
use crate::error::{AppError, AppResult};
use crate::repo::{agent_repo, artifact_repo, task_repo};
use crate::service::dispatch::verify_task_access;
use crate::state::{AppState, ServerEvent};

/// 提交任务成果返回值。
#[derive(Debug, Clone, serde::Serialize)]
pub struct SubmitOutcome {
    pub task: Task,
    pub artifact: Artifact,
    pub unlocked_task_ids: Vec<String>,
}

/// 回写工作成果并标记任务为 DONE，同事务解锁所有前置已全部 DONE 的下游任务。
pub async fn submit_result(
    state: &AppState,
    project_id: &str,
    task_id: &str,
    agent_name: &str,
    artifact_key: &str,
    content: &str,
    dispatch_token: Option<&str>,
) -> AppResult<SubmitOutcome> {
    let agent_name = agent_name.trim();
    let artifact_key = artifact_key.trim();
    if agent_name.is_empty() {
        return Err(AppError::BadRequest("agent_name 不能为空".into()));
    }
    if artifact_key.is_empty() {
        return Err(AppError::BadRequest("artifact_key 不能为空".into()));
    }

    let now = state.now_ms();

    let (task, artifact, unlocked_ids) = {
        let _guard = state.write_lock.lock().await;
        agent_repo::touch_agent(&state.db, project_id, agent_name, "AGENT", now).await?;

        let existing = task_repo::find_by_id(&state.db, project_id, task_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("任务 {task_id} 不存在")))?;

        // 校验定向派发独占令牌 / 自由抢占归属权（若已换人重派直接返回 409 token_revoked）
        verify_task_access(&existing, dispatch_token, Some(agent_name))?;

        if !matches!(
            existing.status,
            TaskStatus::Locked | TaskStatus::Running | TaskStatus::WaitingHuman
        ) {
            return Err(AppError::Conflict(format!(
                "任务 {task_id} 当前状态为 {}，不能重复提交",
                existing.status.as_str()
            )));
        }

        let mut tx = state.db.begin().await?;

        // 若是定向派发且未设置 assignee，先写入本次提交的 agent_name
        sqlx::query(
            "UPDATE tasks SET assignee = COALESCE(assignee, ?) WHERE id = ? AND project_id = ?",
        )
        .bind(agent_name)
        .bind(task_id)
        .bind(project_id)
        .execute(&mut *tx)
        .await?;

        let artifact = artifact_repo::insert_next_version_tx(
            &mut tx,
            project_id,
            Some(task_id),
            artifact_key,
            content,
            now,
        )
        .await?;

        let (ok, unlocked_ids) =
            task_repo::complete_and_unlock_tx(&mut tx, project_id, task_id, artifact_key, now)
                .await?;

        if !ok {
            tx.rollback().await?;
            return Err(AppError::Conflict(format!(
                "任务 {task_id} 状态竞争失败，无法完成提交"
            )));
        }

        tx.commit().await?;

        let updated = task_repo::find_by_id(&state.db, project_id, task_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("任务 {task_id} 不存在")))?;

        (updated, artifact, unlocked_ids)
    };

    state.publish_event(ServerEvent::TaskUpdated {
        project_id: task.project_id.clone(),
        task_id: task.id.clone(),
        status: task.status.as_str().to_string(),
        assignee: task.assignee.clone(),
        lock_epoch: task.lock_epoch,
    });

    for uid in &unlocked_ids {
        state.publish_event(ServerEvent::TaskUpdated {
            project_id: project_id.to_string(),
            task_id: uid.clone(),
            status: TaskStatus::Ready.as_str().to_string(),
            assignee: None,
            lock_epoch: 0,
        });
    }

    Ok(SubmitOutcome {
        task,
        artifact,
        unlocked_task_ids: unlocked_ids,
    })
}

/// 按 key 读取项目内最新版本的 Artifact。
pub async fn get_latest_artifact(
    state: &AppState,
    project_id: &str,
    artifact_key: &str,
) -> AppResult<Artifact> {
    artifact_repo::find_latest_by_key(&state.db, project_id, artifact_key)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("产物 {artifact_key} 不存在")))
}

/// 列出项目内所有最新版本的 Artifact。
pub async fn list_latest_artifacts(state: &AppState, project_id: &str) -> AppResult<Vec<Artifact>> {
    Ok(artifact_repo::list_latest_by_project(&state.db, project_id).await?)
}
