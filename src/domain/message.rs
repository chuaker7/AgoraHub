//! 人机协同会话与过程上报日志领域实体。

use serde::{Deserialize, Serialize};

/// 发送方类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SenderType {
    Human,
    Agent,
    System,
}

impl SenderType {
    pub fn as_str(&self) -> &'static str {
        match self {
            SenderType::Human => "HUMAN",
            SenderType::Agent => "AGENT",
            SenderType::System => "SYSTEM",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "HUMAN" => Some(SenderType::Human),
            "AGENT" => Some(SenderType::Agent),
            "SYSTEM" => Some(SenderType::System),
            _ => None,
        }
    }
}

/// 消息类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MessageType {
    Chat,
    Question,
    Directive,
    CharterUpdate,
    Progress,
}

impl MessageType {
    pub fn as_str(&self) -> &'static str {
        match self {
            MessageType::Chat => "CHAT",
            MessageType::Question => "QUESTION",
            MessageType::Directive => "DIRECTIVE",
            MessageType::CharterUpdate => "CHARTER_UPDATE",
            MessageType::Progress => "PROGRESS",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "CHAT" => Some(MessageType::Chat),
            "QUESTION" => Some(MessageType::Question),
            "DIRECTIVE" => Some(MessageType::Directive),
            "CHARTER_UPDATE" => Some(MessageType::CharterUpdate),
            "PROGRESS" => Some(MessageType::Progress),
            _ => None,
        }
    }
}

/// 会话与过程上报消息实体。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub project_id: String,
    pub task_id: Option<String>,
    pub reply_to_id: Option<i64>,
    pub sender_type: SenderType,
    pub sender_name: String,
    pub msg_type: MessageType,
    pub content: String,
    pub is_resolved: bool,
    pub created_at: i64,
}
