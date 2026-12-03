-- AgoraHub — 数据库初始迁移
--
-- 说明：
-- 1. 本文件只包含 DDL。PRAGMA（foreign_keys / journal_mode / busy_timeout / synchronous）
--    不能放在迁移里 —— SQLite 禁止在事务中执行 PRAGMA，且这些是"每连接"设置。
--    它们统一由 src/db/pool.rs 的 SqliteConnectOptions 在每次建连时下发。
-- 2. 时间戳统一为 Unix 毫秒（i64），全部使用服务端时钟。
-- 3. 相比设计文档原始 Schema，此处修正了 4 处问题（见 docs/DEVELOPMENT_PLAN.md §2）：
--    - artifacts 的 UNIQUE 约束从 (project_id, artifact_key) 改为 (project_id, artifact_key, version)，
--      否则 version 字段永远无法递增；
--    - messages.id 从 UUID 改为 INTEGER PRIMARY KEY AUTOINCREMENT，
--      因为 poll_updates(last_msg_id) 需要可比较的游标；
--    - 新增 charter_revisions / agents / agent_cursors 三张表；
--    - tasks 增补 priority / lease_remaining / lease_paused_at / attempts / fail_reason，
--      以及节点级定向派发与提示词版本字段（human_prompt / instruction_version / dispatch_token /
--      lock_epoch / dispatched_at / role_hint / scope_hint，状态增加 LOCKED）；
--    - messages.msg_type 增加 PROGRESS，支撑 MCP 结构化过程上报。

-- 1. 项目与章程表
CREATE TABLE projects (
    id              TEXT    PRIMARY KEY,                   -- uuid v7
    name            TEXT    NOT NULL,
    charter_content TEXT    NOT NULL,                      -- 项目章程（全局最高准则）
    charter_version INTEGER NOT NULL DEFAULT 1,            -- 章程版本号
    access_token    TEXT    NOT NULL UNIQUE,               -- 项目级 Agent 凭证
    created_at      INTEGER NOT NULL,                      -- Unix 毫秒
    updated_at      INTEGER NOT NULL
);

-- 1b. 章程变更历史：广播需要可追溯，"谁在何时改的"
CREATE TABLE charter_revisions (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id  TEXT    NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    version     INTEGER NOT NULL,
    content     TEXT    NOT NULL,
    editor_name TEXT    NOT NULL,                          -- 'HUMAN:admin' | 'AGENT:xxx'
    created_at  INTEGER NOT NULL,
    UNIQUE (project_id, version)
);

-- 1c. Agent 注册表：支撑 @提及、在线状态判定、广播对象
CREATE TABLE agents (
    project_id    TEXT    NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name          TEXT    NOT NULL,                        -- 'Claude-Coder-01'
    kind          TEXT    NOT NULL DEFAULT 'AGENT' CHECK (kind IN ('AGENT', 'HUMAN')),
    last_seen_at  INTEGER NOT NULL,                        -- 最后一次调用时间
    registered_at INTEGER NOT NULL,
    PRIMARY KEY (project_id, name)
);

-- 2. 任务节点表（串并行 DAG + 节点级独占派发 + 租约锁 + 人工挂起）
CREATE TABLE tasks (
    id                  TEXT    PRIMARY KEY,               -- uuid v7
    project_id          TEXT    NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    title               TEXT    NOT NULL,
    instruction         TEXT    NOT NULL,                  -- 原始步骤说明（设计模型或人工创建）
    human_prompt        TEXT    NOT NULL DEFAULT '',       -- 人工补充提示词（与 instruction 分离，互不覆盖）
    instruction_version INTEGER NOT NULL DEFAULT 1,        -- 步骤提示词版本号（编辑后递增，经 alerts 提醒 Agent）
    deps_json           TEXT    NOT NULL DEFAULT '[]',     -- 前置依赖 task_id 数组
    status              TEXT    NOT NULL CHECK (status IN
                          ('BLOCKED', 'READY', 'LOCKED', 'RUNNING', 'WAITING_HUMAN', 'DONE', 'FAILED')),
    assignee            TEXT,                              -- 当前执行/认领的 Agent 标识
    dispatch_token      TEXT    UNIQUE,                    -- 节点级独占派发令牌（NULL 表示非定向派发）
    lock_epoch          INTEGER NOT NULL DEFAULT 0,        -- 独占代次（换人重派时递增，旧令牌立即失效）
    dispatched_at       INTEGER,                           -- 定向派发时间戳（毫秒）
    role_hint           TEXT,                              -- 建议执行角色/模型专长（如 design / backend / frontend）
    scope_hint          TEXT,                              -- 并行步骤代码边界提示（如负责分支/文件目录）
    priority            INTEGER NOT NULL DEFAULT 0,        -- READY 排序依据（越大越优先）
    lease_until         INTEGER,                           -- 自由抢占模式下的租约到期时间戳（毫秒；定向派发为 NULL）
    lease_remaining     INTEGER,                           -- WAITING_HUMAN 冻结时保留的剩余租约
    lease_paused_at     INTEGER,                           -- 冻结起点
    attempts            INTEGER NOT NULL DEFAULT 0,        -- 重试/派发计数
    fail_reason         TEXT,                              -- FAILED 原因
    output_artifact_key TEXT,
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL
);

CREATE INDEX idx_tasks_ready    ON tasks (project_id, status, priority DESC);
CREATE INDEX idx_tasks_assignee ON tasks (project_id, assignee);

-- 3. 共享成果库（Blackboard Artifacts）—— 允许多版本
CREATE TABLE artifacts (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id   TEXT    NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    task_id      TEXT    REFERENCES tasks(id) ON DELETE SET NULL,
    artifact_key TEXT    NOT NULL,                        -- 如 'api_spec_v1'
    content      TEXT    NOT NULL,                        -- Markdown / JSON / 代码
    version      INTEGER NOT NULL DEFAULT 1,
    created_at   INTEGER NOT NULL,
    UNIQUE (project_id, artifact_key, version)
);

CREATE INDEX idx_artifacts_key ON artifacts (project_id, artifact_key, version DESC);

-- 4. 人机协同会话表（线程化引用回复）—— id 单调递增，支撑轮询游标
CREATE TABLE messages (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id  TEXT    NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    task_id     TEXT    REFERENCES tasks(id) ON DELETE SET NULL,
    reply_to_id INTEGER REFERENCES messages(id) ON DELETE SET NULL,
    sender_type TEXT    NOT NULL CHECK (sender_type IN ('HUMAN', 'AGENT', 'SYSTEM')),
    sender_name TEXT    NOT NULL,
    msg_type    TEXT    NOT NULL CHECK (msg_type IN
                ('CHAT', 'QUESTION', 'DIRECTIVE', 'CHARTER_UPDATE', 'PROGRESS')),
    content     TEXT    NOT NULL,
    is_resolved BOOLEAN NOT NULL DEFAULT 0,              -- QUESTION 是否已被回答
    created_at  INTEGER NOT NULL
);

CREATE INDEX idx_messages_project ON messages (project_id, id);
CREATE INDEX idx_messages_task    ON messages (task_id, id);

-- 5. Agent 游标：piggyback "未读" 判定的依据
CREATE TABLE agent_cursors (
    project_id            TEXT    NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    agent_name            TEXT    NOT NULL,
    last_seen_msg_id      INTEGER NOT NULL DEFAULT 0,
    last_seen_charter_ver INTEGER NOT NULL DEFAULT 0,
    updated_at            INTEGER NOT NULL,
    PRIMARY KEY (project_id, agent_name)
);
