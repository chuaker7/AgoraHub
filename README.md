# AgoraHub 产品与技术架构分析文档

> **项目定位**：面向人机混合协同（Human-Agent Collaborative Workspace）的轻量级共享议事厅与任务编排中枢。取意自古希腊公共议事广场（Agora），将异构、独立运行的多个 AI Agent 抽象为同一项目下的“虚拟 Sub-Agent”，通过统一项目链接实现**章程共治、上下文共享、串并行 DAG 任务自动编排、防冲突互斥锁与人机多线程会话**。

**仓库地址**：https://github.com/ChuakerLab/AgoraHub

## 📑 文档索引

| 文档 | 内容 |
| :--- | :--- |
| **本文** | 产品与技术架构设计：核心痛点、功能机制、双模接入协议、技术栈选型、数据模型、部署与演进路线 |
| [开发方案分析](docs/DEVELOPMENT_PLAN.md) | 落地分析：设计文档与 2026-11 依赖生态的 **9 处偏差**、技术选型定案、修订后 Schema、模块划分、接口契约、里程碑与风险登记册 |

> ⚠️ **开始实现前请先读开发方案分析**。其中指出了设计文档里 3 处会导致线上 Bug 的问题（`artifacts` 版本字段矛盾、`messages.id` 无法作为轮询游标、SQLite 外键默认关闭），以及 1 处必须先解决的选型问题（MCP 2026-07-28 无状态化）。

---

## 🏗️ 仓库结构

```
AgoraHub/
├── src/                    Rust 后端（lib + bin 双 target，单二进制产物）
│   ├── main.rs             启动流程：配置 → 日志 → 连库 → 迁移 → 路由 → 监听
│   ├── config.rs           配置解析（命令行 > 环境变量 > 默认值）
│   ├── error.rs            统一错误类型与 HTTP 映射
│   ├── state.rs            全局状态与事件广播类型
│   ├── db/                 连接池（含 PRAGMA）与内嵌迁移
│   ├── api/                HTTP 路由层（Phase 0：/healthz）
│   └── mcp/                MCP 适配层（Phase 0 spike：rmcp 3.12 + axum 集成）
├── migrations/             SQLx 迁移文件（内嵌进二进制）
├── tests/                  端到端集成测试
├── frontend/               前端工作台（Phase 3）
└── docs/                   开发方案分析
```

### 本地运行

```bash
# 需要 Rust 1.94+（rust-toolchain.toml 钉 1.100.1）
cargo build --release
cargo test                                   # 单元 + 集成测试
./target/release/agorahub --db ./agora.db --allowed-host localhost
curl http://127.0.0.1:8080/healthz
```

> **MCP 端点有 Host 白名单**（rmcp 的 DNS rebinding 防护），公网部署必须用
> `--allowed-host your.domain.com` 或 `AGORAHUB_ALLOWED_HOSTS` 配置，否则 MCP 请求一律 400。

---

## 1. 核心痛点与设计哲学

### 1.1 解决什么问题？
1. **异构 Agent 信息孤岛**：Claude Code、Cursor、本地脚本 Agent、云端工作流各自为战，缺乏统一的跨进程共享状态与并发协调机制。
2. **规则漂移与指令不一致**：多个 Agent 并行工作时，容易出现编码规范不统一、输出格式冲突或偏离项目核心目标的情况。
3. **人机交互割裂**：人工无法在同一个上下文中随时审阅、插话纠偏、回答 Agent 的疑问，只能低效地在不同终端间复制粘贴。

### 1.2 核心设计哲学：议事厅 + 虚拟 Sub-Agent 模式
将外部独立的 Agent 抽象为连接到同一个“虚拟父级状态机”的**无状态执行节点（Worker）**，并与人类管理员共处同一议事空间：

1. **统一入口（Project URL）**：用户在 Web 端创建项目并制定《项目章程》，系统生成带鉴权 Token 的唯一项目链接（如 `http://host:port/p/{project_id}?token=xxx`）。
2. **章程置顶注入（Project Charter）**：所有接入的 Agent 均强制继承最新版项目章程作为最高优先级准则；人工修改章程后自动广播通知所有在线 Agent。
3. **自主拉取与原子抢占（Pull & Lease Lock）**：Agent 接入后自动读取 DAG 任务流，通过数据库级租约锁原子认领 `READY` 状态的任务，杜绝重复劳动。
4. **人机线程化会话（Threaded Messages）**：Agent 遇到歧义可发帖求助并挂起任务，人类可在 Web 端随时插话、引用回复（Reply）或 `@指定Agent` 下达定向指令。

---

## 2. 核心功能与工作流机制

### 2.1 项目章程（Project Charter）治理机制
* **全局宪法**：支持 Markdown 编写项目背景、技术栈约束、输出规范、验收标准与红线规则。
* **版本控制与变更广播**：每次人工编辑并保存章程时，`charter_version` 自动递增（`v1 -> v2`），系统通过 MCP 响应头/字段以及 SSE 推送实时提醒所有正在工作的 Agent 重新拉取最新规范。

### 2.2 串行与并行编排逻辑（DAG 引擎）
系统内部将项目拆解为**任务节点（Task Node）**与**共享成果（Artifact）**，支持混合编排：
* **并行阶段（Fan-out）**：前置依赖为空（`deps: []`）或依赖已全部完成（`DONE`）的多个任务处于 `READY` 状态。多个 Agent 可同时接入并分别认领不同任务，互不阻塞。
* **串行阶段（Sequential / Fan-in）**：任务 C 声明 `deps: [Task_A, Task_B]`。在 A 和 B 均未回写结果前，C 处于 `BLOCKED` 状态；当最后一个前置任务回写完成时，引擎自动将 C 推进为 `READY`。
* **动态拆解**：具备规划能力的“主控 Agent”或人类管理员可随时向 DAG 中动态追加新的串/并行任务节点。

### 2.3 防冲突机制（并发控制）
为防止并发竞争与 Agent 意外掉线导致的死锁，系统实现基于 SQLite 事务的**租约锁（Lease-based Optimistic Lock）**：
1. **原子抢占**：Agent 调用 `claim_task` 时，数据库执行单条原子更新：
   ```sql
   UPDATE tasks 
   SET status = 'RUNNING', assignee = ?, lease_until = ? 
   WHERE id = ? AND status = 'READY';
   ```
   若影响行数为 `0`，说明已被其他 Agent 抢占，接口返回冲突提示并自动推荐下一个 `READY` 任务。
2. **心跳续期与超时释放**：Agent 认领后获得默认租约（如 10 分钟），长任务可通过 `heartbeat` 接口续期；若 Agent 崩溃失联，租约到期后后台巡检协程自动重置任务为 `READY`。
3. **人工等待挂起（`WAITING_HUMAN`）**：当 Agent 向人工提问并挂起任务时，租约计时自动冻结，直到人类回复后再恢复执行。

### 2.4 人机双向会话与引用回复（Threaded Chat）
* **上下文绑定**：消息既可发在项目公共大厅（`task_id = NULL`），也可绑定到具体某个任务节点（`task_id = t1`），使讨论上下文高度聚焦。
* **引用回复链（Reply-to）**：支持对任意一条历史消息点击“引用回复”（记录 `reply_to_id`），形成清晰的树状/线程对话结构，避免多 Agent 并发发言时上下文混乱。
* **顺带通知（Piggyback Alerts）**：Agent 在调用任何 MCP 工具或 HTTP 接口时，响应体均会附带未读人类回复与章程变更提醒，确保零延迟感知人工干预。

---

## 3. 双模接入协议设计（MCP + REST/Markdown）

### 3.1 模式一：MCP 协议接入（Streamable HTTP / SSE）
支持接入 Claude Code、Cursor 等原生支持 MCP 的客户端。用户在项目页一键复制生成的 MCP 配置 JSON 即可挂载。

| MCP 原语类型 | 名称 / URI | 功能描述 |
| :--- | :--- | :--- |
| **Resource** | `agora://project/{id}/charter` | 读取最新版项目章程（Markdown）与当前版本号。 |
| **Resource** | `agora://project/{id}/manifest` | 返回项目全局拓扑、任务 DAG 状态列表及已生成的成果摘要。 |
| **Resource** | `agora://project/{id}/artifacts/{key}` | 读取上游 Agent 生成的具体文档、接口定义或代码片段。 |
| **Resource** | `agora://project/{id}/messages` | 读取项目大厅或指定任务下的会话流与引用回复链。 |
| **Tool** | `list_available_tasks` | 查询当前处于 `READY` 状态、可被认领的任务清单。 |
| **Tool** | `claim_task(task_id, agent_name)` | 原子锁定某个任务，返回详细指令与前置依赖的 Artifact 内容。 |
| **Tool** | `submit_result(task_id, artifact_key, content)` | 回写工作成果，标记任务为 `DONE` 并自动解锁下游任务。 |
| **Tool** | `post_message(content, task_id?, reply_to_id?, need_human?)` | 发送协作消息、引用回复某条会话，或向人类发起提问并挂起任务。 |
| **Tool** | `poll_updates(last_msg_id, charter_ver)` | 轻量级轮询人类新消息、针对本 Agent 的回复及章程版本变更。 |
| **Tool** | `propose_subtasks(tasks_json)` | 允许具备规划能力的 Agent 动态拆解并追加新的串/并行任务节点。 |

### 3.2 模式二：零配置链接接入（针对无 MCP 能力的 Agent）
当直接把项目链接丢给普通聊天式 Agent 或自定义脚本时，访问 `GET /p/{project_id}/agent-guide?token=xxx` 会直接返回一份**自描述 Markdown 行动指南**，包含最新章程、未读人类消息、可认领任务清单以及标准 `curl` 认领/回写/发消息指令模板。

---

## 4. Web 端三栏式工作台设计

前端采用轻量级原生方案（Preact / Alpine.js + Tailwind CSS），构建后通过 `rust-embed` 编译进 Rust 单二进制文件中，并通过 **SSE (`GET /p/{id}/events`)** 实现毫秒级状态同步：

1. **左侧栏：项目章程（Charter Editor）**
   * Markdown 实时编辑与预览，内置常用协作章程模板；
   * 点击**“发布并广播章程”**，版本号自增并实时通知所有在线 Agent。
2. **中间栏：任务 DAG 流水线（Task Pipeline）**
   * 展示串/并行任务拓扑、执行 Agent 标识、租约倒计时；
   * 支持人工新建任务、编辑指令、驳回重跑；遇到 `WAITING_HUMAN`（橙色高亮）任务时可一键跳转至对应对话。
3. **右侧栏：议事厅会话流（Agora Live Chat）**
   * 支持按“全部会话 / 待人工回复 / 指定任务”筛选；
   * 支持点击任意消息进行**引用回复（Reply）**，以及通过 `@Agent名称` 或 `#任务ID` 发送定向指令。

---

## 5. Rust 轻量级技术栈选型（极小体积 + 极速响应）

坚持 **Single Binary（单二进制文件）+ 内嵌存储 + 内嵌前端** 架构，零外部中间件依赖：

* **Web 框架与异步运行时**：`axum` + `tokio`（原生支持 HTTP/2 与 SSE 实时事件广播）。
* **MCP 协议实现**：官方 Rust SDK `rmcp`（启用 `transport-streamable-http-server` 特性），挂载于 `/mcp/{project_id}`。
* **数据存储**：`SQLite`（通过 `sqlx` 或 `rusqlite` 开启 `bundled` 特性静态编译，启用 **WAL 模式**）。
* **前端资源内嵌**：`rust-embed` 将 HTML/JS/CSS 打包进最终二进制。

### 编译优化配置（`Cargo.toml`）
```toml
[profile.release]
opt-level = "z"     # 极致优化产物体积
lto = true          # 开启链接时优化
codegen-units = 1   # 单编译单元提升优化率
strip = true        # 自动剥离调试符号
panic = "abort"     # 减少 panic 展开代码体积
```
* **最终产物**：单个 Linux 可执行文件，体积约 **10 MB ~ 14 MB**。
* **运行时内存**：空载常驻内存约 **8 MB ~ 18 MB**，接口响应延迟在微秒至毫秒级。

---

## 6. 核心数据模型（SQLite Schema）

```sql
-- 1. 项目与章程表
CREATE TABLE projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    charter_content TEXT NOT NULL,              -- 项目章程（全局最高准则）
    charter_version INTEGER NOT NULL DEFAULT 1, -- 章程版本号
    access_token TEXT NOT NULL,                 -- 链接鉴权 Token
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

-- 2. 任务节点表（支持串并行 DAG 与人工挂起）
CREATE TABLE tasks (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id),
    title TEXT NOT NULL,
    instruction TEXT NOT NULL,
    deps_json TEXT NOT NULL,                    -- 前置依赖 task_id 数组，如 '["t1", "t2"]'
    status TEXT NOT NULL,                       -- 'BLOCKED' | 'READY' | 'RUNNING' | 'WAITING_HUMAN' | 'DONE' | 'FAILED'
    assignee TEXT,                              -- 当前认领的 Agent 标识
    lease_until INTEGER,                        -- 租约过期时间戳
    output_artifact_key TEXT,                   -- 产出的成果标识
    updated_at INTEGER NOT NULL
);

-- 3. 共享成果库（Blackboard Artifacts）
CREATE TABLE artifacts (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id),
    task_id TEXT REFERENCES tasks(id),
    artifact_key TEXT NOT NULL,                 -- 成果唯一键，如 'api_spec_v1'
    content TEXT NOT NULL,                      -- Markdown / JSON / 代码内容
    version INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    UNIQUE(project_id, artifact_key)
);

-- 4. 人机协同会话表（支持线程化引用回复）
CREATE TABLE messages (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id),
    task_id TEXT REFERENCES tasks(id),          -- 可选：绑定到具体任务线程
    reply_to_id TEXT REFERENCES messages(id),   -- 引用回复的目标消息 ID
    sender_type TEXT NOT NULL,                  -- 'HUMAN' | 'AGENT' | 'SYSTEM'
    sender_name TEXT NOT NULL,                  -- 如 'Admin' 或 'Claude-Coder-01'
    msg_type TEXT NOT NULL,                     -- 'CHAT' | 'QUESTION' | 'DIRECTIVE' | 'CHARTER_UPDATE'
    content TEXT NOT NULL,
    is_resolved BOOLEAN NOT NULL DEFAULT 0,     -- 针对 QUESTION 类型，标记是否已解决
    created_at INTEGER NOT NULL
);
```

---

## 7. Linux 服务器部署与 MVP 演进路线

### 7.1 极简 Linux 部署（`systemd`）
仅需将编译后的单文件上传至 `/usr/local/bin/agorahub` 并配置服务即可：

```ini
[Unit]
Description=AgoraHub Human-Agent Collaborative Workspace
After=network.target

[Service]
Type=simple
WorkingDirectory=/var/lib/agorahub
ExecStart=/usr/local/bin/agorahub --bind 0.0.0.0:8080 --db /var/lib/agorahub/agora.db
Restart=always

[Install]
WantedBy=multi-user.target
```

### 7.2 分阶段实施计划
1. **Phase 1（核心引擎 + 章程与任务 DAG）**：搭建 `axum` + `SQLite` 骨架，实现项目章程管理、DAG 依赖解锁、租约锁抢占以及纯文本/Markdown 指南接口。
2. **Phase 2（原生 MCP Server 挂载）**：集成 `rmcp`，动态暴露项目级 MCP Endpoint，支持工具调用与顺带通知机制（Piggyback Alerts）。
3. **Phase 3（三栏式 Web 工作台 + SSE 实时会话）**：嵌入轻量级 Web UI，上线章程在线编辑器、DAG 状态看板以及支持引用回复的人机实时对话流。
