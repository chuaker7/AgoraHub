//! Agent 注册表、游标与顺带通知（Piggyback Alerts）信封。

use serde::{Deserialize, Serialize};

use crate::domain::message::Message;

/// 已接入项目的 Agent / 人类成员记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRecord {
    pub project_id: String,
    pub name: String,
    pub kind: String,
    pub last_seen_at: i64,
    pub registered_at: i64,
}

/// Agent 在项目内已读到的游标。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCursor {
    pub project_id: String,
    pub agent_name: String,
    pub last_seen_msg_id: i64,
    pub last_seen_charter_ver: i64,
    pub updated_at: i64,
}

/// 每次 MCP / Agent REST 调用顺带返回的上下文变更提醒信封。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Alerts {
    pub charter_version: i64,
    pub charter_changed: bool,
    pub task_instruction_version: Option<i64>,
    pub task_instruction_changed: bool,
    pub unread_messages: Vec<Message>,
    pub pending_questions: i64,
}
