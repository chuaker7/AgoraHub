//! 运行期配置：命令行参数 + 环境变量。
//!
//! 优先级：**命令行参数 > 环境变量 > 内置默认值**。
//!
//! 手写解析器而非引入 `clap`：本项目以"单二进制、体积最小"为第一原则，
//! 且参数只有 4 个，手写解析器的代码量与依赖体积都远小于 clap。

use std::net::SocketAddr;
use std::path::PathBuf;

/// 默认租约时长（秒）。对应设计文档 2.3 节"默认租约（如 10 分钟）"。
pub const DEFAULT_LEASE_SECONDS: u64 = 600;

/// SQLite 忙等待超时（毫秒）。
///
/// SQLite 在 WAL 模式下仍是**单写者**。多个 Agent 并发提交时，写请求会短暂竞争
/// 数据库锁，`busy_timeout` 让等待者阻塞而不是立刻拿到 SQLITE_BUSY。
pub const DEFAULT_BUSY_TIMEOUT_MS: u64 = 5_000;

/// 默认监听地址。
pub const DEFAULT_BIND: &str = "0.0.0.0:8080";

/// 默认数据库路径。
pub const DEFAULT_DB_PATH: &str = "/var/lib/agorahub/agora.db";

/// 默认允许的 Host 头白名单。
///
/// MCP Streamable HTTP 默认只接受回环主机头（DNS rebinding 防护）。
/// **公网部署必须显式加入自己的域名**，否则 MCP 端点一律返回 400。
pub const DEFAULT_ALLOWED_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "::1"];

/// 配置错误。
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("缺少必填配置项：{0}")]
    Missing(String),
    #[error("配置值非法：{0}")]
    Invalid(String),
    #[error("环境变量 {name} 的值非法：{value}")]
    Env { name: &'static str, value: String },
}

/// 服务配置。
#[derive(Debug, Clone)]
pub struct Config {
    /// 监听地址。
    pub bind: SocketAddr,
    /// SQLite 数据库文件路径。
    pub db_path: PathBuf,
    /// 管理端令牌（人类持有，用于 Web 端登录与管理全部项目）。
    pub admin_token: String,
    /// 任务租约默认时长（秒）。
    pub lease_seconds: u64,
    /// MCP 端点允许的 Host 头白名单。
    pub allowed_hosts: Vec<String>,
}

impl Config {
    /// 按"命令行参数 > 环境变量 > 默认值"的优先级解析配置。
    pub fn load() -> Result<Self, ConfigError> {
        let env = EnvSource::from_environ();
        Self::load_from(std::env::args().skip(1), &env)
    }

    /// 以给定参数与��境覆盖解析配置（便于测试）。
    pub fn load_from<I, S>(args: I, env: &EnvSource) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut bind_raw: Option<String> = None;
        let mut db_raw: Option<String> = None;
        let mut admin_token: Option<String> = None;
        let mut lease_raw: Option<String> = None;
        let mut allowed_hosts: Vec<String> = Vec::new();

        let mut args = args.into_iter().map(Into::into);
        while let Some(arg) = args.next() {
            let (key, inline_value) = match arg.split_once('=') {
                Some((k, v)) => (k.to_string(), Some(v.to_string())),
                None => (arg.clone(), None),
            };

            // 取值：优先 `--key=value`，否则取下一个参数
            let take_value =
                |args: &mut dyn Iterator<Item = String>| -> Result<String, ConfigError> {
                    match inline_value.clone() {
                        Some(v) => Ok(v),
                        None => args
                            .next()
                            .ok_or_else(|| ConfigError::Missing(format!("参数 {key} 缺少值"))),
                    }
                };

            match key.as_str() {
                "--bind" => bind_raw = Some(take_value(&mut args)?),
                "--db" => db_raw = Some(take_value(&mut args)?),
                "--admin-token" => admin_token = Some(take_value(&mut args)?),
                "--lease-seconds" => lease_raw = Some(take_value(&mut args)?),
                "--allowed-host" => allowed_hosts.push(take_value(&mut args)?),
                "--help" | "-h" => {
                    return Err(ConfigError::Invalid(usage()));
                }
                other => {
                    return Err(ConfigError::Invalid(format!(
                        "未知参数 {other}\n{}",
                        usage()
                    )));
                }
            }
        }

        let bind_raw = bind_raw
            .or_else(|| env.get("AGORAHUB_BIND").map(str::to_owned))
            .unwrap_or_else(|| DEFAULT_BIND.to_string());
        let bind = bind_raw
            .parse::<SocketAddr>()
            .map_err(|e| ConfigError::Invalid(format!("监听地址 {bind_raw} 无法解析：{e}")))?;

        let db_path = db_raw
            .or_else(|| env.get("AGORAHUB_DB").map(str::to_owned))
            .unwrap_or_else(|| DEFAULT_DB_PATH.to_string());

        // 管理员令牌缺失时不直接失败：生成一个随机令牌并在启动日志中打印，
        // 保证"零配置可启动"，同时不至于让 Web 端裸奔。
        let admin_token = admin_token
            .or_else(|| env.get("AGORAHUB_ADMIN_TOKEN").map(str::to_owned))
            .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());

        let lease_seconds =
            match lease_raw.or_else(|| env.get("AGORAHUB_LEASE_SECONDS").map(str::to_owned)) {
                Some(raw) => {
                    let parsed = raw.parse::<u64>().map_err(|_| ConfigError::Env {
                        name: "AGORAHUB_LEASE_SECONDS",
                        value: raw.clone(),
                    })?;
                    if parsed == 0 {
                        return Err(ConfigError::Invalid("租约时长必须大于 0 秒".into()));
                    }
                    parsed
                }
                None => DEFAULT_LEASE_SECONDS,
            };

        // 允许的 Host 白名单：命令行可重复传；环境变量用逗号分隔。
        // 两者都未提供时退回回环地址默认值。
        if allowed_hosts.is_empty()
            && let Some(raw) = env.get("AGORAHUB_ALLOWED_HOSTS")
        {
            allowed_hosts = raw
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if allowed_hosts.is_empty() {
            allowed_hosts = DEFAULT_ALLOWED_HOSTS
                .iter()
                .map(|s| (*s).to_string())
                .collect();
        }

        Ok(Self {
            bind,
            db_path: PathBuf::from(db_path),
            admin_token,
            lease_seconds,
            allowed_hosts,
        })
    }
}

/// 用法说明。
pub fn usage() -> String {
    format!(
        "AgoraHub — 人机混合协同的共享议事厅\n\n\
         用法：agorahub [选项]\n\n\
         选项：\n\
         \x20 --bind <ADDR>          监听地址，默认 {DEFAULT_BIND}\n\
         \x20 --db <PATH>            SQLite 数据库路径，默认 {DEFAULT_DB_PATH}\n\
         \x20 --admin-token <TOKEN>  管理端令牌，默认自动生成并打印\n\
         \x20 --lease-seconds <N>    任务租约时长（秒），默认 {DEFAULT_LEASE_SECONDS}\n\
         \x20 --allowed-host <H>     MCP 端点允许的 Host 头（可重复），默认 {}\n\
         \x20 -h, --help             显示本帮助\n\n\
         优先级：命令行参数 > 环境变量 > 默认值\n\
         环境变量：AGORAHUB_BIND / AGORAHUB_DB / AGORAHUB_ADMIN_TOKEN / AGORAHUB_LEASE_SECONDS / AGORAHUB_ALLOWED_HOSTS",
        DEFAULT_ALLOWED_HOSTS.join(", ")
    )
}

/// 环境变量来源，便于测试时注入。
#[derive(Debug, Default)]
pub struct EnvSource {
    vars: Vec<(&'static str, String)>,
}

impl EnvSource {
    /// 从进程真实环境变量构造。
    pub fn from_environ() -> Self {
        let names = [
            "AGORAHUB_BIND",
            "AGORAHUB_DB",
            "AGORAHUB_ADMIN_TOKEN",
            "AGORAHUB_LEASE_SECONDS",
            "AGORAHUB_ALLOWED_HOSTS",
        ];
        let vars = names
            .iter()
            .filter_map(|n| std::env::var(n).ok().map(|v| (*n, v)))
            .collect();
        Self { vars }
    }

    /// 构造一个用于测试的环境变量集合。
    pub fn from_pairs(pairs: &[(&'static str, &str)]) -> Self {
        let vars = pairs.iter().map(|(k, v)| (*k, (*v).to_string())).collect();
        Self { vars }
    }

    /// 查询某个环境变量。
    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(args: &[&str], env: &[(&'static str, &str)]) -> Config {
        Config::load_from(
            args.iter().map(|s| s.to_string()),
            &EnvSource::from_pairs(env),
        )
        .expect("配置应当解析成功")
    }

    #[test]
    fn 默认值在无任何输入时生效() {
        let c = cfg(&[], &[]);
        assert_eq!(c.bind.to_string(), DEFAULT_BIND);
        assert_eq!(c.db_path, PathBuf::from(DEFAULT_DB_PATH));
        assert_eq!(c.lease_seconds, DEFAULT_LEASE_SECONDS);
    }

    #[test]
    fn 命令行参数覆盖环境变量() {
        let c = cfg(
            &["--bind", "127.0.0.1:9000", "--lease-seconds=120"],
            &[
                ("AGORAHUB_BIND", "0.0.0.0:1"),
                ("AGORAHUB_LEASE_SECONDS", "999"),
            ],
        );
        assert_eq!(c.bind.to_string(), "127.0.0.1:9000");
        assert_eq!(c.lease_seconds, 120);
    }

    #[test]
    fn 环境变量在无命令行参数时生效() {
        let c = cfg(
            &[],
            &[
                ("AGORAHUB_DB", "/tmp/a.db"),
                ("AGORAHUB_LEASE_SECONDS", "60"),
            ],
        );
        assert_eq!(c.db_path, PathBuf::from("/tmp/a.db"));
        assert_eq!(c.lease_seconds, 60);
    }

    #[test]
    fn 未提供管理员令牌时自动生成且非空() {
        let c = cfg(&[], &[]);
        assert_eq!(c.admin_token.len(), 32);
        assert!(!c.admin_token.is_empty());
    }

    #[test]
    fn 非法监听地址被拒绝() {
        let err = Config::load_from(["--bind", "not-an-addr"], &EnvSource::default()).unwrap_err();
        assert!(matches!(err, ConfigError::Invalid(_)));
    }

    #[test]
    fn 零租约时长被拒绝() {
        let err = Config::load_from(["--lease-seconds", "0"], &EnvSource::default()).unwrap_err();
        assert!(matches!(err, ConfigError::Invalid(_)));
    }

    #[test]
    fn 缺少参数值被拒绝() {
        let err = Config::load_from(["--bind"], &EnvSource::default()).unwrap_err();
        assert!(matches!(err, ConfigError::Missing(_)));
    }

    #[test]
    fn 未知参数被拒绝() {
        let err = Config::load_from(["--nope"], &EnvSource::default()).unwrap_err();
        assert!(matches!(err, ConfigError::Invalid(_)));
    }
}
