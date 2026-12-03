//! 共享成果（Blackboard Artifact）领域实体。

use serde::{Deserialize, Serialize};

/// 成果记录。同一 `(project_id, artifact_key)` 允许保留多个递增版本。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artifact {
    pub id: i64,
    pub project_id: String,
    pub task_id: Option<String>,
    pub artifact_key: String,
    pub content: String,
    pub version: i64,
    pub created_at: i64,
}
