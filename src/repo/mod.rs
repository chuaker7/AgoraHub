//! 仓储层：SQL 查询与行映射。
//!
//! 本层只负责"把 SQL 跑完、把行映射成领域类型"，**不含业务判断**。
//! 诸如"影响行数 == 1 才算抢占成功"这类语义属于 service 层。
//!
//! 本模块目前只含一条用于打通 sqlx 编译期校验链路的查询；
//! Phase 1 将补齐 project / task / artifact / message / agent 五个仓储。

use sqlx::SqlitePool;

/// 统计项目数量。
///
/// 这条查询使用 `sqlx::query!` 宏——**编译期**校验列名与类型，
/// 是 `cargo sqlx prepare` 离线元数据的锚点。
/// 后续仓储的查询也应统一使用编译期校验宏。
pub async fn count_projects(pool: &SqlitePool) -> Result<i64, sqlx::Error> {
    // SQLite 下 `query!` 返回具名 Record 结构体（而非元组），
    // 字段名来自 SQL 的 AS 别名。
    let row = sqlx::query!("SELECT COUNT(*) AS count FROM projects")
        .fetch_one(pool)
        .await?;
    Ok(row.count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    #[tokio::test]
    async fn 空库的项目数为零() {
        let pool = db::connect_memory().await.expect("应能建立内存库");
        db::migrate::run(&pool).await.expect("迁移应成功");

        let n = count_projects(&pool).await.expect("查询应成功");
        assert_eq!(n, 0);
    }
}
