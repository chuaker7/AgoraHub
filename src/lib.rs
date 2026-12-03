//! AgoraHub —— 人机混合协同（Human-Agent Collaborative Workspace）的
//! 轻量级共享议事厅与任务编排中枢。
//!
//! 本 crate 同时暴露 `lib` 与 `bin` 两个 target：
//! - `bin`（`agorahub`）是交付物，单文件可执行；
//! - `lib` 供 `tests/` 下的集成测试直接依赖，避免为测试另起进程。

pub mod api;
pub mod config;
pub mod db;
pub mod domain;
pub mod error;
pub mod mcp;
pub mod repo;
pub mod service;
pub mod state;
pub mod web;

pub use config::Config;
pub use error::{AppError, AppResult};
pub use state::{AppState, ServerEvent};

/// crate 版本号。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
