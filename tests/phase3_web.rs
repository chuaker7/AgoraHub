//! Phase 3 Web 工作台、Admin Cookie 登录与 SSE 实时事件流集成测试。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use agorahub::api;
use agorahub::config::Config;
use agorahub::db;
use agorahub::service::charter;
use agorahub::state::{AppState, ManualClock};
use axum::Router;
use axum::body::Body;
use axum::http::header::{CONTENT_TYPE, COOKIE, SET_COOKIE};
use axum::http::{Method, Request, StatusCode};
use serde_json::{Value, json};
use tokio_stream::StreamExt;
use tower::ServiceExt;

const ADMIN_TOKEN: &str = "test-admin-token";

fn test_config(db_path: PathBuf) -> Config {
    Config {
        bind: "127.0.0.1:8080".parse::<SocketAddr>().expect("合法地址"),
        db_path,
        admin_token: ADMIN_TOKEN.into(),
        lease_seconds: 600,
        allowed_hosts: vec!["localhost".into(), "127.0.0.1".into()],
    }
}

async fn setup_app() -> (Router, AppState, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let db_path = dir.path().join("agora.db");
    let pool = db::connect(&db_path, 4).await.expect("连接数据库");
    db::migrate::run(&pool).await.expect("迁移成功");

    let clock = Arc::new(ManualClock::new(1_000_000));
    let state = AppState::with_clock(pool, Arc::new(test_config(db_path)), clock);
    (api::router(state.clone()), state, dir)
}

#[tokio::test]
async fn admin_cookie登录鉴权与登出流正常() {
    let (app, _state, _dir) = setup_app().await;

    // 1. 未登录访问 /api/projects 返回 401
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/projects")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 2. 错误令牌登录返回 401
    let bad_login = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({ "token": "wrong" })).unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_login.status(), StatusCode::UNAUTHORIZED);

    // 3. 正确令牌登录拿到 HttpOnly Cookie
    let login_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({ "token": ADMIN_TOKEN })).unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::OK);
    let set_cookie = login_resp
        .headers()
        .get(SET_COOKIE)
        .expect("应下发 Set-Cookie")
        .to_str()
        .unwrap()
        .to_string();
    assert!(set_cookie.contains("HttpOnly"));
    let cookie_pair = set_cookie.split(';').next().unwrap().to_string();

    // 4. 带 Cookie 访问 /api/auth/me 与 /api/projects 均成功
    let me_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/me")
                .header(COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(me_resp.status(), StatusCode::OK);

    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/projects")
                .header(COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn 内嵌前端页面与静态资源可正常访问() {
    let (app, _state, _dir) = setup_app().await;

    for path in ["/", "/login", "/p/proj-123"] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "路径 {path} 应返回 200");
        let ct = resp.headers().get(CONTENT_TYPE).unwrap().to_str().unwrap();
        assert!(ct.contains("text/html"));
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(text.contains("AGORAHUB"));
    }

    let css = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/assets/tokens.css")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(css.status(), StatusCode::OK);
    assert!(
        css.headers()
            .get(CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("text/css")
    );

    let js = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/assets/app.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(js.status(), StatusCode::OK);
    assert!(
        js.headers()
            .get(CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("application/javascript")
    );
}

#[tokio::test]
async fn sse实时事件流按项目严格隔离推送() {
    let (app, state, _dir) = setup_app().await;
    let p1 = charter::create_project(&state, "项目 A", "A v1")
        .await
        .unwrap();
    let p2 = charter::create_project(&state, "项目 B", "B v1")
        .await
        .unwrap();

    // 订阅项目 A 的 SSE 事件流
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/p/{}/events", p1.id))
                .header(COOKIE, format!("agora_admin={ADMIN_TOKEN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut stream = resp.into_body().into_data_stream();

    // 先更新项目 B 章程（不得推入 A 的流），再更新项目 A 章程
    let _ = charter::update_charter(&state, &p2.id, "B v2", "HUMAN:admin")
        .await
        .unwrap();
    let _ = charter::update_charter(&state, &p1.id, "A v2", "HUMAN:admin")
        .await
        .unwrap();

    // 读取首条推送事件，必须直接是项目 A 的 charter_updated，不含项目 B
    let chunk = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("应在超时前收到 SSE 事件")
        .expect("流不应结束")
        .expect("读取块应成功");
    let text = String::from_utf8_lossy(&chunk);
    assert!(
        text.contains(&p1.id) && text.contains("charter_updated"),
        "应收到项目 A 事件，实际：{text}"
    );
    assert!(
        !text.contains(&p2.id),
        "项目 A 的 SSE 流绝对不能泄漏项目 B 事件：{text}"
    );

    // 验证 JSON 结构合法
    let json_line = text
        .lines()
        .find_map(|l| l.strip_prefix("data: "))
        .expect("SSE 应包含 data 行");
    let parsed: Value = serde_json::from_str(json_line).unwrap();
    assert_eq!(parsed["type"], "charter_updated");
    assert_eq!(parsed["version"], 2);
}
