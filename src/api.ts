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

export interface Message {
  id: string;
  accountId: string;
  threadId: string;
  role: "user" | "assistant" | "system";
  content: string;
  /** 老消息没有媒体，是 null/undefined。 */
  media?: MediaItem[] | null;
  createdAt: number;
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
}

export interface ThreadListResult {
  threads: ThreadView[];
  upstreamError: string | null;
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
  text: string;
  media: MediaItem[];
  error: string | null;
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

export const api = {
  accountList: () => invoke<Account[]>("account_list"),
  accountAdd: (alias: string, cookie: string, proxyUrl: string | null) =>
    invoke<Account>("account_add", { alias, cookie, proxyUrl }),
  loginStart: (alias: string) => invoke<string>("login_start", { alias }),
  loginCheck: (uuid: string) => invoke<string | null>("login_check", { uuid }),
  loginCancel: (uuid: string) => invoke<void>("login_cancel", { uuid }),
  accountRemove: (id: string) => invoke<void>("account_remove", { id }),
  /** 只传要改的字段；`proxyUrl` 传空串 = 清掉出口（改回直连）。 */
  accountUpdate: (id: string, patch: { alias?: string; cookie?: string; proxyUrl?: string }) =>
    invoke<Account>("account_update", { id, ...patch }),
  accountPause: (id: string, paused: boolean) =>
    invoke<Account>("account_pause", { id, paused }),
  threadList: (accountId: string) =>
    invoke<ThreadListResult>("thread_list", { accountId }),
  importCookies: (csv: string) => invoke<{ imported: number; skipped: number }>("import_cookies", { csv }),
  statusRefresh: (id: string) => invoke<AccountStatusEvent>("status_refresh", { id }),
  chatSend: (accountId: string, prompt: string, threadId: string | null) =>
    invoke<{ turnId: string }>("chat_send", { accountId, prompt, threadId }),
  chatHistory: (accountId: string, threadId: string | null) =>
    invoke<Message[]>("chat_history", { accountId, threadId }),
  chatCancel: (turnId: string) => invoke<void>("chat_cancel", { turnId }),
  settingsGet: () => invoke<Settings>("settings_get"),
  settingsSet: (patch: Partial<Settings>) => invoke<Settings>("settings_set", { patch }),
  exportBackup: () => invoke<{ path: string }>("export"),
};

export const events = {
  onChatDelta: (cb: (p: ChatDelta) => void): Promise<UnlistenFn> =>
    listen<ChatDelta>("chat_delta", (e) => cb(e.payload)),
  onChatDone: (cb: (p: ChatDone) => void): Promise<UnlistenFn> =>
    listen<ChatDone>("chat_done", (e) => cb(e.payload)),
  onAccountStatus: (cb: (p: AccountStatusEvent) => void): Promise<UnlistenFn> =>
    listen<AccountStatusEvent>("account_status", (e) => cb(e.payload)),
};
