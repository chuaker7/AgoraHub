//! 任务节点仓储（串并行 DAG、节点级独占派发、租约锁、人工挂起冻结）。

use sqlx::{FromRow, Sqlite, SqlitePool, Transaction};

use crate::domain::{Task, TaskStatus};

#[derive(FromRow)]
pub struct TaskRow {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub instruction: String,
    pub human_prompt: String,
    pub instruction_version: i64,
    pub deps_json: String,
    pub status: String,
    pub assignee: Option<String>,
    pub dispatch_token: Option<String>,
    pub lock_epoch: i64,
    pub dispatched_at: Option<i64>,
    pub role_hint: Option<String>,
    pub scope_hint: Option<String>,
    pub priority: i64,
    pub lease_until: Option<i64>,
    pub lease_remaining: Option<i64>,
    pub lease_paused_at: Option<i64>,
    pub attempts: i64,
    pub fail_reason: Option<String>,
    pub output_artifact_key: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl TryFrom<TaskRow> for Task {
    type Error = sqlx::Error;

    fn try_from(r: TaskRow) -> Result<Self, Self::Error> {
        let deps: Vec<String> =
            serde_json::from_str(&r.deps_json).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
        let status = TaskStatus::parse(&r.status)
            .ok_or_else(|| sqlx::Error::Decode(format!("非法任务状态：{}", r.status).into()))?;
        Ok(Self {
            id: r.id,
            project_id: r.project_id,
            title: r.title,
            instruction: r.instruction,
            human_prompt: r.human_prompt,
            instruction_version: r.instruction_version,
            deps,
            status,
            assignee: r.assignee,
            dispatch_token: r.dispatch_token,
            lock_epoch: r.lock_epoch,
            dispatched_at: r.dispatched_at,
            role_hint: r.role_hint,
            scope_hint: r.scope_hint,
            priority: r.priority,
            lease_until: r.lease_until,
            lease_remaining: r.lease_remaining,
            lease_paused_at: r.lease_paused_at,
            attempts: r.attempts,
            fail_reason: r.fail_reason,
            output_artifact_key: r.output_artifact_key,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
    }
}

/// 在给定事务内插入单个任务节点。
pub async fn insert_task_tx(
    tx: &mut Transaction<'_, Sqlite>,
    task: &Task,
) -> Result<(), sqlx::Error> {
    let deps_json =
        serde_json::to_string(&task.deps).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    sqlx::query(
        "INSERT INTO tasks (
            id, project_id, title, instruction, human_prompt, instruction_version,
            deps_json, status, assignee, dispatch_token, lock_epoch, dispatched_at,
            role_hint, scope_hint, priority, lease_until, lease_remaining, lease_paused_at,
            attempts, fail_reason, output_artifact_key, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&task.id)
    .bind(&task.project_id)
    .bind(&task.title)
    .bind(&task.instruction)
    .bind(&task.human_prompt)
    .bind(task.instruction_version)
    .bind(deps_json)
    .bind(task.status.as_str())
    .bind(&task.assignee)
    .bind(&task.dispatch_token)
    .bind(task.lock_epoch)
    .bind(task.dispatched_at)
    .bind(&task.role_hint)
    .bind(&task.scope_hint)
    .bind(task.priority)
    .bind(task.lease_until)
    .bind(task.lease_remaining)
    .bind(task.lease_paused_at)
    .bind(task.attempts)
    .bind(&task.fail_reason)
    .bind(&task.output_artifact_key)
    .bind(task.created_at)
    .bind(task.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// 在单事务内批量插入任务节点。
pub async fn insert_tasks(pool: &SqlitePool, tasks: &[Task]) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    for task in tasks {
        insert_task_tx(&mut tx, task).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// 查询某项目的全部任务（按创建时间升序）。
pub async fn list_by_project(
    pool: &SqlitePool,
    project_id: &str,
) -> Result<Vec<Task>, sqlx::Error> {
    let rows = sqlx::query_as::<_, TaskRow>(
        "SELECT id, project_id, title, instruction, human_prompt, instruction_version,
                deps_json, status, assignee, dispatch_token, lock_epoch, dispatched_at,
                role_hint, scope_hint, priority, lease_until, lease_remaining, lease_paused_at,
                attempts, fail_reason, output_artifact_key, created_at, updated_at
         FROM tasks
         WHERE project_id = ?
         ORDER BY created_at ASC, id ASC",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(TryInto::try_into).collect()
}

/// 查询当前项目内可供自由抢占的 READY 任务（排除已被定向派发的节点）。
pub async fn list_ready_available(
    pool: &SqlitePool,
    project_id: &str,
    limit: i64,
) -> Result<Vec<Task>, sqlx::Error> {
    let rows = sqlx::query_as::<_, TaskRow>(
        "SELECT id, project_id, title, instruction, human_prompt, instruction_version,
                deps_json, status, assignee, dispatch_token, lock_epoch, dispatched_at,
                role_hint, scope_hint, priority, lease_until, lease_remaining, lease_paused_at,
                attempts, fail_reason, output_artifact_key, created_at, updated_at
         FROM tasks
         WHERE project_id = ? AND status = 'READY' AND dispatch_token IS NULL
         ORDER BY priority DESC, created_at ASC
         LIMIT ?",
    )
    .bind(project_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(TryInto::try_into).collect()
}

/// 在项目边界内按任务 ID 查询任务。
pub async fn find_by_id(
    pool: &SqlitePool,
    project_id: &str,
    task_id: &str,
) -> Result<Option<Task>, sqlx::Error> {
    let row = sqlx::query_as::<_, TaskRow>(
        "SELECT id, project_id, title, instruction, human_prompt, instruction_version,
                deps_json, status, assignee, dispatch_token, lock_epoch, dispatched_at,
                role_hint, scope_hint, priority, lease_until, lease_remaining, lease_paused_at,
                attempts, fail_reason, output_artifact_key, created_at, updated_at
         FROM tasks
         WHERE project_id = ? AND id = ?",
    )
    .bind(project_id)
    .bind(task_id)
    .fetch_optional(pool)
    .await?;
    row.map(TryInto::try_into).transpose()
}

/// 按节点级独占令牌反查任务（自动携带所属 project_id）。
pub async fn find_by_dispatch_token(
    pool: &SqlitePool,
    dispatch_token: &str,
) -> Result<Option<Task>, sqlx::Error> {
    let row = sqlx::query_as::<_, TaskRow>(
        "SELECT id, project_id, title, instruction, human_prompt, instruction_version,
                deps_json, status, assignee, dispatch_token, lock_epoch, dispatched_at,
                role_hint, scope_hint, priority, lease_until, lease_remaining, lease_paused_at,
                attempts, fail_reason, output_artifact_key, created_at, updated_at
         FROM tasks
         WHERE dispatch_token = ?",
    )
    .bind(dispatch_token)
    .fetch_optional(pool)
    .await?;
    row.map(TryInto::try_into).transpose()
}

/// 更新任务提示词的参数集合。
pub struct UpdatePromptRow<'a> {
    pub title: &'a str,
    pub instruction: &'a str,
    pub human_prompt: &'a str,
    pub role_hint: Option<&'a str>,
    pub scope_hint: Option<&'a str>,
}

/// 编辑步骤提示词并递增 `instruction_version`。
pub async fn update_prompt(
    pool: &SqlitePool,
    project_id: &str,
    task_id: &str,
    fields: UpdatePromptRow<'_>,
    now: i64,
) -> Result<Option<Task>, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks
         SET title = ?, instruction = ?, human_prompt = ?, role_hint = ?, scope_hint = ?,
             instruction_version = instruction_version + 1, updated_at = ?
         WHERE project_id = ? AND id = ?",
    )
    .bind(fields.title)
    .bind(fields.instruction)
    .bind(fields.human_prompt)
    .bind(fields.role_hint)
    .bind(fields.scope_hint)
    .bind(now)
    .bind(project_id)
    .bind(task_id)
    .execute(pool)
    .await?;

    if res.rows_affected() == 0 {
        return Ok(None);
    }
    find_by_id(pool, project_id, task_id).await
}

/// 定向派发 / 换人重派：原子生成新 dispatch_token 并递增 lock_epoch（旧令牌即刻失效）。
pub async fn dispatch_rotate(
    pool: &SqlitePool,
    project_id: &str,
    task_id: &str,
    new_token: &str,
    now: i64,
) -> Result<Option<Task>, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks
         SET status = 'LOCKED',
             assignee = NULL,
             dispatch_token = ?,
             lock_epoch = lock_epoch + 1,
             dispatched_at = ?,
             lease_until = NULL,
             lease_remaining = NULL,
             lease_paused_at = NULL,
             fail_reason = NULL,
             attempts = attempts + 1,
             updated_at = ?
         WHERE id = ? AND project_id = ?
           AND status IN ('READY', 'LOCKED', 'RUNNING', 'WAITING_HUMAN', 'FAILED', 'DONE')",
    )
    .bind(new_token)
    .bind(now)
    .bind(now)
    .bind(task_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    if res.rows_affected() == 0 {
        return Ok(None);
    }
    find_by_id(pool, project_id, task_id).await
}

/// 手动释放节点独占锁定，回退为 READY。
pub async fn release_dispatch(
    pool: &SqlitePool,
    project_id: &str,
    task_id: &str,
    now: i64,
) -> Result<Option<Task>, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks
         SET status = 'READY',
             assignee = NULL,
             dispatch_token = NULL,
             dispatched_at = NULL,
             lease_until = NULL,
             lease_remaining = NULL,
             lease_paused_at = NULL,
             updated_at = ?
         WHERE id = ? AND project_id = ?
           AND status IN ('LOCKED', 'RUNNING', 'WAITING_HUMAN', 'FAILED')",
    )
    .bind(now)
    .bind(task_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    if res.rows_affected() == 0 {
        return Ok(None);
    }
    find_by_id(pool, project_id, task_id).await
}

/// 凭匹配的 dispatch_token 激活定向派发节点（LOCKED/RUNNING → RUNNING，更新 assignee）。
pub async fn activate_dispatched(
    pool: &SqlitePool,
    project_id: &str,
    task_id: &str,
    dispatch_token: &str,
    agent_name: &str,
    now: i64,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks
         SET status = 'RUNNING',
             assignee = ?,
             updated_at = ?
         WHERE id = ? AND project_id = ? AND dispatch_token = ?
           AND status IN ('LOCKED', 'RUNNING')",
    )
    .bind(agent_name)
    .bind(now)
    .bind(task_id)
    .bind(project_id)
    .bind(dispatch_token)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// 自由抢占模式：单条原子 UPDATE 认领未定向锁定的 READY 任务。
pub async fn claim_ready_atomic(
    pool: &SqlitePool,
    project_id: &str,
    task_id: &str,
    agent_name: &str,
    lease_until: i64,
    lease_duration_ms: i64,
    now: i64,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks
         SET status = 'RUNNING',
             assignee = ?,
             lease_until = ?,
             lease_remaining = ?,
             lease_paused_at = NULL,
             attempts = attempts + 1,
             updated_at = ?
         WHERE id = ? AND project_id = ? AND status = 'READY' AND dispatch_token IS NULL",
    )
    .bind(agent_name)
    .bind(lease_until)
    .bind(lease_duration_ms)
    .bind(now)
    .bind(task_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// 自由抢占模式：延长租约期限。
pub async fn renew_lease(
    pool: &SqlitePool,
    project_id: &str,
    task_id: &str,
    new_lease_until: i64,
    now: i64,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks
         SET lease_until = ?, updated_at = ?
         WHERE id = ? AND project_id = ? AND status = 'RUNNING' AND dispatch_token IS NULL",
    )
    .bind(new_lease_until)
    .bind(now)
    .bind(task_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Agent 提问挂起任务（事务内调用）：冻结自由抢占模式的剩余租约。
pub async fn freeze_for_human_tx(
    tx: &mut Transaction<'_, Sqlite>,
    project_id: &str,
    task_id: &str,
    now: i64,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks
         SET status = 'WAITING_HUMAN',
             lease_remaining = CASE
                 WHEN lease_until IS NOT NULL THEN MAX(0, lease_until - ?)
                 ELSE lease_remaining
             END,
             lease_paused_at = CASE
                 WHEN lease_until IS NOT NULL THEN ?
                 ELSE lease_paused_at
             END,
             lease_until = NULL,
             updated_at = ?
         WHERE id = ? AND project_id = ? AND status IN ('LOCKED', 'RUNNING')",
    )
    .bind(now)
    .bind(now)
    .bind(now)
    .bind(task_id)
    .bind(project_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// 人类回复问题后恢复任务为 RUNNING（事务内调用）：用冻结前的剩余租约恢复到期时间。
pub async fn resume_from_human_tx(
    tx: &mut Transaction<'_, Sqlite>,
    project_id: &str,
    task_id: &str,
    now: i64,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks
         SET status = 'RUNNING',
             lease_until = CASE
                 WHEN dispatch_token IS NULL AND lease_remaining IS NOT NULL THEN ? + lease_remaining
                 ELSE NULL
             END,
             lease_remaining = NULL,
             lease_paused_at = NULL,
             updated_at = ?
         WHERE id = ? AND project_id = ? AND status = 'WAITING_HUMAN'",
    )
    .bind(now)
    .bind(now)
    .bind(task_id)
    .bind(project_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// 同一事务内：标记当前任务 DONE、写入产物、推进前置已全部 DONE 的下游 BLOCKED 任务为 READY。
/// 返回本次新解锁的任务 ID 列表。
pub async fn complete_and_unlock_tx(
    tx: &mut Transaction<'_, Sqlite>,
    project_id: &str,
    task_id: &str,
    artifact_key: &str,
    now: i64,
) -> Result<(bool, Vec<String>), sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks
         SET status = 'DONE',
             output_artifact_key = ?,
             lease_until = NULL,
             lease_remaining = NULL,
             lease_paused_at = NULL,
             updated_at = ?
         WHERE id = ? AND project_id = ? AND status IN ('LOCKED', 'RUNNING', 'WAITING_HUMAN')",
    )
    .bind(artifact_key)
    .bind(now)
    .bind(task_id)
    .bind(project_id)
    .execute(&mut **tx)
    .await?;

    if res.rows_affected() == 0 {
        return Ok((false, Vec::new()));
    }

    // 先查出即将被解锁的下游节点 ID，以便精确广播 SSE 事件
    let ready_ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM tasks
         WHERE project_id = ?
           AND status = 'BLOCKED'
           AND NOT EXISTS (
               SELECT 1
               FROM json_each(tasks.deps_json) AS dep
               LEFT JOIN tasks AS d ON d.id = dep.value AND d.project_id = tasks.project_id
               WHERE d.id IS NULL OR d.status <> 'DONE'
           )",
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;

    if !ready_ids.is_empty() {
        sqlx::query(
            "UPDATE tasks
             SET status = 'READY', updated_at = ?
             WHERE project_id = ?
               AND status = 'BLOCKED'
               AND NOT EXISTS (
                   SELECT 1
                   FROM json_each(tasks.deps_json) AS dep
                   LEFT JOIN tasks AS d ON d.id = dep.value AND d.project_id = tasks.project_id
                   WHERE d.id IS NULL OR d.status <> 'DONE'
               )",
        )
        .bind(now)
        .bind(project_id)
        .execute(&mut **tx)
        .await?;
    }

    Ok((true, ready_ids))
}

/// 回收所有自由抢占模式下已过期的租约（严格排除定向派发节点 dispatch_token IS NOT NULL）。
pub async fn reclaim_expired_leases(
    pool: &SqlitePool,
    now: i64,
) -> Result<Vec<(String, String, i64)>, sqlx::Error> {
    let mut tx = pool.begin().await?;

    let expired: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT project_id, id, lock_epoch FROM tasks
         WHERE status = 'RUNNING'
           AND dispatch_token IS NULL
           AND lease_until IS NOT NULL
           AND lease_until <= ?",
    )
    .bind(now)
    .fetch_all(&mut *tx)
    .await?;

    if !expired.is_empty() {
        sqlx::query(
            "UPDATE tasks
             SET status = 'READY',
                 assignee = NULL,
                 lease_until = NULL,
                 lease_remaining = NULL,
                 lease_paused_at = NULL,
                 updated_at = ?
             WHERE status = 'RUNNING'
               AND dispatch_token IS NULL
               AND lease_until IS NOT NULL
               AND lease_until <= ?",
        )
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(expired)
}

/// 在事务内更新任务的依赖数组与可选状态。
pub async fn update_deps_and_status_tx(
    tx: &mut Transaction<'_, Sqlite>,
    project_id: &str,
    task_id: &str,
    deps: &[String],
    new_status: Option<TaskStatus>,
    now: i64,
) -> Result<(), sqlx::Error> {
    let deps_json = serde_json::to_string(deps).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    if let Some(status) = new_status {
        sqlx::query(
            "UPDATE tasks
             SET deps_json = ?, status = ?, updated_at = ?
             WHERE id = ? AND project_id = ?",
        )
        .bind(deps_json)
        .bind(status.as_str())
        .bind(now)
        .bind(task_id)
        .bind(project_id)
        .execute(&mut **tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE tasks
             SET deps_json = ?, updated_at = ?
             WHERE id = ? AND project_id = ?",
        )
        .bind(deps_json)
        .bind(now)
        .bind(task_id)
        .bind(project_id)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// 在事务内删除指定任务节点。
pub async fn delete_task_tx(
    tx: &mut Transaction<'_, Sqlite>,
    project_id: &str,
    task_id: &str,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query("DELETE FROM tasks WHERE id = ? AND project_id = ?")
        .bind(task_id)
        .bind(project_id)
        .execute(&mut **tx)
        .await?;
    Ok(res.rows_affected() == 1)
}
