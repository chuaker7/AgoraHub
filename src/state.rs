//! 全局应用状态、可注入时钟与事件广播类型。

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use sqlx::SqlitePool;
use tokio::sync::{Mutex, broadcast};

use crate::config::Config;

/// 事件广播通道容量。
///
/// 订阅者消费过慢时会丢失最旧事件；SSE 客户端重连时用 `Last-Event-ID` 补偿，
/// 因此这里宁可丢事件也不能让慢客户端阻塞服务端。
pub const EVENT_CHANNEL_CAPACITY: usize = 256;

/// 服务端时钟抽象（统一返回 Unix 毫秒），便于测试时注入可控时钟。
pub trait Clock: Send + Sync {
    /// 获取当前时间戳（Unix 毫秒）。
    fn now_ms(&self) -> i64;
}

/// 真实系统墙上时钟。
#[derive(Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }
}

/// 可手动推进的测试时钟。
#[derive(Debug)]
pub struct ManualClock {
    now: AtomicI64,
}

impl ManualClock {
    /// 以指定毫秒时间戳初始化。
    pub fn new(initial_ms: i64) -> Self {
        Self {
            now: AtomicI64::new(initial_ms),
        }
    }

    /// 直接设置当前时间戳（毫秒）。
    pub fn set(&self, ms: i64) {
        self.now.store(ms, Ordering::SeqCst);
    }

    /// 向前推进指定毫秒数。
    pub fn advance_ms(&self, delta_ms: i64) {
        self.now.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// 服务端推送给 Web 端的事件（经 SSE 通道，按 project_id 严格隔离）。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    /// 任务状态或提示词发生变化（认领、派发、重派、提交、解锁、挂起等）。
    TaskUpdated {
        project_id: String,
        task_id: String,
        status: String,
        assignee: Option<String>,
        lock_epoch: i64,
    },
    /// 新消息或过程上报。
    MessagePosted {
        project_id: String,
        message_id: i64,
        task_id: Option<String>,
        sender_type: String,
        msg_type: String,
    },
    /// 项目章程已更新，版本号自增。
    CharterUpdated { project_id: String, version: i64 },
}

impl ServerEvent {
    /// 返回事件所属项目 ID，用于按项目严格隔离 SSE 订阅流。
    pub fn project_id(&self) -> &str {
        match self {
            ServerEvent::TaskUpdated { project_id, .. }
            | ServerEvent::MessagePosted { project_id, .. }
            | ServerEvent::CharterUpdated { project_id, .. } => project_id,
        }
    }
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
    /// 服务端时钟。
    pub clock: Arc<dyn Clock>,
    /// SQLite 写路径串行锁：防止多 Agent 并发写入触发 SQLITE_BUSY。
    pub write_lock: Arc<Mutex<()>>,
}

impl AppState {
    /// 构造应用状态（使用真实系统时钟）。
    pub fn new(db: SqlitePool, config: Arc<Config>) -> Self {
        Self::with_clock(db, config, Arc::new(SystemClock))
    }

    /// 使用指定时钟构造应用状态（用于测试可预测的时间推进）。
    pub fn with_clock(db: SqlitePool, config: Arc<Config>, clock: Arc<dyn Clock>) -> Self {
        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Self {
            db,
            config,
            events,
            clock,
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    /// 便捷获取当前服务器时间（Unix 毫秒）。
    pub fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// 广播事件（无订阅者时忽略）。
    pub fn publish_event(&self, event: ServerEvent) {
        let _ = self.events.send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn 事件可广播给订阅者() {
        let (tx, mut rx) = broadcast::channel::<ServerEvent>(8);
        tx.send(ServerEvent::CharterUpdated {
            project_id: "p1".into(),
            version: 2,
        })
        .expect("发送应成功");

        let evt = rx.recv().await.expect("应能收到事件");
        match evt {
            ServerEvent::CharterUpdated {
                project_id,
                version,
            } => {
                assert_eq!(project_id, "p1");
                assert_eq!(version, 2);
            }
            other => panic!("收到意外事件：{other:?}"),
        }
    }

    #[test]
    fn 事件序列化为snake_case标签() {
        let json = serde_json::to_string(&ServerEvent::TaskUpdated {
            project_id: "p1".into(),
            task_id: "t1".into(),
            status: "RUNNING".into(),
            assignee: Some("agent-a".into()),
            lock_epoch: 1,
        })
        .expect("应能序列化");
        assert!(json.contains("\"type\":\"task_updated\""), "实际：{json}");
        assert!(json.contains("\"project_id\":\"p1\""), "实际：{json}");
        assert!(json.contains("\"task_id\":\"t1\""), "实际：{json}");
    }

    #[test]
    fn 手动时钟可精确推进() {
        let clock = ManualClock::new(1_000);
        assert_eq!(clock.now_ms(), 1_000);
        clock.advance_ms(500);
        assert_eq!(clock.now_ms(), 1_500);
        clock.set(9_000);
        assert_eq!(clock.now_ms(), 9_000);
    }
}
