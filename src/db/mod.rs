//! 数据访问层：连接池与迁移。
//!
//! 本层只关心"怎么连库、怎么建表"，不含任何业务判断。
//! 仓储（SQL 查询）属于后续 Phase 1 的 `repo` 模块。

pub mod migrate;
pub mod pool;

pub use migrate::MIGRATOR;
pub use pool::{connect, connect_memory};
