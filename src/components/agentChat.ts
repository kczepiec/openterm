// Agents and their conversations (threads) with Claude Code / Codex accounts.
//
// An agent is a saved profile: name, instructions, project, account, model, access level, a memory and
// routines. Each agent has one main conversation and any number of task threads. A thread keeps one CLI
// conversation going: the first turn starts it under the thread's own id (Claude) or gets an id back
// (Codex), later turns resume it. A thread sticks to the account that answered first, because the
// conversation lives in that account's config folder.
//
// The agent's name, instructions and memories go to the CLI as system instructions (Claude: on every
// turn, so new memories show up at once; Codex: on a thread's first turn). The agent keeps a fact by
// writing <remember>…</remember> and drops one with <forget>…</forget>; OpenTerm applies them and hides
// the tags. An agent runs at most TASK_LIMIT task threads at once; more wait in line.
//
// Everything is kept in localStorage; runs keep going while you look elsewhere, and routines are
// checked every 30 seconds while the app is open.
import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { runAgent, type Kind, type PermissionMode } from "./Providers";

export type ChatItem =
  | { role: "user"; text: string; files?: string[] }
  | { role: "agent"; text: string }
  | { role: "tool"; name: string }
  | { role: "memory"; text: string }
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
  /** The agent this thread belongs to. */
  agentId?: string;
  /** A task thread; the agent's main conversation has this unset. */
  task?: boolean;
  /** Set when a routine started this thread. */
  routine?: string;
  /** A task waiting for a free slot: the prompt it will run. */
  pending?: string;
  /** When the thread was archived; archived threads are hidden from the task list. */
  archived?: number;
};

export type Frequency = "hour" | "day" | "weekday" | "week";

export type Routine = {
  id: string;
  prompt: string;
  every: Frequency;
  /** "HH:MM"; for hourly routines only the minutes count. */
  at: string;
  /** 0 = Sunday … 6 = Saturday, for weekly routines. */
  day: number;
  enabled: boolean;
  created: number;
  lastRun: number | null;
  /** A run missed while OpenTerm was closed: run it once on open, or skip it. */
  missed?: "once" | "skip";
  /** Where the run goes: a new task thread, or the agent's main conversation. */
  runIn?: "thread" | "chat";
};

export type Skill = { slug: string; name: string; description: string; path: string; files: number };

let library: Skill[] = [];
/** Reloads the skill library from disk. */
export async function loadSkills(): Promise<Skill[]> {
  library = await invoke<Skill[]>("skills_list").catch(() => library);
  subs.forEach((f) => f());
  return library;
}
const attached = (a: Agent) => library.filter((s) => a.skills?.includes(s.slug));

export type Memory = { id: string; text: string; created: number; by: "agent" | "user" };

export type Agent = {
  id: string;
  name: string;
  color: string;
  instructions: string;
  cwd: string;
  pick: string;
  mode: PermissionMode;
  model: string;
  memoryOn: boolean;
  memories: Memory[];
  /** Slugs of library skills attached to this agent. */
  skills?: string[];
  /** Seed of the mascot; the agent id when not set. */
  avatarSeed?: string;
  /** Ids of MCP servers (connectors) attached to this agent. */
  mcp?: string[];
  routines: Routine[];
  created: number;
};

export const COLORS = ["#7c8cf8", "#d97757", "#4fb286", "#e0a93b", "#c26bd1", "#4aa8d8", "#e2637a", "#8f9aa8"];

const CHATS_KEY = "openterm.chats";
const AGENTS_KEY = "openterm.agents.v1";
const MAX_CHATS = 200;
const MAX_ITEMS = 400;
export const MEMORY_TEXT = 500;
const MAX_MEMORIES = 256;
/** Task threads one agent runs at once; the main conversation does not count. */
export const TASK_LIMIT = 4;

function load<T>(key: string, fallback: T): T {
  try { const v = localStorage.getItem(key); return v ? (JSON.parse(v) as T) : fallback; } catch { return fallback; }
}

let chats: Chat[] = load<Chat[]>(CHATS_KEY, []);
let agents: Agent[] = (load<Agent[] | null>(AGENTS_KEY, null) ?? migrate()).map(upgrade);

/** Older agents kept memory as one text; it becomes a list of facts. */
function upgrade(a: Agent & { memory?: string }): Agent {
  if (Array.isArray(a.memories)) return a;
  const memories = (a.memory ?? "").split("\n").map((l) => l.replace(/^\s*[-*]\s*/, "").trim()).filter(Boolean)
    .map((text) => ({ id: crypto.randomUUID(), text: text.slice(0, MEMORY_TEXT), created: a.created, by: "agent" as const }));
  const { memory: _old, ...rest } = a;
  return { ...rest, memories };
}
const running = new Map<string, () => void>();
const subs = new Set<() => void>();

/** First run of the agents model: older chats move to a default agent so nothing is lost. */
function migrate(): Agent[] {
  const pl = (localStorage.getItem("openterm.lang") ?? "").includes("pl") || navigator.language.startsWith("pl");
  const first = chats[0];
  const agent = blankAgent(pl ? "Asystent" : "Assistant", first?.cwd ?? "", COLORS[0]);
  if (first) { agent.pick = first.account ? `id:${first.account}` : first.pick; agent.mode = first.mode; agent.model = first.model ?? ""; }
  chats = chats.map((c) => ({ ...c, agentId: agent.id, task: true }));
  try { localStorage.setItem(CHATS_KEY, JSON.stringify(chats)); localStorage.setItem(AGENTS_KEY, JSON.stringify([agent])); } catch { /* ignore */ }
  return [agent];
}

export function blankAgent(name: string, cwd: string, color: string): Agent {
  return {
    id: crypto.randomUUID(), name, color, instructions: "", cwd, pick: "", mode: "acceptEdits", model: "",
    memoryOn: true, memories: [], routines: [], created: Date.now(),
  };
}

function commit() {
  chats = chats.slice(0, MAX_CHATS);
  try { localStorage.setItem(CHATS_KEY, JSON.stringify(chats)); } catch { /* full: keep in memory */ }
  try { localStorage.setItem(AGENTS_KEY, JSON.stringify(agents)); } catch { /* ignore */ }
  subs.forEach((f) => f());
}

function update(id: string, f: (c: Chat) => Chat) {
  chats = chats.map((c) => (c.id === id ? f(c) : c));
  commit();
}

function push(id: string, item: ChatItem) {
  update(id, (c) => ({ ...c, items: [...c.items, item].slice(-MAX_ITEMS), updated: Date.now() }));
}

export function useAgents() {
  const [, bump] = useState(0);
  useEffect(() => {
    const f = () => bump((n) => n + 1);
    subs.add(f);
    return () => { subs.delete(f); };
  }, []);
  return { agents, chats, library, isRunning: (id: string) => running.has(id) };
}

// ---------- agents ----------

export function saveAgent(agent: Agent) {
  agents = agents.some((a) => a.id === agent.id) ? agents.map((a) => (a.id === agent.id ? agent : a)) : [...agents, agent];
  commit();
  void workspace(agent);
}

/** Each agent's own folder under the agents folder; it works there when it has no project. */
const workspaces = new Map<string, string>();
export async function workspace(a: Agent): Promise<string> {
  const dir = workspaces.get(a.id) ?? await invoke<string>("agent_workspace", { id: a.id, name: a.name }).catch(() => "");
  if (dir) workspaces.set(a.id, dir);
  return dir;
}
/** Asks again after the agents folder changed. */
export function resetWorkspaces() {
  workspaces.clear();
  agents.forEach((a) => void workspace(a));
}

export function patchAgent(id: string, patch: Partial<Agent>) {
  agents = agents.map((a) => (a.id === id ? { ...a, ...patch } : a));
  commit();
}

export function removeAgent(id: string) {
  chats.filter((c) => c.agentId === id).forEach((c) => running.get(c.id)?.());
  chats = chats.filter((c) => c.agentId !== id);
  agents = agents.filter((a) => a.id !== id);
  commit();
}

export function threadStatus(c: Chat): "running" | "queued" | "failed" | "done" | "idle" {
  if (running.has(c.id)) return "running";
  if (c.pending !== undefined) return "queued";
  const last = [...c.items].reverse().find((i) => i.role !== "memory");
  if (!last || last.role === "user") return "idle";
  return last.role === "error" ? "failed" : "done";
}

export type Mood = "idle" | "working" | "waiting" | "error";

/** How the agent is doing, for its mascot: working beats waiting beats a failed last thread. */
export function agentMood(agentId: string, list: Chat[] = chats): Mood {
  const own = list.filter((c) => c.agentId === agentId && !c.archived);
  if (own.some((c) => running.has(c.id))) return "working";
  if (own.some((c) => c.pending !== undefined)) return "waiting";
  const last = own.reduce<Chat | null>((m, c) => (!m || c.updated > m.updated ? c : m), null);
  return last && threadStatus(last) === "failed" ? "error" : "idle";
}

/** The agent's main conversation, created on first use. */
export function mainThread(agentId: string): string {
  const found = chats.find((c) => c.agentId === agentId && !c.task);
  if (found) return found.id;
  return newThread(agentId, {});
}

function newThread(agentId: string, extra: Partial<Chat>): string {
  const a = agents.find((x) => x.id === agentId)!;
  const chat: Chat = {
    id: crypto.randomUUID(), title: "", cwd: a.cwd, pick: a.pick, account: null, accountName: null, mode: a.mode, model: a.model,
    session: crypto.randomUUID(), started: false, items: [], updated: Date.now(), agentId, ...extra,
  };
  chats = [chat, ...chats];
  commit();
  return chat.id;
}

const busyTasks = (agentId: string) => chats.filter((c) => c.agentId === agentId && c.task && running.has(c.id)).length;

/** Starts a task thread for the agent, or queues it when the agent already runs TASK_LIMIT tasks. */
export function startTask(agentId: string, prompt: string, routine?: string): string {
  const id = newThread(agentId, { task: true, routine });
  if (busyTasks(agentId) < TASK_LIMIT) { sendChat(id, prompt); return id; }
  update(id, (c) => ({ ...c, title: prompt.trim().split("\n")[0].slice(0, 80), pending: prompt.trim(), items: [{ role: "user", text: prompt.trim() }] }));
  return id;
}

/** Starts queued tasks, oldest first, while the agent has free slots. */
function drain(agentId: string) {
  const waiting = chats.filter((c) => c.agentId === agentId && c.pending !== undefined).sort((a, b) => a.updated - b.updated);
  for (const c of waiting) {
    if (busyTasks(agentId) >= TASK_LIMIT) break;
    const prompt = c.pending!;
    update(c.id, (x) => ({ ...x, pending: undefined }));
    run(c.id, prompt);
  }
}

export function archiveChat(id: string, on: boolean) {
  update(id, (c) => ({ ...c, archived: on ? Date.now() : undefined }));
}

export function addMemory(agentId: string, text: string, by: Memory["by"] = "user") {
  const t = text.trim().replace(/\s+/g, " ").slice(0, MEMORY_TEXT);
  if (!t) return;
  agents = agents.map((a) => {
    if (a.id !== agentId || a.memories.some((m) => m.text.toLowerCase() === t.toLowerCase())) return a;
    let memories = [...a.memories, { id: crypto.randomUUID(), text: t, created: Date.now(), by }];
    // over the cap the oldest facts the agent saved go first; the user's own stay
    while (memories.length > MAX_MEMORIES) {
      const i = memories.findIndex((m) => m.by === "agent");
      memories.splice(i < 0 ? 0 : i, 1);
    }
    return { ...a, memories };
  });
  commit();
}

export function removeMemory(agentId: string, memoryId: string) {
  agents = agents.map((a) => (a.id === agentId ? { ...a, memories: a.memories.filter((m) => m.id !== memoryId) } : a));
  commit();
}

export function removeChat(id: string) {
  running.get(id)?.();
  chats = chats.filter((c) => c.id !== id);
  commit();
}

export function stopChat(id: string) {
  running.get(id)?.();
  const c = chats.find((x) => x.id === id);
  if (c?.pending !== undefined) update(id, (x) => ({ ...x, pending: undefined, items: [...x.items, { role: "error", text: "Cancelled" }] }));
}

/** The agent's system instructions: who it is, its rules and what it remembers. */
function systemPrompt(a: Agent): string {
  const parts = [`You are "${a.name}", an agent working in OpenTerm.`];
  if (a.instructions.trim()) parts.push(`Your instructions:\n${a.instructions.trim()}`);
  const skills = attached(a);
  if (skills.length) {
    parts.push([
      "You have these skills. When a task matches one, read its SKILL.md before you start and follow it; files it mentions sit next to it.",
      ...skills.map((s) => `- ${s.name}: ${s.description || "(no description)"} (${s.path})`),
    ].join("\n"));
  }
  if (a.memoryOn) {
    parts.push(a.memories.length
      ? `Your saved memories (${a.memories.length}):\n${a.memories.map((m) => `- ${m.text}`).join("\n")}`
      : "You have no saved memories yet.");
    parts.push([
      "To save a fact that will matter in later conversations (a preference, a decision, how this project works), write it on its own line as <remember>the fact</remember>.",
      `Keep each fact under ${MEMORY_TEXT} characters and self-contained. To drop a saved fact that is wrong or outdated, write <forget>its exact text</forget>.`,
      "Do not save secrets, passwords or tokens.",
    ].join(" "));
  }
  return parts.join("\n\n");
}

const REMEMBER = /<remember>([\s\S]*?)<\/remember>/g;
const FORGET = /<forget>([\s\S]*?)<\/forget>/g;

/** Applies <remember>/<forget> in a reply to the agent's memory and returns the reply without them. */
function applyMemory(agentId: string | undefined, text: string): { text: string; saved: string[]; dropped: string[] } {
  const a = agents.find((x) => x.id === agentId);
  if (!a?.memoryOn || (!text.includes("<remember>") && !text.includes("<forget>"))) return { text, saved: [], dropped: [] };
  const norm = (t: string) => t.trim().replace(/\s+/g, " ");
  const saved = [...text.matchAll(REMEMBER)].map((m) => norm(m[1])).filter(Boolean);
  const dropped = [...text.matchAll(FORGET)].map((m) => norm(m[1]).toLowerCase()).filter(Boolean);
  if (dropped.length) {
    agents = agents.map((x) => (x.id === a.id ? { ...x, memories: x.memories.filter((m) => !dropped.includes(m.text.toLowerCase())) } : x));
  }
  saved.forEach((f) => addMemory(a.id, f, "agent"));
  return { text: text.replace(REMEMBER, "").replace(FORGET, "").replace(/\n{3,}/g, "\n\n").trim(), saved, dropped };
}

export function sendChat(id: string, text: string, files: string[] = []) {
  const chat = chats.find((c) => c.id === id);
  if (!chat || running.has(id) || chat.pending !== undefined || (!text.trim() && !files.length)) return;
  const title = text.trim().split("\n")[0].slice(0, 80) || files.map((f) => f.split("/").pop()).join(", ").slice(0, 80);
  update(id, (c) => ({
    ...c, title: c.title || title, archived: undefined,
    items: [...c.items, { role: "user" as const, text: text.trim(), ...(files.length ? { files } : {}) }].slice(-MAX_ITEMS), updated: Date.now(),
  }));
  // move the thread to the top
  chats = [chats.find((c) => c.id === id)!, ...chats.filter((c) => c.id !== id)];
  run(id, text, files);
}

/** Runs one turn of a thread whose user message is already in it. */
function run(id: string, text: string, files: string[] = []) {
  const chat = chats.find((c) => c.id === id);
  if (!chat) return;
  const agent = agents.find((a) => a.id === chat.agentId);
  const [type, val] = chat.pick.split(":");
  let answered = false;
  const agentText = (raw: string) => {
    const { text: shown, saved, dropped } = applyMemory(chat.agentId, raw);
    if (shown) push(id, { role: "agent", text: shown });
    saved.forEach((f) => push(id, { role: "memory", text: f }));
    if (dropped.length) push(id, { role: "memory", text: `− ${dropped.join("; ")}` });
  };
  const handle = runAgent({
    prompt: files.length
      ? `${text.trim()}\n\nAttached files (read them as needed):\n${files.map((f) => `- ${f}`).join("\n")}`.trim()
      : text.trim(),
    files,
    system: agent ? systemPrompt(agent) : undefined,
    skills: agent ? attached(agent).length > 0 : false,
    mcp: agent?.mcp ?? [],
    cwd: chat.cwd || (agent && workspaces.get(agent.id)) || "",
    permissionMode: chat.mode,
    // the model set in the agent's profile, also for threads started before it changed
    model: (agent ? agent.model : chat.model) || undefined,
    providerId: chat.account ?? (type === "id" ? val : undefined),
    kind: chat.account ? undefined : type === "kind" ? (val as Kind) : undefined,
    sessionId: chat.session,
    resume: chat.started,
  }, (e) => {
    switch (e.type) {
      case "account": update(id, (c) => ({ ...c, account: e.id, accountName: e.name })); break;
      case "session": update(id, (c) => ({ ...c, session: e.id })); break;
      case "text": answered = true; agentText(e.text); update(id, (c) => ({ ...c, started: true })); break;
      case "tool": push(id, { role: "tool", name: e.name }); update(id, (c) => ({ ...c, started: true })); break;
      case "done":
        update(id, (c) => ({ ...c, started: true }));
        if (e.is_error) push(id, { role: "error", text: e.result });
        else if (!answered && e.result.trim()) agentText(e.result);
        break;
      case "error": if (e.message !== "Stopped") push(id, { role: "error", text: e.message }); break;
    }
  });
  running.set(id, () => { handle.cancel(); });
  commit();
  handle.done.catch((err) => push(id, { role: "error", text: String(err) })).finally(() => {
    running.delete(id);
    commit();
    if (chat.agentId) drain(chat.agentId);
  });
}

/** Imports the background-queue tasks once, as task threads of the first agent. */
export function importQueueTasks(tasks: { id: string; prompt: string; cwd: string; result: string; error: string;
  account: string | null; created: number; log: { kind: string; text: string }[] }[]) {
  if (localStorage.getItem("openterm.agents.queueImported") || !agents.length) return;
  localStorage.setItem("openterm.agents.queueImported", "1");
  const a = agents[0];
  const known = new Set(chats.map((c) => c.id));
  const threads: Chat[] = tasks.filter((x) => !known.has(x.id)).map((x) => ({
    id: x.id, title: x.prompt.split("\n")[0].slice(0, 80), cwd: x.cwd, pick: a.pick, account: null, accountName: x.account,
    mode: a.mode, model: a.model, session: crypto.randomUUID(), started: false, updated: x.created * 1000, agentId: a.id, task: true,
    items: [
      { role: "user", text: x.prompt },
      ...x.log.filter((l) => l.kind === "tool").map((l) => ({ role: "tool" as const, name: l.text })),
      ...(x.result ? [{ role: "agent" as const, text: x.result }] : []),
      ...(x.error ? [{ role: "error" as const, text: x.error }] : []),
    ],
  }));
  if (!threads.length) return;
  chats = [...chats, ...threads].sort((p, q) => q.updated - p.updated);
  commit();
}

// ---------- routines ----------

function atParts(at: string) {
  const [h, m] = at.split(":").map((n) => Number(n) || 0);
  return { h: Math.min(23, Math.max(0, h)), m: Math.min(59, Math.max(0, m)) };
}

/** The first time the routine is due after `after` (ms). */
export function nextRun(r: Routine, after: number): number {
  const { h, m } = atParts(r.at);
  const d = new Date(after);
  if (r.every === "hour") {
    d.setMinutes(m, 0, 0);
    if (d.getTime() <= after) d.setHours(d.getHours() + 1);
    return d.getTime();
  }
  d.setHours(h, m, 0, 0);
  for (let i = 0; i < 8; i++) {
    const ok = d.getTime() > after
      && (r.every === "day" || (r.every === "weekday" && d.getDay() >= 1 && d.getDay() <= 5) || (r.every === "week" && d.getDay() === r.day));
    if (ok) return d.getTime();
    d.setDate(d.getDate() + 1);
  }
  return d.getTime();
}

function markRun(agentId: string, routineId: string) {
  agents = agents.map((x) => (x.id === agentId ? { ...x, routines: x.routines.map((y) => (y.id === routineId ? { ...y, lastRun: Date.now() } : y)) } : x));
  commit();
}

/** Runs a routine now. A run still going (or waiting) is not doubled: the new one is skipped. */
export function runRoutine(agentId: string, routineId: string): boolean {
  const a = agents.find((x) => x.id === agentId);
  const r = a?.routines.find((x) => x.id === routineId);
  if (!a || !r) return false;
  markRun(agentId, routineId);
  if (chats.some((c) => c.routine === r.id && (running.has(c.id) || c.pending !== undefined))) return false;
  if (r.runIn === "chat") {
    const main = mainThread(agentId);
    if (running.has(main)) return false;
    update(main, (c) => ({ ...c, routine: r.id }));
    sendChat(main, r.prompt);
  } else {
    startTask(agentId, r.prompt, r.id);
  }
  return true;
}

/** A due time this far in the past means the app was closed when it came. */
const LATE = 5 * 60_000;

function tickRoutines() {
  const now = Date.now();
  for (const a of agents) {
    for (const r of a.routines) {
      if (!r.enabled || !r.prompt.trim()) continue;
      const due = nextRun(r, r.lastRun ?? r.created);
      if (now < due) continue;
      // missed slots collapse into one run, or none when the routine skips missed runs
      if (r.missed === "skip" && now - due > LATE) markRun(a.id, r.id);
      else runRoutine(a.id, r.id);
    }
  }
}

window.setInterval(tickRoutines, 30_000);
window.setTimeout(tickRoutines, 5_000);
void loadSkills();
agents.forEach((a) => void workspace(a));
