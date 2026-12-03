//! 人机协同会话与过程上报日志仓储。

use sqlx::{FromRow, Sqlite, SqlitePool, Transaction};

use crate::domain::{Message, MessageType, SenderType};

#[derive(FromRow)]
struct MessageRow {
    id: i64,
    project_id: String,
    task_id: Option<String>,
    reply_to_id: Option<i64>,
    sender_type: String,
    sender_name: String,
    msg_type: String,
    content: String,
    is_resolved: bool,
    created_at: i64,
}

impl TryFrom<MessageRow> for Message {
    type Error = sqlx::Error;

    fn try_from(r: MessageRow) -> Result<Self, Self::Error> {
        let sender_type = SenderType::parse(&r.sender_type).ok_or_else(|| {
            sqlx::Error::Decode(format!("非法 sender_type：{}", r.sender_type).into())
        })?;
        let msg_type = MessageType::parse(&r.msg_type)
            .ok_or_else(|| sqlx::Error::Decode(format!("非法 msg_type：{}", r.msg_type).into()))?;
        Ok(Self {
            id: r.id,
            project_id: r.project_id,
            task_id: r.task_id,
            reply_to_id: r.reply_to_id,
            sender_type,
            sender_name: r.sender_name,
            msg_type,
            content: r.content,
            is_resolved: r.is_resolved,
            created_at: r.created_at,
        })
    }
}

/// 在事务内插入一条消息或过程日志。
#[allow(clippy::too_many_arguments)]
pub async fn insert_message_tx(
    tx: &mut Transaction<'_, Sqlite>,
    project_id: &str,
    task_id: Option<&str>,
    reply_to_id: Option<i64>,
    sender_type: SenderType,
    sender_name: &str,
    msg_type: MessageType,
    content: &str,
    now: i64,
) -> Result<Message, sqlx::Error> {
    let row = sqlx::query_as::<_, MessageRow>(
        "INSERT INTO messages (
            project_id, task_id, reply_to_id, sender_type, sender_name, msg_type, content, is_resolved, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?)
         RETURNING id, project_id, task_id, reply_to_id, sender_type, sender_name, msg_type, content, is_resolved, created_at",
    )
    .bind(project_id)
    .bind(task_id)
    .bind(reply_to_id)
    .bind(sender_type.as_str())
    .bind(sender_name)
    .bind(msg_type.as_str())
    .bind(content)
    .bind(now)
    .fetch_one(&mut **tx)
    .await?;

    row.try_into()
}

/// 插入一条消息（独立事务）。
#[allow(clippy::too_many_arguments)]
pub async fn insert_message(
    pool: &SqlitePool,
    project_id: &str,
    task_id: Option<&str>,
    reply_to_id: Option<i64>,
    sender_type: SenderType,
    sender_name: &str,
    msg_type: MessageType,
    content: &str,
    now: i64,
) -> Result<Message, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let msg = insert_message_tx(
        &mut tx,
        project_id,
        task_id,
        reply_to_id,
        sender_type,
        sender_name,
        msg_type,
        content,
        now,
    )
    .await?;
    tx.commit().await?;
    Ok(msg)
}

/// 按项目查询消息列表，支持 `task_id`、`msg_type`、`after_id` 过滤。
pub async fn list_messages(
    pool: &SqlitePool,
    project_id: &str,
    task_id: Option<&str>,
    msg_type: Option<MessageType>,
    after_id: Option<i64>,
    limit: i64,
) -> Result<Vec<Message>, sqlx::Error> {
    let after = after_id.unwrap_or(0);
    let msg_type_str = msg_type.map(|m| m.as_str());

    let rows = sqlx::query_as::<_, MessageRow>(
        "SELECT id, project_id, task_id, reply_to_id, sender_type, sender_name, msg_type, content, is_resolved, created_at
         FROM messages
         WHERE project_id = ?
           AND id > ?
           AND (? IS NULL OR task_id = ?)
           AND (? IS NULL OR msg_type = ?)
         ORDER BY id ASC
         LIMIT ?",
    )
    .bind(project_id)
    .bind(after)
    .bind(task_id)
    .bind(task_id)
    .bind(msg_type_str)
    .bind(msg_type_str)
    .bind(limit)
    .fetch_all(pool)
    .await?;

    rows.into_iter().map(TryInto::try_into).collect()
}

/// 在项目内查询指定 ID 的单条消息。
pub async fn find_by_id(
    pool: &SqlitePool,
    project_id: &str,
    msg_id: i64,
) -> Result<Option<Message>, sqlx::Error> {
    let row = sqlx::query_as::<_, MessageRow>(
        "SELECT id, project_id, task_id, reply_to_id, sender_type, sender_name, msg_type, content, is_resolved, created_at
         FROM messages
         WHERE project_id = ? AND id = ?",
    )
    .bind(project_id)
    .bind(msg_id)
    .fetch_optional(pool)
    .await?;
    row.map(TryInto::try_into).transpose()
}

/// 标记指定 QUESTION 为已解决（事务内）。
pub async fn mark_question_resolved_tx(
    tx: &mut Transaction<'_, Sqlite>,
    project_id: &str,
    msg_id: i64,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE messages
         SET is_resolved = 1
         WHERE project_id = ? AND id = ? AND msg_type = 'QUESTION'",
    )
    .bind(project_id)
    .bind(msg_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// 统计项目内尚未解决的 QUESTION 数量。
pub async fn count_pending_questions(
    pool: &SqlitePool,
    project_id: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM messages
         WHERE project_id = ? AND msg_type = 'QUESTION' AND is_resolved = 0",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
}

/// 查询某 Agent 未读的增量消息（跳过纯 PROGRESS 噪声，保留 CHAT/QUESTION/DIRECTIVE/CHARTER_UPDATE）。
pub async fn list_unread_for_agent(
    pool: &SqlitePool,
    project_id: &str,
    after_msg_id: i64,
    limit: i64,
) -> Result<Vec<Message>, sqlx::Error> {
    let rows = sqlx::query_as::<_, MessageRow>(
        "SELECT id, project_id, task_id, reply_to_id, sender_type, sender_name, msg_type, content, is_resolved, created_at
         FROM messages
         WHERE project_id = ?
           AND id > ?
           AND msg_type <> 'PROGRESS'
         ORDER BY id ASC
         LIMIT ?",
    )
    .bind(project_id)
    .bind(after_msg_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;

    rows.into_iter().map(TryInto::try_into).collect()
}
