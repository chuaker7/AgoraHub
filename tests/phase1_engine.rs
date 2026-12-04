//! Phase 1 核心引擎端到端集成测试：
//! 覆盖多项目隔离、20 并发原子抢占、节点独占派发与换人重派防脑裂、
//! 可注入时钟租约回收与 WAITING_HUMAN 挂起冻结、DAG 汇合解锁与环检测、
//! 步骤提示词热编辑 alerts 提醒以及自描述 Markdown 指南。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use agorahub::api;
use agorahub::config::Config;
use agorahub::db;
use agorahub::domain::TaskStatus;
use agorahub::service::lease;
use agorahub::state::{AppState, Clock, ManualClock};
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

async fn setup_app_with_clock(
    initial_ms: i64,
) -> (Router, AppState, Arc<ManualClock>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let db_path = dir.path().join("agora.db");
    let pool = db::connect(&db_path, 8).await.expect("连接数据库");
    db::migrate::run(&pool).await.expect("迁移成功");

    let clock = Arc::new(ManualClock::new(initial_ms));
    let state = AppState::with_clock(pool, Arc::new(test_config(db_path)), clock.clone());
    let router = api::router(state.clone());
    (router, state, clock, dir)
}

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let req = match body {
        Some(v) => builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&v).unwrap()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.expect("请求成功");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let val: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, val)
}

async fn create_project(app: &Router, name: &str, charter: &str) -> (String, String) {
    let (status, body) = send_json(
        app,
        Method::POST,
        "/api/projects",
        Some(ADMIN_TOKEN),
        Some(json!({ "name": name, "charter_content": charter })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "创建项目失败：{body}");
    let id = body["data"]["project"]["id"].as_str().unwrap().to_string();
    let token = body["data"]["project"]["access_token"]
        .as_str()
        .unwrap()
        .to_string();
    (id, token)
}

#[tokio::test]
async fn 多项目创建与严格跨项目隔离() {
    let (app, _state, _clock, _dir) = setup_app_with_clock(1_000_000).await;
    let (p1_id, p1_tok) = create_project(&app, "项目 A", "章程 A").await;
    let (p2_id, p2_tok) = create_project(&app, "项目 B", "章程 B").await;
    assert_ne!(p1_id, p2_id);
    assert_ne!(p1_tok, p2_tok);

    // 项目 A 的 token 绝不能访问项目 B 的指南或接口
    let req = Request::builder()
        .uri(format!("/p/{p2_id}/agent-guide?token={p1_tok}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let (status, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/agent/projects/{p2_id}/subtasks"),
        Some(&p1_tok),
        Some(json!({ "tasks": [{ "title": "越权任务", "instruction": "x" }] })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 列表接口可以看到两个独立项目
    let (status, list) =
        send_json(&app, Method::GET, "/api/projects", Some(ADMIN_TOKEN), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["data"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn 二十并发抢占同一ready任务恰好一个成功且locked拒绝抢占() {
    let (app, _state, _clock, _dir) = setup_app_with_clock(1_000_000).await;
    let (proj_id, proj_tok) = create_project(&app, "并发项目", "章程").await;

    let (status, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks"),
        Some(ADMIN_TOKEN),
        Some(json!({
            "tasks": [
                { "id": "t-race", "title": "竞态任务", "instruction": "只能一个成功" },
                { "id": "t-locked", "title": "定向锁定任务", "instruction": "禁止抢占" }
            ]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // 20 个并发 Agent 抢占 t-race
    let mut handles = Vec::new();
    for i in 0..20 {
        let app_c = app.clone();
        let tok_c = proj_tok.clone();
        handles.push(tokio::spawn(async move {
            send_json(
                &app_c,
                Method::POST,
                "/api/agent/tasks/t-race/claim",
                Some(&tok_c),
                Some(json!({ "agent_name": format!("worker-{i:02}") })),
            )
            .await
        }));
    }

    let mut ok_count = 0;
    let mut conflict_count = 0;
    for h in handles {
        let (st, _) = h.await.unwrap();
        match st {
            StatusCode::OK => ok_count += 1,
            StatusCode::CONFLICT => conflict_count += 1,
            other => panic!("意外状态码：{other}"),
        }
    }
    assert_eq!(ok_count, 1, "20 并发抢占必须恰好 1 个成功");
    assert_eq!(conflict_count, 19);

    // 定向派发锁定 t-locked 后，普通项目 token 抢占必须被拒绝
    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks/t-locked/dispatch"),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, err) = send_json(
        &app,
        Method::POST,
        "/api/agent/tasks/t-locked/claim",
        Some(&proj_tok),
        Some(json!({ "agent_name": "intruder" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err["error"]["code"], "token_revoked");
}

#[tokio::test]
async fn 节点独占派发与换人重派防脑裂及dag汇合解锁() {
    let (app, _state, _clock, _dir) = setup_app_with_clock(2_000_000).await;
    let (proj_id, proj_tok) = create_project(&app, "多模型协作", "章程 v1").await;

    // 1. 设计模型提交串并行步骤：A、B 并行，C 依赖 A 和 B
    let (st, created) = send_json(
        &app,
        Method::POST,
        &format!("/api/agent/projects/{proj_id}/subtasks"),
        Some(&proj_tok),
        Some(json!({
            "agent_name": "Gemini-Designer",
            "tasks": [
                { "id": "A", "title": "后端开发", "instruction": "写 API", "deps": [], "role_hint": "backend", "scope_hint": "src/api/*" },
                { "id": "B", "title": "前端页面", "instruction": "写 UI", "deps": [], "role_hint": "frontend", "scope_hint": "frontend/*" },
                { "id": "C", "title": "端到端联调", "instruction": "联调", "deps": ["A", "B"], "role_hint": "qa" }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "拆解失败：{created}");

    // 2. 派发节点 A 给模型 1，得到 token_1 (epoch 1)
    let (st, d1) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks/A/dispatch"),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let token_1 = d1["data"]["dispatch_token"].as_str().unwrap().to_string();
    assert_eq!(d1["data"]["lock_epoch"], 1);

    // 3. 人工换人重派，得到 token_2 (epoch 2)，旧 token_1 立即作废
    let (st, d2) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks/A/dispatch"),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let token_2 = d2["data"]["dispatch_token"].as_str().unwrap().to_string();
    assert_ne!(token_1, token_2);
    assert_eq!(d2["data"]["lock_epoch"], 2);

    // 旧 token_1 上报进度或提交成果均返回 409 token_revoked
    let (st, err) = send_json(
        &app,
        Method::POST,
        "/api/agent/tasks/A/progress",
        Some(&token_1),
        Some(json!({ "agent_name": "Old-Model", "summary": "滞后上报", "progress_pct": 50 })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err["error"]["code"], "token_revoked");

    let (st, err) = send_json(
        &app,
        Method::POST,
        "/api/agent/tasks/A/submit",
        Some(&token_1),
        Some(json!({ "agent_name": "Old-Model", "artifact_key": "api_code", "content": "stale" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err["error"]["code"], "token_revoked");

    // 新 token_2 正常上报进度并提交成果
    let (st, prog) = send_json(
        &app,
        Method::POST,
        "/api/agent/tasks/A/progress",
        Some(&token_2),
        Some(
            json!({ "agent_name": "MiniMax-Coder", "summary": "接口实现完成", "progress_pct": 80 }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "新令牌上报失败：{prog}");
    assert_eq!(prog["data"]["task"]["status"], "RUNNING");

    let (st, sub_a) = send_json(
        &app,
        Method::POST,
        "/api/agent/tasks/A/submit",
        Some(&token_2),
        Some(json!({ "agent_name": "MiniMax-Coder", "artifact_key": "api_spec", "content": "v1 spec" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        sub_a["data"]["unlocked_task_ids"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 仅 A 完成时，C 仍保持 BLOCKED
    let (_, list_mid) = send_json(
        &app,
        Method::GET,
        &format!("/api/projects/{proj_id}/tasks"),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    let c_mid = list_mid["data"]["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == "C")
        .unwrap();
    assert_eq!(c_mid["status"], "BLOCKED");

    // 4. 派发并完成节点 B，C 自动解锁为 READY
    let (_, db_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks/B/dispatch"),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    let tok_b = db_res["data"]["dispatch_token"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, sub_b) = send_json(
        &app,
        Method::POST,
        "/api/agent/tasks/B/submit",
        Some(&tok_b),
        Some(json!({ "agent_name": "DeepSeek-UI", "artifact_key": "ui_bundle", "content": "ok" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sub_b["data"]["unlocked_task_ids"], json!(["C"]));

    // 5. 派发 C 后读取节点指南，必须包含人工补充提示词与前置 Artifact
    let (_, _) = send_json(
        &app,
        Method::PATCH,
        &format!("/api/projects/{proj_id}/tasks/C"),
        Some(ADMIN_TOKEN),
        Some(json!({ "human_prompt": "重点检查鉴权边界" })),
    )
    .await;
    let (_, dc_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks/C/dispatch"),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    let tok_c = dc_res["data"]["dispatch_token"].as_str().unwrap();

    let guide_req = Request::builder()
        .uri(format!("/p/{proj_id}/t/C/guide?token={tok_c}"))
        .body(Body::empty())
        .unwrap();
    let guide_resp = app.clone().oneshot(guide_req).await.unwrap();
    assert_eq!(guide_resp.status(), StatusCode::OK);
    let guide_text = String::from_utf8(
        axum::body::to_bytes(guide_resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(guide_text.contains("重点检查鉴权边界"));
    assert!(guide_text.contains("api_spec"));
    assert!(guide_text.contains("ui_bundle"));
    assert!(guide_text.contains(tok_c));
}

#[tokio::test]
async fn 自由抢占租约超时回收与定向派发免回收及挂起冻结() {
    let (app, state, clock, _dir) = setup_app_with_clock(10_000_000).await;
    let (proj_id, proj_tok) = create_project(&app, "租约项目", "章程").await;

    let (_, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks"),
        Some(ADMIN_TOKEN),
        Some(json!({
            "tasks": [
                { "id": "free-1", "title": "自由任务1", "instruction": "a" },
                { "id": "free-2", "title": "自由任务2", "instruction": "b" },
                { "id": "pinned", "title": "定向任务", "instruction": "c" }
            ]
        })),
    )
    .await;

    // free-1 自由抢占（租约 600s = 600_000ms）
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/agent/tasks/free-1/claim",
        Some(&proj_tok),
        Some(json!({ "agent_name": "bot-1" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // free-2 自由抢占后在 200s 时提问挂起（剩余租约应冻结为 400_000ms）
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/agent/tasks/free-2/claim",
        Some(&proj_tok),
        Some(json!({ "agent_name": "bot-2" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 定向派发 pinned 并进入 RUNNING
    let (_, dp) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks/pinned/dispatch"),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    let pin_tok = dp["data"]["dispatch_token"].as_str().unwrap();
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/agent/tasks/pinned/progress",
        Some(pin_tok),
        Some(json!({ "agent_name": "MiniMax", "summary": "工作中" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 推进 200s，bot-2 发起提问并挂起 free-2
    clock.advance_ms(200_000);
    let (st, q_resp) = send_json(
        &app,
        Method::POST,
        &format!("/api/agent/projects/{proj_id}/messages"),
        Some(&proj_tok),
        Some(json!({
            "agent_name": "bot-2",
            "task_id": "free-2",
            "content": "字段用枚举还是字符串？",
            "need_human": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let q_id = q_resp["data"]["id"].as_i64().unwrap();

    // 再推进 500s（总计过去 700s）：
    // - free-1 超时应被回收为 READY
    // - free-2 处于 WAITING_HUMAN 冻结中，不能被回收
    // - pinned 是定向派发，永不被自动回收
    clock.advance_ms(500_000);
    let reclaimed = lease::reclaim_expired(&state).await.unwrap();
    assert_eq!(reclaimed, 1);

    let tasks = agorahub::service::dag::list_tasks(&state, &proj_id)
        .await
        .unwrap();
    let t1 = tasks.iter().find(|t| t.id == "free-1").unwrap();
    let t2 = tasks.iter().find(|t| t.id == "free-2").unwrap();
    let t3 = tasks.iter().find(|t| t.id == "pinned").unwrap();
    assert_eq!(t1.status, TaskStatus::Ready);
    assert_eq!(t2.status, TaskStatus::WaitingHuman);
    assert_eq!(t2.lease_remaining, Some(400_000));
    assert_eq!(t3.status, TaskStatus::Running);

    // 人类回复后，free-2 恢复为 RUNNING，且租约到期时间 = 当前时间 + 冻结的 400_000ms
    let resume_at = clock.now_ms();
    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/messages"),
        Some(ADMIN_TOKEN),
        Some(json!({ "reply_to_id": q_id, "content": "用枚举" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let tasks_after = agorahub::service::dag::list_tasks(&state, &proj_id)
        .await
        .unwrap();
    let t2_after = tasks_after.iter().find(|t| t.id == "free-2").unwrap();
    assert_eq!(t2_after.status, TaskStatus::Running);
    assert_eq!(t2_after.lease_until, Some(resume_at + 400_000));
    assert_eq!(t2_after.lease_remaining, None);
}

#[tokio::test]
async fn 环检测拒收与提示词热编辑alerts提醒() {
    let (app, _state, _clock, _dir) = setup_app_with_clock(5_000_000).await;
    let (proj_id, proj_tok) = create_project(&app, "环与提示词项目", "初始章程").await;

    // 提交成环的任务批次必须被拒绝（400）
    let (st, err) = send_json(
        &app,
        Method::POST,
        &format!("/api/agent/projects/{proj_id}/subtasks"),
        Some(&proj_tok),
        Some(json!({
            "tasks": [
                { "id": "X", "title": "X", "instruction": "x", "deps": ["Y"] },
                { "id": "Y", "title": "Y", "instruction": "y", "deps": ["X"] }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "应拒绝成环任务：{err}");

    // 正常创建节点并通过派发获取令牌
    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks"),
        Some(ADMIN_TOKEN),
        Some(json!({ "id": "N1", "title": "节点1", "instruction": "初始要求" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (_, d) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks/N1/dispatch"),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    let tok = d["data"]["dispatch_token"].as_str().unwrap();

    // 人工编辑 human_prompt → instruction_version 升级为 2
    let (st, patched) = send_json(
        &app,
        Method::PATCH,
        &format!("/api/projects/{proj_id}/tasks/N1"),
        Some(ADMIN_TOKEN),
        Some(json!({ "human_prompt": "补一条新要求" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(patched["data"]["instruction_version"], 2);

    // Agent 带着 seen_instruction_ver=1 上报进度，alerts 必须明确提醒提示词已变更
    let (st, rep) = send_json(
        &app,
        Method::POST,
        "/api/agent/tasks/N1/progress",
        Some(tok),
        Some(json!({
            "agent_name": "DeepSeek",
            "summary": "进行中",
            "seen_instruction_ver": 1
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rep["alerts"]["task_instruction_changed"], true);
    assert_eq!(rep["alerts"]["task_instruction_version"], 2);
}

#[tokio::test]
async fn 步骤前后插入与删除自动桥接依赖() {
    let (app, _state, _clock, _dir) = setup_app_with_clock(6_000_000).await;
    let (proj_id, _) = create_project(&app, "步骤编排项目", "章程").await;

    // 1. 先创建初始链路：T1 -> T2
    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks"),
        Some(ADMIN_TOKEN),
        Some(json!({
            "tasks": [
                { "id": "T1", "title": "步骤1", "instruction": "1", "deps": [] },
                { "id": "T2", "title": "步骤2", "instruction": "2", "deps": ["T1"] }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // 2. 在 T1 之前插入 T0：T0 应为 READY，T1 变为 BLOCKED 且依赖 ["T0"]
    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks"),
        Some(ADMIN_TOKEN),
        Some(json!({
            "id": "T0",
            "title": "前置步骤0",
            "instruction": "0",
            "insert_before": "T1"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // 3. 在 T1 之后串联插入 T1_5（rewire_downstream = true）：T1_5 依赖 ["T1"]，T2 改接依赖 ["T1_5"]
    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks"),
        Some(ADMIN_TOKEN),
        Some(json!({
            "id": "T1_5",
            "title": "串联插入步骤",
            "instruction": "1.5",
            "insert_after": "T1",
            "rewire_downstream": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // 4. 在 T1 之后并行追加 T1_B（rewire_downstream = false）：T1_B 依赖 ["T1"]，T2 不受影响
    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/projects/{proj_id}/tasks"),
        Some(ADMIN_TOKEN),
        Some(json!({
            "id": "T1_B",
            "title": "并行分支步骤",
            "instruction": "1.b",
            "insert_after": "T1",
            "rewire_downstream": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (_, list) = send_json(
        &app,
        Method::GET,
        &format!("/api/projects/{proj_id}/tasks"),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    let tasks = list["data"]["tasks"].as_array().unwrap();
    let find = |id: &str| tasks.iter().find(|t| t["id"] == id).unwrap();
    assert_eq!(find("T0")["status"], "READY");
    assert_eq!(find("T1")["status"], "BLOCKED");
    assert_eq!(find("T1")["deps"], json!(["T0"]));
    assert_eq!(find("T1_5")["deps"], json!(["T1"]));
    assert_eq!(find("T1_B")["deps"], json!(["T1"]));
    assert_eq!(find("T2")["deps"], json!(["T1_5"]));

    // 5. 删除 T0 后，T1 应自动桥接为 deps=[] 并解锁为 READY
    let (st, del_t0) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/projects/{proj_id}/tasks/T0"),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "删除 T0 失败：{del_t0}");

    // 6. 删除中间节点 T1_5 后，T2 应自动桥接回 deps=["T1"]
    let (st, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/projects/{proj_id}/tasks/T1_5"),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (_, list_after) = send_json(
        &app,
        Method::GET,
        &format!("/api/projects/{proj_id}/tasks"),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    let tasks_after = list_after["data"]["tasks"].as_array().unwrap();
    assert!(
        !tasks_after
            .iter()
            .any(|t| t["id"] == "T0" || t["id"] == "T1_5")
    );
    let t1_after = tasks_after.iter().find(|t| t["id"] == "T1").unwrap();
    let t2_after = tasks_after.iter().find(|t| t["id"] == "T2").unwrap();
    assert_eq!(t1_after["status"], "READY");
    assert_eq!(t1_after["deps"], json!([]));
    assert_eq!(t2_after["deps"], json!(["T1"]));
}
