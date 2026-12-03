//! AgoraHub 服务入口。
//!
//! 启动流程：解析配置 → 初始化日志 → 连接数据库 → 执行迁移 → 组装路由 → 监听。

use std::error::Error;

use agorahub::api;
use agorahub::config::Config;
use agorahub::db;
use agorahub::state::AppState;
use tokio::net::TcpListener;
use tokio::signal;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let config = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            // 显式 coercion：否则本分支会把整个函数的错误类型窄化成 Box<ConfigError>，
            // 导致后续 `?` 无法转换 std::io::Error / sqlx::Error。
            return Err(Box::new(e) as Box<dyn Error>);
        }
    };

    init_tracing();

    // 数据库父目录不存在时自动创建
    if let Some(parent) = config.db_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let pool = db::connect(&config.db_path, 8).await?;
    db::migrate::run(&pool).await?;

    let bind = config.bind;
    let db_display = config.db_path.display().to_string();
    let admin_token = config.admin_token.clone();
    let state = AppState::new(pool, std::sync::Arc::new(config));
    let reaper_handle = agorahub::service::lease::spawn_reaper(state.clone());

    let app = api::router(state);
    let listener = TcpListener::bind(bind).await?;

    tracing::info!(
        addr = %bind,
        db = %db_display,
        version = agorahub::VERSION,
        "AgoraHub 启动"
    );
    if std::env::var("AGORAHUB_ADMIN_TOKEN").is_err()
        && !std::env::args().any(|a| a == "--admin-token")
    {
        tracing::warn!(
            admin_token = %admin_token,
            "未配置管理端令牌，已自动生成。请妥善保存，服务端不再重复打印。"
        );
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    reaper_handle.abort();
    tracing::info!("AgoraHub 已优雅退出");
    Ok(())
}

/// 初始化日志订阅器。
fn init_tracing() {
    use tracing_subscriber::EnvFilter;

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("agorahub=info,tower_http=info,warn"));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .init();
}

/// 等待 Ctrl-C / SIGTERM，触发优雅关闭。
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(e) => {
                tracing::warn!(error = %e, "无法注册 SIGTERM 处理器");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => tracing::info!("收到 Ctrl-C，开始优雅关闭"),
        _ = terminate => tracing::info!("收到 SIGTERM，开始优雅关闭"),
    }
}
