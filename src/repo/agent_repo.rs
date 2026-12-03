//! Agent 注册表与游标仓储。

use sqlx::{FromRow, SqlitePool};

use crate::domain::{AgentCursor, AgentRecord};

#[derive(FromRow)]
struct AgentRow {
    project_id: String,
    name: String,
    kind: String,
    last_seen_at: i64,
    registered_at: i64,
}

impl From<AgentRow> for AgentRecord {
    fn from(r: AgentRow) -> Self {
        Self {
            project_id: r.project_id,
            name: r.name,
            kind: r.kind,
            last_seen_at: r.last_seen_at,
            registered_at: r.registered_at,
        }
    }
}

#[derive(FromRow)]
struct CursorRow {
    project_id: String,
    agent_name: String,
    last_seen_msg_id: i64,
    last_seen_charter_ver: i64,
    updated_at: i64,
}

impl From<CursorRow> for AgentCursor {
    fn from(r: CursorRow) -> Self {
        Self {
            project_id: r.project_id,
            agent_name: r.agent_name,
            last_seen_msg_id: r.last_seen_msg_id,
            last_seen_charter_ver: r.last_seen_charter_ver,
            updated_at: r.updated_at,
        }
    }
}

/// 登记或刷新 Agent 在某项目内的最后活跃时间戳。
pub async fn touch_agent(
    pool: &SqlitePool,
    project_id: &str,
    name: &str,
    kind: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO agents (project_id, name, kind, last_seen_at, registered_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (project_id, name) DO UPDATE SET
             last_seen_at = excluded.last_seen_at",
    )
    .bind(project_id)
    .bind(name)
    .bind(kind)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// 查询项目内已登记的成员列表。
pub async fn list_agents(
    pool: &SqlitePool,
    project_id: &str,
) -> Result<Vec<AgentRecord>, sqlx::Error> {
    let rows = sqlx::query_as::<_, AgentRow>(
        "SELECT project_id, name, kind, last_seen_at, registered_at
         FROM agents
         WHERE project_id = ?
         ORDER BY last_seen_at DESC",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// 读取某 Agent 在项目内的已读游标。
pub async fn get_cursor(
    pool: &SqlitePool,
    project_id: &str,
    agent_name: &str,
) -> Result<Option<AgentCursor>, sqlx::Error> {
    let row = sqlx::query_as::<_, CursorRow>(
        "SELECT project_id, agent_name, last_seen_msg_id, last_seen_charter_ver, updated_at
         FROM agent_cursors
         WHERE project_id = ? AND agent_name = ?",
    )
    .bind(project_id)
    .bind(agent_name)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(Into::into))
}

/// 更新或初始化 Agent 已读游标。
pub async fn upsert_cursor(
    pool: &SqlitePool,
    project_id: &str,
    agent_name: &str,
    last_seen_msg_id: i64,
    last_seen_charter_ver: i64,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO agent_cursors (project_id, agent_name, last_seen_msg_id, last_seen_charter_ver, updated_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (project_id, agent_name) DO UPDATE SET
             last_seen_msg_id = MAX(agent_cursors.last_seen_msg_id, excluded.last_seen_msg_id),
             last_seen_charter_ver = MAX(agent_cursors.last_seen_charter_ver, excluded.last_seen_charter_ver),
             updated_at = excluded.updated_at",
    )
    .bind(project_id)
    .bind(agent_name)
    .bind(last_seen_msg_id)
    .bind(last_seen_charter_ver)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}
