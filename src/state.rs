//! 全局应用状态与事件类型。

use std::sync::Arc;

use serde::Serialize;
use sqlx::SqlitePool;
use tokio::sync::broadcast;

use crate::config::Config;

/// 事件广播通道容量。
///
/// 订阅者消费过慢时会丢失最旧事件；SSE 客户端重连时用 `Last-Event-ID` 补偿，
/// 因此这里宁可丢事件也不能让慢客户端阻塞服务端。
pub const EVENT_CHANNEL_CAPACITY: usize = 256;

/// 服务端推送给 Web 端的事件（经 SSE 通道）。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    /// 任务状态发生变化（认领、提交、解锁、挂起等）。
    TaskUpdated {
        task_id: String,
        status: String,
        assignee: Option<String>,
    },
    /// 新消息（含人类回复与 Agent 提问）。
    MessagePosted {
        message_id: i64,
        task_id: Option<String>,
        sender_type: String,
    },
    /// 项目章程已更新，版本号自增。
    CharterUpdated { version: i64 },
}

/// 全局共享状态。克隆代价低（内部均为 Arc / 可克隆句柄）。
#[derive(Clone)]
pub struct AppState {
    /// 数据库连接池。
    pub db: SqlitePool,
    /// 运行期配置。
    pub config: Arc<Config>,
    /// 事件广播发送端；api 层订阅、service 层发布。
    pub events: broadcast::Sender<ServerEvent>,
}

impl AppState {
    /// 构造应用状态。
    pub fn new(db: SqlitePool, config: Arc<Config>) -> Self {
        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Self { db, config, events }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn 事件可广播给订阅者() {
        let (tx, mut rx) = broadcast::channel::<ServerEvent>(8);
        tx.send(ServerEvent::CharterUpdated { version: 2 })
            .expect("发送应成功");

        let evt = rx.recv().await.expect("应能收到事件");
        match evt {
            ServerEvent::CharterUpdated { version } => assert_eq!(version, 2),
            other => panic!("收到意外事件：{other:?}"),
        }
    }

    #[test]
    fn 事件序列化为snake_case标签() {
        let json = serde_json::to_string(&ServerEvent::TaskUpdated {
            task_id: "t1".into(),
            status: "RUNNING".into(),
            assignee: Some("agent-a".into()),
        })
        .expect("应能序列化");
        assert!(json.contains("\"type\":\"task_updated\""), "实际：{json}");
        assert!(json.contains("\"task_id\":\"t1\""), "实际：{json}");
    }
}
