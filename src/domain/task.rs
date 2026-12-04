//! 任务节点领域实体与状态机。

use serde::{Deserialize, Serialize};

/// 任务节点状态枚举（与数据库 CHECK 约束一一对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaskStatus {
    /// 前置依赖尚未全部完成。
    Blocked,
    /// 可认领 / 可派发就绪。
    Ready,
    /// 已被人工定向派发锁定，等待目标 Agent 首次接入上报。
    Locked,
    /// 执行中。
    Running,
    /// Agent 向人工提问挂起等待回复。
    WaitingHuman,
    /// 已提交成果并完成。
    Done,
    /// 执行失败。
    Failed,
}

impl TaskStatus {
    /// 转换为数据库存储的大写字符串。
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskStatus::Blocked => "BLOCKED",
            TaskStatus::Ready => "READY",
            TaskStatus::Locked => "LOCKED",
            TaskStatus::Running => "RUNNING",
            TaskStatus::WaitingHuman => "WAITING_HUMAN",
            TaskStatus::Done => "DONE",
            TaskStatus::Failed => "FAILED",
        }
    }

    /// 从数据库字符串解析状态。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "BLOCKED" => Some(TaskStatus::Blocked),
            "READY" => Some(TaskStatus::Ready),
            "LOCKED" => Some(TaskStatus::Locked),
            "RUNNING" => Some(TaskStatus::Running),
            "WAITING_HUMAN" => Some(TaskStatus::WaitingHuman),
            "DONE" => Some(TaskStatus::Done),
            "FAILED" => Some(TaskStatus::Failed),
            _ => None,
        }
    }
}

/// 任务节点完整实体。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub instruction: String,
    pub human_prompt: String,
    pub instruction_version: i64,
    pub deps: Vec<String>,
    pub status: TaskStatus,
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

/// 新建或拆解子任务的输入结构。
#[derive(Debug, Clone, Deserialize)]
pub struct NewTaskInput {
    /// 可选自定义 ID（便于批次内相互引用 deps，如 `"T2"`）；为空时自动生成 uuid v7。
    pub id: Option<String>,
    pub title: String,
    pub instruction: String,
    #[serde(default)]
    pub human_prompt: String,
    #[serde(default)]
    pub deps: Vec<String>,
    pub role_hint: Option<String>,
    pub scope_hint: Option<String>,
    #[serde(default)]
    pub priority: i64,
    /// 可选：在指定步骤之前插入（新步骤继承目标步骤的 deps，目标步骤改为依赖新步骤）。
    #[serde(default)]
    pub insert_before: Option<String>,
    /// 可选：在指定步骤之后插入（新步骤依赖目标步骤）。
    #[serde(default)]
    pub insert_after: Option<String>,
    /// 与 `insert_after` 配合：`true` 时把原依赖目标步骤的下游改接到新步骤（串联插入）；`false` 时作并行分支。
    #[serde(default)]
    pub rewire_downstream: bool,
}

/// 人工编辑/补充步骤提示词的输入。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateTaskPromptInput {
    pub title: Option<String>,
    pub instruction: Option<String>,
    pub human_prompt: Option<String>,
    pub role_hint: Option<String>,
    pub scope_hint: Option<String>,
}

/// 节点级独占派发/换人重派的返回结果。
#[derive(Debug, Clone, Serialize)]
pub struct DispatchResult {
    pub project_id: String,
    pub task_id: String,
    pub dispatch_token: String,
    pub lock_epoch: i64,
    pub guide_path: String,
    pub launch_prompt: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 任务状态字符串双向映射正确() {
        let all = [
            TaskStatus::Blocked,
            TaskStatus::Ready,
            TaskStatus::Locked,
            TaskStatus::Running,
            TaskStatus::WaitingHuman,
            TaskStatus::Done,
            TaskStatus::Failed,
        ];
        for st in all {
            assert_eq!(TaskStatus::parse(st.as_str()), Some(st));
        }
        assert_eq!(TaskStatus::parse("UNKNOWN"), None);
    }
}
