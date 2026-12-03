//! Phase 2 正式 MCP Server 端到端集成测试：
//! 覆盖 tools/list、resources/templates/list、全局一次配置 `/mcp` 多模型闭环、
//! report_progress/submit_result、piggyback alerts（章程与步骤提示词变更提醒）、
//! 4 类标准 Resource 读取、跨项目隔离以及换人重派旧令牌防脑裂。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use agorahub::api;
use agorahub::config::Config;
use agorahub::db;
use agorahub::state::{AppState, ManualClock};
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use serde_json::{Value, json};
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

async fn setup_app() -> (Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let db_path = dir.path().join("agora.db");
    let pool = db::connect(&db_path, 4).await.expect("连接数据库");
    db::migrate::run(&pool).await.expect("迁移成功");

    let clock = Arc::new(ManualClock::new(1_000_000));
    let state = AppState::with_clock(pool, Arc::new(test_config(db_path)), clock);
    (api::router(state), dir)
}

async fn rest_json(
    app: &Router,
    method: Method,
    uri: &str,
    bearer: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {bearer}"));
    let req = match body {
        Some(v) => builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&v).unwrap()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let val = serde_json::from_slice(&bytes).unwrap();
    (status, val)
}

async fn create_project(app: &Router, name: &str, charter: &str) -> (String, String) {
    let (st, body) = rest_json(
        app,
        Method::POST,
        "/api/projects",
        ADMIN_TOKEN,
        Some(json!({ "name": name, "charter_content": charter })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    (
        body["data"]["project"]["id"].as_str().unwrap().to_string(),
        body["data"]["project"]["access_token"]
            .as_str()
            .unwrap()
            .to_string(),
    )
}

/// 发起 MCP 2026-07-28 JSON-RPC 请求。
async fn mcp_call(
    app: &Router,
    uri: &str,
    bearer: Option<&str>,
    method: &str,
    mcp_name: Option<&str>,
    mut params: Value,
) -> (StatusCode, Value) {
    if let Some(obj) = params.as_object_mut() {
        obj.insert(
            "_meta".into(),
            json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {}
            }),
        );
    }
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    });

    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("host", "localhost")
        .header("MCP-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", method);
    if let Some(name) = mcp_name {
        builder = builder.header("Mcp-Name", name);
    }
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }

    let req = builder
        .body(Body::from(serde_json::to_vec(&payload).unwrap()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&bytes);
    let val: Value =
        serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text.to_string() }));
    (status, val)
}

async fn mcp_tool(
    app: &Router,
    uri: &str,
    bearer: Option<&str>,
    tool_name: &str,
    arguments: Value,
) -> Value {
    let (st, resp) = mcp_call(
        app,
        uri,
        bearer,
        "tools/call",
        Some(tool_name),
        json!({ "name": tool_name, "arguments": arguments }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "MCP HTTP 状态非 200：{resp}");
    let text = resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("工具响应缺少 text：{resp}"));
    serde_json::from_str(text).unwrap_or_else(|_| json!({ "raw": text }))
}

#[tokio::test]
async fn mcp列出全部工具与四类标准资源模板() {
    let (app, _dir) = setup_app().await;

    let (st, tools_res) = mcp_call(&app, "/mcp", None, "tools/list", None, json!({})).await;
    assert_eq!(st, StatusCode::OK, "tools/list 失败：{tools_res}");
    let tool_names: Vec<&str> = tools_res["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();

    for expected in [
        "whoami",
        "list_available_tasks",
        "claim_task",
        "report_progress",
        "submit_result",
        "post_message",
        "poll_updates",
        "propose_subtasks",
    ] {
        assert!(
            tool_names.contains(&expected),
            "tools/list 缺少 {expected}，实际：{tool_names:?}"
        );
    }

    let (st, tpl_res) = mcp_call(
        &app,
        "/mcp",
        None,
        "resources/templates/list",
        None,
        json!({}),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "resources/templates/list 失败：{tpl_res}"
    );
    let uris: Vec<&str> = tpl_res["result"]["resourceTemplates"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["uriTemplate"].as_str())
        .collect();

    for expected in [
        "agora://project/{id}/charter",
        "agora://project/{id}/manifest",
        "agora://project/{id}/artifacts/{key}",
        "agora://project/{id}/messages",
    ] {
        assert!(
            uris.contains(&expected),
            "缺少资源模板 {expected}，实际：{uris:?}"
        );
    }
}

#[tokio::test]
async fn 全局mcp端点多模型协同闭环与alerts及跨项目隔离() {
    let (app, _dir) = setup_app().await;
    let (p1_id, p1_tok) = create_project(&app, "协同项目 A", "初始章程 v1").await;
    let (p2_id, _p2_tok) = create_project(&app, "隔离项目 B", "章程 B").await;

    // 1. 规划模型（Gemini）使用纯 `/mcp` 传入 project_token 拆解串并行任务（D1 → D2）
    let sub_res = mcp_tool(
        &app,
        "/mcp",
        None,
        "propose_subtasks",
        json!({
            "token": p1_tok,
            "agent_name": "Gemini-Architect",
            "tasks": [
                {
                    "id": "D1",
                    "title": "后端 API 开发",
                    "instruction": "实现登录接口",
                    "deps": [],
                    "role_hint": "backend",
                    "scope_hint": "src/auth/*"
                },
                {
                    "id": "D2",
                    "title": "前端联调",
                    "instruction": "对接登录接口",
                    "deps": ["D1"],
                    "role_hint": "frontend"
                }
            ]
        }),
    )
    .await;
    assert_eq!(sub_res["ok"], true, "propose_subtasks 失败：{sub_res}");

    // 2. 人工通过 REST 派发节点 D1 得到 token_1，再换人重派得到 token_2
    let (st, dp1) = rest_json(
        &app,
        Method::POST,
        &format!("/api/projects/{p1_id}/tasks/D1/dispatch"),
        ADMIN_TOKEN,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tok_1 = dp1["data"]["dispatch_token"].as_str().unwrap().to_string();

    let (st, dp2) = rest_json(
        &app,
        Method::POST,
        &format!("/api/projects/{p1_id}/tasks/D1/dispatch"),
        ADMIN_TOKEN,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tok_2 = dp2["data"]["dispatch_token"].as_str().unwrap().to_string();

    // 旧令牌 tok_1 调用 MCP report_progress 必须返回 token_revoked
    let stale_res = mcp_tool(
        &app,
        "/mcp",
        None,
        "report_progress",
        json!({
            "task_id": "D1",
            "agent_name": "Old-Agent",
            "summary": "滞后上报",
            "dispatch_token": tok_1
        }),
    )
    .await;
    assert_eq!(stale_res["ok"], false);
    assert_eq!(stale_res["error"]["code"], "token_revoked");

    // 3. 人工修改章程（v1→v2）及 D1 补充提示词（v1→v2），测试 piggyback alerts
    let (st, _) = rest_json(
        &app,
        Method::PATCH,
        &format!("/api/projects/{p1_id}/charter"),
        ADMIN_TOKEN,
        Some(json!({ "charter_content": "新章程 v2：要求全量测试" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = rest_json(
        &app,
        Method::PATCH,
        &format!("/api/projects/{p1_id}/tasks/D1"),
        ADMIN_TOKEN,
        Some(json!({ "human_prompt": "Token 请用 256 位随机串" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // MiniMax 持新令牌 tok_2 在纯 `/mcp` 端点上报过程（带着旧版本 1），alerts 必须提示双变更
    let prog_res = mcp_tool(
        &app,
        "/mcp",
        None,
        "report_progress",
        json!({
            "task_id": "D1",
            "agent_name": "MiniMax-Coder",
            "summary": "实现完成 70%",
            "progress_pct": 70,
            "dispatch_token": tok_2,
            "seen_charter_ver": 1,
            "seen_instruction_ver": 1
        }),
    )
    .await;
    assert_eq!(prog_res["ok"], true, "report_progress 失败：{prog_res}");
    assert_eq!(prog_res["alerts"]["charter_changed"], true);
    assert_eq!(prog_res["alerts"]["charter_version"], 2);
    assert_eq!(prog_res["alerts"]["task_instruction_changed"], true);
    assert_eq!(prog_res["alerts"]["task_instruction_version"], 2);

    // 4. MiniMax 通过 MCP submit_result 提交成果，自动解锁 D2
    let sub_res = mcp_tool(
        &app,
        "/mcp",
        None,
        "submit_result",
        json!({
            "task_id": "D1",
            "agent_name": "MiniMax-Coder",
            "artifact_key": "auth_api_v1",
            "content": "POST /login 200 OK",
            "dispatch_token": tok_2
        }),
    )
    .await;
    assert_eq!(sub_res["ok"], true, "submit_result 失败：{sub_res}");
    assert_eq!(sub_res["data"]["unlocked_task_ids"], json!(["D2"]));

    // 5. 验证 4 个标准 Resource 读取与跨项目隔离
    for uri in [
        format!("agora://project/{p1_id}/charter"),
        format!("agora://project/{p1_id}/manifest"),
        format!("agora://project/{p1_id}/artifacts/auth_api_v1"),
        format!("agora://project/{p1_id}/messages"),
    ] {
        let (st, res) = mcp_call(
            &app,
            "/mcp",
            Some(&p1_tok),
            "resources/read",
            Some(&uri),
            json!({ "uri": uri }),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "读取 {uri} HTTP 状态非 200：{res}");
        assert!(
            res["result"]["contents"][0]["text"].is_string(),
            "读取 {uri} 失败：{res}"
        );
    }

    // 越权读取项目 B 的 charter 必须被拒绝（返回 JSON-RPC error）
    let cross_uri = format!("agora://project/{p2_id}/charter");
    let (_, cross_res) = mcp_call(
        &app,
        "/mcp",
        Some(&p1_tok),
        "resources/read",
        Some(&cross_uri),
        json!({ "uri": cross_uri }),
    )
    .await;
    assert!(
        cross_res.get("error").is_some(),
        "跨项目读取资源必须报错：{cross_res}"
    );
}
