//! 端到端集成测试：真实 HTTP 请求打穿 axum → AppState → SQLite。
//!
//! 这些测试验证的是"整条链路是否接得起来"，而非单个函数的逻辑。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use agorahub::api;
use agorahub::config::Config;
use agorahub::db;
use agorahub::state::AppState;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use sqlx::Row;
use tower::ServiceExt;

fn test_config(db_path: PathBuf) -> Config {
    Config {
        bind: "127.0.0.1:0".parse::<SocketAddr>().expect("合法地址"),
        db_path,
        admin_token: "test-admin-token".into(),
        lease_seconds: 600,
        allowed_hosts: vec!["localhost".into(), "127.0.0.1".into()],
    }
}

async fn build_app() -> (Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("应能创建临时目录");
    let db_path = dir.path().join("agora.db");

    let pool = db::connect(&db_path, 4).await.expect("应能连接数据库");
    db::migrate::run(&pool).await.expect("迁移应成功");

    let config = test_config(db_path);
    let state = AppState::new(pool, Arc::new(config));
    (api::router(state), dir)
}

#[tokio::test]
async fn 健康检查返回数据库与模式信息() {
    let (app, _dir) = build_app().await;

    let response = app
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .body(Body::empty())
                .expect("应能构造请求"),
        )
        .await
        .expect("应能发起请求");

    assert_eq!(response.status(), StatusCode::OK);

    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("应能读取响应体");
    let body = String::from_utf8(bytes.to_vec()).expect("响应应为 UTF-8");

    assert!(body.contains("\"ok\":true"), "实际：{body}");
    assert!(body.contains("\"journal_mode\":\"wal\""), "实际：{body}");
    assert!(
        body.contains("\"foreign_keys_enabled\":true"),
        "实际：{body}"
    );
}

#[tokio::test]
async fn 未知路径返回404() {
    let (app, _dir) = build_app().await;

    let response = app
        .oneshot(
            Request::builder()
                .uri("/not-exist")
                .body(Body::empty())
                .expect("应能构造请求"),
        )
        .await
        .expect("应能发起请求");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn 迁移在文件库上创建出全部六张表() {
    let dir = tempfile::tempdir().expect("应能创建临时目录");
    let db_path = dir.path().join("agora.db");

    let pool = db::connect(&db_path, 2).await.expect("应能连接数据库");
    db::migrate::run(&pool).await.expect("迁移应成功");

    let rows = sqlx::query(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .expect("应能读取表清单");

    let names: Vec<String> = rows.into_iter().map(|r| r.get::<String, _>(0)).collect();

    let expected = [
        "agent_cursors",
        "agents",
        "artifacts",
        "charter_revisions",
        "messages",
        "projects",
        "tasks",
    ];
    for table in expected {
        assert!(
            names.iter().any(|n| n == table),
            "缺少表 {table}，实际有：{names:?}"
        );
    }
}

#[tokio::test]
async fn 迁移可重复执行且幂等() {
    let dir = tempfile::tempdir().expect("应能创建临时目录");
    let db_path = dir.path().join("agora.db");

    let pool = db::connect(&db_path, 2).await.expect("应能连接数据库");
    db::migrate::run(&pool).await.expect("首次迁移应成功");
    db::migrate::run(&pool).await.expect("重复迁移应幂等成功");

    let version: i64 =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("应能读到迁移版本");
    assert_eq!(version, 1);
}

/// **Phase 0 spike 的核心验证**：一次真实的 MCP `tools/call`，
/// 证明 axum 中间件注入的 `ProjectCtx` 能穿过 rmcp 的
/// HTTP → JSON-RPC → `RequestContext` 三层封装抵达工具处理器。
///
/// 这条链路正是开发方案 §1.2 中的待验证项 V1。
#[tokio::test]
async fn mcp工具调用能拿到中间件注入的项目上下文() {
    let (app, _dir) = build_app().await;

    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "whoami",
            "arguments": { "echo": "hello-spike" },
            // SEP-2567：2026-07-28 起每个请求在 params 内自带 _meta 信封，
            // 无需 initialize 握手，但必须带协议版本与客户端能力。
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    });

    let request = Request::builder()
        .method("POST")
        .uri("/mcp?project_id=proj-abc&agent=Claude-Coder-01")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        // MCP 2026-07-28（SEP-2243 / SEP-2567）要求的标准头
        .header("MCP-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", "tools/call")
        .header("Mcp-Name", "whoami")
        // rmcp 的 DNS rebinding 防护要求 Host 头在白名单内
        .header("host", "localhost")
        .body(Body::from(
            serde_json::to_vec(&payload).expect("应能序列化载荷"),
        ))
        .expect("应能构造请求");

    let response = app.oneshot(request).await.expect("应能发起请求");

    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("应能读取响应体");
    let text = String::from_utf8_lossy(&bytes);
    assert_eq!(
        status,
        StatusCode::OK,
        "MCP 调用应返回 200，实际响应：{text}"
    );

    // 响应可能是 application/json，也可能是 text/event-stream（带 data: 前缀），
    // 两种情况下工具返回的文本都应包含注入的项目上下文。
    assert!(
        text.contains("proj-abc"),
        "工具应拿到注入的 project_id，实际响应：{text}"
    );
    assert!(
        text.contains("Claude-Coder-01"),
        "工具应拿到注入的 agent 名，实际响应：{text}"
    );
    assert!(
        text.contains("hello-spike"),
        "工具应回显参数，实际响应：{text}"
    );
}
