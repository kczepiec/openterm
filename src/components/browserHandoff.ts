// Pure rules of the browser beside the agent thread: handoff cards, the list of agents' tabs, when
// the pane opens by itself, and its width. No Tauri and no DOM; agentChat.ts and the views use them.
import { pageText } from "./approvalState";

// ---------- handoff cards ----------

/** The agent asks the user to take over the browser (board_mcp.rs `handoff`). `note` is what the user
 *  has typed so far: it lives only while the card does, in memory. `error` is why Done did not go through. */
export type Handoff = { request: string; chatId: string; reason: string; note: string; sending?: boolean; error?: string };
export type HandoffEvent =
  | { type: "open"; request: string; chatId: string; reason: string }
  /** `browser-handoff-closed`: it can come twice, or for a request this page never saw. */
  | { type: "closed"; request: string }
  /** The user pressed Done here and it went through. */
  | { type: "done"; request: string }
  | { type: "note"; request: string; text: string }
  | { type: "sending"; request: string }
  | { type: "failed"; request: string; error: string };

/** The open cards. A change that does nothing returns the same list. */
export function handoffs(state: Handoff[], e: HandoffEvent): Handoff[] {
  const has = state.some((x) => x.request === e.request);
  if (e.type === "open") return has ? state : [...state, { request: e.request, chatId: e.chatId, reason: e.reason, note: "" }];
  if (!has) return state;
  const patch = (p: Partial<Handoff>) => state.map((x) => (x.request === e.request ? { ...x, ...p } : x));
  switch (e.type) {
    case "note": return patch({ note: e.text });
    case "sending": return patch({ sending: true, error: undefined });
    case "failed": return patch({ sending: false, error: e.error });
    default: return state.filter((x) => x.request !== e.request);
  }
}

// ---------- the agents' open tabs ----------

export type AgentTab = { chatId: string; url: string; title: string; control: "agent" | "user" };
export type TabsEvent =
  | { type: "page"; chatId: string; url: string; title: string }
  | { type: "control"; chatId: string; control: "agent" | "user" }
  | { type: "gone"; chatId: string }
  /** The backend's list (`browser_tabs`): it adds tabs events did not tell, never overwrites them. */
  | { type: "list"; tabs: AgentTab[]; /** Chats whose tab went away while the list was loading. */ gone?: string[] };

/** The user's own tab is not an agent's: it is never listed. */
const USER = "user";

export function tabsReduce(state: AgentTab[], e: TabsEvent): AgentTab[] {
  switch (e.type) {
    case "page": {
      if (e.chatId === USER) return state;
      const rest = state.filter((t) => t.chatId !== e.chatId);
      const before = state.find((t) => t.chatId === e.chatId);
      const next = { chatId: e.chatId, url: e.url, title: e.title, control: before?.control ?? "agent" };
      return before ? state.map((t) => (t.chatId === e.chatId ? next : t)) : [...rest, next];
    }
    case "control":
      return state.some((t) => t.chatId === e.chatId && t.control !== e.control)
        ? state.map((t) => (t.chatId === e.chatId ? { ...t, control: e.control } : t))
        : state;
    case "gone": return state.some((t) => t.chatId === e.chatId) ? state.filter((t) => t.chatId !== e.chatId) : state;
    case "list": {
      const add = e.tabs.filter((t) => t.chatId !== USER && !e.gone?.includes(t.chatId) && !state.some((x) => x.chatId === t.chatId));
      return add.length ? [...state, ...add] : state;
    }
  }
}

/** The host (with a port that is not the default) of an address, as plain one-line text; empty for a
 *  blank page or text that is no address. */
export function hostOf(url: string): string {
  try {
    const u = new URL(url);
    return u.host ? pageText(u.host) : "";
  } catch { return ""; }
}

/** A tab in the list: the chat's title, then the page's host. Both are shown as plain text. */
export const tabLabel = (chatTitle: string, url: string): { name: string; host: string } => ({ name: pageText(chatTitle), host: hostOf(url) });

// ---------- the pane ----------

/** When `browser-page` of a chat opens the pane by itself: only the chat on screen (`screen` is set only
 *  for chats that can have a browser), only if the user has not closed the pane in that chat since the app
 *  started, and never when the pane would cover the thread. */
export const opensPane = (a: { chatId: string; screen: string | null; open: boolean; closedByUser: boolean; covers: boolean }): boolean =>
  !a.open && !a.closedByUser && !a.covers && a.screen === a.chatId;

export const PANE_MIN = 360;
export const THREAD_MIN = 420;
const KEY_STEP = 24;

/** The pane's width in a row `total` px wide. In a row too narrow for both, the pane covers the thread.
 *  A row not measured yet (0) covers nothing. */
export function paneLayout(total: number, wanted: number): { width: number; covers: boolean } {
  if (total <= 0) return { width: Math.max(PANE_MIN, wanted), covers: false };
  if (total < PANE_MIN + THREAD_MIN) return { width: Math.max(0, total), covers: true };
  return { width: Math.min(total - THREAD_MIN, Math.max(PANE_MIN, wanted)), covers: false };
}

/** The width after a key on the separator (the pane is on the right: Left widens it), or null for a key that does nothing. */
export function paneWidthAfterKey(key: string, width: number, total: number): number | null {
  const max = total - THREAD_MIN;
  if (key === "Home") return PANE_MIN;
  if (key === "End") return max;
  if (key === "ArrowLeft") return Math.min(max, width + KEY_STEP);
  if (key === "ArrowRight") return Math.max(PANE_MIN, width - KEY_STEP);
  return null;
}
