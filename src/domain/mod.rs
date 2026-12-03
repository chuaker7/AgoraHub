//! 领域层：纯实体与状态机。
//!
//! 本层**零数据库与传输框架依赖**（不引用 sqlx、axum、rmcp），可独立单元测试。

pub mod agent;
pub mod artifact;
pub mod message;
pub mod project;
pub mod task;

pub use agent::{AgentCursor, AgentRecord, Alerts};
pub use artifact::Artifact;
pub use message::{Message, MessageType, SenderType};
pub use project::{CharterRevision, Project, ProjectSummary};
pub use task::{DispatchResult, NewTaskInput, Task, TaskStatus, UpdateTaskPromptInput};
