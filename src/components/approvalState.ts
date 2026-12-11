// Pure helpers for approval questions in threads (see board_mcp.rs `approve`). Kept apart from
// agentChat.ts so they can be tested without the Tauri runtime.
import type { Agent, ApprovalItem, Chat } from "./agentChat";

export type Decision = "allowed" | "always" | "denied";

const isQuestion = (i: Chat["items"][number]): i is ApprovalItem => i.role === "approval";

/** On load: questions left open belong to turns that are gone, so they show as stopped. */
export function closeStale(chats: Chat[]): Chat[] {
  return chats.map((c) => (c.items.some((i) => isQuestion(i) && i.state === "pending")
    ? { ...c, items: c.items.map((i) => (isQuestion(i) && i.state === "pending" ? { ...i, state: "stopped" as const } : i)) }
    : c));
}

export function applyAnswer(chats: Chat[], chatId: string, request: string, state: ApprovalItem["state"], reason?: string): Chat[] {
  return chats.map((c) => (c.id !== chatId ? c : {
    ...c, items: c.items.map((i) => (isQuestion(i) && i.request === request ? { ...i, state, ...(reason ? { reason } : {}) } : i)),
  }));
}

/** Words never saved as "Always allow": they would allow anything. Mirrors approval.rs. */
const REFUSED = ["rm", "sudo", "doas", "su", "ssh", "scp", "sh", "bash", "zsh", "eval", "xargs", "env", "dd"];
const NAME = /^[A-Za-z0-9_-]+$/;

/** True for a pattern Claude must not be given: anything but `Bash(<cmd>:*)`, the edit tools or one MCP tool. */
export function isRefused(p: string): boolean {
  if (/[\r\n]/.test(p)) return true;
  if (["Edit", "Write", "MultiEdit", "NotebookEdit"].includes(p)) return false;
  if (p.startsWith("mcp__")) {
    const [server, tool, ...rest] = p.slice(5).split("__");
    return !(server && tool && rest.length === 0 && NAME.test(server) && NAME.test(tool));
  }
  const m = /^Bash\((.+):\*\)$/.exec(p);
  if (!m || !m[1].trim() || !/^[A-Za-z0-9 \-_./]+$/.test(m[1])) return true;
  const first = m[1].split(" ")[0].split("/").pop() ?? "";
  return REFUSED.includes(first);
}

/** Saves a pattern on the chat's agent, or on the chat when it has none. Null when refused. */
export function saveAllow(agents: Agent[], chats: Chat[], chatId: string, pattern: string): { agents: Agent[]; chats: Chat[] } | null {
  if (isRefused(pattern)) return null;
  const chat = chats.find((c) => c.id === chatId);
  if (!chat) return null;
  const add = (list?: string[]) => (list?.includes(pattern) ? list : [...(list ?? []), pattern]);
  if (chat.agentId && agents.some((a) => a.id === chat.agentId)) {
    return { agents: agents.map((a) => (a.id === chat.agentId ? { ...a, allow: add(a.allow) } : a)), chats };
  }
  return { agents, chats: chats.map((c) => (c.id === chatId ? { ...c, allow: add(c.allow) } : c)) };
}

/** Threads with a question waiting for the user. */
export function waitingChats(chats: Chat[]): Set<string> {
  return new Set(chats.filter((c) => c.items.some((i) => isQuestion(i) && i.state === "pending")).map((c) => c.id));
}

const MAX = 2048;
/** The input as a thread keeps it: long strings cut, so a few big writes can't fill storage. Claude still gets the full input. */
export function storedInput(input: Record<string, unknown>): Record<string, unknown> {
  const cut = (v: unknown): unknown =>
    typeof v === "string" ? (v.length > MAX ? `${v.slice(0, MAX)}…` : v)
    : Array.isArray(v) ? v.map(cut)
    : v && typeof v === "object" ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, cut(x)]))
    : v;
  return cut(input) as Record<string, unknown>;
}

/** Enter allows only a question that is not high risk and has been on screen for a second, so a keystroke meant for the composer can't. */
export function enterAllows(risk: string, shownAt: number, now: number): boolean {
  return risk !== "high" && now - shownAt >= 1000;
}
