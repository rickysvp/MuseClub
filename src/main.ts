import "./styles.css";
import { convertFileSrc } from "@tauri-apps/api/core";
import { api, events, type Account, type AuthState, type MediaItem } from "./api";
import { notify, selectedAccount, state, subscribe, upsertAccount, visibleAccounts } from "./state";

const $ = <T extends HTMLElement>(sel: string): T => {
  const el = document.querySelector<T>(sel);
  if (!el) throw new Error(`missing element ${sel}`);
  return el;
};

const listEl = $<HTMLUListElement>("#account-list");
const filterEl = $<HTMLInputElement>("#filter");
const emptyEl = $<HTMLDivElement>("#empty");
const chatViewEl = $<HTMLElement>("#chat-view");
const aliasEl = $<HTMLHeadingElement>("#chat-alias");
const metaEl = $<HTMLParagraphElement>("#chat-meta");
const messagesEl = $<HTMLDivElement>("#messages");
const promptEl = $<HTMLTextAreaElement>("#prompt");
const sendBtn = $<HTMLButtonElement>("#btn-send");
const sendHintEl = $<HTMLSpanElement>("#send-hint");
const accountDialog = $<HTMLDialogElement>("#account-dialog");
const accountForm = $<HTMLFormElement>("#account-form");
const formErrorEl = $<HTMLParagraphElement>("#form-error");
const settingsDialog = $<HTMLDialogElement>("#settings-dialog");
const settingsForm = $<HTMLFormElement>("#settings-form");
const egressModeEl = $<HTMLSpanElement>("#egress-mode");
const egressWarningEl = $<HTMLParagraphElement>("#egress-warning");
const loginDialog = $<HTMLDialogElement>("#login-dialog");
const loginForm = $<HTMLFormElement>("#login-form");
const loginStatusEl = $<HTMLParagraphElement>("#login-status");
const loginErrorEl = $<HTMLParagraphElement>("#login-error");
const loginGoBtn = $<HTMLButtonElement>("#btn-login-go");
const threadSelectEl = $<HTMLSelectElement>("#thread-select");
const editDialog = $<HTMLDialogElement>("#edit-dialog");
const editForm = $<HTMLFormElement>("#edit-form");
const editErrorEl = $<HTMLParagraphElement>("#edit-error");
const editHintEl = $<HTMLParagraphElement>("#edit-hint");

const AUTH_LABEL: Record<AuthState, string> = {
  ok: "在线",
  expired: "已过期",
  banned: "已停用",
  unknown: "未校验",
};

/** 出口展示：只显示 scheme + host，不动密码。 */
function proxyLabel(proxyUrl: string): string {
  try {
    const url = new URL(proxyUrl);
    return `${url.protocol.replace(":", "")}://${url.hostname}${url.port ? `:${url.port}` : ""}`;
  } catch {
    return "已配置";
  }
}

function quotaText(account: Account): string {
  if (account.quotaTotal && account.quotaTotal > 0) {
    const used = account.quotaUsed ?? 0;
    const pct = Math.min(100, Math.round((used / account.quotaTotal) * 100));
    return `${pct}%`;
  }
  return "—";
}

function renderList(): void {
  const rows = visibleAccounts();
  listEl.replaceChildren(
    ...rows.map((account) => {
      const li = document.createElement("li");
      li.className = `account${account.id === state.selectedId ? " active" : ""}`;
      li.dataset["id"] = account.id;

      const dot = document.createElement("span");
      dot.className = `dot ${account.authState}`;
      dot.title = AUTH_LABEL[account.authState];

      const body = document.createElement("div");
      body.className = "account-body";
      const name = document.createElement("span");
      name.className = "account-alias";
      name.textContent = account.alias;
      const sub = document.createElement("span");
      sub.className = "account-sub dim";
      const egress = account.proxyUrl ? `出口 ${proxyLabel(account.proxyUrl)}` : "直连 · 未配置出口";
      sub.textContent = `${account.paused ? "已暂停 · " : ""}${egress} · 额度 ${quotaText(account)}`;
      sub.classList.toggle("warn-text", !account.proxyUrl);
      li.title = [
        account.alias,
        `cookie ${account.cookieFingerprint ?? "—"}`,
        egress,
        account.paused ? "已暂停（不发消息、不自动刷状态）" : "",
      ]
        .filter(Boolean)
        .join("\n");
      body.append(name, sub);

      const edit = document.createElement("button");
      edit.className = "ghost tiny";
      edit.title = "编辑账号";
      edit.textContent = "✎";
      edit.addEventListener("click", (ev) => {
        ev.stopPropagation();
        openEditDialog(account);
      });

      const pause = document.createElement("button");
      pause.className = "ghost tiny";
      pause.title = account.paused ? "启用这个账号" : "暂停这个账号";
      pause.textContent = account.paused ? "▶" : "⏸";
      pause.addEventListener("click", (ev) => {
        ev.stopPropagation();
        void togglePause(account);
      });

      const del = document.createElement("button");
      del.className = "ghost tiny";
      del.title = "删除账号";
      del.textContent = "×";
      del.addEventListener("click", (ev) => {
        ev.stopPropagation();
        void removeAccount(account);
      });

      li.append(dot, body, edit, pause, del);
      li.addEventListener("click", () => void selectAccount(account.id));
      return li;
    }),
  );
  if (rows.length === 0) {
    const li = document.createElement("li");
    li.className = "account-empty dim";
    li.textContent = state.accounts.length === 0 ? "还没有账号" : "没有匹配的账号";
    listEl.append(li);
  }
}

function renderChat(): void {
  const account = selectedAccount();
  const hasAccount = Boolean(account);
  emptyEl.hidden = hasAccount;
  chatViewEl.hidden = !hasAccount;
  if (!account) return;

  aliasEl.textContent = account.alias;
  const parts = [
    AUTH_LABEL[account.authState],
    account.proxyUrl ? "出口已配置" : "直连中（未配置出口）",
    `额度 ${quotaText(account)}`,
    `cookie ${account.cookieFingerprint ?? "—"}`,
  ];
  metaEl.textContent = parts.join(" · ");
  if (!account.proxyUrl) {
    sendHintEl.textContent = "直连中：请求从本机 IP 发出，未配置出口";
  } else if (account.paused) {
    sendHintEl.textContent = "账号已暂停，点左侧 ⏸ 旁边的 ▶ 启用";
  }
  egressWarningEl.hidden = Boolean(account.proxyUrl);
  sendBtn.disabled = state.sending || account.paused;
  renderThreads();
  pinAfterMediaLoad = atBottom();
  messagesEl.replaceChildren(
    ...state.messages.map((m) => messageNode(m.role, m.content, m.media ?? undefined)),
  );
  if (state.streamingText) messagesEl.append(messageNode("assistant", state.streamingText));
  if (state.messages.length === 0 && !state.streamingText) {
    // 空会话要说清「空」是为什么：换到上游会话时本机没有落过账，就是空的。
    const blank = document.createElement("p");
    blank.className = "dim small empty-chat";
    blank.textContent =
      state.threadId === null
        ? "还没有消息，发一句试试。"
        : "这个会话在本机还没有记录。这里只显示本机收发过的历史，上游原有的消息不会自动回填。";
    messagesEl.append(blank);
  }
  messagesEl.scrollTop = messagesEl.scrollHeight;
}

function renderThreads(): void {
  const current = state.threadId ?? "default";
  const rows = state.threads;
  const options: HTMLOptionElement[] = [];
  if (!rows.some((t) => t.id === current)) {
    // 当前 thread 不在列表里（刚新建、或上游刚掉）：兜一个本地项，别让下拉跳位。
    const opt = document.createElement("option");
    opt.value = current;
    opt.textContent = current === "default" ? "默认会话" : "当前会话";
    options.push(opt);
  }
  for (const t of rows) {
    const opt = document.createElement("option");
    opt.value = t.id;
    const badges = [
      t.isPrimary ? "主" : "",
      t.isThread ? "分支" : "",
      t.pinned ? "置顶" : "",
      t.source === "upstream" ? "上游" : "",
      t.unread > 0 ? `${t.unread} 未读` : "",
      t.messageCount > 0 ? `${t.messageCount} 条` : "",
    ].filter(Boolean);
    opt.textContent = `${t.title}${badges.length ? ` · ${badges.join("/")}` : ""}`;
    opt.title = t.snippet || t.id;
    options.push(opt);
  }
  threadSelectEl.replaceChildren(...options);
  threadSelectEl.value = current;
  threadSelectEl.disabled = state.accounts.length === 0;
  if (state.threadsError) {
    threadSelectEl.title = `上游会话列表拉取失败：${state.threadsError}`;
  }
}

/** 图片/视频是异步撑高度的：加载完再把视图钉回底部，否则历史里的图会顶出可视区。 */
let pinAfterMediaLoad = false;

function atBottom(): boolean {
  return messagesEl.scrollHeight - messagesEl.scrollTop - messagesEl.clientHeight < 120;
}

function keepPinned(el: HTMLElement, event: string): void {
  el.addEventListener(event, () => {
    if (pinAfterMediaLoad) messagesEl.scrollTop = messagesEl.scrollHeight;
  });
}

function messageNode(role: string, text: string, media?: MediaItem[]): HTMLElement {
  const wrap = document.createElement("div");
  wrap.className = `msg ${role}`;
  const body = document.createElement("div");
  body.className = "msg-body";
  body.textContent = text;
  wrap.append(body);
  if (media && media.length > 0) {
    const grid = document.createElement("div");
    grid.className = "msg-media";
    grid.append(...media.map((item) => mediaNode(item)));
    wrap.append(grid);
  }
  return wrap;
}

/** 媒体节点：本机缓存路径 → asset 协议 → <img>/<video>。 */
function mediaNode(item: MediaItem): HTMLElement {
  const box = document.createElement("div");
  box.className = `media ${item.kind}`;
  const src = item.path ? convertFileSrc(item.path) : null;
  if (src && item.kind === "image") {
    const img = document.createElement("img");
    img.src = src;
    img.alt = item.name ?? "图片";
    img.loading = "lazy";
    const size = item.sizeBytes ? ` · ${Math.round(item.sizeBytes / 1024)} KB` : "";
    img.title = `${item.name ?? "图片"}${size}`;
    keepPinned(img, "load");
    box.append(img);
    return box;
  }
  if (src && item.kind === "video") {
    const video = document.createElement("video");
    video.src = src;
    video.controls = true;
    video.preload = "metadata";
    keepPinned(video, "loadedmetadata");
    box.append(video);
    return box;
  }
  if (src && item.kind === "audio") {
    const audio = document.createElement("audio");
    audio.src = src;
    audio.controls = true;
    box.append(audio);
    return box;
  }
  if (src) {
    const link = document.createElement("a");
    link.href = src;
    link.target = "_blank";
    link.rel = "noreferrer";
    link.className = "media-file";
    link.textContent = `附件：${item.name ?? item.kind}`;
    box.append(link);
    return box;
  }
  const fallback = document.createElement("span");
  fallback.className = "media-fallback dim";
  fallback.textContent = item.error
    ? `媒体不可用：${item.error}`
    : `媒体未缓存${item.name ? `：${item.name}` : ""}`;
  box.append(fallback);
  return box;
}

function appendDelta(delta: string): void {
  state.streamingText += delta;
  const last = messagesEl.lastElementChild;
  if (last && last.classList.contains("streaming")) {
    const body = last.querySelector(".msg-body");
    if (body) body.textContent = state.streamingText;
  } else {
    const node = messageNode("assistant", state.streamingText);
    node.classList.add("streaming");
    messagesEl.append(node);
  }
  messagesEl.scrollTop = messagesEl.scrollHeight;
}

async function loadAccounts(): Promise<void> {
  state.accounts = await api.accountList();
  if (!state.selectedId && state.accounts.length > 0) {
    await selectAccount(state.accounts[0]!.id);
  } else {
    renderList();
    renderChat();
  }
}

async function selectAccount(id: string): Promise<void> {
  state.selectedId = id;
  state.threadId = null;
  state.threads = [];
  state.threadsError = null;
  state.messages = [];
  state.streamingText = "";
  renderList();
  renderChat();
  try {
    state.messages = await api.chatHistory(id, null);
  } catch (err) {
    console.error("chat_history failed", err);
  }
  renderChat();
  void loadThreads(id);
}

/** 会话列表：本地的立刻有，上游的（Noise 一元请求）慢一点，回来再刷一次。 */
async function loadThreads(id: string): Promise<void> {
  try {
    const res = await api.threadList(id);
    if (state.selectedId !== id) return;
    state.threads = res.threads;
    state.threadsError = res.upstreamError;
  } catch (err) {
    state.threadsError = String(err);
  }
  renderThreads();
}

async function selectThread(threadId: string): Promise<void> {
  const account = selectedAccount();
  if (!account || !threadId) return;
  state.threadId = threadId === "default" ? null : threadId;
  state.streamingText = "";
  try {
    state.messages = await api.chatHistory(account.id, state.threadId);
  } catch (err) {
    sendHintEl.textContent = String(err);
    state.messages = [];
  }
  renderChat();
}

function newThread(): void {
  const account = selectedAccount();
  if (!account) return;
  if (state.sending) {
    sendHintEl.textContent = "等这一轮结束再开新会话";
    return;
  }
  // `local-` 前缀 = 本地会话，不会把 id 当上游 session_id 发出去。
  const id = `local-${crypto.randomUUID()}`;
  state.threads = [
    { id, title: "新会话", source: "local", messageCount: 0, lastAt: Date.now(), snippet: "", isPrimary: false, isThread: false, pinned: false, unread: 0 },
    ...state.threads,
  ];
  state.threadId = id;
  state.messages = [];
  state.streamingText = "";
  renderChat();
  promptEl.focus();
}

let editingId: string | null = null;

function openEditDialog(account: Account): void {
  editingId = account.id;
  $<HTMLHeadingElement>("#edit-title").textContent = `编辑账号 · ${account.alias}`;
  $<HTMLInputElement>("#e-alias").value = account.alias;
  $<HTMLInputElement>("#e-proxy").value = account.proxyUrl ?? "";
  $<HTMLTextAreaElement>("#e-cookie").value = "";
  editHintEl.textContent = `cookie 指纹 ${account.cookieFingerprint ?? "—"}；留空 = 不改 cookie。`;
  editErrorEl.hidden = true;
  editDialog.showModal();
}

async function saveEdit(): Promise<void> {
  const account = state.accounts.find((a) => a.id === editingId);
  if (!account) return;
  const alias = $<HTMLInputElement>("#e-alias").value.trim();
  const proxy = $<HTMLInputElement>("#e-proxy").value.trim();
  const cookie = $<HTMLTextAreaElement>("#e-cookie").value.trim();
  if (!alias) {
    editErrorEl.hidden = false;
    editErrorEl.textContent = "别名不能为空。";
    return;
  }
  try {
    const updated = await api.accountUpdate(account.id, {
      alias,
      // 空字符串是「清掉出口」的显式表达（后端落 NULL）。
      proxyUrl: proxy,
      ...(cookie ? { cookie } : {}),
    });
    upsertAccount(updated);
    editingId = null;
    editDialog.close();
    sendHintEl.textContent = cookie
      ? "已保存：cookie 已替换，网关凭证缓存已清，下一次发送会重新取"
      : "已保存";
    renderChat();
  } catch (err) {
    editErrorEl.hidden = false;
    editErrorEl.textContent = String(err);
  }
}

async function togglePause(account: Account): Promise<void> {
  try {
    const updated = await api.accountPause(account.id, !account.paused);
    upsertAccount(updated);
  } catch (err) {
    sendHintEl.textContent = String(err);
  }
}

async function removeAccount(account: Account): Promise<void> {
  if (!window.confirm(`删除账号「${account.alias}」？本地会话历史一并删除。`)) return;
  await api.accountRemove(account.id);
  state.accounts = state.accounts.filter((a) => a.id !== account.id);
  if (state.selectedId === account.id) {
    state.selectedId = null;
    state.messages = [];
  }
  notify();
}

async function send(): Promise<void> {
  const account = selectedAccount();
  const prompt = promptEl.value.trim();
  if (!account || !prompt || state.sending) return;

  state.sending = true;
  state.streamingText = "";
  state.messages.push({
    id: `local-${Date.now()}`,
    accountId: account.id,
    threadId: state.threadId ?? "default",
    role: "user",
    content: prompt,
    createdAt: Date.now(),
  });
  promptEl.value = "";
  renderChat();
  try {
    const res = await api.chatSend(account.id, prompt, state.threadId);
    state.turnId = res.turnId;
  } catch (err) {
    state.sending = false;
    sendHintEl.textContent = String(err);
    renderChat();
  }
}

function wireEvents(): void {
  void events.onChatDelta(({ delta }) => appendDelta(delta));
  void events.onChatDone(({ text, media, error }) => {
    state.sending = false;
    state.turnId = null;
    state.streamingText = "";
    if (text || (media && media.length > 0)) {
      state.messages.push({
        id: `done-${Date.now()}`,
        accountId: state.selectedId ?? "",
        threadId: state.threadId ?? "default",
        role: "assistant",
        content: text,
        media: media ?? [],
        createdAt: Date.now(),
      });
    }
    if (error) sendHintEl.textContent = error;
    renderChat();
    // 一轮结束：刷新会话列表（上游会更新 snippet / updated_at）与配额。
    if (state.selectedId) {
      const id = state.selectedId;
      void loadThreads(id);
      void refreshStatus(id);
    }
  });
  void events.onAccountStatus((ev) => {
    const account = state.accounts.find((a) => a.id === ev.accountId);
    if (!account) return;
    upsertAccount({
      ...account,
      authState: ev.authState,
      quotaUsed: ev.quotaUsed,
      quotaTotal: ev.quotaTotal,
      lastCheckedAt: Date.now(),
    });
  });
}

function wireUi(): void {
  filterEl.addEventListener("input", () => {
    state.filter = filterEl.value;
    renderList();
  });

  $<HTMLButtonElement>("#btn-add").addEventListener("click", () => {
    accountForm.reset();
    formErrorEl.hidden = true;
    $<HTMLHeadingElement>("#dialog-title").textContent = "新增账号";
    accountDialog.showModal();
  });

  accountForm.addEventListener("submit", (ev) => {
    ev.preventDefault();
    const alias = $<HTMLInputElement>("#f-alias").value.trim();
    const cookie = $<HTMLInputElement>("#f-cookie").value.trim();
    const proxyUrl = $<HTMLInputElement>("#f-proxy").value.trim();
    if (!alias || !cookie) {
      formErrorEl.hidden = false;
      formErrorEl.textContent = "别名和 Cookie 必须填写。";
      return;
    }
    void (async () => {
      try {
        const account = await api.accountAdd(alias, cookie, proxyUrl || null);
        upsertAccount(account);
        accountDialog.close();
        await selectAccount(account.id);
      } catch (err) {
        formErrorEl.hidden = false;
        formErrorEl.textContent = String(err);
      }
    })();
  });

  threadSelectEl.addEventListener("change", () => {
    const id = threadSelectEl.value;
    // 空值 = 下拉里没有真正选中（占位项被清掉时会出现），不要拿它去查历史。
    if (!id) {
      renderThreads();
      return;
    }
    void selectThread(id);
  });

  $<HTMLButtonElement>("#btn-thread-new").addEventListener("click", () => {
    newThread();
  });

  $<HTMLButtonElement>("#btn-edit").addEventListener("click", () => {
    const account = selectedAccount();
    if (account) openEditDialog(account);
  });

  editForm.addEventListener("submit", (ev) => {
    ev.preventDefault();
    void saveEdit();
  });

  $<HTMLButtonElement>("#btn-status").addEventListener("click", () => {
    const account = selectedAccount();
    if (!account) return;
    void refreshStatus(account.id);
  });

  $<HTMLButtonElement>("#btn-login").addEventListener("click", () => {
    loginForm.reset();
    loginErrorEl.hidden = true;
    loginStatusEl.textContent = "点「开始登录」后会弹出一个独立窗口，在里面登录 muse.ai 即可。";
    const aliasEl = $<HTMLInputElement>("#l-alias");
    aliasEl.value = `账号 ${state.accounts.length + 1}`;
    loginGoBtn.disabled = false;
    loginDialog.showModal();
  });

  loginGoBtn.addEventListener("click", () => {
    const alias = $<HTMLInputElement>("#l-alias").value.trim();
    if (!alias) {
      loginErrorEl.hidden = false;
      loginErrorEl.textContent = "先给这个账号起个名字。";
      return;
    }
    void (async () => {
      try {
        loginGoBtn.disabled = true;
        loginErrorEl.hidden = true;
        const uuid = await api.loginStart(alias);
        loginStatusEl.textContent = "已打开登录窗口，请在里面完成登录…（每 2 秒检查一次）";
        startLoginPolling(uuid);
      } catch (err) {
        loginGoBtn.disabled = false;
        loginErrorEl.hidden = false;
        loginErrorEl.textContent = String(err);
      }
    })();
  });

  $<HTMLButtonElement>("#btn-login-cancel").addEventListener("click", (ev) => {
    ev.preventDefault();
    void abandonLogin();
  });

  loginDialog.addEventListener("cancel", (ev) => {
    ev.preventDefault();
    void abandonLogin();
  });

  $<HTMLButtonElement>("#btn-settings").addEventListener("click", () => {
    void (async () => {
      const s = await api.settingsGet();
      $<HTMLInputElement>("#f-poll").value = String(s.pollIntervalMinutes);
      $<HTMLInputElement>("#f-concurrency").value = String(s.globalConcurrency);
      $<HTMLInputElement>("#f-allow-direct").checked = s.allowDirect;
      settingsDialog.showModal();
    })();
  });

  settingsForm.addEventListener("submit", (ev) => {
    ev.preventDefault();
    void (async () => {
      await api.settingsSet({
        pollIntervalMinutes: Number($<HTMLInputElement>("#f-poll").value),
        globalConcurrency: Number($<HTMLInputElement>("#f-concurrency").value),
        allowDirect: $<HTMLInputElement>("#f-allow-direct").checked,
      });
      settingsDialog.close();
      await refreshEgressMode();
    })();
  });

  $<HTMLButtonElement>("#btn-send").addEventListener("click", (ev) => {
    ev.preventDefault();
    void send();
  });

  promptEl.addEventListener("keydown", (ev) => {
    if ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter") {
      ev.preventDefault();
      void send();
    }
  });
}

async function refreshStatus(id: string): Promise<void> {
  const account = state.accounts.find((a) => a.id === id);
  if (!account) return;
  try {
    const ev = await api.statusRefresh(id);
    upsertAccount({
      ...account,
      authState: ev.authState,
      quotaUsed: ev.quotaUsed,
      quotaTotal: ev.quotaTotal,
      lastCheckedAt: Date.now(),
    });
    if (ev.detail) sendHintEl.textContent = ev.detail;
  } catch (err) {
    if (state.selectedId === id) sendHintEl.textContent = String(err);
  }
}

async function refreshEgressMode(): Promise<void> {
  try {
    const s = await api.settingsGet();
    egressModeEl.textContent = s.allowDirect
      ? "出口：直连已放开（未配出口的账号走本机 IP）"
      : "出口：严格 fail-closed（未配出口不能发）";
    egressModeEl.classList.toggle("warn-text", s.allowDirect);
  } catch {
    egressModeEl.textContent = "出口：未知";
  }
}

// ---- 应用内登录 ----

let loginPollTimer: number | null = null;
let loginUuid: string | null = null;

function stopLoginPolling(): void {
  if (loginPollTimer !== null) {
    window.clearInterval(loginPollTimer);
    loginPollTimer = null;
  }
}

async function abandonLogin(): Promise<void> {
  stopLoginPolling();
  const uuid = loginUuid;
  loginUuid = null;
  loginDialog.close();
  loginGoBtn.disabled = false;
  if (uuid) {
    try {
      await api.loginCancel(uuid);
    } catch (err) {
      console.error("login_cancel failed", err);
    }
  }
}

function startLoginPolling(uuid: string): void {
  loginUuid = uuid;
  stopLoginPolling();
  const tick = async (): Promise<void> => {
    if (loginUuid !== uuid) return;
    try {
      const cookie = await api.loginCheck(uuid);
      if (loginUuid !== uuid) return;
      if (cookie) {
        await finishLogin(uuid, cookie);
      } else {
        loginStatusEl.textContent = "等待你在登录窗口里完成登录…（每 2 秒检查一次）";
      }
    } catch (err) {
      const msg = String(err);
      // 后端发现窗口被关掉时会给这个错误：停止空转轮询，把「开始登录」点亮。
      if (msg.includes("窗口已关闭")) {
        stopLoginPolling();
        loginUuid = null;
        loginGoBtn.disabled = false;
        loginStatusEl.textContent = msg;
      } else {
        loginStatusEl.textContent = `检查失败：${msg}`;
      }
    }
  };
  loginPollTimer = window.setInterval(() => void tick(), 2000);
  void tick();
}

async function finishLogin(uuid: string, cookie: string): Promise<void> {
  stopLoginPolling();
  const alias = $<HTMLInputElement>("#l-alias").value.trim() || "账号";
  loginStatusEl.textContent = "已拿到登录态，正在落库…";
  try {
    const account = await api.accountAdd(alias, cookie, null);
    loginUuid = null;
    // cookie 已经进加密库，登录窗口里的 profile 不再需要（清掉反而更干净）。
    try {
      await api.loginCancel(uuid);
    } catch (err) {
      console.error("login_cancel after add failed", err);
    }
    loginDialog.close();
    loginGoBtn.disabled = false;
    upsertAccount(account);
    await selectAccount(account.id);
    void refreshStatus(account.id);
  } catch (err) {
    loginGoBtn.disabled = false;
    loginErrorEl.hidden = false;
    loginErrorEl.textContent = String(err);
    loginStatusEl.textContent = "落库失败，登录窗口已关闭；可以重试，或手动粘贴 cookie。";
  }
}

async function boot(): Promise<void> {
  subscribe(() => {
    renderList();
    renderChat();
  });
  wireUi();
  wireEvents();
  await loadAccounts();
  renderList();
  renderChat();
  await refreshEgressMode();
}

void boot();
