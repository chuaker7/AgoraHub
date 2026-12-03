//! 项目与章程领域实体。

use serde::{Deserialize, Serialize};

/// 项目主实体。每个项目拥有完全独立的凭证、章程、DAG 任务图与会话流。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub charter_content: String,
    pub charter_version: i64,
    pub access_token: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 章程变更历史记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CharterRevision {
    pub id: i64,
    pub project_id: String,
    pub version: i64,
    pub content: String,
    pub editor_name: String,
    pub created_at: i64,
}

/// 项目大厅列表摘要（含任务状态统计与待人工回复数）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub charter_version: i64,
    pub access_token: String,
    pub total_tasks: i64,
    pub done_tasks: i64,
    pub running_tasks: i64,
    pub pending_questions: i64,
    pub created_at: i64,
    pub updated_at: i64,
}
