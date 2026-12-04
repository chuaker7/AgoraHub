/* AgoraHub Frontend Controller — 对接真实 REST API 与 SSE 实时通道 */

let projects = [];
let activeProject = null;
let tasks = [];
let messages = [];
let viewMode = "workspace"; // 'workspace' | 'lobby'
let selectedTaskId = null;
let chatFilter = "all";
let replyToMsg = null;
let eventSource = null;
let sseConnected = false;
let dagZoom = 1;

function showToast(text) {
  const el = document.getElementById("toast");
  el.textContent = text;
  el.classList.add("show");
  clearTimeout(el._t);
  el._t = setTimeout(() => el.classList.remove("show"), 2400);
}

function copyText(text, msg) {
  if (navigator.clipboard && navigator.clipboard.writeText) {
    navigator.clipboard.writeText(text).catch(() => {});
  }
  showToast(msg);
}

function escHtml(str) {
  return String(str ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function formatTime(ms) {
  if (!ms) return "-";
  const d = new Date(ms);
  return d.toLocaleTimeString("zh-CN", { hour12: false });
}

function buildProjectGuideUrl(p) {
  return `${window.location.origin}/p/${p.id}/agent-guide?token=${p.access_token}`;
}

function buildProjectLaunchPrompt(p) {
  return `请先阅读项目规划指南 ${buildProjectGuideUrl(p)} 获取本项目章程与当前状态，完成架构设计后通过指南中的 MCP 工具 propose_subtasks 或 REST 接口拆解串并行开发步骤。`;
}

function buildNodeUrl(projectId, task) {
  return `${window.location.origin}/p/${projectId}/t/${task.id}/guide?token=${task.dispatch_token}`;
}

function buildNodeLaunchPrompt(projectId, task) {
  return `请先阅读节点任务指南 ${buildNodeUrl(projectId, task)} 获取项目章程、步骤说明、人工补充提示词与前置产物，完成后按指南中的 MCP 工具（report_progress / submit_result）或 REST 接口上报过程与最终结果。`;
}

async function apiFetch(url, options = {}) {
  const opts = {
    credentials: "same-origin",
    headers: { "Content-Type": "application/json", ...(options.headers || {}) },
    ...options,
  };
  const resp = await fetch(url, opts);
  const data = await resp.json().catch(() => ({ ok: false, error: { message: "响应解析失败" } }));
  if (resp.status === 401) {
    document.getElementById("loginGate").classList.add("open");
    throw new Error(data?.error?.message || "未登录或令牌无效");
  }
  if (!resp.ok || data.ok === false) {
    throw new Error(data?.error?.message || `请求失败 (${resp.status})`);
  }
  return data.data;
}

// ---- Auth & Bootstrap ----
async function bootstrap() {
  document.getElementById("mcpConfigCode").textContent = JSON.stringify(
    {
      mcpServers: {
        agorahub: { type: "http", url: `${window.location.origin}/mcp` },
      },
    },
    null,
    2
  );

  try {
    await apiFetch("/api/auth/me", { method: "GET" });
    document.getElementById("loginGate").classList.remove("open");
    await loadProjectsAndInit();
  } catch {
    document.getElementById("loginGate").classList.add("open");
  }
}

async function loadProjectsAndInit() {
  projects = await apiFetch("/api/projects", { method: "GET" });
  renderProjectSelect();

  const pathMatch = window.location.pathname.match(/^\/p\/([^/]+)/);
  if (pathMatch && projects.some((p) => p.id === pathMatch[1])) {
    await switchProject(pathMatch[1]);
    setViewMode("workspace");
  } else if (projects.length > 0) {
    await switchProject(projects[0].id);
    setViewMode("workspace");
  } else {
    activeProject = null;
    tasks = [];
    messages = [];
    setViewMode("lobby");
  }
}

async function refreshProjectList() {
  projects = await apiFetch("/api/projects", { method: "GET" });
  renderProjectSelect();
  if (viewMode === "lobby") renderLobby();
}

async function switchProject(projectId) {
  const detail = await apiFetch(`/api/projects/${projectId}`, { method: "GET" });
  activeProject = detail.project;
  selectedTaskId = null;
  replyToMsg = null;
  document.getElementById("replyBanner").classList.remove("active");
  document.getElementById("nodeDrawer").classList.remove("open");

  if (window.location.pathname !== `/p/${projectId}`) {
    window.history.replaceState(null, "", `/p/${projectId}`);
  }

  await refreshActiveProjectData();
  connectSse(projectId);
  renderProjectSelect();
}

async function refreshActiveProjectData() {
  if (!activeProject) return;
  const [detail, taskRes, msgRes] = await Promise.all([
    apiFetch(`/api/projects/${activeProject.id}`, { method: "GET" }),
    apiFetch(`/api/projects/${activeProject.id}/tasks`, { method: "GET" }),
    apiFetch(`/api/projects/${activeProject.id}/messages?limit=200`, { method: "GET" }),
  ]);
  activeProject = detail.project;
  tasks = taskRes.tasks || [];
  messages = msgRes || [];

  renderCharter();
  renderDag();
  renderChat();
  if (selectedTaskId) {
    const t = tasks.find((x) => x.id === selectedTaskId);
    if (t) renderDrawer(t);
  }
}

function connectSse(projectId) {
  if (eventSource) {
    eventSource.close();
    eventSource = null;
  }
  sseConnected = false;
  updateStats();

  eventSource = new EventSource(`/p/${projectId}/events`);
  eventSource.onopen = () => {
    sseConnected = true;
    updateStats();
  };
  eventSource.onmessage = () => {
    refreshActiveProjectData().catch(() => {});
    refreshProjectList().catch(() => {});
  };
  eventSource.onerror = () => {
    sseConnected = false;
    updateStats();
  };
}

// ---- Renderers ----
function setViewMode(mode) {
  viewMode = mode;
  document.getElementById("lobbyView").classList.toggle("active", mode === "lobby");
  document.getElementById("workspace").classList.toggle("active", mode === "workspace");
  document.getElementById("btnToggleLobby").textContent =
    mode === "lobby" ? "返回当前工作台" : "项目大厅";
  if (mode === "lobby") {
    renderLobby();
  } else {
    requestAnimationFrame(() =>
      drawEdges(document.getElementById("dagBoard"), document.getElementById("dagSvg"))
    );
  }
}

function renderProjectSelect() {
  const sel = document.getElementById("projectSelect");
  if (!projects.length) {
    sel.innerHTML = `<option value="">暂无项目</option>`;
    return;
  }
  sel.innerHTML = projects
    .map(
      (p) =>
        `<option value="${escHtml(p.id)}" ${
          activeProject && p.id === activeProject.id ? "selected" : ""
        }>${escHtml(p.name)} (${escHtml(p.id.slice(0, 8))})</option>`
    )
    .join("");
}

function renderLobby() {
  const grid = document.getElementById("lobbyGrid");
  if (!projects.length) {
    grid.innerHTML = `<div class="section-box"><div class="mono" style="color:var(--muted);">暂无项目，请点击右上角「+ 创建新项目」。</div></div>`;
    return;
  }
  grid.innerHTML = projects
    .map(
      (p) => `
      <div class="project-card ${activeProject && p.id === activeProject.id ? "current" : ""}">
        <div class="project-card-top">
          <span class="eyebrow"><span class="idx">${escHtml(p.id.slice(0, 8))}</span>CHARTER V${p.charter_version}</span>
          ${
            p.pending_questions > 0
              ? `<span class="chip chip-accent">${p.pending_questions} 待回复</span>`
              : `<span class="chip">${p.done_tasks}/${p.total_tasks} DONE</span>`
          }
        </div>
        <div class="project-card-title">${escHtml(p.name)}</div>
        <div class="project-card-meta">${escHtml(buildProjectGuideUrl(p))}</div>
        <div class="project-card-foot">
          <button class="btn btn-line btn-sm" data-lobby-copy="${escHtml(p.id)}">复制规划链接</button>
          <button class="btn btn-primary btn-sm" data-lobby-enter="${escHtml(p.id)}">进入独立工作台</button>
        </div>
      </div>`
    )
    .join("");

  grid.querySelectorAll("[data-lobby-copy]").forEach((btn) => {
    btn.onclick = () => {
      const p = projects.find((x) => x.id === btn.dataset.lobbyCopy);
      if (p) copyText(buildProjectLaunchPrompt(p), `已复制 ${p.name} 规划启动 Prompt`);
    };
  });

  grid.querySelectorAll("[data-lobby-enter]").forEach((btn) => {
    btn.onclick = async () => {
      await switchProject(btn.dataset.lobbyEnter);
      setViewMode("workspace");
    };
  });
}

function renderCharter() {
  if (!activeProject) return;
  document.getElementById("charterChip").textContent = `CHARTER V${activeProject.charter_version}`;
  document.getElementById("charterText").value = activeProject.charter_content;
  document.getElementById("charterMeta").textContent = `更新于 ${formatTime(activeProject.updated_at)}`;
}

function computeStages(taskList) {
  const byId = new Map(taskList.map((t) => [t.id, t]));
  const memo = new Map();
  const visiting = new Set();

  function stageOf(id) {
    if (memo.has(id)) return memo.get(id);
    if (visiting.has(id)) return 0;
    visiting.add(id);
    const t = byId.get(id);
    let lvl = 0;
    if (t && t.deps && t.deps.length > 0) {
      lvl = Math.max(...t.deps.map((d) => (byId.has(d) ? stageOf(d) + 1 : 0)));
    }
    visiting.delete(id);
    memo.set(id, lvl);
    return lvl;
  }

  return taskList.map((t) => ({ task: t, stage: stageOf(t.id) }));
}

function renderDag() {
  const board = document.getElementById("dagBoard");
  const svg = document.getElementById("dagSvg");
  const emptyBox = document.getElementById("emptyDagBox");
  const spacer = document.getElementById("dagZoomSpacer");
  board.querySelectorAll(".stage-col").forEach((n) => n.remove());

  if (!activeProject || tasks.length === 0) {
    emptyBox.style.display = activeProject ? "flex" : "none";
    if (spacer) spacer.style.display = "none";
    board.style.display = "none";
    if (activeProject) {
      document.getElementById("emptyProjectTitle").textContent = `${activeProject.name}`;
      document.getElementById("emptyProjectUrl").textContent = buildProjectGuideUrl(activeProject);
    }
    updateStats();
    return;
  }

  emptyBox.style.display = "none";
  if (spacer) spacer.style.display = "block";
  board.style.display = "flex";

  const staged = computeStages(tasks);
  const maxStage = Math.max(...staged.map((s) => s.stage));

  for (let s = 0; s <= maxStage; s++) {
    const colTasks = staged.filter((x) => x.stage === s).map((x) => x.task);
    const col = document.createElement("div");
    col.className = "stage-col";
    col.innerHTML = `
      <div class="stage-header">
        <span class="mono" style="color: var(--fg-strong); font-weight: 600;">STAGE ${String(s + 1).padStart(2, "0")}</span>
        <span class="mono" style="color: var(--muted-2);">${colTasks.length} NODES</span>
      </div>
    `;

    colTasks.forEach((t) => {
      const card = document.createElement("div");
      card.className = "task-card" + (selectedTaskId === t.id ? " selected" : "");
      card.dataset.id = t.id;
      card.dataset.status = t.status;

      const statusClass =
        "status-" + (t.status === "WAITING_HUMAN" ? "waiting" : t.status.toLowerCase());
      const actionBtn =
        t.status === "READY"
          ? `<button class="btn btn-primary btn-sm" data-quick-dispatch="${escHtml(t.id)}">复制派发</button>`
          : ["LOCKED", "RUNNING", "WAITING_HUMAN"].includes(t.status) && t.dispatch_token
          ? `<button class="btn btn-line btn-sm" data-quick-copy="${escHtml(t.id)}">复制地址</button>`
          : `<span class="mono" style="color: var(--muted-2);">${escHtml(t.status)}</span>`;

      const latestProgress = messages
        .slice()
        .reverse()
        .find((m) => m.task_id === t.id && m.msg_type === "PROGRESS");
      const summaryText = latestProgress
        ? latestProgress.content
        : t.human_prompt || t.instruction;

      card.innerHTML = `
        <div class="task-card-top">
          <span class="task-id-group">
            <span class="status ${statusClass}"></span>
            <span class="mono" style="color: var(--fg-strong); font-weight: 700;">${escHtml(t.id.slice(0, 10))}</span>
            ${t.lock_epoch > 0 ? `<span class="chip">E#${t.lock_epoch}</span>` : ""}
          </span>
          ${
            t.role_hint
              ? `<span class="chip ${t.status === "WAITING_HUMAN" ? "chip-accent" : "chip-info"}">${escHtml(t.role_hint)}</span>`
              : ""
          }
        </div>
        <div class="task-title">${escHtml(t.title)}</div>
        <div class="task-summary">${escHtml(summaryText)}</div>
        <div class="task-card-foot">
          <span class="mono" style="color: var(--muted);">${escHtml(t.assignee || "未分配")}</span>
          ${actionBtn}
        </div>
      `;

      card.addEventListener("click", (e) => {
        if (e.target.closest("button")) return;
        openDrawer(t.id);
      });

      const qd = card.querySelector("[data-quick-dispatch]");
      if (qd) {
        qd.addEventListener("click", (e) => {
          e.stopPropagation();
          dispatchTask(t.id, false);
        });
      }

      const qc = card.querySelector("[data-quick-copy]");
      if (qc) {
        qc.addEventListener("click", (e) => {
          e.stopPropagation();
          copyText(
            buildNodeLaunchPrompt(activeProject.id, t),
            `已复制 ${t.id} 独占启动 Prompt（EPOCH #${t.lock_epoch}）`
          );
        });
      }

      col.appendChild(card);
    });

    board.appendChild(col);
  }

  requestAnimationFrame(() => {
    applyDagZoom(dagZoom);
    drawEdges(board, svg);
  });
  updateStats();
}

function applyDagZoom(nextZoom) {
  dagZoom = Math.min(1.5, Math.max(0.4, Math.round(nextZoom * 100) / 100));
  const layer = document.getElementById("dagZoomLayer");
  const spacer = document.getElementById("dagZoomSpacer");
  const board = document.getElementById("dagBoard");
  const zoomLabel = document.getElementById("zoomVal");

  if (zoomLabel) zoomLabel.textContent = `${Math.round(dagZoom * 100)}%`;
  if (!layer || !spacer || !board || !tasks.length) return;

  layer.style.transform = `scale(${dagZoom})`;
  spacer.style.width = `${Math.ceil(board.scrollWidth * dagZoom)}px`;
  spacer.style.height = `${Math.ceil(board.scrollHeight * dagZoom)}px`;
}

function fitDagToView() {
  const wrap = document.getElementById("dagWrap");
  const board = document.getElementById("dagBoard");
  if (!wrap || !board || !tasks.length) return;
  const availW = Math.max(200, wrap.clientWidth - 48);
  const availH = Math.max(200, wrap.clientHeight - 48);
  const ratio = Math.min(1, availW / board.scrollWidth, availH / board.scrollHeight);
  applyDagZoom(ratio);
  drawEdges(board, document.getElementById("dagSvg"));
  wrap.scrollTo({ left: 0, top: 0, behavior: "smooth" });
}

function drawEdges(board, svg) {
  if (!tasks.length) return;
  const boardRect = board.getBoundingClientRect();
  const scale = dagZoom || 1;
  svg.setAttribute("width", board.scrollWidth);
  svg.setAttribute("height", board.scrollHeight);
  svg.innerHTML = "";

  tasks.forEach((t) => {
    const toEl = board.querySelector(`[data-id="${CSS.escape(t.id)}"]`);
    if (!toEl) return;
    const toRect = toEl.getBoundingClientRect();
    const x2 = (toRect.left - boardRect.left) / scale;
    const y2 = (toRect.top - boardRect.top + toRect.height / 2) / scale;

    (t.deps || []).forEach((depId) => {
      const fromEl = board.querySelector(`[data-id="${CSS.escape(depId)}"]`);
      if (!fromEl) return;
      const fromRect = fromEl.getBoundingClientRect();
      const x1 = (fromRect.right - boardRect.left) / scale;
      const y1 = (fromRect.top - boardRect.top + fromRect.height / 2) / scale;
      const mx = (x1 + x2) / 2;

      const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
      path.setAttribute("d", `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`);
      path.setAttribute("fill", "none");
      path.setAttribute("stroke", t.status === "BLOCKED" ? "var(--line)" : "var(--line-strong)");
      path.setAttribute("stroke-width", "1.5");
      if (t.status === "BLOCKED") path.setAttribute("stroke-dasharray", "4 4");
      svg.appendChild(path);
    });
  });
}

// ---- Actions ----
async function dispatchTask(taskId, isRotate) {
  try {
    const res = await apiFetch(
      `/api/projects/${activeProject.id}/tasks/${encodeURIComponent(taskId)}/dispatch`,
      { method: "POST" }
    );
    await refreshActiveProjectData();
    const t = tasks.find((x) => x.id === taskId);
    if (t) {
      copyText(
        buildNodeLaunchPrompt(activeProject.id, t),
        isRotate
          ? `已结束原独占并生成 ${taskId} 新启动 Prompt（EPOCH #${res.lock_epoch}）`
          : `已锁定 ${taskId} 并复制启动 Prompt（EPOCH #${res.lock_epoch}）`
      );
      if (selectedTaskId === taskId) renderDrawer(t);
    }
  } catch (err) {
    showToast(err.message);
  }
}

async function releaseTask(taskId) {
  try {
    await apiFetch(
      `/api/projects/${activeProject.id}/tasks/${encodeURIComponent(taskId)}/dispatch`,
      { method: "DELETE" }
    );
    showToast(`已释放 ${taskId} 独占状态`);
    await refreshActiveProjectData();
  } catch (err) {
    showToast(err.message);
  }
}

function openDrawer(id) {
  selectedTaskId = id;
  const t = tasks.find((x) => x.id === id);
  if (!t) return;
  renderDag();
  renderDrawer(t);
  document.getElementById("nodeDrawer").classList.add("open");
}

function renderDrawer(t) {
  document.getElementById("drawerTaskId").textContent = t.id;
  document.getElementById("drawerTitle").textContent = t.title;
  const st = document.getElementById("drawerStatusChip");
  st.textContent = t.status;
  st.className = "chip " + (t.status === "WAITING_HUMAN" ? "chip-accent" : "chip-info");
  document.getElementById("drawerEpochChip").textContent = `EPOCH #${t.lock_epoch}`;
  document.getElementById("drawerDispatchMeta").textContent = t.dispatched_at
    ? `派发于 ${formatTime(t.dispatched_at)} · 更新于 ${formatTime(t.updated_at)}`
    : "尚未定向派发";

  const urlBox = document.getElementById("drawerDispatchUrl");
  const actions = document.getElementById("drawerDispatchActions");
  if (t.status === "BLOCKED") {
    urlBox.textContent = "前置依赖尚未全部完成，暂不可派发。";
    actions.innerHTML = "";
  } else if (t.status === "READY") {
    urlBox.textContent = "点击下方按钮将生成该节点专属分享地址并锁定独占，防止其他模型重复执行。";
    actions.innerHTML = `<button class="btn btn-primary btn-sm" id="actDispatch">生成并复制启动 Prompt</button>`;
    document.getElementById("actDispatch").onclick = () => dispatchTask(t.id, false);
  } else if (t.status === "DONE") {
    urlBox.textContent = `已完成 · 产出 Artifact: ${t.output_artifact_key || "-"}`;
    actions.innerHTML = `<button class="btn btn-line btn-sm" id="actRotate">驳回并重新派发</button>`;
    document.getElementById("actRotate").onclick = () => dispatchTask(t.id, true);
  } else if (t.dispatch_token) {
    urlBox.textContent = buildNodeUrl(activeProject.id, t);
    actions.innerHTML = `
      <button class="btn btn-line btn-sm" id="actCopyPrompt">复制启动 Prompt</button>
      <button class="btn btn-line btn-sm" id="actCopyUrl">仅复制链接</button>
      <button class="btn btn-primary btn-sm" id="actRotate">换人重派（结束原独占）</button>
      <button class="btn btn-ghost btn-sm" id="actRelease">释放独占</button>
    `;
    document.getElementById("actCopyPrompt").onclick = () =>
      copyText(buildNodeLaunchPrompt(activeProject.id, t), `已复制 ${t.id} 启动 Prompt`);
    document.getElementById("actCopyUrl").onclick = () =>
      copyText(buildNodeUrl(activeProject.id, t), `已复制 ${t.id} 节点链接`);
    document.getElementById("actRotate").onclick = () => dispatchTask(t.id, true);
    document.getElementById("actRelease").onclick = () => releaseTask(t.id);
  } else {
    urlBox.textContent = `自由抢占执行中（${t.assignee || "-"}）`;
    actions.innerHTML = `<button class="btn btn-primary btn-sm" id="actRotate">转为独占重派</button>`;
    document.getElementById("actRotate").onclick = () => dispatchTask(t.id, true);
  }

  document.getElementById("btnDrawerInsertBefore").onclick = () =>
    openNewTaskModal("before", t.id);
  document.getElementById("btnDrawerInsertAfter").onclick = () =>
    openNewTaskModal("after_serial", t.id);
  document.getElementById("btnDrawerDeleteTask").onclick = () => deleteTask(t.id);

  document.getElementById("drawerInstVer").textContent = `PROMPT V${t.instruction_version}`;
  document.getElementById("drawerInstruction").textContent = t.instruction;
  document.getElementById("drawerHumanPrompt").value = t.human_prompt || "";
  document.getElementById("drawerScopeHint").textContent = t.scope_hint
    ? `SCOPE: ${t.scope_hint}`
    : "";
  document.getElementById("drawerAssignee").textContent = t.assignee || "未认领";

  const nodeLogs = messages
    .filter((m) => m.task_id === t.id)
    .slice()
    .reverse();
  const tl = document.getElementById("drawerTimeline");
  tl.innerHTML = nodeLogs.length
    ? nodeLogs
        .map(
          (l) => `
          <div class="timeline-item ${l.sender_type === "SYSTEM" ? "sys" : ""}">
            <div class="timeline-time">${formatTime(l.created_at)} · ${escHtml(l.sender_name)} (${escHtml(l.msg_type)})</div>
            <div>${escHtml(l.content)}</div>
          </div>`
        )
        .join("")
    : `<div class="mono" style="color: var(--muted-2);">暂无过程上报记录</div>`;
}

function renderChat() {
  const list = document.getElementById("chatList");
  const filtered = messages
    .filter((m) => {
      if (chatFilter === "question") return m.msg_type === "QUESTION" && !m.is_resolved;
      if (chatFilter === "progress") return m.msg_type === "PROGRESS";
      return true;
    })
    .slice()
    .reverse();

  const pendingCount = messages.filter((m) => m.msg_type === "QUESTION" && !m.is_resolved).length;
  document.getElementById("pendingBadge").textContent = `${pendingCount} 待回复`;

  list.innerHTML = filtered.length
    ? filtered
        .map(
          (m) => `
          <div class="msg-card ${m.msg_type === "QUESTION" && !m.is_resolved ? "question" : ""} ${m.msg_type === "PROGRESS" ? "progress" : ""}">
            <div class="msg-head">
              <span class="mono" style="color: var(--fg-strong); font-weight: 700;">${escHtml(m.sender_name)}</span>
              <span class="chip ${m.msg_type === "QUESTION" ? "chip-accent" : ""}">${m.task_id ? "#" + escHtml(m.task_id) + " · " : ""}${escHtml(m.msg_type)}</span>
            </div>
            <div class="msg-content">${escHtml(m.content)}</div>
            <div class="msg-foot">
              <span class="mono" style="color: var(--muted-2);">#${m.id} · ${formatTime(m.created_at)}</span>
              <button class="btn btn-ghost btn-sm" data-reply="${m.id}">引用回复</button>
            </div>
          </div>`
        )
        .join("")
    : `<div class="mono" style="color: var(--muted-2); padding: 12px;">暂无会话消息</div>`;

  list.querySelectorAll("[data-reply]").forEach((btn) => {
    btn.onclick = () => {
      const msg = messages.find((x) => x.id === Number(btn.dataset.reply));
      if (!msg) return;
      replyToMsg = msg;
      document.getElementById("replyBannerText").textContent = `回复 #${msg.id} (${msg.sender_name})`;
      document.getElementById("replyBanner").classList.add("active");
      document.getElementById("chatInput").focus();
    };
  });
}

function updateStats() {
  if (!activeProject) {
    document.getElementById("statusProjectInfo").textContent = "NO PROJECT SELECTED";
    document.getElementById("statusStats").textContent = "";
    return;
  }
  const c = (s) => tasks.filter((t) => t.status === s).length;
  document.getElementById("statusProjectInfo").textContent =
    `PROJECT: ${activeProject.id.slice(0, 8).toUpperCase()} · ${sseConnected ? "SSE CONNECTED" : "SSE RECONNECTING"}`;
  document.getElementById("statusStats").textContent =
    `TASKS: ${c("DONE")} DONE · ${c("RUNNING")} RUNNING · ${c("LOCKED")} LOCKED · ${c("WAITING_HUMAN")} WAITING · ${c("READY")} READY · ${c("BLOCKED")} BLOCKED`;
}

// ---- Event Bindings ----
document.getElementById("loginForm").onsubmit = async (e) => {
  e.preventDefault();
  const tok = document.getElementById("loginTokenInput").value.trim();
  const errEl = document.getElementById("loginError");
  errEl.style.display = "none";
  try {
    await apiFetch("/api/auth/login", {
      method: "POST",
      body: JSON.stringify({ token: tok }),
    });
    document.getElementById("loginTokenInput").value = "";
    document.getElementById("loginGate").classList.remove("open");
    await loadProjectsAndInit();
    showToast("登录成功");
  } catch (err) {
    errEl.textContent = err.message;
    errEl.style.display = "block";
  }
};

document.getElementById("btnLogout").onclick = async () => {
  await fetch("/api/auth/logout", { method: "POST", credentials: "same-origin" });
  if (eventSource) eventSource.close();
  document.getElementById("loginGate").classList.add("open");
};

document.getElementById("projectSelect").onchange = (e) => {
  if (e.target.value) switchProject(e.target.value).then(() => setViewMode("workspace"));
};
document.getElementById("btnShowLobby").onclick = () => {
  refreshProjectList();
  setViewMode("lobby");
};
document.getElementById("btnToggleLobby").onclick = () => {
  if (viewMode === "workspace") {
    refreshProjectList();
    setViewMode("lobby");
  } else {
    setViewMode("workspace");
  }
};

function openNewProjectModal() {
  document.getElementById("newProjName").value = "";
  document.getElementById("newProjectModal").classList.add("open");
  document.getElementById("newProjName").focus();
}
document.getElementById("btnOpenNewProject").onclick = openNewProjectModal;
document.getElementById("btnLobbyNewProject").onclick = openNewProjectModal;
document.getElementById("btnCloseNewProject").onclick = () =>
  document.getElementById("newProjectModal").classList.remove("open");
document.getElementById("btnCancelNewProject").onclick = () =>
  document.getElementById("newProjectModal").classList.remove("open");

document.getElementById("btnCreateProject").onclick = async () => {
  const name = document.getElementById("newProjName").value.trim();
  const charter = document.getElementById("newProjCharter").value;
  if (!name) {
    showToast("请输入项目名称");
    return;
  }
  try {
    const res = await apiFetch("/api/projects", {
      method: "POST",
      body: JSON.stringify({ name, charter_content: charter }),
    });
    document.getElementById("newProjectModal").classList.remove("open");
    await refreshProjectList();
    await switchProject(res.project.id);
    setViewMode("workspace");
    showToast("已创建独立项目");
  } catch (err) {
    showToast(err.message);
  }
};

async function deleteTask(taskId) {
  if (!activeProject) return;
  if (!window.confirm(`确认删除步骤 ${taskId}？\n删除后，原依赖该步骤的下游任务会自动桥接到它的前置依赖。`)) {
    return;
  }
  try {
    await apiFetch(
      `/api/projects/${activeProject.id}/tasks/${encodeURIComponent(taskId)}`,
      { method: "DELETE" }
    );
    if (selectedTaskId === taskId) {
      selectedTaskId = null;
      document.getElementById("nodeDrawer").classList.remove("open");
    }
    await refreshActiveProjectData();
    showToast(`已删除步骤 ${taskId} 并重新桥接依赖`);
  } catch (err) {
    showToast(err.message);
  }
}

function syncNewTaskPositionUI() {
  const pos = document.getElementById("newTaskPosition").value;
  const isManual = pos === "manual";
  document.getElementById("newTaskDepsWrap").style.display = isManual ? "block" : "none";
  document.getElementById("newTaskAnchorWrap").style.display = isManual ? "none" : "block";
}

function openNewTaskModal(presetPosition = "manual", presetAnchorId = "") {
  if (!activeProject) return showToast("请先创建或选择项目");
  document.getElementById("newTaskId").value = "";
  document.getElementById("newTaskTitle").value = "";
  document.getElementById("newTaskInstruction").value = "";
  document.getElementById("newTaskDeps").value = "";
  document.getElementById("newTaskRole").value = "";
  document.getElementById("newTaskScope").value = "";

  const anchorSel = document.getElementById("newTaskAnchor");
  anchorSel.innerHTML = tasks.length
    ? tasks
        .map(
          (t) =>
            `<option value="${escHtml(t.id)}">${escHtml(t.id)} · ${escHtml(t.title)} (${escHtml(t.status)})</option>`
        )
        .join("")
    : `<option value="">暂无基准步骤</option>`;

  const posSel = document.getElementById("newTaskPosition");
  posSel.value = tasks.length && presetPosition ? presetPosition : "manual";
  if (presetAnchorId && tasks.some((t) => t.id === presetAnchorId)) {
    anchorSel.value = presetAnchorId;
  }
  syncNewTaskPositionUI();
  document.getElementById("newTaskModal").classList.add("open");
}
document.getElementById("newTaskPosition").onchange = syncNewTaskPositionUI;
document.getElementById("btnOpenNewTask").onclick = () => openNewTaskModal("manual", "");
document.getElementById("btnEmptyNewTask").onclick = () => openNewTaskModal("manual", "");
document.getElementById("btnCloseNewTask").onclick = () =>
  document.getElementById("newTaskModal").classList.remove("open");
document.getElementById("btnCancelNewTask").onclick = () =>
  document.getElementById("newTaskModal").classList.remove("open");

document.getElementById("btnCreateTask").onclick = async () => {
  const title = document.getElementById("newTaskTitle").value.trim();
  const instruction = document.getElementById("newTaskInstruction").value.trim();
  const idRaw = document.getElementById("newTaskId").value.trim();
  const pos = document.getElementById("newTaskPosition").value;
  const anchorId = document.getElementById("newTaskAnchor").value;
  const depsRaw = document.getElementById("newTaskDeps").value.trim();
  const role_hint = document.getElementById("newTaskRole").value.trim() || null;
  const scope_hint = document.getElementById("newTaskScope").value.trim() || null;

  if (!title) return showToast("请输入步骤标题");
  if (pos !== "manual" && !anchorId) return showToast("请选择基准步骤");

  const payload = {
    id: idRaw || null,
    title,
    instruction: instruction || title,
    deps: [],
    role_hint,
    scope_hint,
  };

  if (pos === "manual") {
    payload.deps = depsRaw
      ? depsRaw
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean)
      : [];
  } else if (pos === "before") {
    payload.insert_before = anchorId;
  } else if (pos === "after_serial") {
    payload.insert_after = anchorId;
    payload.rewire_downstream = true;
  } else if (pos === "after_parallel") {
    payload.insert_after = anchorId;
    payload.rewire_downstream = false;
  }

  try {
    await apiFetch(`/api/projects/${activeProject.id}/tasks`, {
      method: "POST",
      body: JSON.stringify(payload),
    });
    document.getElementById("newTaskModal").classList.remove("open");
    await refreshActiveProjectData();
    showToast("已添加步骤节点");
  } catch (err) {
    showToast(err.message);
  }
};

document.getElementById("btnPublishCharter").onclick = async () => {
  if (!activeProject) return;
  try {
    await apiFetch(`/api/projects/${activeProject.id}/charter`, {
      method: "PATCH",
      body: JSON.stringify({ charter_content: document.getElementById("charterText").value }),
    });
    await refreshActiveProjectData();
    showToast(`章程已发布至 V${activeProject.charter_version} 并广播`);
  } catch (err) {
    showToast(err.message);
  }
};

document.getElementById("btnSavePrompt").onclick = async () => {
  if (!activeProject || !selectedTaskId) return;
  try {
    const updated = await apiFetch(
      `/api/projects/${activeProject.id}/tasks/${encodeURIComponent(selectedTaskId)}`,
      {
        method: "PATCH",
        body: JSON.stringify({
          human_prompt: document.getElementById("drawerHumanPrompt").value,
        }),
      }
    );
    await refreshActiveProjectData();
    showToast(`${updated.id} 提示词已升级至 V${updated.instruction_version}`);
  } catch (err) {
    showToast(err.message);
  }
};

document.getElementById("btnCopyProjectGuide").onclick = () => {
  if (!activeProject) return showToast("请先选择项目");
  copyText(buildProjectLaunchPrompt(activeProject), "已复制项目规划链接与启动 Prompt");
};
document.getElementById("btnEmptyCopyGuide").onclick = () => {
  if (!activeProject) return;
  copyText(buildProjectLaunchPrompt(activeProject), "已复制本项目规划启动 Prompt");
};

document.getElementById("btnCloseDrawer").onclick = () =>
  document.getElementById("nodeDrawer").classList.remove("open");
document.getElementById("btnCollapseCharter").onclick = () => {
  document.getElementById("workspace").classList.toggle("charter-collapsed");
  setTimeout(() => drawEdges(document.getElementById("dagBoard"), document.getElementById("dagSvg")), 220);
};
document.getElementById("btnOpenMcpModal").onclick = () =>
  document.getElementById("mcpModal").classList.add("open");
document.getElementById("btnCloseMcpModal").onclick = () =>
  document.getElementById("mcpModal").classList.remove("open");
document.getElementById("btnCopyMcpConfig").onclick = () => {
  copyText(document.getElementById("mcpConfigCode").textContent, "已复制全局 MCP 配置 JSON");
  document.getElementById("mcpModal").classList.remove("open");
};
document.getElementById("btnToggleTheme").onclick = () => {
  const root = document.documentElement;
  root.dataset.theme = root.dataset.theme === "dark" ? "" : "dark";
};

document.getElementById("chatTabs").querySelectorAll(".filter-tab").forEach((tab) => {
  tab.onclick = () => {
    document.querySelectorAll(".filter-tab").forEach((x) => x.classList.remove("active"));
    tab.classList.add("active");
    chatFilter = tab.dataset.filter;
    renderChat();
  };
});

document.getElementById("btnCancelReply").onclick = () => {
  replyToMsg = null;
  document.getElementById("replyBanner").classList.remove("active");
};

document.getElementById("btnSendChat").onclick = async () => {
  if (!activeProject) return;
  const input = document.getElementById("chatInput");
  const content = input.value.trim();
  if (!content) return;
  try {
    await apiFetch(`/api/projects/${activeProject.id}/messages`, {
      method: "POST",
      body: JSON.stringify({
        task_id: replyToMsg ? replyToMsg.task_id : selectedTaskId,
        reply_to_id: replyToMsg ? replyToMsg.id : null,
        content,
      }),
    });
    input.value = "";
    replyToMsg = null;
    document.getElementById("replyBanner").classList.remove("active");
    await refreshActiveProjectData();
    showToast("消息已发送");
  } catch (err) {
    showToast(err.message);
  }
};

// ---- 画布拖拽平移与缩放控制 ----
(function setupDagPanAndZoom() {
  const wrap = document.getElementById("dagWrap");
  let isPanning = false;
  let startX = 0;
  let startY = 0;
  let startScrollLeft = 0;
  let startScrollTop = 0;
  let spacePressed = false;

  window.addEventListener("keydown", (e) => {
    if (e.code === "Space" && !["INPUT", "TEXTAREA"].includes(document.activeElement?.tagName)) {
      spacePressed = true;
    }
  });
  window.addEventListener("keyup", (e) => {
    if (e.code === "Space") spacePressed = false;
  });

  wrap.addEventListener("mousedown", (e) => {
    if (e.button !== 0) return;
    if (e.target.closest("button, a, input, textarea, select")) return;
    if (!spacePressed && e.target.closest(".task-card, .empty-dag-box")) return;
    isPanning = true;
    startX = e.clientX;
    startY = e.clientY;
    startScrollLeft = wrap.scrollLeft;
    startScrollTop = wrap.scrollTop;
    wrap.classList.add("dragging");
    e.preventDefault();
  });

  window.addEventListener("mousemove", (e) => {
    if (!isPanning) return;
    wrap.scrollLeft = startScrollLeft - (e.clientX - startX);
    wrap.scrollTop = startScrollTop - (e.clientY - startY);
  });

  window.addEventListener("mouseup", () => {
    if (!isPanning) return;
    isPanning = false;
    wrap.classList.remove("dragging");
  });

  wrap.addEventListener(
    "wheel",
    (e) => {
      if (e.ctrlKey || e.metaKey) {
        e.preventDefault();
        const delta = e.deltaY < 0 ? 0.1 : -0.1;
        applyDagZoom(dagZoom + delta);
        drawEdges(document.getElementById("dagBoard"), document.getElementById("dagSvg"));
      }
    },
    { passive: false }
  );

  document.getElementById("btnZoomOut").onclick = () => {
    applyDagZoom(dagZoom - 0.15);
    drawEdges(document.getElementById("dagBoard"), document.getElementById("dagSvg"));
  };
  document.getElementById("btnZoomIn").onclick = () => {
    applyDagZoom(dagZoom + 0.15);
    drawEdges(document.getElementById("dagBoard"), document.getElementById("dagSvg"));
  };
  document.getElementById("zoomVal").onclick = () => {
    applyDagZoom(1);
    drawEdges(document.getElementById("dagBoard"), document.getElementById("dagSvg"));
  };
  document.getElementById("btnZoomFit").onclick = fitDagToView;
})();

window.addEventListener("resize", () => {
  applyDagZoom(dagZoom);
  drawEdges(document.getElementById("dagBoard"), document.getElementById("dagSvg"));
});

bootstrap();
