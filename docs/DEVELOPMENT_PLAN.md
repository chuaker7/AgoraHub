# AgoraHub 开发方案分析

> **对应文档**：[AgoraHub 产品与技术架构分析文档](../README.md)
> **仓库地址**：https://github.com/cuakerlab/AgoraHub
> **分析日期**：2026-11-29　**分析基线**：设计文档 v1 + 依赖生态 2026-11-29 实况
> **性质**：本文是设计文档的**落地分析**，不是重写设计。设计文档定义"做什么"，本文解决"怎么做、哪里有坑、先做什么"。
> **实施约束**：单人开发、MVP 优先。里程碑按串行门禁推进，每个阶段的验收标准即进入下一阶段的门槛。

---

## 0. 结论速览

**可以按设计文档直接开工，但有 9 处必须先做决策/修正**，其中 3 处属"不修就会出线上 Bug"级别。

| # | 结论 | 严重度 |
|---|---|---|
| 1 | MCP 必须切到 **2026-07-28 无状态规范**。这反而让 AgoraHub 更简单——顺带通知（Piggyback）从"锦上添花"变成**无状态模式下的必选项** | 高 |
| 2 | 设计文档的 SQLite Schema 有 **1 处逻辑矛盾 + 6 处字段缺口**，照抄会得到一个无法正确轮询、无法冻结租约、无法追溯章程版本的系统 | 高 |
| 3 | **SQLite 外键约束默认是关闭的**，文档 Schema 里的 `REFERENCES` 不会生效，必须显式 `PRAGMA foreign_keys = ON` | 高 |
| 4 | `/mcp/{project_id}` 的多租户挂载方式未定义。**必须**用单一挂载点 + per-request 上下文注入，不能按项目动态建 Router | 高 |
| 5 | 选型定案：**sqlx 0.9 / rmcp 3.12 无状态 / Preact+TS+esbuild / admin token 双层鉴权** | 中 |
| 6 | 文档缺一个 **Phase 0（工程基座）**：工具链、CI、离线 SQL 校验、迁移。不补这一段，后面每个阶段都会被编译环境问题反复打断 | 中 |
| 7 | 最大的隐性性能风险是 **SQLite 单写者 vs 多 Agent 并发**。建议读写分离 + 写连接串行化 | 高 |

**建议第一步**：不要从 Phase 1 的功能开始，先花 2-3 天把 Phase 0 的工具链和 CI 打通。`cargo sqlx prepare` 的离线元数据机制不先解决，CI 会长期红着。

---

## 1. 核验基线：已验证事实 vs 待实机验证

> 这一节是全文可信度的基础。**不要把"待验证"项当作已确认的结论来排期。**
>
> 版本号、发布日期、MSRV 均于 2026-11-29 直接查询 crates.io API（`/api/v1/crates/{name}` 与 `/versions`）得到，非二手转述。

### 1.1 已验证（2026-11-29 通过 crates.io API / 官方仓库 / 协议文档核实）

| 依赖 | 当前版本 | 对本项目的硬约束 |
|---|---|---|
| `rmcp` | **3.12.0**（2026-11-26） | 官方 Rust MCP SDK。MCP **2026-07-28** 规范已是无状态核心；3.x 有破坏性变更；README 超 6 万字符，**无简短上手路径**；要求 Rust ≥ 1.88。**2026-11-12 / 11-17 / 11-26 三周连发 3.10 / 3.11 / 3.12**——破坏性变更的频率比想象中严峻得多 |
| `axum` | 0.8.9（2026-04-14 发布，至今为最新稳定版） | 路径语法为 `{id}` / `{*path}`（旧的 `:id` 在 0.8+ **启动即 panic**）。设计文档的 `/p/{project_id}` 写法**恰好正确**，无需改动。MSRV 1.80 |
| `sqlx` | 0.9.1（2026-11-18） | 要求 **Rust ≥ 1.94**（MSRV 硬约束，全项目工具链下限由它决定）；唯一安全公告 `GHSA-xmrp-424f-vfpx`（中危）已在 0.8.1 修复，当前版本不受影响；编译期 SQL 校验需离线元数据 |
| `rust-embed` | 8.14.0 | 文档未说明与 axum 的集成方式（`axum-embed` 仅 0.1.0，建议自行写 handler 避免额外依赖） |
| `tokio` / `tower-http` / `serde_json` | 1.54.1 / 0.7.1 / 1.0.154 | — |
| `uuid` / `thiserror` / `tracing-subscriber` | 1.29.3 / 2.0.21 / 0.3.23 | — |

**MSRV 推导**：取三者最高要求 → `sqlx` 的 **Rust ≥ 1.94.0** 是全项目工具链下限（`rmcp` 需 1.88，`axum` 需 1.80）。`rust-toolchain.toml` 钉 `1.94`，CI 与服务器统一。

**协议层事实**（影响最大的一项）：

- MCP 2026-07-28 规范取消 `initialize`/`initialized` 握手（SEP-2575），取消 `Mcp-Session-Id` 响应头（SEP-2567）。
- 每个 Streamable HTTP 请求必须携带 `Mcp-Method`（如 `tools/call`）与 `Mcp-Name`（工具/资源名）请求头（SEP-2243），网关可据此路由，无需解析 JSON-RPC 主体。
- `tools/list`、`resources/list` 响应可被缓存（SEP-2549）。
- `rmcp` 对 2026-07-28 客户端自动走无状态；`with_legacy_session_mode(false)` 让**老客户端也走无状态**。
- 无状态下服务端无法主动推送 notification → **这正是 AgoraHub 采用 piggyback 而非 MCP 推送的正确原因**，设计文档的选择在这里被协议现实反向验证了。

### 1.2 待实机验证清单与实测结论

> **状态更新（2026-11-30）**：Phase 0 已完成 rmcp 集成 spike（`src/mcp/mod.rs` + `tests/integration.rs`），
> **V1 / V3 已实测通过**，V6 已在 Phase 0 验证。V2 / V4 / V5 / V7 / V8 仍待验证。
> 下表中"结论"列记录的是**已在真实 rmcp 3.12 / axum 0.8.9 上跑出来的结果**，不是推断。

| # | 待验证假设 | 阻塞阶段 | 结论 |
|---|---|---|---|
| V1 | per-request 的 project 上下文能否抵达 MCP 工具处理器 | Phase 2 | ✅ **已验证可行，但实现方式与原设想不同**——见下方 §1.3 |
| V2 | `with_legacy_session_mode(false)` 下，仍发送 `initialize` 的老版 Claude Code / Cursor 是否能正常握手 | Phase 2 | ⏳ 待验证（需真实老版本客户端） |
| V3 | `axum` 0.8 的 `nest_service` 与 rmcp Tower 服务的路径冲突 | Phase 2 | ✅ **无冲突**。`nest_service("/mcp", service)` + `GET/POST /mcp` 实测正常 |
| V4 | `rmcp` 工具返回 `CallToolResult` 时注入 alerts 信封的实际写法 | Phase 2 | ⏳ 待验证（spike 已确认 `CallToolResult::success(vec![ContentBlock::text(json)])` 可用） |
| V5 | `sqlx` 0.9.1 + SQLite 异步 + WAL 下高并发写的 `SQLITE_BUSY` 实际表现 | Phase 1 | ⏳ 待验证（PRAGMA 已就位：`journal_mode=WAL` / `foreign_keys=ON` / `busy_timeout=5000`） |
| V6 | `cargo sqlx prepare` 在 CI 无本地库环境下的行为与元数据提交方式 | Phase 0 | ✅ 已验证（见 §1.3） |
| V7 | `rust-embed` 8.14 + axum 0.8 的静态资源路由 | Phase 3 | ⏳ 待验证 |
| V8 | Tailwind CLI 独立运行时的 purge 扫描路径 | Phase 3 | ⏳ 待验证 |

### 1.3 Phase 0 spike 的三个关键实测结论

> 这三条是**读源码 + 跑通端到端调用**才得到的，纠正了本文档初稿中的错误设想。

**结论一：per-request 上下文走 `extensions`，不走 `ServiceFactory` 闭包。**

初稿设想"在 rmcp 的 `ServiceFactory` 闭包内解析入参 `Request`"——**这是错的**。
rmcp 3.12 的工厂签名是 `Fn() -> Result<S, io::Error>`，**根本拿不到 Request**。

真实链路（逐行核对 rmcp 3.12 源码）：

```
axum 中间件
  → 写入 HTTP request 的 extensions
  → rmcp handle() 拆出 http::request::Parts，注入 JSON-RPC 请求的 extensions   (tower.rs:2219)
  → 构造 RequestContext 时 std::mem::swap(&mut extensions, request.extensions_mut())
                                                                          (service.rs:1661)
  → 工具处理器：ctx.extensions.get::<http::request::Parts>()
                 → .extensions.get::<ProjectCtx>()
```

**结论二：MCP 2026-07-28 的客户端必须自带 `params._meta` 信封。**

无 `initialize` 握手的代价是：**每个请求都要自带协议版本与客户端能力**。
服务端校验 `params._meta` 中的 `io.modelcontextprotocol/protocolVersion` 与
`io.modelcontextprotocol/clientCapabilities`，缺失即返回 `-32602 Invalid params`。

同时必需三个请求头（SEP-2243）：`MCP-Protocol-Version`、`Mcp-Method`、`Mcp-Name`。

> **对 AgoraHub 的影响**：不要求无 MCP 的 Agent 用 `curl` 手拼复杂的 MCP 2026-07-28 `_meta` 信封与 3 个标准头（大模型极易拼错）；`agent-guide`（项目级与节点级）对原生 MCP 客户端给出全局复用的 MCP 工具调用指引，对无 MCP 客户端直接给出极简 JSON REST 兜底端点（`/api/agent/tasks/{id}/...`），两端共享同一套 `service` 层。

**结论三：MCP 端点受 Host 头白名单保护（DNS rebinding 防护），公网部署必须配置。**

rmcp 默认只接受 `Host: localhost|127.0.0.1|::1`，其他一律 **400 Bad Request**。
AgoraHub 是要公网部署的，因此 `--allowed-host` / `AGORAHUB_ALLOWED_HOSTS` 是**必配项**，
不是可选项。已落地为 `Config::allowed_hosts`。

---

## 2. 设计文档与 2026-11 现实的 9 处偏差

| # | 文档现状 | 问题 | 严重度 | 本文处置 |
|---|---|---|---|---|
| D-1 | "支持接入原生支持 MCP 的客户端"，**未指定协议版本** | MCP 2026-07-28 已转无状态。若按旧版有状态会话设计（内存 session map），会与规范冲突且无法水平扩展 | 高 | 采用 2026-07-28 无状态，`with_legacy_session_mode(false)` 兼容老客户端 |
| D-2 | MCP "挂载于 `/mcp/{project_id}`" | 若按项目动态 `nest_service`，项目数增长会让 Router 无界膨胀，且项目 ID 需从路径解析 | 高 | 单一挂载点 `/mcp`，project_id + token 走 query/header，在 rmcp 的 per-request 工厂闭包内解析 |
| D-3 | `artifacts` 表同时有 `UNIQUE(project_id, artifact_key)` **和** `version INTEGER DEFAULT 1` | **逻辑矛盾**：唯一键导致一个 key 只能存一行，`version` 永远无法递增 | 高 | 改为 `UNIQUE(project_id, artifact_key, version)`，允许多版本 |
| D-4 | `messages.id TEXT PRIMARY KEY` + `poll_updates(last_msg_id, ...)` | UUID **不可比较大小**，无法作为"上次读到哪"的游标，未读判定也无从做起 | 高 | `messages.id` 改 `INTEGER PRIMARY KEY AUTOINCREMENT`，单调递增 |
| D-5 | `tasks` 有 `lease_until`，要求 "`WAITING_HUMAN` 时租约计时自动冻结" | 冻结需要保留剩余租约量，现有字段**无法表达冻结** | 高 | 增 `lease_remaining` + `lease_paused_at` |
| D-6 | Schema 里大量 `REFERENCES` | SQLite **默认关闭外键约束**，不显式开启则外键形同虚设 | 高 | 连接建立时 `PRAGMA foreign_keys = ON` |
| D-7 | 无 Agent 注册表，但全文依赖 `agent_name` / `assignee` / `@Agent名称` / "广播给所有在线 Agent" | 缺失实体，无法判定"在线"、无法做定向指令 | 中 | 新增 `agents` 表（登记 + last_seen 心跳） |
| D-8 | "Preact / Alpine.js" 并列未决；前端需 Tailwind | Tailwind 引入构建链，与"零外部依赖、单二进制"有张力；Alpine 无类型，复杂交互易失控 | 中 | 定案 Preact + TS + esbuild + **构建期** Tailwind CLI |
| D-9 | Web 端只有"用户创建项目"，无鉴权模型 | Web 工作台将完全裸奔 | 中 | 双层 token：admin token（人类）+ project token（Agent） |

**另有两处非缺陷但需注意的"内在矛盾"，影响排期与验收口径**：

- **`opt-level = "z"` vs "微秒至毫秒级响应"**：文档第 5 章同时要求极致体积和极致性能。`opt-level="z"` 优化的是体积而非速度。两者不可兼得，方案见 §3.6（双 profile）。
- **"10 MB ~ 14 MB 单二进制"**：这个体积几乎完全由 Rust 依赖树决定，**前端资源不是瓶颈**（Preact gzip 后约 4 KB，Tailwind 产物约 30-60 KB）。据此可排除"为了减体积而牺牲前端体验"这类错误优化。

---

## 3. 技术选型决策

### 3.1 SQL 访问层：**sqlx 0.9**（决策）· 备选 rusqlite + r2d2

| | sqlx 0.9 | rusqlite + r2d2 + spawn_blocking |
|---|---|---|
| 异步模型 | 原生 async，与 axum/tokio 天然契合 | 同步 API，每个 handler 都要包 `spawn_blocking` |
| SQL 正确性 | `sqlx::query!` **编译期**校验，租约锁那种"看影响行数"的逻辑有强保护 | 运行时才炸 |
| 额外成本 | 编译期校验需 `cargo sqlx prepare` 离线元数据（**CI 必须加这一步**） | 需自己写连接池与阻塞包装 |
| 安全 | 唯一 CVE 已在 0.8.1 修复 | 无已知问题 |

**决策：sqlx 0.9**。核心理由是异步契合度与编译期 SQL 校验——租约锁的正确性完全依赖"UPDATE 影响行数 == 1"这个语义，编译期能校验参数类型/列名，极大降低这一关键路径的出错率。

**代价与对策**：CI 流水线必须包含 `cargo sqlx prepare --check`，否则任何 SQL 改动都会让 CI 因"无法连接数据库"而失败。

> **sqlx 0.9 的重要变化（Phase 0 实测）**：离线元数据不再是单个 `sqlx-data.json`，
> 而是 **`.sqlx/` 目录**（每个编译期查询一个 JSON 文件，文件名是查询的哈希）。
> 该目录**必须提交到版本控制**，CI 才能离线编译。
> 另外 CI 应全局设置 `SQLX_OFFLINE=true`——这让 CI 本身成为"没有 DATABASE_URL 也能编译"的证明。

### 3.2 MCP 实现：**rmcp 3.12 无状态模式**（决策）· 备选手写协议 / rmcp 有状态

- **否决手写协议**：MCP 规范在 2026 年高频演进，手写等于自担合规风险，且 `rmcp` 已是官方 SDK。
- **否决有状态模式**：AgoraHub 的全部状态本就在 SQLite，进程内 session map 是**负担而非资产**。无状态还带来三个实打实的好处：① 可放在反向代理后做轮询，无需粘性会话；② 进程重启不丢 Agent 会话；③ 天然契合单二进制部署。
- **锁版本**：`rmcp = "3.12"`，并提交 `Cargo.lock`。3.x 有破坏性变更，且 **2026-11-12 / 11-17 / 11-26 三周连发 3.10 / 3.11 / 3.12**——这个频率意味着"照着博客教程写"必然踩坑。rmcp 的 API 变动应**隔离在一个适配层**（`src/mcp/factory.rs`），不让破坏性变更扩散到 service 层；升级 rmcp 时只需改这一个文件。
- **配置只能用构造器**（Phase 0 实测）：`StreamableHttpServerConfig` 标记为 `#[non_exhaustive]`，**不允许结构体字面量**，必须用 `.with_json_response(true)` / `.with_legacy_session_mode(false)` / `.with_allowed_hosts([...])` 这类链式方法。
- **无状态会话管理器**：`NeverSessionManager::default()`（`rmcp::transport::streamable_http_server::session::never::NeverSessionManager`）。

### 3.3 前端：**Preact + TypeScript + esbuild + 构建期 Tailwind CLI**（决策）· 备选 Alpine.js 零构建

| 维度 | Preact + TS + esbuild | Alpine.js + 手写 CSS |
|---|---|---|
| 起步速度 | 需 `npm i` + 构建步骤 | 零构建，单文件 |
| 三栏工作台复杂度 | 组件化 + 类型契约，DAG 图用 SVG 自绘可控 | 响应式魔法在 DAG + SSE + 引用回复树场景容易失控 |
| 与后端契约 | TS 类型定义 REST/MCP 载荷，改接口编译期报错 | 无类型，靠自觉 |
| 产物体积 | Preact 3 KB，esbuild 打包+minify | Alpine ~15 KB |

**决策：Preact + TS + esbuild**。决定性因素是**契约类型**——AgoraHub 的 REST 与 MCP 载荷字段相当多（alerts 信封、任务状态机、租约倒计时），TS 类型定义是单人开发时性价比最高的护栏。

**Tailwind 的处理**：只用**构建期** CLI（`tailwindcss -i input.css -o dist/app.css --minify`），**不引入 Tailwind 运行时**（无 JS 依赖类）。既保留开发效率，又不破坏"前端资源静态嵌入二进制"的前提。

**兜底**：若目标是"最快出一个能跑的 demo"，Phase 3 可先退化为 Alpine.js 单文件 + 手写 CSS，后续再迁 Preact。

### 3.4 实时通道：**SSE 给人类 + piggyback 给 Agent**（确认设计文档的划分）

设计文档的划分是**正确的**，且被协议现实强化：无状态 MCP 下服务端**没有推送通道**，piggyback 是 Agent 感知人类干预的唯一可靠方式，而不是可选优化。

- 人类浏览器：`GET /p/{project_id}/events`（axum 原生 `Sse`，非 WebSocket）——单向推送足够，人类操作走普通 POST。
- Agent：每次 MCP 工具调用 / REST 调用的响应体内附带 `alerts` 信封。

### 3.5 身份与鉴权：**admin token + project token 双层**（决策）· 备选完整账号体系

- **admin token**：服务启动参数 `--admin-token`，人类持有，用于 Web 端登录与管理全部项目。登录后存 HttpOnly Cookie。
- **project token**：每个项目独立 `access_token`，Agent 通过项目链接携带（`?token=xxx` 或 `Authorization: Bearer`）。
- **明确否决**账号体系：MVP 不需要多用户/权限分级，引入用户表、密码哈希、会话管理会让 Phase 3 工期翻倍，且与"10 MB 单二进制"背道而驰。
- 后续演进路径留口：`projects.owner_token_hash` → 未来可平滑升级为用户表。

### 3.6 编译配置：**双 profile**（修正设计文档第 5 章）

```toml
[profile.release]          # 交付用：体积优先，对应文档"10-14MB"目标
opt-level = "z"
lto = true
codegen-units = 1
strip = true
panic = "abort"

[profile.release-fast]    # 自测用：性能优先
inherits = "release"
opt-level = 3
lto = "fat"
panic = "abort"            # 保持一致
```

**注意 `panic = "abort"` 的副作用**：它会让 `catch_unwind` 失效，`#[should_panic]` 测试无法通过。CI 的测试请用 `cargo test`（`test` profile 继承 `dev`，不受影响），**不要用 `cargo test --release`**。

### 3.7 其他定案

| 项 | 决策 | 理由 |
|---|---|---|
| 数据库迁移 | `sqlx::migrate!` + `migrations/*.sql` 目录 | sqlx 内置，无额外依赖；`migrate!` 宏编译期嵌入 |
| ID 生成 | `uuid` v7（时间有序） | 任务/项目 ID 按时间有序，便于日志排查与分页 |
| 时间戳 | **统一 Unix 毫秒（i64）**，全部用服务端时钟 | 混用秒/毫秒是分布式系统的经典 Bug 源 |
| 租约计时 | 服务端单调时钟（`Instant`）做时长判定，墙上时钟仅用于持久化与展示 | 防 NTP 校时导致租约突变 |
| 二进制结构 | `src/lib.rs` + `src/main.rs` 双 target | 产物仍是单二进制，但可写集成测试（`tests/` 依赖 lib） |
| 错误处理 | `thiserror` 定义 `AppError`，统一映射 HTTP 状态码 + MCP 错误 | MCP 侧区分"用户可见失败"（`CallToolResult::error`）与"协议级错误"（`Err(McpError)`） |

---

## 4. 数据模型修订

在设计文档 Schema 基础上，按 §2 的 D-3~D-7 修订。**改动处标注了 `【修订】`**。

```sql
-- 连接建立时必须执行的 PRAGMA（sqlx 连接池每次 connect 都要设置）
PRAGMA journal_mode = WAL;      -- 并发读写；注意 WAL 不支持网络文件系统
PRAGMA foreign_keys = ON;       -- 【修订】SQLite 默认关闭外键约束
PRAGMA busy_timeout = 5000;     -- 写竞争时等待而非立即报 SQLITE_BUSY
PRAGMA synchronous = NORMAL;    -- WAL 下的推荐档位，兼顾安全与性能

-- 1. 项目与章程表
CREATE TABLE projects (
    id             TEXT PRIMARY KEY,                    -- uuid v7
    name           TEXT NOT NULL,
    charter_content TEXT NOT NULL,                      -- 项目章程（全局最高准则）
    charter_version INTEGER NOT NULL DEFAULT 1,         -- 章程版本号
    access_token   TEXT NOT NULL UNIQUE,                -- 项目级 Agent 凭证
    created_at     INTEGER NOT NULL,                    -- Unix 毫秒
    updated_at     INTEGER NOT NULL
);

-- 1b.【新增】章程变更历史：广播需要可追溯，"谁在何时改的"
CREATE TABLE charter_revisions (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id  TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    version     INTEGER NOT NULL,
    content     TEXT NOT NULL,
    editor_name TEXT NOT NULL,                          -- 'HUMAN:admin' | 'AGENT:xxx'
    created_at  INTEGER NOT NULL,
    UNIQUE(project_id, version)
);

-- 1c.【新增】Agent 注册表：支撑 @提及、在线状态、广播对象
CREATE TABLE agents (
    project_id    TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name          TEXT NOT NULL,                         -- 'Claude-Coder-01'
    kind          TEXT NOT NULL DEFAULT 'AGENT',         -- 'AGENT' | 'HUMAN'
    last_seen_at  INTEGER NOT NULL,                      -- 最后一次调用时间，用于"在线"判定
    registered_at INTEGER NOT NULL,
    PRIMARY KEY (project_id, name)
);

-- 2. 任务节点表（串并行 DAG + 节点级独占派发 + 租约锁 + 人工挂起）
CREATE TABLE tasks (
    id                  TEXT PRIMARY KEY,                -- uuid v7
    project_id          TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    title               TEXT NOT NULL,
    instruction         TEXT NOT NULL,                   -- 原始步骤说明
    human_prompt        TEXT NOT NULL DEFAULT '',        -- 【修订】人工补充提示词（与 instruction 分离）
    instruction_version INTEGER NOT NULL DEFAULT 1,      -- 【修订】提示词版本（变更后经 alerts 提醒）
    deps_json           TEXT NOT NULL DEFAULT '[]',      -- 前置依赖 task_id 数组
    status              TEXT NOT NULL CHECK (status IN
                          ('BLOCKED','READY','LOCKED','RUNNING','WAITING_HUMAN','DONE','FAILED')),
    assignee            TEXT,
    dispatch_token      TEXT UNIQUE,                     -- 【修订】节点级独占派发令牌（NULL=非定向派发）
    lock_epoch          INTEGER NOT NULL DEFAULT 0,      -- 【修订】独占代次（换人重派递增，旧令牌失效）
    dispatched_at       INTEGER,                         -- 【修订】定向派发时间戳
    role_hint           TEXT,                            -- 【修订】建议执行角色/模型专长
    scope_hint          TEXT,                            -- 【修订】并行代码边界（分支/文件目录）
    priority            INTEGER NOT NULL DEFAULT 0,      -- 【修订】READY 排序依据
    lease_until         INTEGER,                         -- 自由抢占租约到期时间（定向派发为 NULL）
    lease_remaining     INTEGER,                         -- 【修订】冻结时保留的剩余租约
    lease_paused_at     INTEGER,                         -- 【修订】冻结起点
    attempts            INTEGER NOT NULL DEFAULT 0,      -- 【修订】重试/派发计数
    fail_reason         TEXT,                            -- 【修订】FAILED 原因
    output_artifact_key TEXT,
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL
);
CREATE INDEX idx_tasks_ready   ON tasks(project_id, status, priority DESC);
CREATE INDEX idx_tasks_assignee ON tasks(project_id, assignee);

-- 3. 共享成果库（Blackboard Artifacts）
CREATE TABLE artifacts (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id   TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    task_id      TEXT REFERENCES tasks(id) ON DELETE SET NULL,
    artifact_key TEXT NOT NULL,                          -- 成果唯一键，如 'api_spec_v1'
    content      TEXT NOT NULL,                          -- Markdown / JSON / 代码
    version      INTEGER NOT NULL DEFAULT 1,             -- 【修订】允许多版本
    created_at   INTEGER NOT NULL,
    UNIQUE(project_id, artifact_key, version)            -- 【修订】原为 (project_id, artifact_key)
);

-- 4. 人机协同会话表（线程化引用回复）
CREATE TABLE messages (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,      -- 【修订】UUID 改为单调递增
    project_id   TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    task_id      TEXT REFERENCES tasks(id) ON DELETE SET NULL,
    reply_to_id  INTEGER REFERENCES messages(id) ON DELETE SET NULL,
    sender_type  TEXT NOT NULL CHECK (sender_type IN ('HUMAN','AGENT','SYSTEM')),
    sender_name  TEXT NOT NULL,
    msg_type     TEXT NOT NULL CHECK (msg_type IN
                   ('CHAT','QUESTION','DIRECTIVE','CHARTER_UPDATE','PROGRESS')),
    content      TEXT NOT NULL,
    is_resolved  BOOLEAN NOT NULL DEFAULT 0,             -- QUESTION 是否已被回答
    created_at   INTEGER NOT NULL
);
CREATE INDEX idx_messages_project ON messages(project_id, id);
CREATE INDEX idx_messages_task    ON messages(task_id, id);

-- 5.【新增】Agent 游标：piggyback 的"未读"判定依据
CREATE TABLE agent_cursors (
    project_id             TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    agent_name             TEXT NOT NULL,
    last_seen_msg_id       INTEGER NOT NULL DEFAULT 0,
    last_seen_charter_ver  INTEGER NOT NULL DEFAULT 0,
    updated_at             INTEGER NOT NULL,
    PRIMARY KEY (project_id, agent_name)
);
```

### 4.1 DAG 解锁的原子写法

"最后一个前置任务完成时把下游推进为 READY"必须在**同一个事务**里完成，否则两个前置同时完成会出现竞态。

用 SQLite 的 `json_each` 把 `deps_json` 展开成可 JOIN 的行，READY 计算下沉到 SQL，避免 N+1 查询：

```sql
-- 把所有"前置已全部 DONE"的任务推进为 READY（须与提交结果同事务）
UPDATE tasks
SET status = 'READY', updated_at = ?
WHERE project_id = ?
  AND status = 'BLOCKED'
  AND NOT EXISTS (
      SELECT 1
      FROM json_each(tasks.deps_json) AS dep
      LEFT JOIN tasks AS d ON d.id = dep.value
      WHERE d.id IS NULL          -- 前置任务不存在 → 视为就绪（容错）
         OR d.status <> 'DONE'    -- 仍有前置未完成
  );
```

> 动态追加任务（`propose_subtasks`）时必须校验**不引入环**，否则上述条件永真、任务永远 BLOCKED。建议在写入时做一次可达性检查。

### 4.2 节点级独占派发与原子抢占（双轨）

**轨道 A：节点级定向派发 / 换人重派（默认主路径）**

人工点击“复制分享地址”或“生成新分享地址并结束原独占”时，原子轮换 `dispatch_token` 并递增 `lock_epoch`（`lease_until` 置 `NULL`，不走自动超时回收，一直独占至提交完成或人工再次重派/释放）：

```sql
UPDATE tasks
SET status = 'LOCKED',
    assignee = NULL,
    dispatch_token = ?,
    lock_epoch = lock_epoch + 1,
    dispatched_at = ?,
    lease_until = NULL,
    attempts = attempts + 1,
    updated_at = ?
WHERE id = ? AND project_id = ? AND status IN ('READY', 'LOCKED', 'RUNNING', 'WAITING_HUMAN', 'FAILED');
```

后续 Agent 持 `dispatch_token` 上报过程或提交成果时，必须同时校验 `dispatch_token = ?`（不匹配即返回 `409 TOKEN_REVOKED`，彻底防脑裂）。

**轨道 B：自由抢占（通用池模式，仅限未定向派发的节点）**

```sql
UPDATE tasks
SET status = 'RUNNING',
    assignee = ?,
    lease_until = ?,
    lease_remaining = ?,
    attempts = attempts + 1,
    updated_at = ?
WHERE id = ? AND status = 'READY' AND dispatch_token IS NULL AND project_id = ?;
-- 影响行数 == 1 → 抢占成功；== 0 → 已被他人抢占或已被人工定向锁定
```

---

## 5. 代码架构与模块划分

### 5.1 目录结构

```
AgoraHub/
├── Cargo.toml                  # 双 target: lib + bin
├── Cargo.lock                  # 必须提交，锁死 rmcp/sqlx 版本
├── .sqlx/                      # sqlx 0.9 离线元数据目录（每个查询一个 JSON），必须提交
├── migrations/                 # sqlx::migrate! 迁移文件
├── .github/workflows/ci.yml    # fmt / clippy / test / sqlx-prepare-check
├── src/
│   ├── main.rs                 # 启动：配置解析、初始化、优雅关闭
│   ├── lib.rs                  # 导出各模块供集成测试
│   ├── config.rs               # CLI 参数 + 环境变量
│   ├── error.rs                # AppError → HTTP 状态码 / MCP 错误映射
│   ├── state.rs                # AppState: db pool, broadcast sender, config
│   ├── db/
│   │   ├── mod.rs
│   │   ├── pool.rs             # 连接池 + PRAGMA 设置
│   │   └── migrate.rs
│   ├── domain/                 # 纯实体与状态机，不含 SQL、不含 HTTP
│   │   ├── project.rs  task.rs  artifact.rs  message.rs  agent.rs
│   ├── repo/                   # 只写 SQL，不含业务判断
│   │   ├── project_repo.rs  task_repo.rs
│   │   ├── artifact_repo.rs   message_repo.rs  agent_repo.rs
│   ├── service/                # 业务编排层，不出现 HTTP/MCP 概念
│   │   ├── charter.rs          # 章程读写 + 版本递增 + 广播
│   │   ├── dag.rs              # 依赖解锁 / READY 计算 / 环检测
│   │   ├── lease.rs            # 抢占 / 心跳 / 回收 / 冻结与恢复
│   │   ├── artifact.rs  chat.rs
│   │   ├── alerts.rs           # piggyback 信封组装
│   │   └── agent_guide.rs      # 自描述 Markdown 生成
│   ├── api/                    # axum 路由层
│   │   ├── mod.rs  auth.rs     # admin/project token 中间件
│   │   ├── projects.rs  tasks.rs  messages.rs
│   │   ├── agent_guide.rs  events.rs   # SSE
│   │   └── health.rs
│   ├── mcp/                    # rmcp 适配层（隔离 3.x 破坏性变更）
│   │   ├── mod.rs  server.rs   # ServerHandler impl
│   │   ├── tools.rs            # #[tool_router] 6 个工具
│   │   ├── resources.rs        # 4 个 Resource
│   │   └── factory.rs          # per-request project 上下文解析
│   └── web/
│       ├── embed.rs            # rust-embed 路由
│       └── assets/             # 前端构建产物
├── frontend/
│   ├── package.json  tsconfig.json
│   ├── tailwind.config.js      # 仅构建期
│   └── src/
│       ├── main.tsx  api.ts  types.ts
│       └── components/          # CharterEditor / TaskPipeline / AgoraChat / DagGraph
└── docs/
    └── DEVELOPMENT_PLAN.md      # 本文
```

### 5.2 分层依赖规则（单向，禁止反向）

```
api ─┐
     ├─→ service ─→ repo ─→ db
mcp ─┘      ↑
             └── domain（实体与状态机，被 service 依赖）
```

四条硬规则：

1. **`service` 层不得出现 `axum` / `rmcp` / `HTTP` / `MCP` 任何字样**。服务层方法签名用领域语言（`claim_task(project_id, task_id, agent_name)`），不出现 `HttpRequest`。
2. **`repo` 层不得含业务判断**。它只负责把 SQL 跑完、把行映射成 domain 类型。"影响行数 == 1 才算成功"这类语义放在 service。
3. **`domain` 层零依赖**，不引用 sqlx、不引用 axum，可独立单测。
4. **广播只走一条路**：service 层写入 `state.events: broadcast::Sender<ServerEvent>`，api 层订阅。service 不得直接操作 SSE。

### 5.3 读写分离（应对 SQLite 单写者）

```
        ┌─────────────────┐
请求 ──→│ 写连接 (Mutex)   │──→ SQLite 主库（WAL）
        └─────────────────┘
        ┌─────────────────┐
请求 ──→│ 读连接池 (N个)   │──→ 同一 SQLite 文件
        └─────────────────┘
```

- 写路径全部走一个 `tokio::sync::Mutex<SqliteConnection>` 保护的连接，天然串行，无需 `BEGIN IMMEDIATE` 重试逻辑。
- 读路径走 `sqlx::SqlitePool`（WAL 下多读并行）。
- 依据：SQLite 单条写事务在本地磁盘约 10-50 µs，AgoraHub 的写入频率是"Agent 提交结果/心跳"，量级远低于串行化上限。**用最简单的方案换掉最复杂的并发 bug**，这与"极简单二进制"的目标一致。

---

## 6. 核心数据流

**① Agent 抢占任务**

```
MCP claim_task
  → service.claim_task(project_id, task_id, agent)
  → repo: UPDATE ... WHERE status='READY'    (单条原子 UPDATE)
  → 影响行数==1 ? 成功 : 返回冲突 + 推荐下一个 READY 任务
  → 广播 ServerEvent::TaskUpdated
  → 返回信封 { data: {task, upstream_artifacts}, alerts: {...} }
```

**② Agent 提交结果（含 DAG 解锁）**

```
MCP submit_result
  → 【单个事务】
      INSERT/UPDATE artifacts (version+1)
      UPDATE tasks SET status='DONE', output_artifact_key=?
      UPDATE tasks ... WHERE deps 已全部 DONE  → READY   ← §4.1
  → 提交事务
  → 广播 TaskUpdated
  → 返回信封
```

**③ 章程变更广播**

```
Web 保存章程
  → service.save_charter → charter_version++ → INSERT charter_revisions
  → 广播 ServerEvent::CharterUpdated{version}
  → Web 端 SSE 实时收到
  → Agent 端下次任意调用时，alerts.charter_changed=true 且 alerts.charter_version=N
```

**④ Agent 提问 → 人工挂起 → 恢复**

```
Agent post_message(need_human=true)
  → 【单个事务】
      INSERT messages (msg_type='QUESTION')
      UPDATE tasks SET status='WAITING_HUMAN',
                       lease_remaining = lease_until - now,   ← 冻结租约
                       lease_paused_at = now
  → 广播 MessagePosted + TaskUpdated
  → 人类 Web 回复
  → UPDATE messages SET is_resolved=1
  → UPDATE tasks SET status='RUNNING',
                     lease_until = now + lease_remaining,       ← 用剩余租约恢复
                     lease_remaining = NULL
```

---

## 7. 接口契约

### 7.1 MCP 端点

| 项 | 值 |
|---|---|
| 挂载路径 | `POST /mcp`（单一挂载点，全局配置一次即可跨项目/跨节点复用） |
| 鉴权 | `Authorization: Bearer <project_token\|dispatch_token>` 优先；也支持在工具入参传 `dispatch_token` 或 query `?token=` |
| 项目定位 | query `?project_id=<uuid>`、header `X-Agora-Project`，或由 `dispatch_token` 自动反查所属项目与任务 |
| 协议 | MCP 2026-07-28（无状态） |
| **必需请求头** | `MCP-Protocol-Version: 2026-07-28`、`Mcp-Method: tools/call`、`Mcp-Name: <tool>` |
| **必需 `_meta`** | `params._meta` 内含 `io.modelcontextprotocol/protocolVersion` 与 `io.modelcontextprotocol/clientCapabilities` |
| **Host 白名单** | `Config::allowed_hosts`（`--allowed-host` / `AGORAHUB_ALLOWED_HOSTS`），默认仅回环地址 |

> **单挂载点的实现方式（已实测，Phase 0 spike 验证）**：
>
> 1. axum 中间件解析 `project_id` / `agent` / token，写入 **HTTP request 的 extensions**；
> 2. rmcp 把它拆出的 `http::request::Parts` 注入 JSON-RPC 请求的 extensions；
> 3. `RequestContext.extensions` 携带这份 `Parts`；
> 4. 工具处理器经 `ctx.extensions.get::<http::request::Parts>()` → `.extensions.get::<ProjectCtx>()` 取回上下文。
>
> 注意 rmcp 的 `ServiceFactory` 闭包签名是 `Fn() -> Result<S, io::Error>`，**拿不到 Request**，
> 不要试图在那里做 per-request 解析。完整说明见 §1.3 结论一。

> **安全提醒**：query 传 token 会让它落入反向代理与 Web 服务器的访问日志。若对日志留存敏感，请只走 `Authorization` 头；query 形式仅作为"零配置 curl Agent"的兜底，并建议生产环境关闭 access log 或对 `?token=` 做脱敏。

### 7.2 工具统一信封

**所有** MCP 工具与 Agent-facing REST 端点返回同一信封结构，杜绝"某个工具忘了带 alerts"：

```json
{
  "ok": true,
  "data": { "...": "工具特有载荷" },
  "alerts": {
    "charter_version": 7,
    "charter_changed": true,
    "task_instruction_version": 3,
    "task_instruction_changed": true,
    "unread_messages": [
      {
        "id": 42,
        "task_id": "t1",
        "sender_name": "admin",
        "sender_type": "HUMAN",
        "msg_type": "QUESTION",
        "content": "这个字段应该用枚举还是字符串？",
        "created_at": 1795900000000
      }
    ],
    "pending_questions": 1
  }
}
```

失败时返回 `ok: false` + `error: { code, message }`；MCP 侧用 `CallToolResult::error` 表达用户可见失败，仅协议级问题才用 `Err(McpError)`。

### 7.3 工具与资源清单（在设计文档基础上补充边界）

| 原语 | 名称 | 补充说明 |
|---|---|---|
| Resource | `agora://project/{id}/charter` | 返回 `{content, version}` |
| Resource | `agora://project/{id}/manifest` | 补：含任务 DAG + 已产出 artifact 摘要 + 章程版本 |
| Resource | `agora://project/{id}/artifacts/{key}` | 补：默认返回最新版本，`?version=N` 可指定 |
| Resource | `agora://project/{id}/messages` | 补：支持 `?task_id=` 过滤，`?after_id=` 增量拉取 |
| Tool | `list_available_tasks` | 补：按 `priority DESC, created_at ASC` 排序；返回 `limit` 参数（默认 20），不含已被定向锁定的节点 |
| Tool | `claim_task(task_id, agent_name, dispatch_token?)` | 支持凭 `dispatch_token` 激活定向派发节点（`LOCKED → RUNNING`）或原子抢占 `READY` 节点；返回最新指令、`human_prompt` 与前置 Artifact |
| Tool | `report_progress(task_id, summary, progress_pct?, detail?, dispatch_token?)` | **新增**：结构化过程上报（写入 `PROGRESS` 消息流，顺带刷新活跃时间/续期租约）；若 `dispatch_token` 已轮换返回 `409 TOKEN_REVOKED` |
| Tool | `submit_result(task_id, artifact_key, content, dispatch_token?)` | 补：校验 `dispatch_token`/`lock_epoch`；`content` 支持 `{markdown\|json\|code}` 标记；同事务解锁下游 |
| Tool | `post_message(content, task_id?, reply_to_id?, need_human?)` | 补：`need_human=true` 时原子置任务为 WAITING_HUMAN（自由抢占模式冻结租约） |
| Tool | `poll_updates(last_msg_id, charter_ver, task_id?, instruction_ver?)` | 补：服务端据此更新 `agent_cursors`；`charter_ver` 或 `instruction_ver` 落后即触发重新拉取提示 |
| Tool | `propose_subtasks(tasks_json)` | **补：必须做环检测**，支持 `role_hint` / `scope_hint`；前置为空的节点直接为 `READY` |

### 7.4 REST 端点

| 方法 | 路径 | 鉴权 | 说明 |
|---|---|---|---|
| GET | `/healthz` | 无 | 健康检查：DB 可写性 + 版本 + WAL 状态 |
| POST | `/api/projects` | admin | 创建项目，返回 project_id + project_token + MCP 配置 JSON |
| GET | `/api/projects` | admin | 项目列表 |
| GET | `/api/projects/{id}` | admin | 项目详情 |
| PATCH | `/api/projects/{id}/charter` | admin | 保存章程 → 版本递增 → 广播 |
| GET | `/api/projects/{id}/tasks` | admin | 任务列表（含 DAG 结构、派发状态与最新进度摘要） |
| POST | `/api/projects/{id}/tasks` | admin | 新建任务（含动态追加） |
| PATCH | `/api/projects/{id}/tasks/{task_id}` | admin | 编辑/补充步骤提示词（`human_prompt` / `instruction` / `role_hint` / `scope_hint`），递增 `instruction_version` |
| POST | `/api/projects/{id}/tasks/{task_id}/dispatch` | admin | 生成/轮换节点级 `dispatch_token`（`lock_epoch + 1`，结束原独占），返回节点分享地址与启动 Prompt |
| DELETE | `/api/projects/{id}/tasks/{task_id}/dispatch` | admin | 手动释放节点独占状态（回退为 `READY`） |
| GET | `/api/projects/{id}/messages` | admin | 会话流与过程日志，支持 `task_id` / `msg_type` / `after_id` |
| POST | `/api/projects/{id}/messages` | admin | 发消息 / 引用回复 / 解除挂起 |
| GET | `/p/{project_id}/events` | admin | **SSE** 事件流 |
| GET | `/p/{project_id}/agent-guide?token=xxx` | project token | 项目级自描述 Markdown 指南（含 MCP 接入说明与极简 REST 模板） |
| GET | `/p/{project_id}/t/{task_id}/guide?token=xxx` | dispatch token | 节点级自描述 Markdown 指南（含章程、原始指令、人工补充提示词、前置产物、MCP 与 REST 上报说明） |
| POST | `/api/agent/tasks/{task_id}/progress` | dispatch/project token | 极简 REST 兜底：无 MCP Agent 过程上报（与 MCP `report_progress` 共用 service） |
| POST | `/api/agent/tasks/{task_id}/submit` | dispatch/project token | 极简 REST 兜底：无 MCP Agent 提交成果（与 MCP `submit_result` 共用 service） |
| POST | `/api/agent/projects/{id}/subtasks` | project token | 极简 REST 兜底：设计模型提交串并行步骤（与 MCP `propose_subtasks` 共用 service） |
| GET/POST | `/mcp` | project/dispatch token | MCP Streamable HTTP（一次配置全项目复用） |
| GET | `/` 及静态资源 | — | 前端工作台（rust-embed） |

> **路径语法确认**：axum 0.8 使用 `{project_id}` 花括号写法，设计文档的 `/p/{project_id}` 无需改动。

---

## 8. 里程碑与验收标准

### Phase 0 — 工程基座（设计文档缺失，建议新增）｜2-3 天　✅ **已交付**

**目标**：把编译与验证链路打通，让后续每个阶段的改动都能被自动验证。

**交付物**
- `Cargo.toml`（lib + bin 双 target、双 profile）、`Cargo.lock`、`rust-toolchain.toml`
- `migrations/0001_init.sql`（§4 修订后的完整 DDL）+ `.sqlx/`（离线元数据目录，必须提交）
- `.github/workflows/ci.yml`：`cargo fmt --check` → `cargo clippy -- -D warnings` → `cargo sqlx prepare --check` → `cargo test` → 体积预算
- `src/config.rs` / `src/error.rs` / `src/state.rs` / `src/db/pool.rs`（含全部 PRAGMA）
- `src/api/health.rs`（`/healthz`）、`src/mcp/mod.rs`（**rmcp 集成 spike**）、`tests/integration.rs`（端到端）
- `scripts/phase0-verify.sh`（本地一键复跑全部门禁）

**验收标准**
1. `cargo build --release` 通过，产物 < 20 MB（`opt-level="z"`）。
2. `cargo sqlx prepare --check` 在干净 CI 环境通过（离线，无 DATABASE_URL）。
3. `cargo test` 通过；`cargo test --release` **不使用**（`panic="abort"` 会破坏 `should_panic` 测试）。
4. `cargo clippy -- -D warnings` 零告警。

**风险**：V6（sqlx 离线元数据行为）未验证则此阶段阻塞。

**Phase 0 实际产出与踩坑记录**

| 项 | 结果 |
|---|---|
| 工具链 | Rust **1.100.1**（`rust-toolchain.toml` 钉版本，`Cargo.toml` 的 `rust-version = "1.94"` 声明 MSRV 下限） |
| 依赖版本 | `rmcp` 3.12.0 / `axum` 0.8.9 / `sqlx` 0.9.1 / `tokio` 1.54.1 —— 与 §1.1 预测**完全一致** |
| 测试 | 20 个（15 单元 + 5 集成），含一条**真实 MCP `tools/call` 端到端测试** |
| V1 / V3 / V6 | ✅ 实测通过，结论见 §1.3 |

**踩坑记录（供后续阶段避坑）**

1. **SQLite 迁移文件里不能用 `#` 注释** —— 只能用 `--`。初稿误用了 shell 风格 `#`，迁移直接报 `unrecognized token: "#"`。**这是会让整个迁移静默失败的坑**。
2. **`StreamableHttpServerConfig` 是 `#[non_exhaustive]`** —— 结构体字面量编译不过，必须用链式构造器（§3.2）。
3. **MCP 2026-07-28 请求必须带 `params._meta` + 三个标准头** —— 否则 400。详见 §1.3 结论二。
4. **MCP 端点有 Host 白名单** —— 公网部署必须配 `--allowed-host`，否则一律 400（§1.3 结论三）。
5. **`Router` 的状态类型要显式标注** —— `fn router(...) -> Router` 等于 `Router<()>`，会把 `.with_state()` 的结果窄化回去，导致 `merge` 类型不匹配。跨模块 `merge` 时返回类型要写 `Router<AppState>`。
6. **沙箱环境注意**：`/workspace` 是 NFS，`cargo` 的海量小文件 I/O 在上面极慢（首轮构建 3 分半只推进 75 个 crate）。**必须把 `CARGO_HOME` 与 `CARGO_TARGET_DIR` 指向本地盘**，否则构建时间翻数倍。

---

### Phase 1 — 核心引擎（章程 + DAG + 节点级独占派发 + 租约）｜1.5 周

**目标**：不依赖 MCP，先把“先设计拆解 → 节点级定向独占派发/换人重派 → 过程上报 → 成果解锁”的正确性做实。

**交付物**
- `domain/`（project / task / artifact / message / agent 实体 + 任务状态机，含 `LOCKED` 与 `dispatch_token`/`lock_epoch`）
- `repo/`（5 个仓储）+ `service/charter.rs` `dag.rs` `lease.rs` `dispatch.rs` `artifact.rs` `chat.rs`
- `api/` 全部 REST 端点（含任务提示词编辑 `PATCH`、节点派发/重派 `POST/DELETE .../dispatch`、极简 Agent REST 兜底 `/api/agent/...`）+ admin/project/dispatch token 中间件 + `/healthz`
- `service/agent_guide.rs`（项目级与节点级自描述 Markdown 指南，内置 MCP 接入与极简 REST 模板）
- 租约巡检后台任务（`tokio::time::interval`）：仅回收自由抢占模式的过期租约（`dispatch_token IS NULL`），不误伤人工定向派发节点

**验收标准**
1. **并发抢占测试**：N 个任务并发 `claim_task` 同一未派发任务，恰好 1 个成功，其余返回冲突；已被定向派发（`LOCKED`）的任务不允许被其他 Agent 抢占。
2. **节点独占与换人重派防脑裂测试**：节点派发生成 `token_1` → 人工重派生成 `token_2`（`lock_epoch + 1`）→ 原 Agent 持 `token_1` 上报进度或提交成果必须返回 `409 TOKEN_REVOKED`，持 `token_2` 正常推进。
3. **崩溃恢复测试**：自由抢占任务认领后不上报/不心跳，租约到期后自动回到 `READY`；定向派发任务不受租约超时影响，仅由人工重派/释放解锁。
4. **挂起冻结测试**：自由抢占任务置为 `WAITING_HUMAN` 后时间推进，恢复执行时租约剩余量与冻结前一致。
5. **DAG 解锁与环检测**：A、B → C，C 在 A/B 均 `DONE` 后变为 `READY`；动态追加形成环时被拒绝并返回明确错误。
6. **提示词编辑与过程上报**：人工编辑 `human_prompt` 后 `instruction_version` 自增；`report_progress` 写入 `PROGRESS` 事件流。
7. 项目级与节点级 `guide` 返回的 Markdown 含最新章程、步骤指令 + 人工补充提示词、前置 Artifact、MCP 信息与极简 REST 模板。

**风险**：V5（SQLite 并发表现）未验证则需在读写分离方案上微调。

---

### Phase 2 — MCP Server｜1 周

**目标**：让异构模型客户端（Claude Code / Cursor / Gemini CLI 等）通过全局一次配置的 MCP 端点跑通一轮多模型协作。

**交付物**
- `mcp/` 适配层：`factory.rs`（per-request 上下文，支持 `project_token` 与 `dispatch_token`）+ `server.rs` + `tools.rs`（7 工具，含 `report_progress`）+ `resources.rs`（4 资源）
- 统一信封 `alerts` 注入（含 `charter_changed` 与 `task_instruction_changed`）
- `propose_subtasks` 的环检测与 `role_hint` / `scope_hint` 支持

**验收标准**
1. **MCP Inspector** 能列出全部 7 工具与 4 资源。
2. **多模型闭环回归**：规划 Agent 提交设计并 `propose_subtasks` 拆解串并行步骤 → 人工复制节点派发地址给执行 Agent → 执行 Agent 经 MCP `report_progress` 上报过程并 `submit_result` → 自动解锁下游。
3. **piggyback 验证**：人类改章程或编辑步骤提示词后，Agent 下一次任意调用返回 `alerts.charter_changed=true` / `alerts.task_instruction_changed=true`。
4. **老客户端兼容**：仍发送 `initialize` 的老版客户端可正常握手（验证 V2）。
5. **跨项目与旧令牌隔离**：A 项目 token 访问 B 项目返回 404/403；被轮换作废的 `dispatch_token` 调用 MCP 返回 `TOKEN_REVOKED`。

**风险**：V2 / V4 集中在本阶段，需用真实客户端做回归验证。

---

### Phase 3 — Web 工作台 + SSE｜1.5 周

**目标**：人类能真正用起来——改章程、看 DAG 流程图、节点编辑提示词、一键复制派发/换人重派、看过程上报并插话纠偏。

**交付物**
- `frontend/`（Preact + TS + esbuild + Tailwind CLI）+ `src/web/embed.rs`
- 三栏布局：CharterEditor / TaskPipeline（SVG DAG 流程图 + 节点抽屉）/ AgoraChat（引用回复树 + 过程日志筛选）
- SSE：`GET /p/{id}/events`，事件类型 `TaskUpdated` / `MessagePosted` / `CharterUpdated`
- 登录：admin token → HttpOnly Cookie

**验收标准**
1. 改章程 → 版本号自增 → 所有在线浏览器标签**毫秒级**同步（多标签实测）。
2. DAG 流程图任意节点支持：① 编辑/补充步骤提示词（`human_prompt`）；② 一键复制节点派发地址与启动 Prompt（节点即时显示独占锁定状态）；③ 一键“生成新分享地址并结束原独占”；④ 实时展示 `report_progress` 过程时间线与已派发/最后活跃时长。
3. `WAITING_HUMAN` 任务在 DAG 图上橙色高亮，点击跳转对应会话。
4. 点击任意消息可引用回复，形成树状线程；`@Agent名称` 与 `#任务ID` 定向语法可用。
5. 构建产物静态嵌入二进制，单文件启动后前端完整可用。

**风险**：V7、V8 在本阶段验证。

---

### Phase 4 — 交付加固（可选）｜2-3 天

- systemd 单元加固（`User=`、`StateDirectory=`、`ProtectSystem=`、`WatchdogSec=` + `/healthz`）
- SQLite 备份策略（用 `VACUUM INTO` 或 `sqlite3 .backup`，**不可直接 cp 文件**——WAL 模式下会拿到不一致快照）
- 面向 Agent 的使用文档（如何写一份好章程、任务怎么拆）
- 限流与审计日志

---

## 8.5 单人开发节奏建议（MVP 优先）

> 前提：**1 人开发**。因此不存在"模块并行"的空间，本节的全部目的是**串行推进下的返工成本控制**。

### 8.5.1 总量与节奏

| 阶段 | 估算人日 | 里程碑（可交付状态） |
|---|---|---|
| Phase 0 工程基座 | 2-3 | `cargo build` + CI 全绿，迁移可跑 |
| Phase 1 核心引擎 | 8-10 | 两个 Agent 用 REST/curl 就能抢任务、提交、解锁 |
| Phase 2 MCP Server | 5-7 | Claude Code / Cursor 真实接入并跑通闭环 |
| Phase 3 Web 工作台 | 8-10 | 人类能改章程、看 DAG、插话纠偏 |
| Phase 4 交付加固 | 2-3（可选） | systemd 部署 + 备份策略就位 |
| **合计（不含 Phase 4）** | **约 23-30 人日** | 约 5-6 周全职 |

人日为**含测试与修 bug 的估算**，不含需求变更与等待客户端联调的时间。实际排期请按"有效编码时间 ≈ 总工时 × 0.5"换算。

### 8.5.2 三条硬规则

1. **阶段串行，不并行开工。** 后一阶段可以写接口桩，但**不合并**进主干，直到前一阶段的验收标准全部通过。单人同时开三条线 = 三条线都停在半成品。
2. **Phase 2 必须先做 spike 再写实现。** rmcp 3.x 三周连发三个版本，API 不确定性最高。**先花 1-2 天只写一个最小可跑的 MCP server**（一个工具、挂上 axum、跑通 Inspector），验证 §1.2 的 V1-V4。**spike 不通过就不要开始 Phase 2 的正式实现**——这是全项目最省钱的一个决策点。
3. **每个阶段结束立刻打 tag。** 如 `v0.1.0-phase0`（可编译）、`v0.2.0-phase1`（核心引擎可用）。单人开发的最大风险是"改崩了回不去"，tag 是唯一的兜底。

### 8.5.3 工期被压缩时的砍单顺序

按"**先砍后补**"原则，从上往下砍：

| 顺序 | 砍什么 | 代价 | 何时补回 |
|---|---|---|---|
| 1 | Phase 4 全部 | 无，部署时手工 systemd 也行 | 上线前 |
| 2 | Phase 3 的 DAG 可视化图形（改用纯列表 + 状态色块） | 人类看拓扑略吃力，核心功能不受影响 | 有第二个使用者时 |
| 3 | `propose_subtasks`（动态追加任务） | 主控 Agent 不能自动拆解，改为人工建任务 | 第二个 Agent 接入后 |
| 4 | Artifact 多版本（只保留最新一版） | 丢失版本历史 | 出现返工需求时 |
| 5 | Phase 3 的引用回复树（先做平铺会话） | 线程结构扁平化 | 会话量上来后 |

**绝对不砍的三项**（砍了 MVP 就不成立）：

- **租约锁的原子抢占** —— 砍了就是并发下重复劳动，整个产品价值归零。
- **`alerts` piggyback 信封** —— 砍了 Agent 无法感知人类干预，人机协同断链。
- **章程版本递增 + 广播** —— 砍了多 Agent 就退化成各自为政，与设计初衷相反。

### 8.5.4 单人开发的具体风险对冲

| 场景 | 对冲手段 |
|---|---|
| 上下文切换成本高（文档多、模块多） | 每个 Phase 开工前先读一遍本文对应章节；每阶段产出可运行的东西，避免"写了一半的抽象" |
| 缺少 Code Review | CI 里的 `clippy -D warnings` + `cargo test` 就是你的 reviewer；**不要跳过红灯** |
| 缺少真实用户反馈 | Phase 1 就用 2 个真实 Agent（Claude Code + Cursor）对接，早暴露协议层问题 |
| 范围蔓延 | §10 YAGNI 清单即硬边界；新增需求先进清单再动手，不顺手加进当前 Phase |
| 单点知识风险 | 关键决策**写进代码注释和本文档**，不依赖记忆；`Cargo.lock` 必须提交 |

---

## 9. 风险登记册

| # | 风险 | 概率 | 影响 | 缓解措施 | 触发信号 |
|---|---|---|---|---|---|
| R1 | SQLite 单写者导致并发写入 `SQLITE_BUSY` | 中 | 高 | 读写分离 + `busy_timeout=5000` + 写连接串行化（§5.3） | 压测中出现 SQLITE_BUSY 日志 |
| R2 | rmcp 3.x API 快速演进导致编译中断 | 高 | 中 | 锁 `Cargo.lock`；所有 rmcp API 收敛在 `src/mcp/` 适配层 | rmcp 发布新 minor 时的构建失败 |
| R3 | sqlx 编译期校验依赖离线元数据，CI 反复失败 | 高 | 中 | CI 强制 `cargo sqlx prepare --check`；`.sqlx/` 目录随迁移一起提交；CI 全局 `SQLX_OFFLINE=true` | CI 报 "DATABASE_URL not set" |
| R4 | MCP 协议无状态化与老客户端兼容性 | 中 | 中 | `with_legacy_session_mode(false)` + 真实客户端回归测试（Phase 2 验收 4） | 老客户端报 initialize 失败 |
| R5 | 租约冻结/恢复的时钟语义出错，导致任务被提前回收或永不回收 | 中 | 高 | 服务端单调时钟；租约时长判定用 `Instant`；单测用可注入时钟 | 长任务被无故重置，或租约过期不回收 |
| R6 | 动态追加任务形成环，DAG 永久 BLOCKED | 中 | 中 | 写入时可达性检查；READY 计算对不存在的前置容错 | 任务停在 BLOCKED 且前置均已 DONE |
| R7 | 前端构建链破坏"单二进制"简洁性 | 低 | 中 | 仅用构建期工具，产物静态嵌入；不引入运行时依赖 | 产物中出现非静态资源引用 |
| R8 | 体积目标与 `opt-level="z"` 性能取舍 | 中 | 低 | 双 profile（§3.6），交付用 z，自测用 3 | 压测响应延迟超出预期 |
| R9 | Web 端无鉴权导致裸奔 | 高 | 高 | admin token + Cookie（§3.5） | — （默认视为已接受该风险前必须关闭） |
| R10 | 公开仓库泄露未预料信息 | 低 | 中 | 已做全历史密钥扫描（0 命中）；开启 GitHub Secret Scanning + Push Protection | 新增依赖引入可疑字符串 |

---

## 10. 明确排除（YAGNI）

以下内容**在 MVP 中不做**，避免过早泛化：

| 排除项 | 理由 | 未来引入路径 |
|---|---|---|
| 多用户账号与权限分级 | 引入用户表/密码哈希/会话管理，Phase 3 工期翻倍 | admin token → 用户表平滑升级 |
| PostgreSQL / 分布式部署 | 单二进制 + 单文件的极致轻量是本项目核心卖点 | 仓储层已隔离 SQL，换库只改 repo |
| Artifact 版本历史 UI | MCP 侧已能按版本读取，Web 端展示价值低 | Phase 4 后评估 |
| Agent 心跳独立端点 | 现有调用天然携带存活信号 | 真正需要时再加 |
| WebSocket 替代 SSE | SSE 足够（单向推送），且更易穿透代理 | — |
| 插件/脚本扩展机制 | 章程 + MCP 工具已提供足够的可编程性 | — |
| 章程模板库 | 文档提到"内置常用章程模板"，但可用 Markdown 文件替代 | 放 `templates/*.md` 即可 |

---

## 11. 参考来源

**依赖与版本**（2026-11-29 经 crates.io API 直接核对）

- rmcp（官方 Rust MCP SDK）：https://github.com/modelcontextprotocol/rust-sdk ｜ https://crates.io/crates/rmcp ｜ https://docs.rs/rmcp
- rmcp streamable_http_server 模块：https://docs.rs/rmcp/3.12.0/rmcp/transport/streamable_http_server/index.html
- axum 0.8.0（路径语法变更说明）：https://github.com/tokio-rs/axum/releases/tag/axum-v0.8.0
- sqlx：https://crates.io/crates/sqlx ｜ https://docs.rs/sqlx ｜ https://github.com/transact-rs/sqlx
- sqlx 安全公告：https://osv.dev/vulnerability/GHSA-xmrp-424f-vfpx
- rust-embed：https://crates.io/crates/rust-embed

**协议**

- MCP 2026-07-28 无状态化迁移指南（SEP-2575 / SEP-2567 / SEP-2243 / SEP-2549）：https://luismori.dev/article/mcp-goes-stateless-2026-07-28-migration-guide

---

> **下一步（2026-11-30 更新）**
>
> Phase 0 已交付，rmcp 集成 spike 已跑通（V1 / V3 / V6 实测通过）。接下来的顺序：
>
> 1. **Phase 1 — 核心引擎**：落地 `domain/` + `repo/` + `service/` 三层，实现章程版本递增、
>    DAG 解锁（含环检测）、租约锁（抢占/心跳/回收/冻结）。验收重点是**并发抢占测试**
>    （§8 Phase 1 验收标准 1-5）。
> 2. **Phase 1 扩充 `.sqlx/` 元数据**：Phase 0 已用一条 `sqlx::query!` 编译期校验查询
>    打通了离线元数据链路（`.sqlx/` 目录已就位并提交）。Phase 1 的 `repo/` 层应统一使用
>    编译期校验宏，届时 `cargo sqlx prepare` 会自动扩充元数据目录。
>    注意：sqlx 0.9 的元数据是**目录**而非单文件，与旧版教程不同。
> 3. **Phase 2 — MCP Server**：把 spike 的 `whoami` 工具替换为 6 个正式工具 + 4 个 Resource，
>    补上 `alerts` 信封（V4），并用真实 Claude Code / Cursor 做老客户端兼容回归（V2）。
>
> **开工前必读**：§1.3 的三条实测结论（尤其 `_meta` 信封与 Host 白名单）——
> 它们直接决定 `agent-guide` 的 curl 模板长什么样，而设计文档完全没有覆盖这部分。
