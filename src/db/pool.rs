//! SQLite 连接池与连接级 PRAGMA 设置。
//!
//! **关键点**：SQLite 的 `foreign_keys` 是**每连接**设置，默认关闭。
//! 若不在每次建连时显式开启，Schema 里的 `REFERENCES` 约束形同虚设。
//! 这里统一通过 [`SqliteConnectOptions`] 下发，保证池中每条连接语义一致。

use std::path::Path;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

use crate::config::DEFAULT_BUSY_TIMEOUT_MS;

/// 建立 SQLite 连接池。
///
/// 每个新连接都会应用以下 PRAGMA：
/// - `journal_mode = WAL` —— 读写不互相阻塞（WAL 不支持网络文件系统，部署须落在本地磁盘）
/// - `foreign_keys = ON` —— **必须显式开启**，否则外键约束不生效
/// - `busy_timeout = 5000ms` —— 写竞争时等待而不是立刻 SQLITE_BUSY
/// - `synchronous = NORMAL` —— WAL 下的推荐档位
pub async fn connect(db_path: &Path, max_connections: u32) -> Result<SqlitePool, sqlx::Error> {
    let options = SqliteConnectOptions::new()
        .filename(db_path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_millis(DEFAULT_BUSY_TIMEOUT_MS))
        .synchronous(SqliteSynchronous::Normal);

    SqlitePoolOptions::new()
        .max_connections(max_connections.max(1))
        .connect_with(options)
        .await
}

/// 建立内存库连接池（测试用）。
///
/// 使用 `sqlite::memory:` 并把池限制为 1 条连接 —— SQLite 的内存库按连接隔离，
/// 多连接会导致每个连接看到各自的空库。
pub async fn connect_memory() -> Result<SqlitePool, sqlx::Error> {
    let options = SqliteConnectOptions::new()
        .in_memory(true)
        .foreign_keys(true)
        .busy_timeout(Duration::from_millis(DEFAULT_BUSY_TIMEOUT_MS));

    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::migrate;

    #[tokio::test]
    async fn 外键约束在连接上生效() {
        let pool = connect_memory().await.expect("应能建立内存库");
        migrate::run(&pool).await.expect("迁移应成功");

        // 直接插入一个引用了不存在的 project 的 task —— 外键开启时必须失败
        let res = sqlx::query(
            "INSERT INTO tasks (id, project_id, title, instruction, deps_json, status, created_at, updated_at)
             VALUES ('t1', 'ghost-project', '标题', '指令', '[]', 'READY', 0, 0)",
        )
        .execute(&pool)
        .await;

        assert!(res.is_err(), "外键开启时，引用不存在的 project 应当被拒绝");
    }

    #[tokio::test]
    async fn 状态字段的check约束生效() {
        let pool = connect_memory().await.expect("应能建立内存库");
        migrate::run(&pool).await.expect("迁移应成功");

        sqlx::query(
            "INSERT INTO projects (id, name, charter_content, charter_version, access_token, created_at, updated_at)
             VALUES ('p1', '项目', '章程', 1, 'tok', 0, 0)",
        )
        .execute(&pool)
        .await
        .expect("项目应能插入");

        let res = sqlx::query(
            "INSERT INTO tasks (id, project_id, title, instruction, deps_json, status, created_at, updated_at)
             VALUES ('t1', 'p1', '标题', '指令', '[]', 'NOT_A_STATUS', 0, 0)",
        )
        .execute(&pool)
        .await;

        assert!(res.is_err(), "非法 status 应当被 CHECK 约束拒绝");
    }

    #[tokio::test]
    async fn artifacts允许同一key的多个版本() {
        let pool = connect_memory().await.expect("应能建立内存库");
        migrate::run(&pool).await.expect("迁移应成功");

        sqlx::query(
            "INSERT INTO projects (id, name, charter_content, charter_version, access_token, created_at, updated_at)
             VALUES ('p1', '项目', '章程', 1, 'tok', 0, 0)",
        )
        .execute(&pool)
        .await
        .expect("项目应能插入");

        for version in 1..=3 {
            sqlx::query(
                "INSERT INTO artifacts (project_id, artifact_key, content, version, created_at)
                 VALUES ('p1', 'api_spec', '内容', ?, 0)",
            )
            .bind(version)
            .execute(&pool)
            .await
            .unwrap_or_else(|e| panic!("版本 {version} 应能插入：{e}"));
        }

        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM artifacts WHERE project_id='p1' AND artifact_key='api_spec'",
        )
        .fetch_one(&pool)
        .await
        .expect("应能统计");
        assert_eq!(count, 3, "同一 artifact_key 应能存 3 个版本");
    }
}
