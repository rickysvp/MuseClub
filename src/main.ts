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
const threadListEl = $<HTMLUListElement>("#thread-list");
const searchEl = $<HTMLInputElement>("#search");
const emptyEl = $<HTMLDivElement>("#empty");
const chatViewEl = $<HTMLElement>("#chat-view");
const aliasEl = $<HTMLHeadingElement>("#chat-alias");
const metaRowEl = $<HTMLDivElement>("#toolbar-meta");
const messagesEl = $<HTMLDivElement>("#messages");
const jumpEl = $<HTMLButtonElement>("#jump-latest");
const promptEl = $<HTMLTextAreaElement>("#prompt");
const composerEl = $<HTMLFormElement>("#composer");
const sendBtn = $<HTMLButtonElement>("#btn-send");
const sendHintEl = $<HTMLSpanElement>("#send-hint");
const pauseBtn = $<HTMLButtonElement>("#btn-pause");
const accountDialog = $<HTMLDialogElement>("#account-dialog");
const accountForm = $<HTMLFormElement>("#account-form");
const formErrorEl = $<HTMLParagraphElement>("#form-error");
const settingsDialog = $<HTMLDialogElement>("#settings-dialog");
const settingsForm = $<HTMLFormElement>("#settings-form");
const loginDialog = $<HTMLDialogElement>("#login-dialog");
const loginForm = $<HTMLFormElement>("#login-form");
const loginStatusEl = $<HTMLParagraphElement>("#login-status");
const loginErrorEl = $<HTMLParagraphElement>("#login-error");
const loginGoBtn = $<HTMLButtonElement>("#btn-login-go");
const editDialog = $<HTMLDialogElement>("#edit-dialog");
const editForm = $<HTMLFormElement>("#edit-form");
const editErrorEl = $<HTMLParagraphElement>("#edit-error");
const editHintEl = $<HTMLParagraphElement>("#edit-hint");
const lightboxEl = $<HTMLDivElement>("#lightbox");
const lightboxImg = $<HTMLImageElement>("#lightbox-img");

const AUTH_LABEL: Record<AuthState, string> = {
  ok: "在线",
  expired: "已过期",
  banned: "已停用",
  unknown: "未校验",
};

const ICON_PAUSE = `<svg class="ico" viewBox="0 0 16 16" aria-hidden="true"><path d="M6 4.2v7.6M10 4.2v7.6"/></svg>`;
const ICON_PLAY = `<svg class="ico" viewBox="0 0 16 16" aria-hidden="true"><path d="M6 4l6 4-6 4z"/></svg>`;

// ---------------------------------------------------------------- 工具

/** 出口只显示 scheme://host:port，不泄露账号密码。 */
function proxyHost(proxyUrl: string): string {
  try {
    const url = new URL(proxyUrl);
    return `${url.protocol.replace(":", "")}://${url.hostname}${url.port ? `:${url.port}` : ""}`;
  } catch {
    return "已配置";
  }
}

function quotaLabel(account: Account): string {
  if (account.quotaTotal && account.quotaTotal > 0) {
    return `额度 ${account.quotaUsed ?? 0}/${account.quotaTotal}`;
  }
  return "额度 —";
}

function quotaPercent(account: Account): number | null {
  if (!account.quotaTotal || account.quotaTotal <= 0) return null;
  return Math.max(0, Math.min(100, Math.round(((account.quotaUsed ?? 0) / account.quotaTotal) * 100)));
}

function initials(alias: string): string {
  const trimmed = alias.trim();
  if (!trimmed) return "?";
  const first = [...trimmed][0] ?? "?";
  return /[a-z]/i.test(first) ? first.toUpperCase() : first;
}

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

// ---------------------------------------------------------------- 外观

const THEME_KEY = "mm.theme";
const systemDark = window.matchMedia("(prefers-color-scheme: dark)");

function applyTheme(): void {
  const choice = localStorage.getItem(THEME_KEY) ?? "system";
  const theme = choice === "system" ? (systemDark.matches ? "dark" : "light") : choice;
  document.documentElement.dataset["theme"] = theme;
}

systemDark.addEventListener("change", applyTheme);

// ---------------------------------------------------------------- 账号栏

function renderSidebar(): void {
  const rows = visibleAccounts();
  listEl.replaceChildren(
    ...rows.map((account) => {
      const li = el("li", `account${account.id === state.selectedId ? " selected" : ""}`);
      li.dataset["id"] = account.id;
      li.setAttribute("role", "option");
      li.setAttribute("aria-selected", String(account.id === state.selectedId));

      const avatar = el("span", "avatar", initials(account.alias));
      const body = el("div", "account-body");
      body.append(el("span", "account-alias", account.alias));
      const egress = account.proxyUrl ? `出口 ${proxyHost(account.proxyUrl)}` : "直连";
      const sub = `${account.paused ? "已暂停 · " : ""}${egress} · cookie ${account.cookieFingerprint ?? "—"}`;
      body.append(el("span", "account-sub", sub));

      const dot = el("span", `status-dot ${account.paused ? "paused" : account.authState}`);
      dot.title = account.paused ? "已暂停" : AUTH_LABEL[account.authState];

      li.append(avatar, body, dot);

      const pct = quotaPercent(account);
      if (pct !== null) {
        const bar = el("span", "quota");
        const fill = el("i");
        fill.style.width = `${pct}%`;
        bar.append(fill);
        li.append(bar);
      }

      li.title = [
        account.alias,
        account.paused ? "已暂停（不发消息、不自动刷状态）" : AUTH_LABEL[account.authState],
        account.proxyUrl ? `出口 ${proxyHost(account.proxyUrl)}` : "直连：请求走本机 IP",
        quotaLabel(account),
        `cookie ${account.cookieFingerprint ?? "—"}`,
      ].join("\n");
      li.addEventListener("click", () => void selectAccount(account.id));
      return li;
    }),
  );

  if (rows.length === 0) {
    listEl.append(
      el(
        "li",
        "account-empty",
        state.accounts.length === 0 ? "还没有账号。左下角登录一个。" : "没有匹配的账号。",
      ),
    );
  }
}

// ---------------------------------------------------------------- 会话栏

function renderThreads(): void {
  const account = selectedAccount();
  if (!account) {
    threadListEl.replaceChildren(el("li", "thread-empty", "先选一个账号。"));
    return;
  }

  const current = state.threadId ?? "default";
  const rows = state.threads;
  const nodes: HTMLElement[] = [];

  // 默认会话固定第一行（本地 default thread）。
  const defaults = [
    { id: "default", title: "默认会话", count: rows.find((t) => t.id === "default")?.messageCount ?? 0 },
  ];
  const merged = [
    ...defaults.map((d) => ({ ...d, badges: [] as string[] })),
    ...rows
      .filter((t) => t.id !== "default")
      .map((t) => ({
        id: t.id,
        title: t.title,
        count: t.messageCount,
        badges: [
          t.isPrimary ? "主" : "",
          t.isThread ? "分支" : "",
          t.pinned ? "置顶" : "",
          t.unread > 0 ? `${t.unread} 未读` : "",
        ].filter(Boolean),
      })),
  ];

  // 当前 thread 不在列表里（刚新建 / 上游刚掉）：兜一行，别让选中态消失。
  if (!merged.some((t) => t.id === current)) {
    merged.unshift({ id: current, title: current === "default" ? "默认会话" : "当前会话", count: 0, badges: [] });
  }

  for (const row of merged) {
    const li = el("li", `thread${row.id === current ? " selected" : ""}`);
    li.dataset["threadId"] = row.id;
    li.setAttribute("role", "option");
    li.setAttribute("aria-selected", String(row.id === current));
    li.title = row.title;

    li.append(el("span", "thread-title", row.title));
    if (row.badges.length > 0) {
      const badges = el("span", "thread-badges");
      for (const text of row.badges) badges.append(el("span", "chip", text));
      li.append(badges);
    }
    li.addEventListener("click", () => void selectThread(row.id));
    nodes.push(li);
  }

  if (state.threadsError) {
    nodes.push(el("li", "thread-empty", `上游会话列表拉取失败：${state.threadsError}`));
  }
  threadListEl.replaceChildren(...nodes);
}

// ---------------------------------------------------------------- 工具条

function renderToolbar(account: Account): void {
  aliasEl.textContent = account.alias;

  const chip = el("span", `chip ${account.proxyUrl ? "accent" : "neutral"}`);
  chip.append(el("i", "dot"));
  chip.append(el("span", "", account.proxyUrl ? `出口 ${proxyHost(account.proxyUrl)}` : "直连"));
  chip.title = account.proxyUrl
    ? `出口已配：请求走 ${proxyHost(account.proxyUrl)}`
    : "直连中：请求从本机 IP 直接发出，未配置出口";

  const meta: HTMLElement[] = [chip];
  if (account.paused) {
    const paused = el("span", "chip neutral", "已暂停");
    paused.title = "暂停后不发送、不自动刷新状态";
    meta.push(paused);
  }
  meta.push(el("span", "meta-text", quotaLabel(account)));
  metaRowEl.replaceChildren(...meta);

  pauseBtn.innerHTML = account.paused ? ICON_PLAY : ICON_PAUSE;
  pauseBtn.title = account.paused ? "启用这个账号" : "暂停这个账号";
  pauseBtn.classList.toggle("active", account.paused);
}

// ---------------------------------------------------------------- 聊天

/** 把正文塞进气泡：认 ``` 代码块，其余按 pre-wrap 纯文本走。 */
function fillBody(target: HTMLElement, text: string): void {
  const parts = text.split("```");
  target.replaceChildren();
  parts.forEach((part, index) => {
    if (index % 2 === 1) {
      const pre = el("pre");
      pre.textContent = part.replace(/^[a-zA-Z0-9+#-]*\n/, "");
      target.append(pre);
    } else if (part) {
      target.append(document.createTextNode(index === 0 ? part : part.replace(/^\n/, "")));
    }
  });
}

function formatSize(bytes?: number): string {
  if (!bytes || bytes <= 0) return "";
  return bytes >= 1024 * 1024 ? `${(bytes / 1024 / 1024).toFixed(1)} MB` : `${Math.round(bytes / 1024)} KB`;
}

function openLightbox(src: string, alt: string): void {
  lightboxImg.src = src;
  lightboxImg.alt = alt;
  lightboxEl.hidden = false;
}

function closeLightbox(): boolean {
  if (lightboxEl.hidden) return false;
  lightboxEl.hidden = true;
  lightboxImg.removeAttribute("src");
  return true;
}

/** 媒体节点：本机缓存路径 → asset 协议 → <img>/<video>。 */
function mediaNode(item: MediaItem): HTMLElement {
  const box = el("div", `media ${item.kind}`);
  const src = item.path ? convertFileSrc(item.path) : null;
  const capBits = [item.name ?? "", formatSize(item.sizeBytes)].filter(Boolean);

  if (src && item.kind === "image") {
    const img = el("img");
    img.src = src;
    img.alt = item.name ?? "图片";
    img.loading = "lazy";
    keepPinned(img, "load");
    img.addEventListener("click", () => openLightbox(src, item.name ?? "图片"));
    box.append(img);
    if (capBits.length > 0) box.append(el("div", "media-cap", capBits.join(" · ")));
    return box;
  }
  if (src && item.kind === "video") {
    const video = el("video");
    video.src = src;
    video.controls = true;
    video.preload = "metadata";
    keepPinned(video, "loadedmetadata");
    box.append(video);
    if (capBits.length > 0) box.append(el("div", "media-cap", capBits.join(" · ")));
    return box;
  }
  if (src && item.kind === "audio") {
    const audio = el("audio");
    audio.src = src;
    audio.controls = true;
    box.append(audio);
    if (capBits.length > 0) box.append(el("div", "media-cap", capBits.join(" · ")));
    return box;
  }
  if (src) {
    const link = el("a", "media-file", `附件 ${item.name ?? item.kind}`);
    link.href = src;
    link.target = "_blank";
    link.rel = "noreferrer";
    box.append(link);
    return box;
  }
  box.append(
    el(
      "span",
      "media-fallback",
      item.error ? `媒体不可用：${item.error}` : `媒体未缓存${item.name ? `：${item.name}` : ""}`,
    ),
  );
  return box;
}

function mediaGrid(items: MediaItem[]): HTMLElement {
  const grid = el("div", "msg-media");
  grid.append(...items.map((item) => mediaNode(item)));
  return grid;
}

function messageNode(role: string, text: string, media?: MediaItem[]): HTMLElement {
  if (role === "user") {
    const wrap = el("div", "msg user");
    const bubble = el("div", "bubble");
    fillBody(bubble, text);
    wrap.append(bubble);
    if (media && media.length > 0) wrap.append(mediaGrid(media));
    return wrap;
  }

  const wrap = el("div", "msg assistant");
  wrap.append(el("span", "msg-mark", "M"));
  const stack = el("div", "msg-stack");
  const body = el("div", "msg-body");
  fillBody(body, text);
  stack.append(body);
  if (media && media.length > 0) stack.append(mediaGrid(media));
  wrap.append(stack);
  return wrap;
}

/** 图片/视频是异步撑高度的：加载完再把视图钉回底部。 */
let pinAfterMediaLoad = false;
let stickToBottom = true;

function atBottom(): boolean {
  return messagesEl.scrollHeight - messagesEl.scrollTop - messagesEl.clientHeight < 120;
}

function scrollBottom(): void {
  messagesEl.scrollTop = messagesEl.scrollHeight;
  stickToBottom = true;
  jumpEl.hidden = true;
}

function keepPinned(target: HTMLElement, event: string): void {
  target.addEventListener(event, () => {
    if (pinAfterMediaLoad && stickToBottom) scrollBottom();
  });
}

function renderChat(): void {
  const account = selectedAccount();
  emptyEl.hidden = Boolean(account);
  chatViewEl.hidden = !account;
  if (!account) return;

  renderToolbar(account);
  renderThreads();
  sendBtn.disabled = !state.sending && account.paused;
  sendBtn.classList.toggle("stop", state.sending);
  sendBtn.textContent = state.sending ? "停止" : "发送";
  if (!state.sending && !sendHintEl.textContent) {
    sendHintEl.textContent = account.proxyUrl
      ? `出口 ${proxyHost(account.proxyUrl)}`
      : "直连 · 请求走本机 IP";
  }

  pinAfterMediaLoad = stickToBottom;
  const nodes = state.messages.map((m) => messageNode(m.role, m.content, m.media ?? undefined));
  if (state.streamingText) {
    const node = messageNode("assistant", state.streamingText);
    node.classList.add("streaming");
    nodes.push(node);
  }
  if (nodes.length === 0) {
    const blank = el("p", "empty-chat");
    blank.textContent =
      state.threadId === null
        ? "还没有消息，发一句试试。"
        : "这个会话在本机还没有记录。这里只显示本机收发过的历史，上游原有的消息不会自动回填。";
    nodes.push(blank);
  }
  messagesEl.replaceChildren(...nodes);
  if (stickToBottom) scrollBottom();
}

function appendDelta(delta: string): void {
  state.streamingText += delta;
  const last = messagesEl.lastElementChild;
  if (last && last.classList.contains("streaming")) {
    const body = last.querySelector(".msg-body");
    if (body) fillBody(body as HTMLElement, state.streamingText);
  } else {
    const node = messageNode("assistant", state.streamingText);
    node.classList.add("streaming");
    messagesEl.append(node);
  }
  if (stickToBottom) scrollBottom();
  else jumpEl.hidden = false;
}

// ---------------------------------------------------------------- 账号操作

async function loadAccounts(): Promise<void> {
  state.accounts = await api.accountList();
  if (!state.selectedId && state.accounts.length > 0) {
    await selectAccount(state.accounts[0]!.id);
  } else {
    renderSidebar();
    renderChat();
  }
}

async function selectAccount(id: string): Promise<void> {
  if (state.selectedId === id && state.messages.length > 0) return;
  state.selectedId = id;
  state.threadId = null;
  state.threads = [];
  state.threadsError = null;
  state.messages = [];
  state.streamingText = "";
  sendHintEl.textContent = "";
  stickToBottom = true;
  renderSidebar();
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
  const next = threadId === "default" ? null : threadId;
  if (next === state.threadId) return;
  state.threadId = next;
  state.streamingText = "";
  stickToBottom = true;
  try {
    state.messages = await api.chatHistory(account.id, next);
  } catch (err) {
    sendHintEl.textContent = String(err);
    state.messages = [];
  }
  renderChat();
  void loadThreads(account.id);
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
    {
      id,
      title: "新会话",
      source: "local",
      messageCount: 0,
      lastAt: Date.now(),
      snippet: "",
      isPrimary: false,
      isThread: false,
      pinned: false,
      unread: 0,
    },
    ...state.threads,
  ];
  state.threadId = id;
  state.messages = [];
  state.streamingText = "";
  sendHintEl.textContent = "";
  stickToBottom = true;
  renderChat();
  promptEl.focus();
}

let editingId: string | null = null;

function setBusy(dialog: HTMLDialogElement, busy: boolean): void {
  const bar = dialog.querySelector<HTMLElement>(".sheet-progress");
  if (bar) bar.hidden = !busy;
  for (const btn of dialog.querySelectorAll<HTMLButtonElement>("button")) btn.disabled = busy;
}

function openLoginSheet(): void {
  loginForm.reset();
  loginErrorEl.hidden = true;
  loginStatusEl.textContent = "点「开始登录」会弹出一个独立窗口，在里面登录 muse.ai 即可。";
  $<HTMLInputElement>("#l-alias").value = `账号 ${state.accounts.length + 1}`;
  loginGoBtn.disabled = false;
  loginDialog.showModal();
  setTimeout(() => $<HTMLInputElement>("#l-alias").select(), 30);
}

function openEditSheet(account: Account): void {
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
  setBusy(editDialog, true);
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
    sendHintEl.textContent = cookie ? "已保存：cookie 已替换，下次发送会重新取凭证" : "已保存";
    renderChat();
  } catch (err) {
    editErrorEl.hidden = false;
    editErrorEl.textContent = String(err);
  } finally {
    setBusy(editDialog, false);
  }
}

async function togglePause(): Promise<void> {
  const account = selectedAccount();
  if (!account) return;
  try {
    const updated = await api.accountPause(account.id, !account.paused);
    upsertAccount(updated);
    sendHintEl.textContent = updated.paused ? "已暂停：不会自动发送，也不刷状态" : "已启用";
    renderChat();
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
    state.threadId = null;
    state.threads = [];
  }
  editDialog.close();
  notify();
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
    if (ev.detail && state.selectedId === id) sendHintEl.textContent = ev.detail;
  } catch (err) {
    if (state.selectedId === id) sendHintEl.textContent = String(err);
  }
}

async function exportBackup(): Promise<void> {
  try {
    const res = await api.exportBackup();
    sendHintEl.textContent = `已导出备份：${res.path}`;
  } catch (err) {
    sendHintEl.textContent = String(err);
  }
}

// ---------------------------------------------------------------- 发送

function autosize(): void {
  promptEl.style.height = "auto";
  // 卡片 72 起、最高 200：textarea 自己占 30..152，剩下的高度给提示行和留白。
  promptEl.style.height = `${Math.min(152, Math.max(30, promptEl.scrollHeight))}px`;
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
  autosize();
  stickToBottom = true;
  sendHintEl.textContent = "";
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

async function cancelTurn(): Promise<void> {
  const turnId = state.turnId;
  state.sending = false;
  state.turnId = null;
  sendHintEl.textContent = "已停止";
  renderChat();
  if (!turnId) return;
  try {
    await api.chatCancel(turnId);
  } catch (err) {
    sendHintEl.textContent = String(err);
  }
}

// ---------------------------------------------------------------- 事件

function wireEvents(): void {
  void events.onChatDelta(({ delta }) => appendDelta(delta));
  void events.onChatDone(({ text, media, error }) => {
    const finish = state.sending;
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
    else if (finish) sendHintEl.textContent = "";
    renderChat();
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

// ---------------------------------------------------------------- 交互

function cycleAccount(step: number): void {
  const rows = visibleAccounts();
  if (rows.length === 0) return;
  const index = rows.findIndex((a) => a.id === state.selectedId);
  const next = rows[(index + step + rows.length) % rows.length];
  if (next) void selectAccount(next.id);
}

function anyDialogOpen(): HTMLDialogElement | null {
  for (const dialog of document.querySelectorAll<HTMLDialogElement>("dialog")) {
    if (dialog.open) return dialog;
  }
  return null;
}

function wireUi(): void {
  searchEl.addEventListener("input", () => {
    state.filter = searchEl.value;
    renderSidebar();
    renderThreads();
  });

  $<HTMLButtonElement>("#btn-login").addEventListener("click", openLoginSheet);
  $<HTMLButtonElement>("#btn-login-empty").addEventListener("click", openLoginSheet);
  $<HTMLButtonElement>("#btn-thread-new").addEventListener("click", newThread);
  $<HTMLButtonElement>("#btn-edit").addEventListener("click", () => {
    const account = selectedAccount();
    if (account) openEditSheet(account);
  });
  pauseBtn.addEventListener("click", () => void togglePause());
  $<HTMLButtonElement>("#btn-status").addEventListener("click", () => {
    const account = selectedAccount();
    if (account) void refreshStatus(account.id);
  });
  $<HTMLButtonElement>("#btn-export").addEventListener("click", () => void exportBackup());

  $<HTMLButtonElement>("#btn-manual").addEventListener("click", () => {
    loginDialog.close();
    accountForm.reset();
    formErrorEl.hidden = true;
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
    setBusy(accountDialog, true);
    void (async () => {
      try {
        const account = await api.accountAdd(alias, cookie, proxyUrl || null);
        upsertAccount(account);
        accountDialog.close();
        await selectAccount(account.id);
      } catch (err) {
        formErrorEl.hidden = false;
        formErrorEl.textContent = String(err);
      } finally {
        setBusy(accountDialog, false);
      }
    })();
  });

  editForm.addEventListener("submit", (ev) => {
    ev.preventDefault();
    void saveEdit();
  });

  $<HTMLButtonElement>("#btn-delete").addEventListener("click", () => {
    const account = state.accounts.find((a) => a.id === editingId);
    if (account) void removeAccount(account);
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
        const bar = loginDialog.querySelector<HTMLElement>(".sheet-progress");
        if (bar) bar.hidden = false;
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
      $<HTMLSelectElement>("#f-theme").value = localStorage.getItem(THEME_KEY) ?? "system";
      $<HTMLInputElement>("#f-poll").value = String(s.pollIntervalMinutes);
      $<HTMLInputElement>("#f-concurrency").value = String(s.globalConcurrency);
      $<HTMLInputElement>("#f-allow-direct").checked = s.allowDirect;
      settingsDialog.showModal();
    })();
  });

  settingsForm.addEventListener("submit", (ev) => {
    ev.preventDefault();
    void (async () => {
      localStorage.setItem(THEME_KEY, $<HTMLSelectElement>("#f-theme").value);
      applyTheme();
      setBusy(settingsDialog, true);
      try {
        await api.settingsSet({
          pollIntervalMinutes: Number($<HTMLInputElement>("#f-poll").value),
          globalConcurrency: Number($<HTMLInputElement>("#f-concurrency").value),
          allowDirect: $<HTMLInputElement>("#f-allow-direct").checked,
        });
        settingsDialog.close();
      } catch (err) {
        sendHintEl.textContent = String(err);
      } finally {
        setBusy(settingsDialog, false);
      }
    })();
  });

  composerEl.addEventListener("submit", (ev) => {
    ev.preventDefault();
    void send();
  });

  sendBtn.addEventListener("click", (ev) => {
    ev.preventDefault();
    if (state.sending) void cancelTurn();
  });

  promptEl.addEventListener("input", autosize);

  messagesEl.addEventListener("scroll", () => {
    stickToBottom = atBottom();
    if (stickToBottom) jumpEl.hidden = true;
  });

  jumpEl.addEventListener("click", () => scrollBottom());

  lightboxEl.addEventListener("click", () => closeLightbox());

  window.addEventListener("keydown", (ev) => {
    const meta = ev.metaKey || ev.ctrlKey;
    const typing =
      ev.target instanceof HTMLElement &&
      (ev.target.tagName === "INPUT" ||
        ev.target.tagName === "TEXTAREA" ||
        ev.target.isContentEditable);

    if (ev.key === "Escape") {
      if (closeLightbox()) {
        ev.preventDefault();
        return;
      }
      const open = anyDialogOpen();
      if (open) {
        // 不用等浏览器默认的 cancel 行为：自己关，键盘／无障碍路径行为一致。
        ev.preventDefault();
        if (open.id === loginDialog.id) void abandonLogin();
        else open.close();
        return;
      }
      if (state.sending) {
        ev.preventDefault();
        void cancelTurn();
      } else if (!typing) {
        promptEl.focus();
      }
      return;
    }

    if (!lightboxEl.hidden && (ev.key === " " || ev.key === "Spacebar")) {
      ev.preventDefault();
      closeLightbox();
      return;
    }

    if (meta && (ev.key === "n" || ev.key === "N")) {
      ev.preventDefault();
      newThread();
      return;
    }
    if (meta && ev.shiftKey && (ev.key === "A" || ev.key === "a")) {
      ev.preventDefault();
      openLoginSheet();
      return;
    }
    if (meta && ev.key === ",") {
      ev.preventDefault();
      $<HTMLButtonElement>("#btn-settings").click();
      return;
    }
    if (meta && (ev.key === "f" || ev.key === "F")) {
      ev.preventDefault();
      searchEl.focus();
      searchEl.select();
      return;
    }
    if (meta && ev.key === "Enter") {
      ev.preventDefault();
      void send();
      return;
    }
    if (meta && /^[1-9]$/.test(ev.key)) {
      const rows = visibleAccounts();
      const target = rows[Number(ev.key) - 1];
      if (target) {
        ev.preventDefault();
        void selectAccount(target.id);
      }
      return;
    }
    if (!typing && (ev.key === "ArrowDown" || ev.key === "ArrowUp")) {
      if (state.accounts.length < 2) return;
      ev.preventDefault();
      cycleAccount(ev.key === "ArrowDown" ? 1 : -1);
    }
  });
}

// ---------------------------------------------------------------- 登录轮询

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
  const bar = loginDialog.querySelector<HTMLElement>(".sheet-progress");
  if (bar) bar.hidden = true;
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
        const bar = loginDialog.querySelector<HTMLElement>(".sheet-progress");
        if (bar) bar.hidden = true;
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
  applyTheme();
  subscribe(() => {
    renderSidebar();
    renderChat();
  });
  wireUi();
  wireEvents();
  await loadAccounts();
  renderSidebar();
  renderChat();
  autosize();
  chromeCompat();
}

/** 让 ⌘F/⌘N 之类的输入框原生行为受到控制（不做浏览器查找条）。 */
function chromeCompat(): void {
  document.addEventListener("selectstart", (ev) => {
    if (ev.target instanceof HTMLElement && ev.target.closest(".msg, input, textarea")) return;
    ev.preventDefault();
  });
}

void boot();
