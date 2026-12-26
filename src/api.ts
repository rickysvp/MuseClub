import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type AuthState = "ok" | "expired" | "banned" | "unknown";

export interface Account {
  id: string;
  alias: string;
  proxyUrl: string | null;
  /** cookie 头的前 8 位 sha256（只用来区分账号，不可逆）。 */
  cookieFingerprint: string | null;
  authState: AuthState;
  /** 用户手动暂停：暂停后不发送、不自动刷新状态。 */
  paused: boolean;
  quotaUsed: number | null;
  quotaTotal: number | null;
  quotaResetAt: number | null;
  lastCheckedAt: number | null;
  createdAt: number;
  /** 真实头像的落盘路径；没有就是 null（UI 什么都不画）。 */
  avatarPath?: string | null;
  /** 登录时那份 WKWebsiteDataStore 的 uuid（只给头像第三条路复用登录态）。 */
  storeUuid?: string | null;
}

/** 一条回复里的媒体（path 是本机缓存路径，用 convertFileSrc 渲染）。 */
export interface MediaItem {
  kind: string;
  mime?: string;
  name?: string;
  sizeBytes?: number;
  path?: string;
  url?: string;
  error?: string;
}

/** 消息里内嵌的交互卡（`option` = 让用户点一个确认/选项）。 */
export interface ChatWidget {
  id: string;
  kind: string;
  options: string[];
  text: string;
}

export interface Message {
  id: string;
  accountId: string;
  threadId: string;
  role: "user" | "assistant" | "system";
  content: string;
  /** 老消息没有媒体，是 null/undefined。 */
  media?: MediaItem[] | null;
  /** 内嵌交互卡（确认/选项卡）。 */
  widgets?: ChatWidget[] | null;
  createdAt: number;
  /** 投递状态：`pending`（已落库、上游还没接受）/ `sent` / `failed`。 */
  state?: "pending" | "failed" | "sent";
}

/** 会话切换器里的一行（本地 thread 与上游 session 合并后的视图）。 */
export interface ThreadView {
  id: string;
  title: string;
  source: "local" | "upstream" | "both";
  messageCount: number;
  lastAt: number;
  snippet: string;
  isPrimary: boolean;
  isThread: boolean;
  pinned: boolean;
  unread: number;
  /** 上游 `view=archived` 那一页里的会话：仍然显示，排到最后并降对比度。 */
  archived: boolean;
  /** 上游 `can_send_messages`。false = 只读会话（发进去上游回 409 read_only_session）。 */
  canSendMessages: boolean;
  /** 上游给的只读原因原文（实测 `peer`），有就原样显示。 */
  readOnlyReason: string | null;
  /** 上游 `channel`（实测 `peer`）。 */
  channel: string | null;
  /** 对方 Muse 的 id（`muse1…`）：「在主会话继续」靠它指路。 */
  peerMuse: string | null;
}

export interface ThreadListResult {
  threads: ThreadView[];
  upstreamError: string | null;
  /** 上游只拿到真子集（某页失败 / 撞上限）时为 true，条数要显示成 `N+`。 */
  truncated: boolean;
  note: string | null;
}

export interface Settings {
  pollIntervalMinutes: number;
  globalConcurrency: number;
  /** 未配置出口的账号是否允许直连（debug 构建默认 true）。 */
  allowDirect: boolean;
}

export interface ChatDelta {
  turnId: string;
  accountId: string;
  delta: string;
}

export interface ChatDone {
  turnId: string;
  accountId: string;
  /** 这一轮用户消息在本地的 id（用它把气泡从 pending 翻成 sent/failed）。 */
  messageId: string;
  text: string;
  media: MediaItem[];
  error: string | null;
  /** 错误分类：`read_only_session` / `auth` / 上游 error.code。 */
  errorKind: string | null;
}

export interface AccountStatusEvent {
  accountId: string;
  authState: AuthState;
  /** 用户手动暂停：暂停后不发送、不自动刷新状态。 */
  paused: boolean;
  quotaUsed: number | null;
  quotaTotal: number | null;
  detail: string | null;
}

/** 状态刷新的回执：额度给的是上游原文 + 上游算的已用百分比，不在这里换算。 */
export interface StatusSnapshot {
  accountId: string;
  authState: AuthState;
  quotaUsed: number | null;
  quotaTotal: number | null;
  quotaText: string | null;
  /** 上游的「已用百分比」（真值；拿不到就是 null）。 */
  quotaPercent: number | null;
  /** 额度出处，或拿不到的具体原因（HTTP 状态 / 缺哪个字段）。 */
  quotaNote: string | null;
  quotaPlan: string | null;
  quotaReset: string | null;
  quotaExtra: string | null;
  detail: string | null;
}

/** 每个账号各自的额度内存态（后端 `HashMap<account_id, QuotaState>` 的那一格）。 */
export interface QuotaState {
  accountId: string;
  /** 上游「已用百分比」；拿不到就是 null（UI 不画条、不编数）。 */
  percent: number | null;
  /** 上游重置原文（「周限额重置时间：12月29日」）。 */
  resetsAt: string | null;
  tier: string | null;
  /** `status`（实时探测）/ `db`（重启后从库里捞回的上次值）。 */
  source: string | null;
  note: string | null;
  authState: AuthState;
  updatedAt: number;
}

/** 头像探测的一次尝试（a/b/c 每一步都留痕）。 */
export interface AvatarAttempt {
  step: string;
  status: number | null;
  bytes: number;
  url: string;
  note: string | null;
}

export interface AvatarReport {
  accountId: string;
  url: string | null;
  path: string | null;
  bytes: number;
  mime: string | null;
  /** `a:page` / `b:api` / `c:webview` / `cache`。 */
  source: string | null;
  attempts: AvatarAttempt[];
}

/** `quota_diagnose` 的一次尝试：设置 sheet 里原样展示。 */
export interface QuotaAttempt {
  step: string;
  url: string;
  status: number | null;
  bytes: number;
  keys: string[];
  found: string | null;
  note: string | null;
}

export interface QuotaReport {
  hit: { text: string | null; percent: number | null; source: string } | null;
  attempts: QuotaAttempt[];
  reason: string | null;
}

export interface ApprovalOption {
  label: string;
  decision: string;
  destructive?: boolean;
}

/** 上游的一条待审批请求（`GET /approvals` 里的元素）。 */
export interface ApprovalRequest {
  provider: string;
  approvalId: string;
  conversationId?: string;
  dispatchId?: string;
  displayHint?: string;
  messageRevision?: number;
  allowAlwaysScope?: string;
  inputMode?: string;
  inputPlaceholder?: string;
  summary: string;
  options: ApprovalOption[];
}

export interface ApprovalList {
  approvals: ApprovalRequest[];
  error: string | null;
}

export interface ApprovalDecision {
  ok: boolean;
  status: number;
  message: string;
}

export interface ApprovalNeeded {
  accountId: string;
  threadId: string;
  partialText: string;
  approval: ApprovalRequest;
}

export interface ActivityRow {
  at: number;
  text: string;
}

export interface AccountOverview {
  messageCount: number;
  activity: ActivityRow[];
}

export interface PermissionStatus {
  screenRecording: boolean;
  accessibility: boolean;
}

export const api = {
  accountList: () => invoke<Account[]>("account_list"),
  accountAdd: (
    alias: string,
    cookie: string,
    proxyUrl: string | null,
    storeUuid: string | null = null,
  ) => invoke<Account>("account_add", { alias, cookie, proxyUrl, storeUuid }),
  loginStart: (alias: string) => invoke<string>("login_start", { alias }),
  loginCheck: (uuid: string) => invoke<string | null>("login_check", { uuid }),
  /** `purge=false` 时只关窗口、保留那份 data store（头像第三条路要复用登录态）。 */
  loginCancel: (uuid: string, purge = true) => invoke<void>("login_cancel", { uuid, purge }),
  accountRemove: (id: string) => invoke<void>("account_remove", { id }),
  /** 只传要改的字段；`proxyUrl` 传空串 = 清掉出口（改回直连）。 */
  accountUpdate: (id: string, patch: { alias?: string; cookie?: string; proxyUrl?: string }) =>
    invoke<Account>("account_update", { id, ...patch }),
  accountPause: (id: string, paused: boolean) =>
    invoke<Account>("account_pause", { id, paused }),
  accountOverview: (accountId: string) =>
    invoke<AccountOverview>("account_overview", { accountId }),
  /** 用这个账号自己的出口请求公网 IP 回显（探测失败 ip 为 null）。 */
  egressIp: (accountId: string) => invoke<EgressIp>("egress_ip", { accountId }),
  threadList: (accountId: string, force = false) =>
    invoke<ThreadListResult>("thread_list", { accountId, force }),
  importCookies: (csv: string) => invoke<{ imported: number; skipped: number }>("import_cookies", { csv }),
  statusRefresh: (id: string) => invoke<StatusSnapshot>("status_refresh", { id }),
  /** 一次取回全部账号各自的额度内存态（按 accountId 对齐，不共享）。 */
  quotaStates: () => invoke<QuotaState[]>("quota_states"),
  quotaDiagnose: (accountId: string) => invoke<QuotaReport>("quota_diagnose", { accountId }),
  /** 头像：a/b/c 三条路；`force` 才会绕过已有缓存重跑。 */
  avatarRefresh: (id: string, force = false) => invoke<AvatarReport>("avatar_refresh", { id, force }),
  approvalList: (accountId: string) => invoke<ApprovalList>("approval_list", { accountId }),
  approvalDecide: (
    accountId: string,
    approvalId: string,
    decision: string,
    messageRevision: number | null,
    alwaysScope: string | null,
  ) =>
    invoke<ApprovalDecision>("approval_decide", {
      accountId,
      approvalId,
      decision,
      messageRevision,
      alwaysScope,
    }),
  permStatus: () => invoke<PermissionStatus>("perm_status"),
  permRequest: (kind: string) => invoke<void>("perm_request", { kind }),
  chatSend: (accountId: string, prompt: string, threadId: string | null) =>
    invoke<{ turnId: string }>("chat_send", { accountId, prompt, threadId }),
  chatHistory: (accountId: string, threadId: string | null) =>
    invoke<Message[]>("chat_history", { accountId, threadId }),
  /** 读本地媒体字节（视频/音频走 blob 播放，asset 协议在 WKWebView 里播不了）。 */
  mediaBytes: (path: string) =>
    invoke<ArrayBuffer>("media_bytes", { path }),
  /** 从上游补拉历史（视频/图片成片异步生成，只能靠补拉拿回来）。 */
  chatSync: (accountId: string, threadId: string | null) =>
    invoke<Message[]>("chat_sync", { accountId, threadId }),
  /** 重发一条 `failed` 的用户消息。 */
  chatRetry: (messageId: string) => invoke<{ turnId: string }>("chat_retry", { messageId }),
  chatCancel: (turnId: string) => invoke<void>("chat_cancel", { turnId }),
  settingsGet: () => invoke<Settings>("settings_get"),
  settingsSet: (patch: Partial<Settings>) => invoke<Settings>("settings_set", { patch }),
  exportBackup: () => invoke<{ path: string }>("export"),
};

export interface EgressIp {
  ip: string | null;
  error: string | null;
}

export const events = {
  onChatDelta: (cb: (p: ChatDelta) => void): Promise<UnlistenFn> =>
    listen<ChatDelta>("chat_delta", (e) => cb(e.payload)),
  onChatDone: (cb: (p: ChatDone) => void): Promise<UnlistenFn> =>
    listen<ChatDone>("chat_done", (e) => cb(e.payload)),
  onAccountStatus: (cb: (p: AccountStatusEvent) => void): Promise<UnlistenFn> =>
    listen<AccountStatusEvent>("account_status", (e) => cb(e.payload)),
  onApprovalNeeded: (cb: (p: ApprovalNeeded) => void): Promise<UnlistenFn> =>
    listen<ApprovalNeeded>("approval_needed", (e) => cb(e.payload)),
  /** 上游推了审批类事件（approvals.snapshot 等）：只说明「有变化」，去拉一次真列表。 */
  onApprovalsChanged: (cb: () => void): Promise<UnlistenFn> =>
    listen<unknown>("approvals_changed", () => cb()),
};
