import type { Account, Message, ThreadView } from "./api";

interface UiState {
  accounts: Account[];
  filter: string;
  selectedId: string | null;
  threadId: string | null;
  threads: ThreadView[];
  threadsError: string | null;
  /** 上游列表被截断（某页失败/撞上限）：会话数显示成 `N+`。 */
  threadsTruncated: boolean;
  messages: Message[];
  streamingText: string;
  sending: boolean;
  turnId: string | null;
}

export const state: UiState = {
  accounts: [],
  filter: "",
  selectedId: null,
  threadId: null,
  threads: [],
  threadsError: null,
  threadsTruncated: false,
  messages: [],
  streamingText: "",
  sending: false,
  turnId: null,
};

type Listener = () => void;
const listeners = new Set<Listener>();

export function subscribe(fn: Listener): void {
  listeners.add(fn);
}

export function notify(): void {
  for (const fn of listeners) fn();
}

export function visibleAccounts(): Account[] {
  const q = state.filter.trim().toLowerCase();
  const rows = q
    ? state.accounts.filter((a) => a.alias.toLowerCase().includes(q) || a.id.includes(q))
    : state.accounts;
  return [...rows].sort((a, b) => a.createdAt - b.createdAt);
}

export function selectedAccount(): Account | null {
  return state.accounts.find((a) => a.id === state.selectedId) ?? null;
}

export function upsertAccount(account: Account): void {
  const idx = state.accounts.findIndex((a) => a.id === account.id);
  if (idx >= 0) state.accounts[idx] = account;
  else state.accounts.push(account);
  notify();
}
