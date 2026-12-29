import "./styles.css";
import { convertFileSrc } from "@tauri-apps/api/core";
import {
  api,
  events,
  type Account,
  type ApprovalRequest,
  type AuthState,
  type ChatWidget,
  type MediaItem,
  type Message,
  type PermissionStatus,
  type StatusSnapshot,
} from "./api";
import {
  notify,
  selectedAccount,
  state,
  subscribe,
  upsertAccount,
  visibleAccounts,
} from "./state";

const $ = <T extends HTMLElement>(sel: string): T => {
  const el = document.querySelector<T>(sel);
  if (!el) throw new Error(`missing element ${sel}`);
  return el;
};

// ---------------------------------------------------------------- DOM

const accountCountEl = $<HTMLElement>("#account-count");
const accountListEl = $<HTMLDivElement>("#account-list");
const noAccountEl = $<HTMLDivElement>("#no-account");
const permScreenEl = $<HTMLElement>("#perm-screen");
const permAccessEl = $<HTMLElement>("#perm-access");

const searchEl = $<HTMLInputElement>("#search");
const threadListEl = $<HTMLDivElement>("#thread-list");

const emptyEl = $<HTMLDivElement>("#empty");
const chatViewEl = $<HTMLDivElement>("#chat-view");
const titleEl = $<HTMLDivElement>("#chat-title");
const subEl = $<HTMLDivElement>("#chat-sub");
const egressPillEl = $<HTMLDivElement>("#egress-pill");
const egressPillTextEl = $<HTMLSpanElement>("#egress-pill-text");
const statThreadsEl = $<HTMLElement>("#stat-threads");
const statApprovalsEl = $<HTMLElement>("#stat-approvals");
const statSyncEl = $<HTMLElement>("#stat-sync");
const chatScrollEl = $<HTMLDivElement>("#chat-scroll");
const messagesEl = $<HTMLDivElement>("#messages");
const jumpEl = $<HTMLButtonElement>("#jump-latest");
const promptEl = $<HTMLTextAreaElement>("#prompt");
const sendBtn = $<HTMLButtonElement>("#btn-send");
const statusEl = $<HTMLDivElement>("#status-line");
const toastStackEl = $<HTMLDivElement>("#toast-stack");
const roBarEl = $<HTMLDivElement>("#ro-bar");
const roReasonEl = $<HTMLSpanElement>("#ro-reason");
const roGoBtn = $<HTMLButtonElement>("#btn-ro-go");
const parentBtn = $<HTMLButtonElement>("#btn-parent");
const newThreadBtn = $<HTMLButtonElement>("#btn-new-thread");
const sendKbdEl = $<HTMLDivElement>("#send-kbd");
const cboxEl = $<HTMLDivElement>("#cbox");
const pauseBtn = $<HTMLButtonElement>("#btn-pause");

// 账号卡内的额度 / 明细都在 renderAccounts() 里按账号现建：
// 每张卡只读自己那一格 quotaByAccount，切账号就是换读哪一格。
const avatarSrcEl = $<HTMLElement>("#avatar-src");
const avatarFileEl = $<HTMLElement>("#avatar-file");
const avatarNoteEl = $<HTMLElement>("#avatar-note");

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
const loginAllowDirectBtn = $<HTMLButtonElement>(
  "#btn-login-allow-direct",
);
const editDialog = $<HTMLDialogElement>("#edit-dialog");
const editForm = $<HTMLFormElement>("#edit-form");
const editErrorEl = $<HTMLParagraphElement>("#edit-error");
const editHintEl = $<HTMLParagraphElement>("#edit-hint");
const approvalDialog = $<HTMLDialogElement>("#approval-dialog");
const approvalTitleEl = $<HTMLHeadingElement>("#approval-title");
const approvalCountEl = $<HTMLSpanElement>("#approval-count");
const approvalSummaryEl = $<HTMLParagraphElement>("#approval-summary");
const approvalListEl = $<HTMLUListElement>("#approval-list");
const approvalNoteEl = $<HTMLParagraphElement>("#approval-note");
const approvalErrorEl = $<HTMLParagraphElement>("#approval-error");
const approveScopeBtn = $<HTMLButtonElement>("#btn-approve-scope");
const lightboxEl = $<HTMLDivElement>("#lightbox");
const lightboxImg = $<HTMLImageElement>("#lightbox-img");

const AUTH_LABEL: Record<AuthState, string> = {
  ok: "在线",
  expired: "已过期",
  banned: "已停用",
  unknown: "未校验",
};

const ICON_PAUSE = `<svg width="13" height="13" viewBox="0 0 16 16" fill="none" aria-hidden="true"><path d="M6 3.5v9M10 3.5v9" stroke="currentColor" stroke-width="1.5"/></svg>`;
const ICON_PLAY = `<svg width="13" height="13" viewBox="0 0 16 16" fill="none" aria-hidden="true"><path d="M5.5 3.4l7 4.6-7 4.6z" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/></svg>`;

// ---------------------------------------------------------------- 运行期缓存（不落库）

/** 每个账号的额度快照（全部来自上游，拿不到就是 null，不编数）。 */
interface QuotaView {
  percent: number | null;
  text: string | null;
  note: string | null;
  plan: string | null;
  reset: string | null;
  extra: string | null;
}
const quotaByAccount = new Map<string, QuotaView>();
/** 出口公网 IP（本机实测，探测失败就是没有）。 */
const egressIpByAccount = new Map<string, string>();
const egressErrByAccount = new Map<string, string>();
let perms: PermissionStatus | null = null;
let approvals: ApprovalRequest[] = [];
/** 每个账号最近一次「会话列表」同步成功的时间（真实时间戳，不写死）。 */
const threadsSyncedAt = new Map<string, number>();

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

function hhmm(ts?: number | null): string {
  if (!ts) return "—";
  const d = new Date(ts);
  return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

function dayLabel(ts: number): string {
  const d = new Date(ts);
  const now = new Date();
  const same = (a: Date, b: Date): boolean =>
    a.getFullYear() === b.getFullYear() &&
    a.getMonth() === b.getMonth() &&
    a.getDate() === b.getDate();
  // mock 口径：`今天 · 12月24日` / `昨天 · 12月23日` / `12月20日`
  const md = `${d.getMonth() + 1}月${d.getDate()}日`;
  if (same(d, now)) return `今天 · ${md}`;
  const yesterday = new Date(now.getTime() - 86_400_000);
  if (same(d, yesterday)) return `昨天 · ${md}`;
  return md;
}

/**
 * 状态行的「上次同步」：1 小时内说相对时间，超过 1 小时直接给时间戳（更准，不用人换算）。
 * 没同步过就 `—`。
 */
function relSync(ts: number | undefined): string {
  if (!ts) return "—";
  const diff = Date.now() - ts;
  if (diff < 45_000) return "刚刚";
  if (diff < 3_600_000)
    return `${Math.max(1, Math.round(diff / 60_000))} 分钟前`;
  const d = new Date(ts);
  return `${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")} ${hhmm(ts)}`;
}

function formatSize(bytes?: number): string {
  if (!bytes || bytes <= 0) return "";
  return bytes >= 1024 * 1024
    ? `${(bytes / 1024 / 1024).toFixed(1)} MB`
    : `${Math.round(bytes / 1024)} KB`;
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
  const theme =
    choice === "system" ? (systemDark.matches ? "dark" : "light") : choice;
  document.documentElement.dataset["theme"] = theme;
}

systemDark.addEventListener("change", applyTheme);

// ---------------------------------------------------------------- 左栏

/** 头像位：只有真拿到图才画；没有就返回 null（不留方块 / 字母 / 渐变）。 */
function avatarNode(item: Account): HTMLElement | null {
  if (!item.avatarPath) return null;
  const box = el("div", "ava");
  const img = el("img");
  img.alt = "";
  img.draggable = false;
  img.src = convertFileSrc(item.avatarPath);
  img.addEventListener("error", () => box.remove());
  box.append(img);
  return box;
}

/** 右上角 5px 状态点：荧光 = 在线，灰 = 暂停，红 = 失效。 */
function dotNode(item: Account): HTMLElement {
  const dot = el("i", "dot");
  dot.classList.toggle("paused", item.paused);
  dot.classList.toggle("expired", !item.paused && item.authState !== "ok");
  dot.title = item.paused
    ? "已暂停（不发消息、不自动刷状态）"
    : AUTH_LABEL[item.authState];
  return dot;
}

/** 上游重置原文是一整句（「周限额重置时间：12月29日」），卡里只要 `12/29`。 */
function shortDate(raw: string | null | undefined): string | null {
  if (!raw || !raw.trim()) return null;
  const m = /(\d{1,2})\s*[\/月-]\s*(\d{1,2})/.exec(raw);
  return m ? `${Number(m[1])}/${Number(m[2])}` : raw.trim();
}

/** 一张账号卡：额度、出口、套餐都是这张卡自己的，不是「最后探测到的那个账号」的。 */
function accountCard(item: Account, selected: boolean): HTMLElement {
  const quota = quotaByAccount.get(item.id);
  const pct = quota?.percent ?? null;

  const card = el("div", "acct");
  card.dataset["accountId"] = item.id;
  card.setAttribute("role", "option");
  card.setAttribute("aria-selected", selected ? "true" : "false");
  card.classList.toggle("on", selected);

  // 第一行：名字 + 5px 绿点（3px 光晕）+ 右上本账号额度
  const r1 = el("div", "r1");
  const ava = avatarNode(item);
  if (ava) r1.append(ava);
  r1.append(el("div", "nm", item.alias), dotNode(item));
  const q = el("div", "quota num");
  if (pct === null) {
    q.textContent = "—";
  } else {
    q.append(document.createTextNode(String(pct)));
    q.append(el("em", "", "%"));
  }
  q.title =
    pct === null
      ? (quota?.note ?? "上游没有返回额度字段（设置 sheet 里有具体原因）")
      : [
          `${item.alias} · 上游已用 ${pct}%`,
          quota?.plan,
          quota?.reset ? `重置 ${quota.reset}` : null,
          quota?.extra,
          quota?.note,
        ]
          .filter(Boolean)
          .join("\n");
  r1.append(q);
  card.append(r1);

  // 3px 满宽额度条：没有百分比就不画（不留空进度条、不写 0%）
  if (pct !== null) {
    const meter = el("div", "meter");
    const fill = el("i");
    fill.style.width = `${Math.min(100, Math.max(1, pct))}%`;
    meter.append(fill);
    meter.title = `${item.alias} 已用 ${pct}%`;
    card.append(meter);
  }

  // 第二行：直连/代理 + 实测出口 IP + 编辑
  const r2 = el("div", "r2");
  const ip = el("span", "ip", egressIpByAccount.get(item.id) ?? "—");
  ip.title =
    egressErrByAccount.get(item.id) ??
    (item.proxyUrl
      ? `出口 ${proxyHost(item.proxyUrl)}`
      : "直连 · 请求从本机 IP 发出");
  const edit = el("a", "ed", "编辑");
  edit.href = "#";
  edit.dataset["act"] = "egress";
  edit.title = item.proxyUrl
    ? `出口已配：${proxyHost(item.proxyUrl)}，点「编辑」改`
    : "直连：请求从本机 IP 直接发出，点「编辑」配代理";
  r2.append(el("span", "tag", item.proxyUrl ? "代理" : "直连"), ip, edit);
  card.append(r2);

  // 第三行：套餐 · 重置日
  const r3 = el("div", "r3");
  r3.append(el("span", "", quota?.plan ?? "—"));
  const day = shortDate(quota?.reset);
  if (day) {
    r3.append(el("span", "", "·"), el("b", "", `${day} 重置`));
  }
  card.append(r3);

  card.title = [
    item.alias,
    item.paused
      ? "已暂停（不发消息、不自动刷状态）"
      : AUTH_LABEL[item.authState],
    pct === null ? "额度：上游未给" : `额度：已用 ${pct}%`,
    item.proxyUrl ? `出口 ${proxyHost(item.proxyUrl)}` : "直连：请求走本机 IP",
    item.avatarPath ? "头像：本机真实头像" : "头像：未取到（什么都不画）",
    `cookie ${item.cookieFingerprint ?? "—"}`,
  ].join("\n");
  card.addEventListener("click", () => void selectAccount(item.id));
  return card;
}

/**
 * 侧栏状态三行：全部是真实值。
 * 会话 = threads 条数、待审批 = approvals 条数、上次同步 = 该账号最近一次会话列表同步时间。
 * 没有就 `—`，不写死数字。
 */
function paintStats(): void {
  const account = selectedAccount();
  if (!account) {
    statThreadsEl.textContent = "—";
    statApprovalsEl.textContent = "—";
    statSyncEl.textContent = "—";
    return;
  }
  // 会话数只在"这个账号真的同步成功过"之后才报；没同步过就是 —，不许拿 0 冒充。
  // 上游只拿到真子集（某页失败 / 撞上限）时显示 `N+`，不假装它就是全部。
  const syncedAt = threadsSyncedAt.get(account.id);
  statThreadsEl.textContent = syncedAt
    ? `${state.threads.length}${state.threadsTruncated ? "+" : ""}`
    : "—";
  statApprovalsEl.textContent = String(approvals.length);
  statSyncEl.textContent = relSync(syncedAt);
}

function renderAccounts(): void {
  const account = selectedAccount();
  const count = state.accounts.length;
  accountCountEl.textContent = String(count).padStart(2, "0");
  noAccountEl.hidden = count > 0;

  accountListEl.replaceChildren(
    ...state.accounts.map((item) => accountCard(item, item.id === account?.id)),
  );
  paintStats();
}

/** 用这个账号自己的出口请求公网 IP 回显；失败保持 `—`，不猜。 */
async function loadEgress(id: string): Promise<void> {
  try {
    const res = await api.egressIp(id);
    if (res.ip) {
      egressIpByAccount.set(id, res.ip);
      egressErrByAccount.delete(id);
    } else {
      egressIpByAccount.delete(id);
      egressErrByAccount.set(id, res.error ?? "探测失败");
    }
  } catch (err) {
    egressIpByAccount.delete(id);
    egressErrByAccount.set(id, String(err));
  }
  renderAccounts();
}

function renderPerms(): void {
  const paint = (node: HTMLElement, granted: boolean | null): void => {
    node.classList.toggle("on", granted === true);
    node.classList.toggle("off", granted !== true);
    node.textContent = granted === null ? "—" : granted ? "已授权" : "未授权";
  };
  paint(permScreenEl, perms ? perms.screenRecording : null);
  paint(permAccessEl, perms ? perms.accessibility : null);
}

async function loadPerms(): Promise<void> {
  try {
    perms = await api.permStatus();
  } catch (err) {
    console.error("perm_status failed", err);
  }
  renderPerms();
}

async function requestPerm(kind: "screen" | "accessibility"): Promise<void> {
  permScreenEl.title = "去系统设置授权";
  try {
    await api.permRequest(kind);
  } catch (err) {
    hintError(String(err));
  }
  window.setTimeout(() => void loadPerms(), 1500);
}

// ---------------------------------------------------------------- 中栏

function renderThreads(): void {
  const account = selectedAccount();
  if (!account) {
    threadListEl.replaceChildren(el("div", "tip", "先登录一个账号。"));
    return;
  }

  const current = state.threadId ?? "default";
  const q = state.filter.trim().toLowerCase();
  const rows = state.threads;

  type Row = {
    id: string;
    title: string;
    count: number;
    isThread: boolean;
    primary: boolean;
    unread: number;
    archived: boolean;
  };

  const merged: Row[] = [
    {
      id: "default",
      title: "默认会话",
      count: rows.find((t) => t.id === "default")?.messageCount ?? 0,
      isThread: false,
      primary: false,
      unread: 0,
      archived: false,
    },
    ...rows
      .filter((t) => t.id !== "default")
      .map((t) => ({
        id: t.id,
        title: t.title,
        count: t.messageCount,
        isThread: t.isThread,
        primary: t.isPrimary,
        unread: t.unread,
        archived: t.archived,
      })),
  ];

  if (!merged.some((t) => t.id === current)) {
    merged.unshift({
      id: current,
      title: current === "default" ? "默认会话" : "当前会话",
      count: 0,
      isThread: false,
      primary: false,
      unread: 0,
      archived: false,
    });
  }

  const visible = q
    ? merged.filter(
        (t) => t.id === current || t.title.toLowerCase().includes(q),
      )
    : merged;

  const nodes: HTMLElement[] = visible.map((row) => {
    const node = el(
      "div",
      `th${row.id === current ? " on" : ""}${row.isThread ? " branch" : ""}${
        row.archived ? " archive" : ""
      }`,
    );
    node.dataset["threadId"] = row.id;
    node.setAttribute("role", "option");
    node.setAttribute("aria-selected", String(row.id === current));
    node.title = row.title;
    node.append(el("span", "t", row.title));
    // 主 / 分支 只做一次性标记，不重复上游已给的语义。
    if (row.primary) node.append(el("span", "badge", "主"));
    if (row.isThread) node.append(el("span", "badge", "分支"));
    if (row.archived) node.append(el("span", "badge", "归档"));
    if (row.unread > 0)
      node.append(el("span", "unread num", String(row.unread)));
    else if (row.id === "default" && row.count > 0)
      node.append(el("span", "badge num", String(row.count)));
    node.addEventListener("click", () => void selectThread(row.id));
    return node;
  });

  if (state.threadsError) {
    nodes.push(el("div", "tip", `上游会话列表拉取失败：${state.threadsError}`));
  }
  if (state.threadsTruncated) {
    nodes.push(
      el(
        "div",
        "tip",
        "会话没拉全（上游只返回了一部分），点「同步会话」重试。",
      ),
    );
  }
  if (visible.length === 0) {
    nodes.push(el("div", "tip", "没有匹配的会话。"));
  }
  threadListEl.replaceChildren(...nodes);
  paintStats();
}

// ---------------------------------------------------------------- 工具条

function currentThreadTitle(): string {
  const id = state.threadId ?? "default";
  if (id === "default") return "默认会话";
  return state.threads.find((t) => t.id === id)?.title ?? "当前会话";
}

function currentThreadCount(): number {
  const id = state.threadId ?? "default";
  if (state.messages.length > 0) return state.messages.length;
  return state.threads.find((t) => t.id === id)?.messageCount ?? 0;
}

function renderToolbar(account: Account): void {
  titleEl.textContent = currentThreadTitle();
  subEl.textContent = `${currentThreadCount()} 条`;

  // 顶栏出口胶囊：`直连 · 14.187.39.57` —— IP 是本机实测值，没探到就是 `—`
  const proxied = Boolean(account.proxyUrl);
  const ip = egressIpByAccount.get(account.id) ?? "—";
  egressPillEl.classList.toggle("proxied", proxied);
  egressPillTextEl.textContent = `${proxied ? proxyHost(account.proxyUrl ?? "") : "直连"} · ${ip}`;
  egressPillEl.title = proxied
    ? `出口：请求走 ${proxyHost(account.proxyUrl ?? "")}（IP ${ip}）`
    : `直连：请求从本机 IP 直接发出，出口 IP ${ip}${
        egressErrByAccount.get(account.id)
          ? `（探测：${egressErrByAccount.get(account.id)}）`
          : ""
      }`;

  pauseBtn.innerHTML = account.paused ? ICON_PLAY : ICON_PAUSE;
  pauseBtn.title = account.paused ? "启用这个账号" : "暂停这个账号";
  pauseBtn.classList.toggle("on", account.paused);
}

// ---------------------------------------------------------------- 聊天

/** 把正文塞进气泡：认 ``` 代码块，其余按段落纯文本走。 */
/** 上游把卡片位置写成 `[[hatch_widget:widget-…]]` 占位，正文里不显示它。 */
function stripWidgetMarkers(text: string): string {
  return text
    .replace(/\[\[hatch_widget:[^\]]*\]\]/g, "")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}

/** 消息里的选项卡：点一下就按那个选项发一条。 */
function widgetNode(widgets: ChatWidget[]): HTMLElement {
  const box = el("div", "chips");
  for (const widget of widgets) {
    if (widget.text && widget.options.length === 0) {
      box.append(el("div", "chips-title", widget.text));
      continue;
    }
    for (const option of widget.options) {
      const chip = el("button", "chip", option);
      chip.type = "button";
      chip.title = option;
      chip.addEventListener("click", () => {
        if (state.sending) return;
        promptEl.value = option;
        autosize();
        promptEl.focus();
        void send();
      });
      box.append(chip);
    }
  }
  return box;
}

function fillBody(target: HTMLElement, text: string): void {
  const parts = text.split("```");
  target.replaceChildren();
  parts.forEach((part, index) => {
    if (index % 2 === 1) {
      const pre = el("pre");
      pre.textContent = part.replace(/^[a-zA-Z0-9+#-]*\n/, "");
      target.append(pre);
    } else if (part.trim()) {
      const chunk = index === 0 ? part : part.replace(/^\n/, "");
      for (const para of chunk.split(/\n{2,}/)) {
        if (para.trim()) target.append(el("p", "", para.trim()));
      }
    }
  });
  if (target.childElementCount === 0) target.append(el("p", "", text));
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

/** 视频/音频：asset 协议在 WKWebView 里拿不到时长、只出黑屏，改走 IPC 取字节做 blob。 */
const blobUrls = new Map<string, string>();
async function blobSrc(path: string): Promise<string> {
  const hit = blobUrls.get(path);
  if (hit) return hit;
  const buf = await api.mediaBytes(path);
  const url = URL.createObjectURL(new Blob([buf]));
  blobUrls.set(path, url);
  return url;
}

/** 媒体节点：本机缓存路径 → asset 协议 → 300px 图卡 + 等宽 caption（v7）。 */
function mediaNode(item: MediaItem): HTMLElement {
  const src = item.path ? convertFileSrc(item.path) : null;
  const name = item.name ?? "";
  const size = formatSize(item.sizeBytes);
  const holder = el("div", "media-item");

  // mock 口径：`name · 659 KB · 1600×1600` 一整行等宽小字
  const caption = (label: string): HTMLElement =>
    el("div", "imgcap", [label, size].filter(Boolean).join(" · "));

  const card = (): HTMLElement => el("div", "imgcard");

  if (src && item.kind === "image") {
    const box = card();
    const img = el("img");
    img.src = src;
    img.alt = name || "图片";
    img.loading = "lazy";
    const cap = caption(name || "图片");
    img.addEventListener("load", () => {
      cap.textContent = [
        name || "图片",
        size,
        `${img.naturalWidth}×${img.naturalHeight}`,
      ]
        .filter(Boolean)
        .join(" · ");
      if (pinAfterMediaLoad && stickToBottom) scrollBottom();
    });
    img.addEventListener("click", () => openLightbox(src, name || "图片"));
    box.append(img);
    holder.append(box, cap);
    return holder;
  }

  if (src && item.kind === "video") {
    const box = card();
    const video = el("video");
    video.controls = true;
    video.preload = "metadata";
    video.playsInline = true;
    video.addEventListener("loadedmetadata", () => {
      const dur = Number.isFinite(video.duration)
        ? `${video.duration.toFixed(1)}s`
        : "";
      if (dur)
        holder.querySelector(".imgcap")!.textContent = [
          name || "视频",
          size,
          dur,
        ]
          .filter(Boolean)
          .join(" · ");
      if (pinAfterMediaLoad && stickToBottom) scrollBottom();
    });
    box.append(video);
    holder.append(box, caption(name || "视频"));
    if (item.path) {
      void blobSrc(item.path)
        .then((url) => {
          video.src = url;
        })
        .catch((err) => console.error("video blob failed", err));
    }
    return holder;
  }

  if (src && item.kind === "audio") {
    const box = card();
    const audio = el("audio");
    audio.controls = true;
    audio.style.width = "100%";
    audio.style.display = "block";
    audio.style.padding = "8px";
    box.append(audio);
    holder.append(box, caption(name || "音频"));
    if (item.path) {
      void blobSrc(item.path)
        .then((url) => {
          audio.src = url;
        })
        .catch((err) => console.error("audio blob failed", err));
    }
    return holder;
  }

  if (src) {
    const link = el("a", "media-link", `附件 · ${name || item.kind}`);
    link.href = src;
    link.target = "_blank";
    link.rel = "noreferrer";
    holder.append(link);
    return holder;
  }

  holder.append(
    el(
      "span",
      "media-missing",
      item.error
        ? `媒体不可用：${item.error}`
        : `媒体未缓存${name ? `：${name}` : ""}`,
    ),
  );
  return holder;
}

function mediaNodes(items: MediaItem[]): HTMLElement[] {
  return items.map((item) => mediaNode(item));
}

function messageNode(msg: Message, alias: string): HTMLElement {
  const { role, media } = msg;
  const text = stripWidgetMarkers(msg.content ?? "");
  const widgets = msg.widgets ?? [];
  const createdAt = msg.createdAt;
  const hasMedia = Boolean(media && media.length > 0);

  if (role === "user") {
    const wrap = el("div", "turn me");
    const bubble = el("div", "bub");
    fillBody(bubble, text);
    wrap.append(bubble);
    if (hasMedia) {
      const row = el("div", "media-row");
      row.append(...mediaNodes(media ?? []));
      wrap.append(row);
    }
    wrap.append(el("div", "tm num", hhmm(createdAt)));
    // 投递状态：pending 一行「发送中…」，failed 一行「未送达 · 重试」。
    // 两条都是 9.5px 小字，挂在气泡下面，不抢消息本身的阅读。
    if (msg.state === "pending") {
      wrap.append(el("div", "pend", "发送中…"));
    } else if (msg.state === "failed") {
      const line = el("div", "fail");
      line.append(el("span", "", "未送达 ·"));
      const retry = el("button", "retry", "重试");
      retry.type = "button";
      retry.dataset["retry"] = msg.id;
      retry.title = "把这条消息原样再发一次";
      line.append(retry);
      wrap.append(line);
    }
    return wrap;
  }

  // assistant：4px 荧光方块 + MUSE（大写、字距）+ 等宽时间一行头，正文不上气泡
  const wrap = el("div", "turn ai");
  const head = el("div", "who");
  head.append(
    el("div", "sq"),
    el("div", "nm", alias),
    el("div", "tm num", hhmm(createdAt)),
  );
  const body = el("div", "txt");
  fillBody(body, text);
  wrap.append(head, body);
  if (hasMedia) wrap.append(...mediaNodes(media ?? []));
  if (widgets.length > 0) wrap.append(widgetNode(widgets));
  return wrap;
}

/** 流式占位/本地临时消息：只用来渲染，不落库。 */
function draftMessage(
  role: "user" | "assistant",
  content: string,
  state_?: Message["state"],
): Message {
  return {
    id: `tmp-${Date.now()}`,
    accountId: state.selectedId ?? "",
    threadId: state.threadId ?? "default",
    role,
    content,
    createdAt: Date.now(),
    state: state_,
  };
}

/**
 * 当前会话的可发性。默认会话是我们自己的库，永远可发；
 * 上游会话看它自己的 `can_send_messages`。
 */
function readOnlyInfo(): { on: boolean; reason: string } {
  const id = state.threadId ?? "default";
  const row = state.threads.find((t) => t.id === id);
  if (!row || row.canSendMessages) return { on: false, reason: "" };
  return { on: true, reason: row.readOnlyReason ?? "" };
}

/** 只读会话的出路：主会话（is_primary 可发）→ 任一可发会话 → 本地默认会话。 */
function mainSessionTarget(): string | null {
  const sendable = state.threads.filter(
    (t) => t.id !== "default" && t.canSendMessages && !t.archived,
  );
  const primary = sendable.find((t) => t.isPrimary);
  if (primary) return primary.id;
  if (sendable.length > 0) return sendable[0]!.id;
  return state.threads.some((t) => t.id === "default") ? "default" : null;
}

function mainSessionTitle(id: string): string {
  if (id === "default") return "默认会话";
  return state.threads.find((t) => t.id === id)?.title ?? id;
}

let pinAfterMediaLoad = false;
let stickToBottom = true;

function atBottom(): boolean {
  return (
    chatScrollEl.scrollHeight -
      chatScrollEl.scrollTop -
      chatScrollEl.clientHeight <
    120
  );
}

function scrollBottom(): void {
  chatScrollEl.scrollTop = chatScrollEl.scrollHeight;
  stickToBottom = true;
  jumpEl.hidden = true;
}

function renderChat(): void {
  const account = selectedAccount();
  emptyEl.hidden = Boolean(account);
  chatViewEl.hidden = !account;
  renderAccounts();
  if (!account) {
    threadListEl.replaceChildren(el("div", "tip", "先登录一个账号。"));
    return;
  }

  renderToolbar(account);
  renderThreads();

  const paused = account.paused;
  const ro = readOnlyInfo();
  sendBtn.disabled = ro.on || (!state.sending && paused);
  sendBtn.classList.toggle("stop", state.sending);
  sendBtn.classList.toggle("ro", ro.on);
  sendBtn.title = ro.on
    ? "此会话只读"
    : state.sending
      ? "停止（Esc）"
      : "发送（⏎）";

  // 只读会话：输入框不进可输入态，原因照上游给的原样写在底行。
  const reason = ro.reason ? ro.reason : "上游把这个会话标为只读（view-only）";
  cboxEl.classList.toggle("ro", ro.on);
  if (promptEl.readOnly !== ro.on) promptEl.readOnly = ro.on;
  promptEl.placeholder = ro.on ? "此会话只读" : "问点什么…";
  if (ro.on && promptEl.value) {
    promptEl.value = "";
    autosize();
  }
  if (ro.on) {
    sendKbdEl.textContent = reason;
  } else {
    sendKbdEl.replaceChildren(
      el("b", "", "⏎"),
      document.createTextNode(" 发送 · "),
      el("b", "", "⇧⏎"),
      document.createTextNode(" 换行"),
    );
  }
  roBarEl.hidden = !ro.on;
  if (ro.on) {
    roReasonEl.textContent = ro.reason ? `· ${ro.reason}` : "· view-only";
    const target = mainSessionTarget();
    roGoBtn.textContent = target
      ? `回复请到主会话${target === "default" ? "" : `：${mainSessionTitle(target)}`} →`
      : "新建会话 →";
    parentBtn.hidden = target === null;
    parentBtn.title = target
      ? `在主会话继续：${mainSessionTitle(target)}`
      : "在主会话继续";
    newThreadBtn.hidden = target !== null;
  } else {
    parentBtn.hidden = true;
    newThreadBtn.hidden = true;
  }
  pinAfterMediaLoad = stickToBottom;
  const nodes: HTMLElement[] = [];
  let lastDay = "";
  for (const msg of state.messages) {
    const day = new Date(msg.createdAt).toDateString();
    if (day !== lastDay) {
      lastDay = day;
      const divider = el("div", "day");
      divider.append(el("span", "", dayLabel(msg.createdAt)));
      nodes.push(divider);
    }
    nodes.push(messageNode(msg, account.alias));
  }

  if (state.streamingText) {
    const live = messageNode(
      draftMessage("assistant", state.streamingText),
      account.alias,
    );
    const body = live.querySelector(".txt");
    if (body) body.classList.add("caret");
    nodes.push(live);
  }

  if (nodes.length === 0) {
    const blank = el("p", "chat-empty");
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
  const body = last?.classList.contains("turn")
    ? last.querySelector(".txt")
    : null;
  if (body) {
    fillBody(body as HTMLElement, state.streamingText);
    body.classList.add("caret");
  } else {
    const node = messageNode(
      draftMessage("assistant", state.streamingText),
      selectedAccount()?.alias ?? "Muse",
    );
    node.querySelector(".txt")?.classList.add("caret");
    messagesEl.append(node);
  }
  if (stickToBottom) scrollBottom();
  else jumpEl.hidden = false;
}

// ---------------------------------------------------------------- 账号操作

/**
 * 启动先把后端内存表里每个账号各自的额度捞回来：一次 IPC 拿全量，按 accountId 对齐，
 * 谁的值写谁的卡，绝不拿最后探测到的那个账号去铺满所有行。
 */
async function seedQuotaStates(): Promise<void> {
  try {
    const states = await api.quotaStates();
    for (const item of states) {
      const prev = quotaByAccount.get(item.accountId);
      // 已经有实时真值就不被内存/落库的旧值覆盖（避免回退成上一次的百分比）。
      if (prev?.percent != null) continue;
      if (item.percent === null && !item.tier && !item.resetsAt) continue;
      quotaByAccount.set(item.accountId, {
        percent: item.percent,
        text: null,
        note: item.note,
        plan: item.tier,
        reset: item.resetsAt,
        extra: null,
      });
    }
    renderAccounts();
  } catch (err) {
    console.error("quota_states failed", err);
  }
}

async function loadAccounts(): Promise<void> {
  await seedQuotaStates();
  state.accounts = await api.accountList();
  for (const account of state.accounts) {
    void loadEgress(account.id);
    void refreshQuota(account.id);
    void ensureAvatar(account.id);
  }
  if (!state.selectedId && state.accounts.length > 0) {
    await selectAccount(state.accounts[0]!.id);
  } else {
    renderChat();
  }
}

async function selectAccount(id: string): Promise<void> {
  if (state.selectedId === id && state.messages.length > 0) return;
  state.selectedId = id;
  state.threadId = null;
  state.threads = [];
  state.threadsError = null;
  state.threadsTruncated = false;
  state.messages = [];
  state.streamingText = "";
  clearHint();
  stickToBottom = true;
  renderChat();
  try {
    state.messages = await api.chatHistory(id, null);
  } catch (err) {
    console.error("chat_history failed", err);
  }
  renderChat();
  void syncMessages(id, null);
  void loadThreads(id);
  void loadEgress(id);
  void refreshQuota(id);
  void ensureAvatar(id);
  void refreshApprovals(id);
}

/** 会话列表：本地的立刻有，上游的（Noise 一元请求）慢一点，回来再刷一次。 */
async function loadThreads(id: string, force = false): Promise<void> {
  try {
    const res = await api.threadList(id, force);
    if (state.selectedId !== id) return;
    state.threads = res.threads;
    state.threadsError = res.upstreamError;
    state.threadsTruncated = res.truncated;
    // 只有真拿到列表才算一次同步（失败不刷新「上次同步」时间）
    if (!res.upstreamError) threadsSyncedAt.set(id, Date.now());
  } catch (err) {
    state.threadsError = String(err);
    state.threadsTruncated = false;
  }
  renderThreads();
  // 会话的可发性变了（比如刚拿到只读标记）就得重画 composer，不然输入框还开着。
  if (state.selectedId === id) renderChat();
  // 冷启动时额度探测和「全量会话」抢同一把账号锁 + 全局探测闸门：一次真值探测要
  // 拉页面再打订阅 action（20~30s），前端那几次重试常常整段撞在窗口里，额度就
  // 永久停在 `—`。这里改成「没拿到就每 10s 再来一次」的收敛式补取，拿到即停。
  ensureQuota(id);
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
    hintError(String(err));
    state.messages = [];
  }
  renderChat();
  void syncMessages(account.id, next);
  void loadThreads(account.id);
}

function newThread(): void {
  const account = selectedAccount();
  if (!account) return;
  if (state.sending) {
    hint("等这一轮结束再开新会话");
    return;
  }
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
      archived: false,
      // 本地新建的会话是我们自己的库，能写；上游元信息一律没有。
      canSendMessages: true,
      readOnlyReason: null,
      channel: null,
      peerMuse: null,
    },
    ...state.threads,
  ];
  state.threadId = id;
  state.messages = [];
  state.streamingText = "";
  clearHint();
  stickToBottom = true;
  renderChat();
  promptEl.focus();
}

/**
 * 状态行：composer 上方**同一列里的普通一行**（9.5px）。
 *
 * v9 之前这里是浮在 composer 上的 toast，上游 409 的原始 JSON 正好压在输入框上，
 * 既看不清也挡操作。现在只占这一行，错误用 `--down`，永远不盖输入框。
 */
let statusTimer: number | null = null;

function statusLine(text: string, kind: "info" | "err"): void {
  statusEl.textContent = text;
  statusEl.classList.toggle("err", kind === "err");
  statusEl.hidden = false;
  if (statusTimer !== null) window.clearTimeout(statusTimer);
  statusTimer = window.setTimeout(
    () => {
      statusEl.hidden = true;
      statusEl.textContent = "";
      statusTimer = null;
    },
    kind === "err" ? 14_000 : 6_000,
  );
}

/** 普通提示（已停止 / 已同步…）。 */
function hint(text: string): void {
  statusLine(text, "info");
}

/** 失败提示：红色一行，不遮输入框。 */
function hintError(text: string): void {
  statusLine(text, "err");
}

function clearHint(): void {
  if (statusTimer !== null) {
    window.clearTimeout(statusTimer);
    statusTimer = null;
  }
  statusEl.textContent = "";
  statusEl.hidden = true;
}

// ---------------------------------------------------------------- toast

type ToastKind = "pending" | "ok" | "err";

let liveToast: HTMLElement | null = null;
/// 会话级"正在回包"的序号：回包结束了就别再让慢握手提示顶掉结果。
let deciding = 0;
/// dev 自检注入的那条示例审批：上游没有它，别让后台轮询把它冲掉。
let demoPinned = false;
let liveToastTimer: number | null = null;

/**
 * 右下角一条会变的提示：网络动作先给"在进行"，回包后当场改成"成功/失败"。
 * 同一时刻只留一条，免得连着点几下堆成一堵墙。
 */
function toast(kind: ToastKind, title: string, detail?: string): void {
  if (!liveToast) {
    liveToast = el("div", "toast");
    toastStackEl.append(liveToast);
  }
  const node = liveToast;
  node.className = `toast ${kind}`;
  const body = el("div", "toast-body");
  body.append(el("div", "toast-title", title));
  if (detail) body.append(el("div", "toast-detail", detail));
  node.replaceChildren(
    el("span", "toast-icon", kind === "ok" ? "✓" : kind === "err" ? "!" : "…"),
    body,
  );
  node.classList.remove("in");
  void node.offsetWidth;
  node.classList.add("in");
  if (liveToastTimer !== null) window.clearTimeout(liveToastTimer);
  liveToastTimer = window.setTimeout(
    () => {
      node.classList.remove("in");
      liveToastTimer = window.setTimeout(() => {
        node.remove();
        liveToast = null;
      }, 200);
    },
    kind === "pending" ? 30_000 : kind === "err" ? 12_000 : 6_000,
  );
}

let editingId: string | null = null;

function setBusy(dialog: HTMLDialogElement, busy: boolean): void {
  const bar = dialog.querySelector<HTMLElement>(".sheet-progress");
  if (bar) bar.hidden = !busy;
  for (const btn of dialog.querySelectorAll<HTMLButtonElement>("button"))
    btn.disabled = busy;
}

function openLoginSheet(): void {
  loginForm.reset();
  loginErrorEl.hidden = true;
  loginAllowDirectBtn.hidden = true;
  loginAllowDirectBtn.disabled = false;
  loginStatusEl.textContent =
    "点「开始登录」会弹出一个独立窗口，在里面登录 muse.ai 即可。";
  $<HTMLInputElement>("#l-alias").value = `账号 ${state.accounts.length + 1}`;
  loginGoBtn.disabled = false;
  loginDialog.showModal();
  setTimeout(() => $<HTMLInputElement>("#l-alias").select(), 30);
}

function openEditSheet(account: Account): void {
  editingId = account.id;
  $<HTMLHeadingElement>("#edit-title").textContent =
    `编辑账号 · ${account.alias}`;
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
    hint(cookie ? "已保存：cookie 已替换，下次发送会重新取凭证" : "已保存");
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
    hint(updated.paused ? "已暂停：不会自动发送，也不刷状态" : "已启用");
  } catch (err) {
    hintError(String(err));
  }
}

async function removeAccount(account: Account): Promise<void> {
  if (!window.confirm(`删除账号「${account.alias}」？本地会话历史一并删除。`))
    return;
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

function storeQuota(ev: StatusSnapshot): void {
  const prev = quotaByAccount.get(ev.accountId);
  // 已经拿到过真值：后续空手而归（上游瞬时失败 / 超时）不覆盖，避免闪成 N/A。
  if (ev.quotaPercent === null && prev?.percent != null) return;
  const has =
    ev.quotaPercent !== null || ev.quotaText !== null || ev.quotaNote !== null;
  if (!has) {
    if (ev.authState === "ok") return;
    quotaByAccount.delete(ev.accountId);
    return;
  }
  quotaByAccount.set(ev.accountId, {
    percent: ev.quotaPercent,
    text: ev.quotaText,
    note: ev.quotaNote,
    plan: ev.quotaPlan,
    reset: ev.quotaReset,
    extra: ev.quotaExtra,
  });
  const dlg = document.getElementById(
    "settings-dialog",
  ) as HTMLDialogElement | null;
  if (dlg?.open && selectedAccount()?.id === ev.accountId)
    void fillQuotaSheet(false);
}

/**
 * 刷状态的容错：额度那条链路要扫 240 个 chunk，慢的时候十几秒；再加一层超时重试，
 * 免得一次回执丢了就一直停在「额度 N/A」。
 */
async function statusRefreshWithRetry(id: string): Promise<StatusSnapshot> {
  const attempt = (ms: number) =>
    Promise.race([
      api.statusRefresh(id),
      new Promise<never>((_, reject) =>
        setTimeout(
          () => reject(new Error(`status_refresh 超过 ${ms / 1000}s 没回`)),
          ms,
        ),
      ),
    ]);
  try {
    return await attempt(15_000);
  } catch {
    return await attempt(20_000);
  }
}

/**
 * 同一账号的额度刷新只跑一份：启动时 loadAccounts 与 selectAccount 都会触发，
 * 叠成两三个并发 invoke 会互相拖住，反而十几秒都拿不到（以前就是「额度 N/A」的真凶之一）。
 */
const quotaInflight = new Map<string, Promise<void>>();

/** 额度还没落地的账号：每 10s 补探一次（最多 6 轮），拿到真值就停 —— 不编数、不放弃。 */
const quotaRetryTimers = new Map<string, number>();

function ensureQuota(id: string, rounds = 6): void {
  if (quotaByAccount.get(id)?.percent != null) return;
  if (quotaRetryTimers.has(id)) return;
  const tick = (left: number): void => {
    if (left <= 0 || quotaByAccount.get(id)?.percent != null) {
      const timer = quotaRetryTimers.get(id);
      if (timer !== undefined) window.clearTimeout(timer);
      quotaRetryTimers.delete(id);
      return;
    }
    void refreshQuota(id);
    const timer = window.setTimeout(() => tick(left - 1), 10_000);
    quotaRetryTimers.set(id, timer);
  };
  tick(rounds);
}

function refreshQuota(id: string): Promise<void> {
  const running = quotaInflight.get(id);
  if (running) return running;
  const task = doRefreshQuota(id).finally(() => quotaInflight.delete(id));
  quotaInflight.set(id, task);
  return task;
}

/** 静默刷一次额度（不弹提示）：拿到真值就显示真值，拿不到显示 N/A + 原因。 */
async function doRefreshQuota(id: string): Promise<void> {
  const account = state.accounts.find((a) => a.id === id);
  if (!account) return;
  const sleep = (ms: number) =>
    new Promise((resolve) => setTimeout(resolve, ms));
  // 冷启动第一次大概率跟上位机还没暖好的会话撞上（抛错或空手），退避重试几次，
  // 一律走真值；三次都失败才落到「额度 N/A + 原因」。
  // 冷启动那次真值探测本身要 20~30s（拉页面 + 打订阅 action），所以给足 5 次、
  // 递增退避；只要有一次拿到百分比就收（绝不编数）。
  for (let i = 0; i < 5; i += 1) {
    try {
      const ev = await statusRefreshWithRetry(id);
      const empty =
        ev.authState === "ok" &&
        ev.quotaPercent === null &&
        ev.quotaText === null;
      if (empty && i < 4) {
        await sleep(1500 + i * 1500);
        continue;
      }
      storeQuota(ev);
      upsertAccount({
        ...account,
        authState: ev.authState,
        quotaUsed: ev.quotaPercent,
        quotaTotal: ev.quotaPercent === null ? null : 100,
        lastCheckedAt: Date.now(),
      });
      renderAccounts();
      return;
    } catch (err) {
      if (i === 4) console.error("status_refresh failed", err);
      else await sleep(1500);
    }
  }
  renderAccounts();
}

/** ⌘R / 「同步会话」：拉一次上游会话列表，并顺手刷新状态与额度。 */
async function syncThreads(): Promise<void> {
  const account = selectedAccount();
  if (!account) {
    hint("先登录一个账号");
    return;
  }
  hint("同步会话…");
  await loadThreads(account.id, true);
  if (state.threadsError) {
    hint(`会话同步失败：${state.threadsError}`);
  } else {
    hint(`已同步 ${state.threads.length} 个会话 · ${hhmm(Date.now())}`);
  }
  paintStats();
  void refreshStatus(account.id);
}

async function refreshStatus(id: string): Promise<void> {
  const account = state.accounts.find((a) => a.id === id);
  if (!account) return;
  try {
    const ev = await api.statusRefresh(id);
    upsertAccount({
      ...account,
      authState: ev.authState,
      quotaUsed: ev.quotaPercent,
      quotaTotal: ev.quotaPercent === null ? null : 100,
      lastCheckedAt: Date.now(),
    });
    storeQuota(ev);
    if (ev.detail && state.selectedId === id) hint(ev.detail);
    renderChat();
  } catch (err) {
    if (state.selectedId === id) hintError(String(err));
  }
}

/** 设置 sheet 的额度块：上游真值 + 出处；拿不到就写具体原因（HTTP / 缺字段）。 */
async function fillQuotaSheet(diagnose = true): Promise<void> {
  const usedEl = $<HTMLElement>("#quota-used");
  const planEl = $<HTMLElement>("#quota-plan");
  const resetEl = $<HTMLElement>("#quota-reset");
  const extraEl = $<HTMLElement>("#quota-extra");
  const noteEl = $<HTMLElement>("#quota-note");
  const attemptsEl = $<HTMLElement>("#quota-attempts");
  const account = selectedAccount();
  if (!account) {
    noteEl.textContent = "先选一个账号。";
    return;
  }
  // 没真值就等那一次（去重后的）刷新回来：直接旁路再跑一遍 a/b/c 只会跟它抢后端，
  // 越抢越慢（就是之前 sheet 一直停在 N/A 的原因）。
  let view = quotaByAccount.get(account.id);
  if (!view || view.percent === null) {
    usedEl.textContent = "读取中…";
    noteEl.textContent = "正在从 muse.ai 取订阅额度…";
    attemptsEl.hidden = true;
    await refreshQuota(account.id);
    view = quotaByAccount.get(account.id);
  }
  if (view && view.percent !== null) {
    usedEl.textContent = `${view.percent}%`;
    planEl.textContent = view.plan ?? "—";
    resetEl.textContent = view.reset ?? "—";
    extraEl.textContent = view.extra ?? "—";
    noteEl.textContent = view.note ?? "来源：上游订阅 server action。";
    attemptsEl.hidden = true;
    return;
  }
  usedEl.textContent = "N/A";
  planEl.textContent = view?.plan ?? "—";
  resetEl.textContent = view?.reset ?? "—";
  extraEl.textContent = "—";
  noteEl.textContent = `上游未返回，原因：${view?.note ?? "订阅 server action 与页面 RSC 都没有 usage 字段"}`;
  if (!diagnose) {
    attemptsEl.hidden = true;
    return;
  }
  // 把 a/b/c 每步的 HTTP 与命中键原样列出来，别只写「拿不到」。
  attemptsEl.hidden = false;
  attemptsEl.textContent = "正在重新检测上游…";
  try {
    const report = await api.quotaDiagnose(account.id);
    if (report.hit) {
      usedEl.textContent =
        report.hit.percent === null
          ? "上游给了文案"
          : `${100 - report.hit.percent}%`;
      noteEl.textContent = `来源：${report.hit.source}`;
      attemptsEl.hidden = true;
      return;
    }
    const lines = report.attempts
      .slice(0, 12)
      .map((a) =>
        `${a.step} ${a.status ?? "ERR"} ${a.bytes}B ${a.url}`.slice(0, 120),
      );
    attemptsEl.textContent = [
      `原因：${report.reason ?? "上游没有额度字段"}`,
      ...lines,
    ].join("\n");
  } catch (err) {
    attemptsEl.textContent = String(err);
  }
}

/** 头像探测只跑一份（启动时 loadAccounts 与 selectAccount 都会触发）。 */
const avatarInflight = new Map<string, Promise<void>>();

/** 拿这个账号的真实头像：有本地文件就直接用，没有就跑一次 a/b/c。 */
function ensureAvatar(id: string, force = false): Promise<void> {
  const running = avatarInflight.get(id);
  if (running) return running;
  const task = (async () => {
    try {
      const report = await api.avatarRefresh(id, force);
      if (report.path) {
        const account = state.accounts.find((a) => a.id === id);
        if (account && account.avatarPath !== report.path) {
          upsertAccount({ ...account, avatarPath: report.path });
          renderAccounts();
        }
      }
    } catch (err) {
      // 拿不到就什么都不画；具体原因在设置 sheet 的诊断区。
      console.warn("avatar_refresh failed", err);
    }
  })().finally(() => avatarInflight.delete(id));
  avatarInflight.set(id, task);
  return task;
}

/** 设置 sheet 的「头像」小节：来源 / 文件 / 三条路各自结果，拿不到就明说。 */
async function fillAvatarSheet(): Promise<void> {
  const account = selectedAccount();
  avatarSrcEl.textContent = "—";
  avatarFileEl.textContent = "—";
  avatarNoteEl.textContent = "只认真实头像；拿不到就什么都不画。";
  if (!account) {
    avatarNoteEl.textContent = "先选一个账号。";
    return;
  }
  avatarSrcEl.textContent = "检测中…";
  try {
    const report = await api.avatarRefresh(account.id);
    const lines = report.attempts.map(
      (a) =>
        `${a.step} · ${a.status ?? "ERR"} · ${a.bytes}B · ${a.url || "—"}${a.note ? ` · ${a.note}` : ""}`,
    );
    if (report.path) {
      avatarSrcEl.textContent = report.source ?? "已取到";
      avatarFileEl.textContent = `${report.path} · ${report.bytes}B`;
      avatarNoteEl.textContent = [report.url ?? "", ...lines.slice(-4)]
        .filter(Boolean)
        .join("\n");
    } else {
      const a = report.attempts.filter((x) => x.step.startsWith("a")).length;
      const b = report.attempts.filter((x) => x.step.startsWith("b")).length;
      const c = report.attempts.find((x) => x.step.startsWith("c"));
      avatarSrcEl.textContent = "未取到";
      avatarFileEl.textContent = "—";
      avatarNoteEl.textContent = [
        `头像：未取到（a：${a} 个请求无头像字段 / b：${b} 个接口无头像字段 / c：${c?.note ?? "未执行"}）`,
        ...lines,
      ].join("\n");
    }
  } catch (err) {
    avatarSrcEl.textContent = "未取到";
    avatarNoteEl.textContent = `头像：未取到（探测失败：${String(err)}）`;
  }
}

async function exportBackup(): Promise<void> {
  try {
    const res = await api.exportBackup();
    hint(`已导出备份：${res.path}`);
  } catch (err) {
    hintError(String(err));
  }
}

// ---------------------------------------------------------------- 审批

function approvalOptions(req: ApprovalRequest): {
  once: string | null;
  scope: string | null;
  deny: string | null;
} {
  const pick = (keys: string[]): string | null => {
    for (const key of keys) {
      const hit = req.options?.find(
        (opt) => opt.decision.toLowerCase() === key,
      );
      if (hit) return hit.decision;
    }
    return null;
  };
  return {
    once: pick(["allow_once", "allow", "approve", "approve_once"]),
    scope: pick([
      "allow_always",
      "allow_always_scoped",
      "allow_session",
      "allow_for_session",
    ]),
    deny: pick(["deny", "deny_once", "reject", "deny_always"]),
  };
}

/** 上游的 scope 是协议键（destination_domain / entity…），界面上得是中文。 */
function scopeLabel(raw: string): string {
  const key = raw.trim().toLowerCase();
  if (key === "destination_domain") return "仅这次访问的域名";
  if (key === "entity") return "仅这个对象";
  if (key === "session" || key === "allow_session") return "本次会话";
  if (key === "task" || key === "turn") return "本次任务";
  return key.includes("_") ? "上游给的范围" : raw.trim();
}

function renderApproval(): void {
  const req = approvals[0];
  if (!req) {
    approvalDialog.close();
    return;
  }
  approvalTitleEl.textContent = req.displayHint?.trim() || "Muse 请求权限";
  // 只有一条时别留一个空胶囊在那儿。
  approvalCountEl.textContent =
    approvals.length > 1 ? `${approvals.length} 条待处理` : "";
  approvalCountEl.hidden = approvals.length <= 1;
  const lines = req.summary
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
  const items = lines.length > 1 ? lines : [req.summary.trim()];
  // 逐条列出时不再重复一整段 summary（同一句话出现两次很吵）。
  approvalSummaryEl.textContent = lines.length > 1 ? "" : req.summary.trim();
  approvalSummaryEl.hidden = lines.length > 1;
  approvalListEl.replaceChildren(
    ...items.map((line) => {
      const li = el("li", "", line);
      return li;
    }),
  );
  if (req.allowAlwaysScope) {
    const scope = el("li", "", "范围");
    scope.append(el("span", "scope", scopeLabel(req.allowAlwaysScope)));
    approvalListEl.append(scope);
  }

  const idLine = el("span", "scope", req.approvalId.slice(0, 12));
  approvalNoteEl.replaceChildren(
    document.createTextNode("审批号 "),
    idLine,
    document.createTextNode(` · 提供方 ${req.provider || "muse"}`),
  );

  const opts = approvalOptions(req);
  approveScopeBtn.disabled = !opts.scope;
  approveScopeBtn.title = opts.scope
    ? "本次会话内不再询问"
    : "上游这次没有给「本次会话」这个选项";
  approvalErrorEl.hidden = true;

  if (!approvalDialog.open) approvalDialog.showModal();
}

/** 回包失败时把这条审批放回队首，卡片重新弹出来让人再点一次。 */
function restoreApproval(req: ApprovalRequest): void {
  approvals = [
    req,
    ...approvals.filter((a) => a.approvalId !== req.approvalId),
  ];
  paintStats();
  renderApproval();
}

async function decideApproval(kind: "once" | "scope" | "deny"): Promise<void> {
  const req = approvals[0];
  const account = selectedAccount();
  if (!req || !account) return;
  const opts = approvalOptions(req);
  const decision =
    kind === "once"
      ? (opts.once ?? "allow_once")
      : kind === "scope"
        ? opts.scope
        : (opts.deny ?? "deny");
  if (!decision) {
    approvalErrorEl.hidden = false;
    approvalErrorEl.textContent = "上游这次没给这个选项。";
    return;
  }
  demoPinned = false;
  const verb = kind === "deny" ? "已拒绝" : "已授权";
  const name = req.displayHint?.trim() || "这条请求";

  // 点完立刻收卡：回包要重新和上游握手（几秒），不能让按了没反应。
  approvals = approvals.slice(1);
  approvalDialog.close();
  if (approvals.length > 0) renderApproval();
  paintStats();
  deciding += 1;
  const token = deciding;
  toast("pending", `${verb}「${name}」`, "正在回包给上游，通常几秒…");
  // 握手慢的时候要让人知道"还在走"，不是卡死了。
  window.setTimeout(() => {
    if (deciding === token) {
      toast("pending", `${verb}「${name}」`, "上游握手较慢，还在等回包…");
    }
  }, 3_000);

  try {
    const res = await api.approvalDecide(
      account.id,
      req.approvalId,
      decision,
      req.messageRevision ?? null,
      req.allowAlwaysScope ?? null,
    );
    if (res.ok) {
      toast("ok", `${verb}已生效`, "上游已接受这次决定。");
      // 顺手复查待办：真的从上游消失了才算数。
      void refreshApprovals(account.id);
    } else {
      toast(
        "err",
        `${verb}可能没生效`,
        `上游回 HTTP ${res.status}：${res.message || "未给出原因"}`,
      );
      restoreApproval(req);
    }
  } catch (err) {
    toast("err", `${verb}没发出去`, String(err));
    restoreApproval(req);
  } finally {
    deciding += 1;
  }
}

async function refreshApprovals(id: string): Promise<void> {
  if (state.sending) return;
  // 后台每 12s 也会问一次上游，同一账号的审批通道是一条，偶尔撞上"上一次还没完"，
  // 等一拍再问，别把这种情况当成"没有待审批"。
  for (let attempt = 0; attempt < 3; attempt += 1) {
    if (attempt > 0)
      await new Promise((resolve) => setTimeout(resolve, 900 * attempt));
    try {
      const res = await api.approvalList(id);
      if (state.selectedId !== id) return;
      if (res.error && /还在进行/.test(res.error) && attempt < 2) continue;
      approvals = demoPinned ? [...approvals, ...res.approvals] : res.approvals;
      if (res.error) console.error("approval_list", res.error);
      paintStats();
      if (approvals.length > 0) {
        renderApproval();
      } else if (approvalDialog.open) {
        approvalDialog.close();
      }
      return;
    } catch (err) {
      if (attempt === 2) console.error("approval_list failed", err);
    }
  }
}

// ---------------------------------------------------------------- 发送

/** composer：单行 46px 卡片；多行长到 3 行就不再长（内部滚），删空必须回到 46px。 */
/** 单行 46（mock 的 textarea 高），最多三行 → 85 封顶，再高就自己滚。 */
const LINE_H = 46;
const MULTI_MAX = 85;

function autosize(): void {
  promptEl.style.height = "auto";
  const wanted = promptEl.scrollHeight;
  const capped = Math.min(MULTI_MAX, Math.max(LINE_H, wanted));
  promptEl.style.height = `${capped}px`;
  promptEl.style.overflowY = wanted > capped + 1 ? "auto" : "hidden";
  cboxEl.classList.toggle("multi", capped > LINE_H + 1);
}

/** 从上游补拉历史：视频/图片成片是 Muse 侧异步生成的，只有补拉才回得来。 */
async function syncMessages(
  accountId: string,
  threadId: string | null,
): Promise<void> {
  try {
    const next = await api.chatSync(accountId, threadId);
    if (state.selectedId !== accountId || state.threadId !== threadId) return;
    state.messages = next;
    renderChat();
  } catch (err) {
    console.error("chat_sync failed", err);
  }
}

/** 成片要等 Muse 侧跑完，补拉几次就够了，不做常驻轮询。 */
function scheduleSync(accountId: string, threadId: string | null): void {
  for (const ms of [2500, 7000, 15000, 30000]) {
    window.setTimeout(() => {
      if (state.selectedId === accountId && state.threadId === threadId) {
        void syncMessages(accountId, threadId);
      }
    }, ms);
  }
}

/** 从库里重读当前会话：真实的 id 与投递状态（pending/sent/failed）只认库。 */
async function reloadMessages(accountId: string): Promise<void> {
  try {
    state.messages = await api.chatHistory(accountId, state.threadId);
  } catch (err) {
    console.error("chat_history failed", err);
  }
}

async function send(): Promise<void> {
  const account = selectedAccount();
  if (!account) return;
  // 只读会话：输入框本来就不进可输入态，这里再兜一次（Enter 也走这里）。
  if (readOnlyInfo().on) {
    hintError("此会话只读，回复请到主会话");
    return;
  }
  const prompt = promptEl.value.trim();
  if (!prompt || state.sending) return;

  state.sending = true;
  state.streamingText = "";
  // 乐观一条 pending（库里也会落 pending）：等 chat_done 再按库里的真实状态刷新。
  state.messages.push(draftMessage("user", prompt, "pending"));
  promptEl.value = "";
  autosize();
  stickToBottom = true;
  clearHint();
  renderChat();
  try {
    const res = await api.chatSend(account.id, prompt, state.threadId);
    state.turnId = res.turnId;
    // 用库里的真实 id 换掉乐观那条：失败时「重试」要拿真实 id 才有意义。
    await reloadMessages(account.id);
    renderChat();
  } catch (err) {
    state.sending = false;
    state.turnId = null;
    hintError(String(err));
    // 后端在拦截时会把这条落成 failed：重读一遍，用户能直接点重试。
    await reloadMessages(account.id);
    renderChat();
  }
}

/** 重发一条 failed 的用户消息（后端拿同一个 id 原文重发）。 */
async function retryMessage(messageId: string): Promise<void> {
  const account = selectedAccount();
  if (!account || state.sending) return;
  if (readOnlyInfo().on) {
    hintError("此会话只读，换个会话再重试");
    return;
  }
  state.sending = true;
  state.streamingText = "";
  clearHint();
  try {
    const res = await api.chatRetry(messageId);
    state.turnId = res.turnId;
  } catch (err) {
    state.sending = false;
    state.turnId = null;
    hintError(String(err));
  }
  await reloadMessages(account.id);
  renderChat();
}

/** 只读会话的出路：切到能写的会话（主会话优先），把草稿式的说明写在状态行。 */
function goMainSession(): void {
  const target = mainSessionTarget();
  if (!target) {
    newThread();
    return;
  }
  const ro = readOnlyInfo();
  if (ro.on) {
    console.log(
      `[fe] go_main_session from=${state.threadId ?? "default"} to=${target}`,
    );
  }
  hint(`已切到可发会话：${mainSessionTitle(target)}`);
  void selectThread(target);
}

async function cancelTurn(): Promise<void> {
  const turnId = state.turnId;
  state.sending = false;
  state.turnId = null;
  hint("已停止");
  renderChat();
  if (!turnId) return;
  try {
    await api.chatCancel(turnId);
  } catch (err) {
    hintError(String(err));
  }
}

// ---------------------------------------------------------------- 事件

function wireEvents(): void {
  void events.onChatDelta(({ delta }) => appendDelta(delta));
  void events.onChatDone(({ text, media, error, errorKind }) => {
    const finish = state.sending;
    state.sending = false;
    state.turnId = null;
    state.streamingText = "";
    // 回复本身由后端落库，这里只做即时呈现；随后用库里的数据覆盖（含投递状态）。
    if (text || (media && media.length > 0)) {
      state.messages.push({
        id: `done-${Date.now()}`,
        accountId: state.selectedId ?? "",
        threadId: state.threadId || "default",
        role: "assistant",
        content: text,
        media: media ?? [],
        createdAt: Date.now(),
      });
    }
    if (error) {
      // 只读被拒：不弹原始 JSON，只给人话 + 指路。
      hintError(
        errorKind === "read_only_session" ? `${error}——回复请到主会话` : error,
      );
    } else if (finish) {
      clearHint();
    }
    renderChat();
    const id = state.selectedId;
    if (id) {
      void reloadMessages(id).then(() => renderChat());
      void loadThreads(id);
      void refreshApprovals(id);
      scheduleSync(id, state.threadId);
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
  void events.onApprovalNeeded((payload) => {
    approvals = [
      payload.approval,
      ...approvals.filter((a) => a.approvalId !== payload.approval.approvalId),
    ];
    renderApproval();
  });
  void events.onApprovalsChanged(() => {
    const id = state.selectedId;
    if (id) void refreshApprovals(id);
  });
  // 从别处切回窗口也问一次：审批是「现在就需要你」的东西，不该等下一次事件。
  window.addEventListener("focus", () => {
    const id = state.selectedId;
    if (id) void refreshApprovals(id);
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
    renderThreads();
  });

  $<HTMLAnchorElement>("#btn-login").addEventListener("click", (ev) => {
    ev.preventDefault();
    openLoginSheet();
  });
  $<HTMLButtonElement>("#btn-login-empty").addEventListener(
    "click",
    openLoginSheet,
  );
  $<HTMLButtonElement>("#btn-login-hero").addEventListener(
    "click",
    openLoginSheet,
  );
  $<HTMLButtonElement>("#btn-edit").addEventListener("click", () => {
    const account = selectedAccount();
    if (account) openEditSheet(account);
  });
  pauseBtn.addEventListener("click", () => void togglePause());
  $<HTMLButtonElement>("#btn-status").addEventListener("click", () => {
    const account = selectedAccount();
    if (account) void refreshStatus(account.id);
  });
  $<HTMLButtonElement>("#btn-export").addEventListener(
    "click",
    () => void exportBackup(),
  );
  // 账号卡内的「编辑」是随选中卡现建的锚点：用委托，别绑死在某一个节点上。
  accountListEl.addEventListener("click", (ev) => {
    const hit = (ev.target as HTMLElement).closest<HTMLElement>(
      '[data-act="egress"]',
    );
    if (!hit) return;
    ev.preventDefault();
    ev.stopPropagation();
    const account = selectedAccount();
    if (account) openEditSheet(account);
  });
  permScreenEl.addEventListener("click", () => void requestPerm("screen"));
  permAccessEl.addEventListener(
    "click",
    () => void requestPerm("accessibility"),
  );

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
        loginStatusEl.textContent =
          "已打开登录窗口，请在里面完成登录…（每 2 秒检查一次）";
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

  loginAllowDirectBtn.addEventListener("click", () => {
    void (async () => {
      loginAllowDirectBtn.disabled = true;
      try {
        await api.settingsSet({ allowDirect: true });
        loginAllowDirectBtn.hidden = true;
        loginStatusEl.textContent =
          "已放行本机直连，正在继续检测登录状态…";
      } catch (err) {
        loginAllowDirectBtn.disabled = false;
        loginErrorEl.hidden = false;
        loginErrorEl.textContent = `放行失败：${String(err)}`;
      }
    })();
  });

  loginDialog.addEventListener("cancel", (ev) => {
    ev.preventDefault();
    void abandonLogin();
  });

  const openSettings = (): void => {
    void (async () => {
      const s = await api.settingsGet();
      $<HTMLSelectElement>("#f-theme").value =
        localStorage.getItem(THEME_KEY) ?? "system";
      $<HTMLInputElement>("#f-poll").value = String(s.pollIntervalMinutes);
      $<HTMLInputElement>("#f-concurrency").value = String(s.globalConcurrency);
      $<HTMLInputElement>("#f-allow-direct").checked = s.allowDirect;
      void loadPerms();
      void fillQuotaSheet();
      void fillAvatarSheet();
      settingsDialog.showModal();
    })();
  };
  $<HTMLButtonElement>("#btn-settings").addEventListener("click", openSettings);
  $<HTMLAnchorElement>("#btn-settings-side").addEventListener("click", (ev) => {
    ev.preventDefault();
    openSettings();
  });

  // 同步会话：重新拉上游会话列表 + 刷一次状态/额度（真命令，不是装饰）
  $<HTMLAnchorElement>("#btn-sync").addEventListener("click", (ev) => {
    ev.preventDefault();
    void syncThreads();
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
          globalConcurrency: Number(
            $<HTMLInputElement>("#f-concurrency").value,
          ),
          allowDirect: $<HTMLInputElement>("#f-allow-direct").checked,
        });
        settingsDialog.close();
      } catch (err) {
        hintError(String(err));
      } finally {
        setBusy(settingsDialog, false);
      }
    })();
  });

  $<HTMLButtonElement>("#btn-approve-once").addEventListener(
    "click",
    () => void decideApproval("once"),
  );
  approveScopeBtn.addEventListener("click", () => void decideApproval("scope"));
  $<HTMLButtonElement>("#btn-deny").addEventListener(
    "click",
    () => void decideApproval("deny"),
  );

  sendBtn.addEventListener("click", (ev) => {
    ev.preventDefault();
    if (readOnlyInfo().on) {
      hintError("此会话只读，回复请到主会话");
      return;
    }
    if (state.sending) void cancelTurn();
    else void send();
  });

  // 只读会话的两条出路：切到主会话 / 新建会话
  parentBtn.addEventListener("click", () => goMainSession());
  roGoBtn.addEventListener("click", () => goMainSession());
  newThreadBtn.addEventListener("click", () => newThread());

  // 「未送达 · 重试」用委托：气泡是每次 renderChat 重画的，不能绑死在节点上。
  messagesEl.addEventListener("click", (ev) => {
    const hit = (ev.target as HTMLElement).closest<HTMLElement>("[data-retry]");
    if (!hit) return;
    ev.preventDefault();
    const id = hit.dataset["retry"];
    if (id) void retryMessage(id);
  });

  promptEl.addEventListener("input", autosize);
  // Enter 发送、Shift+Enter 换行；输入法组合中（isComposing / keyCode 229）不误发；
  // 流式中 Enter 不重复发（这时按钮是「停止」）。⌘↩ 由全局快捷键保留兼容。
  promptEl.addEventListener("keydown", (ev) => {
    if (ev.key !== "Enter") return;
    if (ev.isComposing || ev.keyCode === 229) return;
    if (ev.shiftKey || ev.metaKey || ev.ctrlKey || ev.altKey) return;
    ev.preventDefault();
    if (state.sending) return;
    void send();
  });

  chatScrollEl.addEventListener("scroll", () => {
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

    // 审批 sheet：Enter 允许一次、Esc 拒绝（优先级高于其它弹层）。
    if (approvalDialog.open) {
      if (ev.key === "Enter") {
        ev.preventDefault();
        void decideApproval("once");
        return;
      }
      if (ev.key === "Escape") {
        ev.preventDefault();
        void decideApproval("deny");
        return;
      }
    }

    if (ev.key === "Escape") {
      if (closeLightbox()) {
        ev.preventDefault();
        return;
      }
      const open = anyDialogOpen();
      if (open) {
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
    if (meta && (ev.key === "r" || ev.key === "R")) {
      ev.preventDefault();
      void syncThreads();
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
  loginAllowDirectBtn.hidden = true;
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
      loginAllowDirectBtn.hidden = true;
      if (cookie) {
        await finishLogin(uuid, cookie);
      } else {
        loginStatusEl.textContent =
          "等待你在登录窗口里完成登录…（每 2 秒检查一次）";
      }
    } catch (err) {
      const msg = String(err);
      // 后端发现窗口被关掉时会给这个错误：停止空转轮询，把「开始登录」点亮。
      if (msg.includes("窗口已关闭")) {
        stopLoginPolling();
        loginUuid = null;
        loginGoBtn.disabled = false;
        loginAllowDirectBtn.hidden = true;
        const bar = loginDialog.querySelector<HTMLElement>(".sheet-progress");
        if (bar) bar.hidden = true;
        loginStatusEl.textContent = msg;
      } else if (msg.includes("EGRESS_BLOCKED")) {
        // fail-closed 拦住登录态校验：给出一键放行，而不是让界面永远转圈。
        loginAllowDirectBtn.hidden = false;
        loginStatusEl.textContent = msg
          .replace(/^.*EGRESS_BLOCKED:?/, "")
          .trim();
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
    // store_uuid 落库 = 头像第三条路以后能复用这份登录态；所以这里只关窗口、不清 store。
    const account = await api.accountAdd(alias, cookie, null, uuid);
    loginUuid = null;
    try {
      await api.loginCancel(uuid, false);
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
    loginStatusEl.textContent =
      "落库失败，登录窗口已关闭；可以重试，或手动粘贴 cookie。";
  }
}

async function boot(): Promise<void> {
  applyTheme();
  subscribe(() => {
    renderChat();
  });
  wireUi();
  wireEvents();
  await loadAccounts();
  renderChat();
  autosize();
  void loadPerms();
  chromeCompat();
}

/** 让 ⌘F/⌘N 之类的输入框原生行为受到控制（不做浏览器查找条）。 */
function chromeCompat(): void {
  document.addEventListener("selectstart", (ev) => {
    if (
      ev.target instanceof HTMLElement &&
      ev.target.closest(".msg, input, textarea, .txt")
    )
      return;
    ev.preventDefault();
  });
}

// dev 自检入口（生产里没人调用；MUSE_UI_APPROVAL 会点它）
declare global {
  interface Window {
    __mmShowApproval?: (kind: string) => void;
    __mmNote?: (tag: string) => void;
    __mmKeyNote?: (key: string) => void;
  }
}

window.__mmShowApproval = (kind: string) => {
  // 上游此刻没有待办时，用一条与真实结构一致的请求走同一套渲染路径。
  const demo: ApprovalRequest = {
    provider: "muse",
    approvalId: "demo-approval-0001",
    displayHint: "Muse 请求两项权限",
    messageRevision: 12,
    allowAlwaysScope: "本会话 · 当前工作区",
    summary:
      "读取工作区文件 /workspace/report.md\n把生成的图片写入 /workspace/out/shiba.jpg\n访问 muse.ai 域名（当前出口：直连）",
    options: [
      { label: "允许一次", decision: "allow_once" },
      { label: "本次会话", decision: "allow_always" },
      { label: "拒绝", decision: "deny", destructive: true },
    ],
  };
  if (kind === "demo") {
    demoPinned = true;
    approvals = [demo, ...approvals];
    renderApproval();
    return;
  }
  const id = state.selectedId;
  if (id) void refreshApprovals(id);
};

void boot();
