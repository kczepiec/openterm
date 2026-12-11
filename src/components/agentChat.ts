// Chats with Claude Code / Codex accounts. Each chat keeps one CLI conversation going: the first
// turn starts it under the chat's own id (Claude) or gets an id back (Codex), later turns resume it.
// A chat sticks to the account that answered first, because the conversation lives in that
// account's config folder. Chats are kept in localStorage; a run keeps going while you look away.
import { useEffect, useState } from "react";
import { runAgent, type Kind, type PermissionMode } from "./Providers";

export type ChatItem =
  | { role: "user"; text: string }
  | { role: "agent"; text: string }
  | { role: "tool"; name: string }
  | { role: "error"; text: string };

export type Chat = {
  id: string;
  title: string;
  cwd: string;
  /** "", "kind:claude", "kind:codex" or "id:<account>" until the first answer; then the account id. */
  pick: string;
  account: string | null;
  accountName: string | null;
  mode: PermissionMode;
  /** CLI model name or alias; empty means the account's default. */
  model?: string;
  session: string;
  started: boolean;
  items: ChatItem[];
  updated: number;
};

const KEY = "openterm.chats";
const MAX_CHATS = 40;
const MAX_ITEMS = 400;

let chats: Chat[] = (() => {
  try { return JSON.parse(localStorage.getItem(KEY) ?? "[]") as Chat[]; } catch { return []; }
})();
const running = new Map<string, () => void>();
const subs = new Set<() => void>();

function commit() {
  chats = chats.slice(0, MAX_CHATS);
  try { localStorage.setItem(KEY, JSON.stringify(chats)); } catch { /* full: keep in memory */ }
  subs.forEach((f) => f());
}

function update(id: string, f: (c: Chat) => Chat) {
  chats = chats.map((c) => (c.id === id ? f(c) : c));
  commit();
}

function push(id: string, item: ChatItem) {
  update(id, (c) => ({ ...c, items: [...c.items, item].slice(-MAX_ITEMS), updated: Date.now() }));
}

export function useChats() {
  const [, bump] = useState(0);
  useEffect(() => {
    const f = () => bump((n) => n + 1);
    subs.add(f);
    return () => { subs.delete(f); };
  }, []);
  return { chats, isRunning: (id: string) => running.has(id) };
}

export function setChatModel(id: string, model: string) {
  update(id, (c) => ({ ...c, model }));
}

export function newChat(cwd: string, pick: string, mode: PermissionMode, model = ""): string {
  const chat: Chat = {
    id: crypto.randomUUID(), title: "", cwd, pick, account: null, accountName: null, mode, model,
    session: crypto.randomUUID(), started: false, items: [], updated: Date.now(),
  };
  chats = [chat, ...chats];
  commit();
  return chat.id;
}

export function removeChat(id: string) {
  running.get(id)?.();
  chats = chats.filter((c) => c.id !== id);
  commit();
}

export function stopChat(id: string) {
  running.get(id)?.();
}

export function sendChat(id: string, text: string) {
  const chat = chats.find((c) => c.id === id);
  if (!chat || running.has(id) || !text.trim()) return;
  const [type, val] = chat.pick.split(":");
  update(id, (c) => ({
    ...c, title: c.title || text.trim().split("\n")[0].slice(0, 80),
    items: [...c.items, { role: "user" as const, text: text.trim() }].slice(-MAX_ITEMS), updated: Date.now(),
  }));
  // move the chat to the top
  chats = [chats.find((c) => c.id === id)!, ...chats.filter((c) => c.id !== id)];
  let answered = false;
  const run = runAgent({
    prompt: text.trim(),
    cwd: chat.cwd,
    permissionMode: chat.mode,
    model: chat.model || undefined,
    providerId: chat.account ?? (type === "id" ? val : undefined),
    kind: chat.account ? undefined : type === "kind" ? (val as Kind) : undefined,
    sessionId: chat.session,
    resume: chat.started,
  }, (e) => {
    switch (e.type) {
      case "account": update(id, (c) => ({ ...c, account: e.id, accountName: e.name })); break;
      case "session": update(id, (c) => ({ ...c, session: e.id })); break;
      case "text": answered = true; push(id, { role: "agent", text: e.text }); update(id, (c) => ({ ...c, started: true })); break;
      case "tool": push(id, { role: "tool", name: e.name }); update(id, (c) => ({ ...c, started: true })); break;
      case "done":
        update(id, (c) => ({ ...c, started: true }));
        if (e.is_error) push(id, { role: "error", text: e.result });
        else if (!answered && e.result.trim()) push(id, { role: "agent", text: e.result });
        break;
      case "error": if (e.message !== "Stopped") push(id, { role: "error", text: e.message }); break;
    }
  });
  running.set(id, () => { run.cancel(); });
  commit();
  run.done.catch((err) => push(id, { role: "error", text: String(err) })).finally(() => {
    running.delete(id);
    commit();
  });
}
