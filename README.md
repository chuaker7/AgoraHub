# AgoraHub 产品与技术架构分析文档

> **项目定位**：面向人机混合协同（Human-Agent Collaborative Workspace）的轻量级共享议事厅与任务编排中枢。取意自古希腊公共议事广场（Agora），将异构、独立运行的多个 AI Agent 抽象为同一项目下的“虚拟 Sub-Agent”，通过统一项目链接实现**章程共治、上下文共享、串并行 DAG 任务自动编排、防冲突互斥锁与人机多线程会话**。

**仓库地址**：https://github.com/cuakerlab/AgoraHub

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

### 1.2 核心设计哲学：议事厅 + 多模型节点编排
将外部独立的异构 Agent（如 Gemini 负责架构设计、MiniMax 负责编码、DeepSeek 负责测试/审查）抽象为连接到同一个“虚拟父级状态机”的**无状态执行节点（Worker）**，并与人类管理员共处同一议事空间：

1. **双级入口（项目级规划 + 节点级派发）**：
   * **项目级入口**：用户在 Web 端创建项目并制定《项目章程》，系统生成带鉴权 Token 的唯一项目链接（`/p/{project_id}/agent-guide?token=xxx`）。先交给设计模型阅读并产出设计文档与串并行 DAG 开发步骤。
   * **节点级分享地址**：流程图中的任意 `READY` 步骤均可一键复制该节点的专属派发链接（`/p/{project_id}/t/{task_id}/guide?token={dispatch_token}`）与启动 Prompt，按模型特长定向交给指定 Agent 执行；内置该步骤上下文、前置成果、MCP 信息与极简 REST 兜底方式。
2. **章程与步骤提示词双层治理**：所有接入的 Agent 强制继承最新版《项目章程》，同时人类可在流程图任意节点随时编辑/补充步骤提示词（`human_prompt`）；章程或步骤提示词变更后通过顺带通知（Piggyback）即时提醒对应 Agent。
3. **独占锁定与人工强制换人（防重复执行 & 防脑裂）**：
   * **定向派发独占**：节点复制派发地址后即进入独占锁定（`LOCKED` → `RUNNING`），不会被其他模型重复执行，且**一直保持独占直至提交完成或人工手动重派/释放**（避免长任务被误回收）。
   * **一键换人重派**：人工点击“生成新分享地址并结束原独占”时，服务端递增 `lock_epoch` 并轮换 `dispatch_token`，旧链接立即作废；原 Agent 若滞后上报或提交，直接返回 `409 TOKEN_REVOKED`。
   * **自由抢占兜底**：未定向派发的 `READY` 任务仍支持通过项目级入口由多个通用 Agent 基于数据库租约锁原子抢占（Pull）。
4. **过程上报与人机线程化会话**：Agent 执行过程中通过 MCP（`report_progress`）持续上报进度与日志并在流程图实时呈现；遇到歧义可发帖求助并挂起任务，人类可在 Web 端随时插话、引用回复（Reply）或 `@指定Agent` 下达定向指令。

---

## 2. 核心功能与工作流机制

### 2.1 项目章程（Project Charter）治理机制
* **全局宪法**：支持 Markdown 编写项目背景、技术栈约束、输出规范、验收标准与红线规则。
* **版本控制与变更广播**：每次人工编辑并保存章程时，`charter_version` 自动递增（`v1 -> v2`），系统通过 MCP 响应头/字段以及 SSE 推送实时提醒所有正在工作的 Agent 重新拉取最新规范。

### 2.2 串行与并行编排逻辑（DAG 引擎）
系统内部将项目拆解为**任务节点（Task Node）**与**共享成果（Artifact）**，支持“先设计 → 自动规划串并行步骤 → 边看边改边派发”的混合编排：
* **规划即就绪**：设计模型调用 `propose_subtasks` 提交串并行步骤后，前置依赖为空（`deps: []`）的节点直接进入 `READY` 可派发状态，人工可直接在流程图上审阅、补充提示词并按节点派发；规划时可附带 `role_hint`（建议角色/模型特长）与 `scope_hint`（并行步骤负责的分支或目录边界，减少代码冲突）。
* **并行阶段（Fan-out）**：前置依赖已全部完成（`DONE`）的多个任务同时处于 `READY` 状态，可分别复制节点链接交给不同模型并行开发，互不阻塞。
* **串行阶段（Sequential / Fan-in）**：任务 C 声明 `deps: [Task_A, Task_B]`。在 A 和 B 均未回写结果前，C 处于 `BLOCKED` 状态；当最后一个前置任务回写完成时，引擎在同事务内自动将 C 推进为 `READY`。
* **步骤级提示词热编辑**：人工可在任意节点编辑/补充 `human_prompt`（与设计模型生成的 `instruction` 分离，互不覆盖），每次保存递增 `instruction_version` 并提醒执行中的 Agent 拉取最新要求。

### 2.3 防冲突机制（节点级独占派发 + 租约锁双轨）
针对“人工定向派发”与“通用池自由抢占”两种场景，分别提供确定性的防冲突控制：
1. **定向派发独占与令牌轮换（默认主路径）**：
   * 人工在流程图节点点击“复制分享地址”时，服务端签发唯一 `dispatch_token`、递增 `lock_epoch` 并将节点置为 `LOCKED`（Agent 首次接入/上报后转 `RUNNING`）。
   * 节点被锁定后，其他模型既无法认领也无法重复执行；**该独占一直持续到提交完成，或人工点击“生成新分享地址并结束原独占”/“释放”**，不因长任务思考耗时而被自动超时回收。
   * 人工换人重派时，新 `dispatch_token` 原子替换旧令牌且 `lock_epoch + 1`，原 Agent 持旧令牌的任何上报/提交一律拒绝（`409 TOKEN_REVOKED`），杜绝脑裂覆盖。
2. **自由抢占原子锁（通用池模式）**：
   * 未定向锁定的 `READY` 任务，仍允许接入项目级链接的 Agent 通过 `claim_task` 原子抢占：
     ```sql
     UPDATE tasks
     SET status = 'RUNNING', assignee = ?, lease_until = ?
     WHERE id = ? AND status = 'READY' AND dispatch_token IS NULL;
     ```
   * 自由抢占模式附带默认租约（如 10 分钟），可通过 `report_progress` 续期；超时失联后由后台巡检自动重置为 `READY`。
3. **人工等待挂起（`WAITING_HUMAN`）**：当 Agent 向人工提问并挂起任务时，若为自由抢占模式则自动冻结剩余租约，待人类回复后恢复执行。

### 2.4 人机双向会话与引用回复（Threaded Chat）
* **上下文绑定**：消息既可发在项目公共大厅（`task_id = NULL`），也可绑定到具体某个任务节点（`task_id = t1`），使讨论上下文高度聚焦。
* **引用回复链（Reply-to）**：支持对任意一条历史消息点击“引用回复”（记录 `reply_to_id`），形成清晰的树状/线程对话结构，避免多 Agent 并发发言时上下文混乱。
* **顺带通知（Piggyback Alerts）**：Agent 在调用任何 MCP 工具或 HTTP 接口时，响应体均会附带未读人类回复与章程变更提醒，确保零延迟感知人工干预。

---

## 3. 双模接入协议设计（MCP + REST/Markdown）

### 3.1 模式一：MCP 协议接入（Streamable HTTP，一次配置全项目复用）
支持接入 Claude Code、Cursor、Gemini CLI 等原生支持 MCP 的客户端。客户端只需**全局配置一次**统一端点 `POST /mcp`（无需每换项目或节点重启重配），通过参数或请求头传入 `project_token` / `dispatch_token` 即可跨项目、跨节点协作：

| MCP 原语类型 | 名称 / URI | 功能描述 |
| :--- | :--- | :--- |
| **Resource** | `agora://project/{id}/charter` | 读取最新版项目章程（Markdown）与当前版本号。 |
| **Resource** | `agora://project/{id}/manifest` | 返回项目全局拓扑、任务 DAG 状态列表及已生成的成果摘要。 |
| **Resource** | `agora://project/{id}/artifacts/{key}` | 读取上游 Agent 生成的具体文档、接口定义或代码片段。 |
| **Resource** | `agora://project/{id}/messages` | 读取项目大厅或指定任务下的会话流、过程日志与引用回复链。 |
| **Tool** | `list_available_tasks` | 查询当前处于 `READY` 状态、可被认领的任务清单。 |
| **Tool** | `claim_task(task_id, agent_name, dispatch_token?)` | 认领指定任务（支持凭 `dispatch_token` 激活定向派发节点或原子抢占 `READY` 节点），返回最新指令、人工补充提示词与前置 Artifact。 |
| **Tool** | `report_progress(task_id, summary, progress_pct?, detail?, dispatch_token?)` | 结构化上报执行过程与阶段日志（自动写入 `PROGRESS` 事件流，并顺带刷新活跃时间/续期租约）。 |
| **Tool** | `submit_result(task_id, artifact_key, content, dispatch_token?)` | 回写工作成果（校验 `dispatch_token` / `lock_epoch`），标记任务为 `DONE` 并自动解锁下游任务。 |
| **Tool** | `post_message(content, task_id?, reply_to_id?, need_human?)` | 发送协作消息、引用回复某条会话，或向人类发起提问并挂起任务。 |
| **Tool** | `poll_updates(last_msg_id, charter_ver, task_id?, instruction_ver?)` | 轻量级轮询人类新消息、章程版本变更及当前步骤提示词变更。 |
| **Tool** | `propose_subtasks(tasks_json)` | 允许设计/主控 Agent 动态拆解并追加新的串/并行任务节点（支持 `role_hint` 与 `scope_hint`，自动做环检测）。 |

### 3.2 模式二：零配置分享地址（项目级 + 节点级自描述指南 + 极简 REST 兜底）
当直接把分享地址丢给任意模型或未配置 MCP 的 Agent 时：
* **项目级指南**：`GET /p/{project_id}/agent-guide?token=xxx` — 返回项目章程、当前拓扑、MCP 接入配置片段以及极简 REST 调用模板，适合交给设计/规划模型。
* **节点级指南**：`GET /p/{project_id}/t/{task_id}/guide?token={dispatch_token}` — 返回该节点的完整上下文（项目章程 + 原始步骤说明 + 人工补充提示词 + `scope_hint` + 上游前置 Artifact 内容 + MCP 工具调用指令 + 极简 REST `curl` 兜底指令 `/api/agent/tasks/{id}/progress` & `/submit`），让任意模型读完链接即可直接开干并上报过程。

---

## 4. Web 端三栏式工作台设计

前端采用轻量级原生方案（Preact + TypeScript + esbuild + 构建期 Tailwind CSS），构建后通过 `rust-embed` 编译进 Rust 单二进制文件中，并通过 **SSE (`GET /p/{id}/events`)** 实现毫秒级状态同步：

1. **左侧栏：项目章程（Charter Editor）**
   * Markdown 实时编辑与预览；一键复制项目级规划链接与全局 MCP 配置；
   * 点击**“发布并广播章程”**，版本号自增并实时通知所有在线 Agent。
2. **中间栏：任务 DAG 流程图（Task Pipeline）**
   * 流程图形态展示串/并行拓扑、`role_hint` 角色标签、执行 Agent 标识、派发/活跃时长与最新过程上报摘要；
   * **任意节点交互**：① 点击展开编辑/补充步骤提示词（`human_prompt`）；② 一键复制**节点派发地址 / 启动 Prompt**（自动独占锁定）；③ 一键**“换人重派（生成新地址并结束原独占）”**或手动释放；④ 查看该节点的完整 MCP 过程上报时间线；⑤ 遇到 `WAITING_HUMAN`（橙色高亮）节点一键跳转至对应对话。
3. **右侧栏：议事厅会话流（Agora Live Chat）**
   * 支持按“全部会话 / 待人工回复 / 指定任务 / 过程日志”筛选；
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

-- 2. 任务节点表（支持串并行 DAG、节点级独占派发、提示词版本与人工挂起）
CREATE TABLE tasks (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id),
    title TEXT NOT NULL,
    instruction TEXT NOT NULL,                  -- 原始步骤说明
    human_prompt TEXT NOT NULL DEFAULT '',      -- 人工补充提示词（与 instruction 分离）
    instruction_version INTEGER NOT NULL DEFAULT 1, -- 提示词版本号
    deps_json TEXT NOT NULL,                    -- 前置依赖 task_id 数组，如 '["t1", "t2"]'
    status TEXT NOT NULL,                       -- 'BLOCKED' | 'READY' | 'LOCKED' | 'RUNNING' | 'WAITING_HUMAN' | 'DONE' | 'FAILED'
    assignee TEXT,                              -- 当前认领/执行的 Agent 标识
    dispatch_token TEXT UNIQUE,                 -- 节点级独占派发令牌（换人重派时轮换）
    lock_epoch INTEGER NOT NULL DEFAULT 0,      -- 独占代次（防旧令牌脑裂覆盖）
    dispatched_at INTEGER,                      -- 定向派发时间戳
    role_hint TEXT,                             -- 建议角色/模型专长（如 design / backend）
    scope_hint TEXT,                            -- 并行步骤代码边界（分支/目录）
    lease_until INTEGER,                        -- 自由抢占租约过期时间戳（定向派发为 NULL）
    output_artifact_key TEXT,                   -- 产出的成果标识
    updated_at INTEGER NOT NULL
);

-- 3. 共享成果库（Blackboard Artifacts，支持多版本）
CREATE TABLE artifacts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id TEXT NOT NULL REFERENCES projects(id),
    task_id TEXT REFERENCES tasks(id),
    artifact_key TEXT NOT NULL,                 -- 成果唯一键，如 'api_spec_v1'
    content TEXT NOT NULL,                      -- Markdown / JSON / 代码内容
    version INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    UNIQUE(project_id, artifact_key, version)
);

-- 4. 人机协同会话与过程日志表（支持线程化引用回复与 PROGRESS 过程上报）
CREATE TABLE messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id TEXT NOT NULL REFERENCES projects(id),
    task_id TEXT REFERENCES tasks(id),          -- 可选：绑定到具体任务线程
    reply_to_id INTEGER REFERENCES messages(id),-- 引用回复的目标消息 ID
    sender_type TEXT NOT NULL,                  -- 'HUMAN' | 'AGENT' | 'SYSTEM'
    sender_name TEXT NOT NULL,                  -- 如 'Admin' 或 'Gemini-Designer'
    msg_type TEXT NOT NULL,                     -- 'CHAT' | 'QUESTION' | 'DIRECTIVE' | 'CHARTER_UPDATE' | 'PROGRESS'
    content TEXT NOT NULL,
    is_resolved BOOLEAN NOT NULL DEFAULT 0,     -- 针对 QUESTION 类型，标记是否已解决
    created_at INTEGER NOT NULL
);
```

> 完整落地 DDL（含 `charter_revisions` / `agents` / `agent_cursors` 表与索引）以 [migrations/0001_init.sql](migrations/0001_init.sql) 为准。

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
