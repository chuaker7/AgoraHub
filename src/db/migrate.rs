//! 数据库迁移。
//!
//! 迁移文件在编译期由 [`sqlx::migrate!`] 宏嵌入二进制，运行时无需外部文件，
//! 符合"单二进制、零外部依赖"的部署目标。

use sqlx::SqlitePool;
use sqlx::migrate::MigrateError;

/// 内嵌迁移器。
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// 执行全部未应用的迁移。
pub async fn run(pool: &SqlitePool) -> Result<(), MigrateError> {
    MIGRATOR.run(pool).await
}
