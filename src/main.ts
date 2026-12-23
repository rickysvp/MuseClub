import "./styles.css";
import { api, events, type Account, type AuthState } from "./api";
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

const AUTH_LABEL: Record<AuthState, string> = {
  ok: "在线",
  expired: "已过期",
  banned: "已停用",
  unknown: "未校验",
};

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
      sub.textContent = account.proxyUrl
        ? `额度 ${quotaText(account)}`
        : "直连中 · 未配置出口";
      sub.classList.toggle("warn-text", !account.proxyUrl);
      li.title = `${account.alias}\ncookie ${account.cookieFingerprint ?? "—"}${
        account.proxyUrl ? "" : "\n直连（未配置出口）"
      }`;
      body.append(name, sub);

      const del = document.createElement("button");
      del.className = "ghost tiny";
      del.title = "删除账号";
      del.textContent = "×";
      del.addEventListener("click", (ev) => {
        ev.stopPropagation();
        void removeAccount(account);
      });

      li.append(dot, body, del);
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
  sendHintEl.textContent = account.proxyUrl
    ? ""
    : "直连中：请求从本机 IP 发出，没有出口保护";
  egressWarningEl.hidden = Boolean(account.proxyUrl);
  sendBtn.disabled = state.sending;
  messagesEl.replaceChildren(...state.messages.map((m) => messageNode(m.role, m.content)));
  if (state.streamingText) messagesEl.append(messageNode("assistant", state.streamingText));
  messagesEl.scrollTop = messagesEl.scrollHeight;
}

function messageNode(role: string, text: string): HTMLElement {
  const wrap = document.createElement("div");
  wrap.className = `msg ${role}`;
  const body = document.createElement("div");
  body.className = "msg-body";
  body.textContent = text;
  wrap.append(body);
  return wrap;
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
  void events.onChatDone(({ text, error }) => {
    state.sending = false;
    state.turnId = null;
    state.streamingText = "";
    if (text) {
      state.messages.push({
        id: `done-${Date.now()}`,
        accountId: state.selectedId ?? "",
        threadId: state.threadId ?? "default",
        role: "assistant",
        content: text,
        createdAt: Date.now(),
      });
    }
    if (error) sendHintEl.textContent = error;
    renderChat();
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
      ? "出口：直连可用（⚠ 未配置出口的账号会直连）"
      : "出口：严格 fail-closed";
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
