//! 共享成果（Blackboard Artifacts）仓储。

use sqlx::{FromRow, Sqlite, SqlitePool, Transaction};

use crate::domain::Artifact;

#[derive(FromRow)]
struct ArtifactRow {
    id: i64,
    project_id: String,
    task_id: Option<String>,
    artifact_key: String,
    content: String,
    version: i64,
    created_at: i64,
}

impl From<ArtifactRow> for Artifact {
    fn from(r: ArtifactRow) -> Self {
        Self {
            id: r.id,
            project_id: r.project_id,
            task_id: r.task_id,
            artifact_key: r.artifact_key,
            content: r.content,
            version: r.version,
            created_at: r.created_at,
        }
    }
}

/// 在事务内写入指定 artifact_key 的下一个版本号（version = max + 1）。
pub async fn insert_next_version_tx(
    tx: &mut Transaction<'_, Sqlite>,
    project_id: &str,
    task_id: Option<&str>,
    artifact_key: &str,
    content: &str,
    now: i64,
) -> Result<Artifact, sqlx::Error> {
    let next_ver: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(version), 0) + 1
         FROM artifacts
         WHERE project_id = ? AND artifact_key = ?",
    )
    .bind(project_id)
    .bind(artifact_key)
    .fetch_one(&mut **tx)
    .await?;

    let row = sqlx::query_as::<_, ArtifactRow>(
        "INSERT INTO artifacts (project_id, task_id, artifact_key, content, version, created_at)
         VALUES (?, ?, ?, ?, ?, ?)
         RETURNING id, project_id, task_id, artifact_key, content, version, created_at",
    )
    .bind(project_id)
    .bind(task_id)
    .bind(artifact_key)
    .bind(content)
    .bind(next_ver)
    .bind(now)
    .fetch_one(&mut **tx)
    .await?;

    Ok(row.into())
}

/// 按 key 查询最新版本成果。
pub async fn find_latest_by_key(
    pool: &SqlitePool,
    project_id: &str,
    artifact_key: &str,
) -> Result<Option<Artifact>, sqlx::Error> {
    let row = sqlx::query_as::<_, ArtifactRow>(
        "SELECT id, project_id, task_id, artifact_key, content, version, created_at
         FROM artifacts
         WHERE project_id = ? AND artifact_key = ?
         ORDER BY version DESC
         LIMIT 1",
    )
    .bind(project_id)
    .bind(artifact_key)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(Into::into))
}

/// 查询项目内全部最新版本的成果列表。
pub async fn list_latest_by_project(
    pool: &SqlitePool,
    project_id: &str,
) -> Result<Vec<Artifact>, sqlx::Error> {
    let rows = sqlx::query_as::<_, ArtifactRow>(
        "SELECT a.id, a.project_id, a.task_id, a.artifact_key, a.content, a.version, a.created_at
         FROM artifacts a
         INNER JOIN (
             SELECT artifact_key, MAX(version) AS max_ver
             FROM artifacts
             WHERE project_id = ?
             GROUP BY artifact_key
         ) m ON a.artifact_key = m.artifact_key AND a.version = m.max_ver
         WHERE a.project_id = ?
         ORDER BY a.created_at ASC",
    )
    .bind(project_id)
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    Ok(rows.into_iter().map(Into::into).collect())
}

/// 查询指定多个前置任务关联的最新成果（用于构建节点指南或 claim_task 返回的上游上下文）。
pub async fn list_latest_for_tasks(
    pool: &SqlitePool,
    project_id: &str,
    task_ids: &[String],
) -> Result<Vec<Artifact>, sqlx::Error> {
    if task_ids.is_empty() {
        return Ok(Vec::new());
    }
    let all = list_latest_by_project(pool, project_id).await?;
    Ok(all
        .into_iter()
        .filter(|a| {
            a.task_id
                .as_ref()
                .is_some_and(|tid| task_ids.iter().any(|x| x == tid))
        })
        .collect())
}
