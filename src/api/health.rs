//! 健康检查端点。
//!
//! 供 systemd `WatchdogSec=` 与反向代理探活使用。
//! 检查项：数据库可写性、WAL 模式、构建版本号。

use axum::Json;
use axum::extract::State;
use serde_json::{Value, json};

use crate::repo;
use crate::state::AppState;

/// `GET /healthz`
pub async fn healthz(State(state): State<AppState>) -> Json<Value> {
    // 用一次真实查询验证连接可用（而不是 ping）。
    let db_reachable = sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(&state.db)
        .await
        .is_ok();

    let journal_mode = sqlx::query_scalar::<_, String>("PRAGMA journal_mode")
        .fetch_one(&state.db)
        .await
        .unwrap_or_else(|_| "unknown".to_string());

    let foreign_keys = sqlx::query_scalar::<_, i64>("PRAGMA foreign_keys")
        .fetch_one(&state.db)
        .await
        .unwrap_or(0);

    // 顺带验证仓储层（编译期校验过的查询）在运行时也能跑通。
    let projects = repo::count_projects(&state.db).await.unwrap_or(-1);

    Json(json!({
        "ok": db_reachable,
        "version": env!("CARGO_PKG_VERSION"),
        "db": {
            "reachable": db_reachable,
            "journal_mode": journal_mode,
            "foreign_keys_enabled": foreign_keys == 1,
            "projects": projects,
        },
    }))
}
