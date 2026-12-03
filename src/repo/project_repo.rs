//! 项目与章程仓储。

use sqlx::{FromRow, SqlitePool};

use crate::domain::{CharterRevision, Project, ProjectSummary};

#[derive(FromRow)]
struct ProjectRow {
    id: String,
    name: String,
    charter_content: String,
    charter_version: i64,
    access_token: String,
    created_at: i64,
    updated_at: i64,
}

impl From<ProjectRow> for Project {
    fn from(r: ProjectRow) -> Self {
        Self {
            id: r.id,
            name: r.name,
            charter_content: r.charter_content,
            charter_version: r.charter_version,
            access_token: r.access_token,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

#[derive(FromRow)]
struct CharterRevisionRow {
    id: i64,
    project_id: String,
    version: i64,
    content: String,
    editor_name: String,
    created_at: i64,
}

impl From<CharterRevisionRow> for CharterRevision {
    fn from(r: CharterRevisionRow) -> Self {
        Self {
            id: r.id,
            project_id: r.project_id,
            version: r.version,
            content: r.content,
            editor_name: r.editor_name,
            created_at: r.created_at,
        }
    }
}

#[derive(FromRow)]
struct ProjectSummaryRow {
    id: String,
    name: String,
    charter_version: i64,
    access_token: String,
    total_tasks: i64,
    done_tasks: i64,
    running_tasks: i64,
    pending_questions: i64,
    created_at: i64,
    updated_at: i64,
}

impl From<ProjectSummaryRow> for ProjectSummary {
    fn from(r: ProjectSummaryRow) -> Self {
        Self {
            id: r.id,
            name: r.name,
            charter_version: r.charter_version,
            access_token: r.access_token,
            total_tasks: r.total_tasks,
            done_tasks: r.done_tasks,
            running_tasks: r.running_tasks,
            pending_questions: r.pending_questions,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

/// 插入新项目并记录初始章程修订历史（同事务）。
pub async fn insert_project(
    pool: &SqlitePool,
    project: &Project,
    editor_name: &str,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;

    sqlx::query(
        "INSERT INTO projects (id, name, charter_content, charter_version, access_token, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&project.id)
    .bind(&project.name)
    .bind(&project.charter_content)
    .bind(project.charter_version)
    .bind(&project.access_token)
    .bind(project.created_at)
    .bind(project.updated_at)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO charter_revisions (project_id, version, content, editor_name, created_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&project.id)
    .bind(project.charter_version)
    .bind(&project.charter_content)
    .bind(editor_name)
    .bind(project.created_at)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// 查询全部项目摘要列表（按更新时间倒序）。
pub async fn list_project_summaries(pool: &SqlitePool) -> Result<Vec<ProjectSummary>, sqlx::Error> {
    let rows = sqlx::query_as::<_, ProjectSummaryRow>(
        "SELECT p.id, p.name, p.charter_version, p.access_token, p.created_at, p.updated_at,
                (SELECT COUNT(*) FROM tasks t WHERE t.project_id = p.id) AS total_tasks,
                (SELECT COUNT(*) FROM tasks t WHERE t.project_id = p.id AND t.status = 'DONE') AS done_tasks,
                (SELECT COUNT(*) FROM tasks t WHERE t.project_id = p.id AND t.status IN ('LOCKED','RUNNING')) AS running_tasks,
                (SELECT COUNT(*) FROM messages m WHERE m.project_id = p.id AND m.msg_type = 'QUESTION' AND m.is_resolved = 0) AS pending_questions
         FROM projects p
         ORDER BY p.updated_at DESC, p.created_at DESC",
    )
    .fetch_all(pool)
    .await?;

    Ok(rows.into_iter().map(Into::into).collect())
}

/// 按项目 ID 查询详情。
pub async fn find_by_id(pool: &SqlitePool, id: &str) -> Result<Option<Project>, sqlx::Error> {
    let row = sqlx::query_as::<_, ProjectRow>(
        "SELECT id, name, charter_content, charter_version, access_token, created_at, updated_at
         FROM projects
         WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(Into::into))
}

/// 按项目访问令牌查询项目。
pub async fn find_by_token(pool: &SqlitePool, token: &str) -> Result<Option<Project>, sqlx::Error> {
    let row = sqlx::query_as::<_, ProjectRow>(
        "SELECT id, name, charter_content, charter_version, access_token, created_at, updated_at
         FROM projects
         WHERE access_token = ?",
    )
    .bind(token)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(Into::into))
}

/// 更新项目章程并递增版本号，同时写入一条修订历史与系统通知（同事务）。
pub async fn update_charter_and_revision(
    pool: &SqlitePool,
    project_id: &str,
    new_content: &str,
    editor_name: &str,
    now: i64,
) -> Result<Option<Project>, sqlx::Error> {
    let mut tx = pool.begin().await?;

    let updated = sqlx::query(
        "UPDATE projects
         SET charter_content = ?, charter_version = charter_version + 1, updated_at = ?
         WHERE id = ?",
    )
    .bind(new_content)
    .bind(now)
    .bind(project_id)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        tx.rollback().await?;
        return Ok(None);
    }

    let row = sqlx::query_as::<_, ProjectRow>(
        "SELECT id, name, charter_content, charter_version, access_token, created_at, updated_at
         FROM projects
         WHERE id = ?",
    )
    .bind(project_id)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO charter_revisions (project_id, version, content, editor_name, created_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&row.id)
    .bind(row.charter_version)
    .bind(&row.charter_content)
    .bind(editor_name)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    let notice = format!(
        "项目章程已更新至 v{}（编辑者：{}）",
        row.charter_version, editor_name
    );
    sqlx::query(
        "INSERT INTO messages (project_id, task_id, reply_to_id, sender_type, sender_name, msg_type, content, is_resolved, created_at)
         VALUES (?, NULL, NULL, 'SYSTEM', 'AgoraHub', 'CHARTER_UPDATE', ?, 0, ?)",
    )
    .bind(project_id)
    .bind(notice)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Some(row.into()))
}

/// 查询某项目的章程修订历史（按版本倒序）。
pub async fn list_charter_revisions(
    pool: &SqlitePool,
    project_id: &str,
) -> Result<Vec<CharterRevision>, sqlx::Error> {
    let rows = sqlx::query_as::<_, CharterRevisionRow>(
        "SELECT id, project_id, version, content, editor_name, created_at
         FROM charter_revisions
         WHERE project_id = ?
         ORDER BY version DESC",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    Ok(rows.into_iter().map(Into::into).collect())
}
