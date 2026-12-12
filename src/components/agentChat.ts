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
// The board is a kanban shared by the user and every agent. Agents see the open cards in their system
// instructions and use tags as with memory: <card> proposes one, which the user adds or skips in the
// chat, <take> starts a task thread on one, <move> moves one. A card's thread moves it to "doing" while it runs and to "review" when it ends. An agent
// with boardAuto takes cards on its own while it has free task slots: first the ones meant for it,
// then the ones meant for anybody.
//
// Everything is kept in localStorage; runs keep going while you look elsewhere, and routines are
// checked every 30 seconds while the app is open.
import { useEffect, useState, useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { runAgent, type Kind, type PermissionMode } from "./Providers";
import { applyAnswer, ASK_TOOL, askQuestions, closeStale, pageText, redactForStorage, saveAllows, storedApprovalInput, waitingChats, type Decision } from "./approvalState";
import { boardUpdate, memoryBlock, searchMemories, WORK_RULES } from "./agentPrompt";
import { answerAfter, boardHowTo, mayStart, memberReply, mentionTarget, TAKE_TAG, takeIds, teamBrief, teamRole, type Group } from "./teamState";
import { applyFlowEvent, staleFlows, turnPrompt, type FlowEvent } from "./flowState";
import { findProposal, proposalItem, proposedAgent, type AgentProposalItem } from "./agentProposal";
import { AUTO_MIGRATION_KEY, autoMigration, codexPick } from "./autoMode";
import { handoffs as handoffsReduce, opensPane, tabsReduce, type AgentTab, type Handoff } from "./browserHandoff";
import { dialogs as dialogsReduce, type DialogEvent, type PageDialog } from "./browserDialog";
import { notify } from "../notify";
import { tr } from "../i18n";

export type ChatItem =
  | { role: "user"; text: string; files?: string[] }
  /** `agentId` names the speaker in a group thread; `node` the flow node that answered. */
  | { role: "agent"; text: string; agentId?: string; node?: string }
  /** The orchestrator hands a task to a member (agent ids). */
  | { role: "handoff"; from: string; to: string; task: string }
  | { role: "tool"; name: string }
  | { role: "memory"; text: string }
  /** Old board notes, kept so threads saved before card items still show them. */
  | { role: "board"; text: string }
  | CardItem
  | AgentProposalItem
  | ApprovalItem
  | FlowItem
  /** A Command or Condition node's result in a flow run. */
  | { role: "step"; name: string; text: string; ok: boolean }
  | { role: "error"; text: string };

/** One node of a flow run: its last run number, and its limit (`max_runs`). */
export type FlowStage = { nodeId: string; name: string; runNo: number; limit: number; status: "running" | "ok" | "failed" | "skipped" | "cancelled" };

/** A flow run from the agent's loop rules (flowState.ts); "stopped" = cut off by a reload. */
export type FlowItem = { role: "flow"; runId: string; stages: FlowStage[]; status: "running" | "ok" | "failed" | "cancelled" | "stopped" };

/** An Agent node's CLI conversation in a thread, resumed on the next message. */
export type NodeSession = { account: string; kind: Kind; id: string };

/** What a browser question is for, as the backend read it before asking (browser_tools.rs `Context`):
 *  the page, the element as `role "name"`, and for an Open the address as it will really be opened. */
export type BrowserContext = { url?: string; host?: string; title?: string; target?: string; opens?: { url: string; host: string } };

/** An agent asks to run something not on its allow list (board_mcp.rs `approve`). */
export type ApprovalItem = {
  role: "approval";
  request: string;
  tool: string;
  input: Record<string, unknown>;
  risk: "low" | "medium" | "high";
  reasons: string[];
  host?: string;
  /** The "Always allow" patterns to offer, one per part of a compound command; empty for high risk
   *  and ssh. Items saved before 0.2.23 keep one string. */
  suggest?: string | string[];
  /** The patterns saved with "Always allow". */
  saved?: string[];
  cwd?: string;
  /** Browser actions: which page and element the question is for (board_mcp.rs `approve`). */
  browser?: BrowserContext;
  state: "pending" | "allowed" | "always" | "denied" | "answered" | "stopped";
  reason?: string;
  /** An AskUserQuestion's answers, by question text. */
  answers?: Record<string, string>;
};

/** A board card in the chat. "propose" waits for the user: with `state` it was added or skipped. */
export type { AgentProposalItem };

export type CardItem = {
  role: "card";
  act: "propose" | "take" | "move";
  /** The card on the board; a proposal has one once it is added. */
  cardId?: string;
  title: string;
  body?: string;
  /** Proposals: the agent the card is meant for, and the project it gets. */
  agentId?: string;
  project?: string;
  to?: Column;
  state?: "added" | "skipped";
};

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
  /** "Always allow" patterns of a thread with no agent. */
  allow?: string[];
  /** A team thread: the group it belongs to. `agentId` is unset. */
  groupId?: string;
  /** A team thread's CLI conversation per agent, created on the agent's first turn. `account` is the one that answered first. */
  sessions?: Record<string, { id: string; started: boolean; account?: string }>;
  /** The open cards last sent with a message in this thread (see boardUpdate). */
  boardSent?: string;
  /** Each flow node's last session in this thread, by node id (the agent's loop rules). */
  flowSessions?: Record<string, NodeSession>;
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
  /** Takes board cards on its own while it has free task slots. */
  boardAuto?: boolean;
  /** Patterns the user allowed with "Always allow" (Claude permission syntax). */
  allow?: string[];
  /** Loop rules: the automation a message in its thread runs instead of a plain turn. */
  loop?: string;
  created: number;
};

export type Column = "todo" | "doing" | "review" | "done";
export const COLUMNS: Column[] = ["todo", "doing", "review", "done"];

export type Card = {
  /** Short, so agents can write it in tags. */
  id: string;
  title: string;
  body: string;
  column: Column;
  /** The agent the card is for; unset means anybody. */
  agentId?: string;
  /** The task thread working on the card. */
  thread?: string;
  /** Project folder the work happens in; unset means the agent's own project. */
  project?: string;
  /** "user", "jira" or the id of the agent that added it. */
  by: string;
  created: number;
  updated: number;
  /** The workspace whose board shows it; unset (cards from before workspaces) shows in every one. */
  ws?: string;
  /** The Jira issue the card mirrors: its key, the status last seen and Jira's `updated` last applied. */
  jira?: { key: string; status: string; seen: string };
};

export const COLORS = ["#7c8cf8", "#d97757", "#4fb286", "#e0a93b", "#c26bd1", "#4aa8d8", "#e2637a", "#8f9aa8"];

const CHATS_KEY = "openterm.chats";
const AGENTS_KEY = "openterm.agents.v1";
const BOARD_KEY = "openterm.board.v1";
const GROUPS_KEY = "openterm.groups.v1";
const MAX_CARDS = 300;
/** Open cards listed in an agent's instructions. */
const BOARD_IN_PROMPT = 40;
export const CARD_TITLE = 120;
const MAX_CHATS = 200;
const MAX_ITEMS = 400;
export const MEMORY_TEXT = 500;
const MAX_MEMORIES = 256;
/** Task threads one agent runs at once; the main conversation does not count. */
export const TASK_LIMIT = 4;

function load<T>(key: string, fallback: T): T {
  try { const v = localStorage.getItem(key); return v ? (JSON.parse(v) as T) : fallback; } catch { return fallback; }
}

let chats: Chat[] = closeStale(load<Chat[]>(CHATS_KEY, [])).map((c) => ({ ...c, items: staleFlows(c.items) }));
let agents: Agent[] = (load<Agent[] | null>(AGENTS_KEY, null) ?? migrate()).map(upgrade);
let cards: Card[] = load<Card[]>(BOARD_KEY, []);
let groups: Group[] = load<Group[]>(GROUPS_KEY, []);

/** Older agents kept memory as one text; it becomes a list of facts. */
function upgrade(a: Agent & { memory?: string }): Agent {
  if (Array.isArray(a.memories)) return a;
  const memories = (a.memory ?? "").split("\n").map((l) => l.replace(/^\s*[-*]\s*/, "").trim()).filter(Boolean)
    .map((text) => ({ id: crypto.randomUUID(), text: text.slice(0, MEMORY_TEXT), created: a.created, by: "agent" as const }));
  const { memory: _old, ...rest } = a;
  return { ...rest, memories };
}
/** Cancel functions of running turns: by chat id, and by `${chatId}:${agentId}` in team threads. */
const running = new Map<string, () => void>();
/** A thread has a turn running; in a team thread, any agent's. */
const busy = (chatId: string) => running.has(chatId) || [...running.keys()].some((k) => k.startsWith(`${chatId}:`));
const subs = new Set<() => void>();

/** First run of the agents model: older chats move to a default agent so nothing is lost. */
function migrate(): Agent[] {
  const pl = (localStorage.getItem("openterm.lang") ?? "").includes("pl") || navigator.language.startsWith("pl");
  const first = chats[0];
  const agent = blankAgent(pl ? "Asystent" : "Assistant", first?.cwd ?? "", COLORS[0]);
  if (first) { agent.pick = first.account ? `id:${first.account}` : first.pick; agent.mode = first.mode; agent.model = first.model ?? ""; }
  chats = chats.map((c) => ({ ...c, agentId: agent.id, task: true }));
  try { localStorage.setItem(CHATS_KEY, JSON.stringify(redactForStorage(chats))); localStorage.setItem(AGENTS_KEY, JSON.stringify([agent])); } catch { /* ignore */ }
  return [agent];
}

export function blankAgent(name: string, cwd: string, color: string): Agent {
  return {
    id: crypto.randomUUID(), name, color, instructions: "", cwd, pick: "", mode: "auto", model: "",
    memoryOn: true, memories: [], routines: [], created: Date.now(),
  };
}

/** Once: Claude agents and threads asking before edits or commands move to Auto (autoMode.ts). Needs
 *  the accounts to tell Codex picks apart; if they can't be read it tries again on the next start. */
export async function migrateAutoMode() {
  if (localStorage.getItem(AUTO_MIGRATION_KEY)) return;
  try {
    const [accounts, settings] = await Promise.all([
      invoke<{ id: string; kind: string }[]>("providers_list"), invoke<{ default_kind: string }>("providers_settings"),
    ]);
    const out = autoMigration(localStorage.getItem(AUTO_MIGRATION_KEY), agents, chats, (p) => codexPick(p, accounts, settings.default_kind));
    if (!out) return;
    // tell the user once, if anything moved
    const moved = out.agents.some((a, i) => a.mode !== agents[i]?.mode);
    agents = out.agents;
    chats = out.chats;
    localStorage.setItem(AUTO_MIGRATION_KEY, "1");
    if (moved) localStorage.setItem(AUTO_NOTICE_KEY, "1");
    commit();
    noticeSubs.forEach((f) => f());
  } catch { /* accounts unreadable: next start */ }
}

const AUTO_NOTICE_KEY = "openterm.autoMode.notice";
const noticeSubs = new Set<() => void>();
/** The one-time "your agents now use Auto" notice, until dismissed. */
export const autoNoticeShown = () => localStorage.getItem(AUTO_NOTICE_KEY) === "1";
export function dismissAutoNotice() { localStorage.removeItem(AUTO_NOTICE_KEY); }
export function subscribeAutoNotice(f: () => void) { noticeSubs.add(f); return () => { noticeSubs.delete(f); }; }

/** A chat that is gone for good: its page in the built-in browser closes and gets no new one. */
const closeBrowser = (id: string) => { void invoke("browser_close", { chatId: id }).catch(() => {}); };

function commit() {
  chats.slice(MAX_CHATS).forEach((c) => closeBrowser(c.id));
  chats = chats.slice(0, MAX_CHATS);
  try { localStorage.setItem(CHATS_KEY, JSON.stringify(redactForStorage(chats))); } catch { /* full: keep in memory */ }
  try { localStorage.setItem(AGENTS_KEY, JSON.stringify(agents)); } catch { /* ignore */ }
  try { localStorage.setItem(BOARD_KEY, JSON.stringify(cards)); } catch { /* ignore */ }
  try { localStorage.setItem(GROUPS_KEY, JSON.stringify(groups)); } catch { /* ignore */ }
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
  return { agents, chats, cards, groups, library, isRunning: busy };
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
  [...running].filter(([k]) => k.endsWith(`:${id}`)).forEach(([, stop]) => stop());
  chats.filter((c) => c.agentId === id).forEach((c) => closeBrowser(c.id));
  chats = chats.filter((c) => c.agentId !== id);
  agents = agents.filter((a) => a.id !== id);
  // its cards go back to anybody; a card it was working on waits again
  cards = cards.map((c) => (c.agentId === id ? { ...c, agentId: undefined, thread: undefined, column: c.column === "doing" ? "todo" : c.column } : c));
  commit();
  // its waiting team turns are answered now, not when another turn ends
  pump();
}

/** A handoff, or a dialog of the chat's page, waits for the user. */
const asksInBrowser = (id: string) => browserUi.handoffs.some((h) => h.chatId === id) || browserUi.dialogs.some((d) => d.chatId === id);

export function threadStatus(c: Chat): "waiting" | "running" | "queued" | "failed" | "done" | "idle" {
  if (c.items.some((i) => i.role === "approval" && i.state === "pending") || asksInBrowser(c.id)) return "waiting";
  if (busy(c.id)) return "running";
  if (c.pending !== undefined) return "queued";
  const last = [...c.items].reverse().find((i) => i.role !== "memory" && i.role !== "board" && i.role !== "card" && i.role !== "approval");
  if (!last || last.role === "user") return "idle";
  return last.role === "error" ? "failed" : "done";
}

export type Mood = "idle" | "working" | "waiting" | "error";

/** How the agent is doing, for its mascot: working beats waiting beats a failed last thread. */
export function agentMood(agentId: string, list: Chat[] = chats): Mood {
  const own = list.filter((c) => c.agentId === agentId && !c.groupId && !c.archived);
  const asking = new Set([...waitingChats(own), ...own.filter((c) => asksInBrowser(c.id)).map((c) => c.id)]);
  if (own.some((c) => running.has(c.id) && !asking.has(c.id))) return "working";
  if (asking.size || own.some((c) => c.pending !== undefined)) return "waiting";
  const last = own.reduce<Chat | null>((m, c) => (!m || c.updated > m.updated ? c : m), null);
  return last && threadStatus(last) === "failed" ? "error" : "idle";
}

/** The agent's main conversation, created on first use. */
export function mainThread(agentId: string): string {
  const found = chats.find((c) => c.agentId === agentId && !c.task && !c.groupId);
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

/** Task threads holding a slot: running and not waiting on a question (a question frees the slot). */
const busyTasks = (agentId: string) => {
  const asking = waitingChats(chats);
  return chats.filter((c) => c.agentId === agentId && c.task && !c.groupId && running.has(c.id) && !asking.has(c.id)).length;
};

/** Starts a task thread for the agent, or queues it when the agent already runs TASK_LIMIT tasks. */
export function startTask(agentId: string, prompt: string, routine?: string, cwd?: string): string {
  const id = newThread(agentId, { task: true, routine, ...(cwd ? { cwd } : {}) });
  if (busyTasks(agentId) < TASK_LIMIT) { sendChat(id, prompt); return id; }
  update(id, (c) => ({ ...c, title: prompt.trim().split("\n")[0].slice(0, 80), pending: prompt.trim(), items: [{ role: "user", text: prompt.trim() }] }));
  return id;
}

/** Starts queued tasks, oldest first, while the agent has free slots. Answers held for a free
 *  slot go first: their turns already started. */
function drain(agentId: string) {
  for (const h of held.filter((x) => chats.find((c) => c.id === x.chatId)?.agentId === agentId)) {
    if (busyTasks(agentId) >= TASK_LIMIT) return;
    held = held.filter((x) => x !== h);
    sendAnswer(h.chatId, h.request, h.decision, h.reason, h.patterns, h.answers);
  }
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
  stopGroup(id);
  closeBrowser(id);
  chats = chats.filter((c) => c.id !== id);
  commit();
}

export function stopChat(id: string) {
  running.get(id)?.();
  stopGroup(id);
  const c = chats.find((x) => x.id === id);
  if (c?.pending !== undefined) update(id, (x) => ({ ...x, pending: undefined, items: [...x.items, { role: "error", text: "Cancelled" }] }));
}

// ---------- board ----------

function cardId(): string {
  for (;;) {
    const id = crypto.randomUUID().replace(/-/g, "").slice(0, 6);
    if (!cards.some((c) => c.id === id)) return id;
  }
}

export const getCards = () => cards;

/** The workspace in front: new cards belong to it. App keeps it current. */
let boardWs: string | undefined;
export function setBoardWs(ws: string) { boardWs = ws; }

/** Told whenever a card changes column, except for changes that came from Jira itself. */
const moveHooks = new Set<(card: Card) => void>();
export function onCardMove(f: (card: Card) => void) { moveHooks.add(f); return () => { moveHooks.delete(f); }; }
const moved = (ids: string[]) => cards.filter((c) => ids.includes(c.id)).forEach((c) => moveHooks.forEach((f) => f(c)));

export function addCard(c: { title: string; body?: string; column?: Column; agentId?: string; project?: string; by?: string; ws?: string; jira?: Card["jira"] }): string | null {
  const title = c.title.trim().replace(/\s+/g, " ").slice(0, CARD_TITLE);
  if (!title) return null;
  const card: Card = { id: cardId(), title, body: (c.body ?? "").trim(), column: c.column ?? "todo", agentId: c.agentId || undefined,
    project: c.project || undefined, by: c.by ?? "user", created: Date.now(), updated: Date.now(), ws: c.ws ?? boardWs, jira: c.jira };
  // over the cap the oldest finished cards go first
  cards = [...cards, card];
  while (cards.length > MAX_CARDS) {
    const i = cards.findIndex((x) => x.column === "done");
    cards.splice(i < 0 ? 0 : i, 1);
  }
  commit();
  pickCards();
  return card.id;
}

/** `quiet`: the change came from Jira, so it is not sent back there. */
export function patchCard(id: string, patch: Partial<Omit<Card, "id">>, quiet = false) {
  const was = cards.find((c) => c.id === id)?.column;
  cards = cards.map((c) => (c.id === id ? { ...c, ...patch, updated: Date.now() } : c));
  commit();
  if (!quiet && patch.column && patch.column !== was) moved([id]);
  if (patch.column === "todo" || patch.agentId !== undefined) pickCards();
}

export function removeCard(id: string) {
  cards = cards.filter((c) => c.id !== id);
  commit();
}

/** A card's thread is busy while it runs or waits for a slot. */
export function cardBusy(c: Card): boolean {
  const th = c.thread ? chats.find((x) => x.id === c.thread) : undefined;
  return !!th && (running.has(th.id) || th.pending !== undefined);
}

/** The agent starts a task thread on the card; the card becomes its own and moves to "doing". */
export function takeCard(cardIdOrPrefix: string, agentId: string): boolean {
  const card = cards.find((c) => c.id === cardIdOrPrefix);
  if (!card || card.column === "done" || cardBusy(card) || !agents.some((a) => a.id === agentId)) return false;
  const prompt = [`Board card [${card.id}]: ${card.title}`, card.body, "Work on this card. When you finish, say what you did: the card then moves to review."]
    .filter(Boolean).join("\n\n");
  const thread = startTask(agentId, prompt, undefined, card.project);
  cards = cards.map((c) => (c.id === card.id ? { ...c, agentId, thread, column: "doing", updated: Date.now() } : c));
  commit();
  if (card.column !== "doing") moved([card.id]);
  return true;
}

const freeSlots = (agentId: string) =>
  TASK_LIMIT - chats.filter((c) => c.agentId === agentId && c.task && (running.has(c.id) || c.pending !== undefined)).length;

/** Agents with boardAuto take waiting cards: first the ones meant for them, then the ones for anybody. */
function pickCards() {
  for (const a of agents) {
    if (!a.boardAuto) continue;
    let free = freeSlots(a.id);
    while (free > 0) {
      const waiting = cards.filter((c) => c.column === "todo" && !cardBusy(c)).sort((p, q) => p.created - q.created);
      const next = waiting.find((c) => c.agentId === a.id) ?? waiting.find((c) => !c.agentId);
      if (!next || !takeCard(next.id, a.id)) break;
      free--;
    }
  }
}

/** A card's thread ended: the card waits for review. */
function cardThreadEnded(threadId: string) {
  if (!cards.some((c) => c.thread === threadId && c.column === "doing")) return;
  const ids = cards.filter((c) => c.thread === threadId && c.column === "doing").map((c) => c.id);
  cards = cards.map((c) => (ids.includes(c.id) ? { ...c, column: "review", updated: Date.now() } : c));
  commit();
  moved(ids);
}

const COLUMN_NAME: Record<Column, string> = { todo: "to do", doing: "in progress", review: "review", done: "done" };

/** The board as the agent sees it; `team` for a turn in a group thread, which may not take cards. */
function boardPrompt(team: boolean): string {
  // the open cards change often: they come with the message (boardLines), so this prompt and its cache stay put
  return [
    "## The OpenTerm board\nThe board is a kanban in OpenTerm shared by the user and all agents" + (agents.length > 1 ? ` (${agents.map((x) => x.name).join(", ")})` : "") + ". Call board_list for its open cards when you need them and none came with the message.",
    boardHowTo(team),
  ].join("\n\n");
}

const ATTR = /(\w+)="([^"]*)"/g;
const attrs = (s: string) => Object.fromEntries([...s.matchAll(ATTR)].map((m) => [m[1].toLowerCase(), m[2]]));
const CARD_TAG = /<card\b([^>]*)>([\s\S]*?)<\/card>/g;
const MOVE_TAG = /<move\b([^>]*?)\/?>(?:<\/move>)?/g;

/** Reads <card>/<take>/<move> in a reply: cards become proposals for the user, takes and moves apply
 *  at once (takes not in a `team` turn). Returns the reply without the tags and a chat item for each. */
function applyBoard(agentId: string | undefined, text: string, project?: string, team = false): { text: string; items: CardItem[] } {
  if (!agentId || !/<(card|take|move)\b/.test(text)) return { text, items: [] };
  const items: CardItem[] = [];
  for (const m of text.matchAll(CARD_TAG)) {
    const at = attrs(m[1]);
    const forName = (at.for ?? "").trim().toLowerCase();
    const target = forName ? agents.find((x) => x.name.toLowerCase() === forName) : undefined;
    const title = (at.title ?? m[2].split("\n")[0]).trim().replace(/\s+/g, " ").slice(0, CARD_TITLE);
    if (title) items.push({ role: "card", act: "propose", title, body: (at.title ? m[2] : "").trim() || undefined, agentId: target?.id, project });
  }
  for (const id of takeIds(text, team)) {
    const card = cards.find((c) => c.id === id);
    if (card && takeCard(id, agentId)) items.push({ role: "card", act: "take", cardId: id, title: card.title });
  }
  for (const m of text.matchAll(MOVE_TAG)) {
    const at = attrs(m[1]);
    const to = at.to as Column;
    const card = cards.find((c) => c.id === at.card);
    if (card && COLUMNS.includes(to)) { patchCard(card.id, { column: to }); items.push({ role: "card", act: "move", cardId: card.id, title: card.title, to }); }
  }
  return { text: text.replace(CARD_TAG, "").replace(TAKE_TAG, "").replace(MOVE_TAG, "").replace(/\n{3,}/g, "\n\n").trim(), items };
}

// ---------- approvals ----------
// Claude asks before anything off its allow list (board_mcp.rs `approve`); the question shows in the
// thread and the user's answer goes back with approval_reply.

type Held = { chatId: string; request: string; decision: Decision; reason?: string; patterns?: string[]; answers?: Record<string, string> };
/** Answers to task threads that found no free slot; drain() sends them when one frees. */
let held: Held[] = [];

/** `patterns`: the "Always allow" patterns just saved; Claude applies them for the rest of the turn too.
 *  `answers`: an AskUserQuestion's answers by question text. */
function sendAnswer(chatId: string, request: string, decision: Decision, reason?: string, patterns?: string[], answers?: Record<string, string>) {
  void invoke("approval_reply", { request, decision, reason: reason ?? null, patterns: patterns ?? null, answers: answers ?? null });
  chats = applyAnswer(chats, chatId, request, decision, reason, answers, patterns);
  commit();
}

/** The user answers a question; "always" also saves `patterns` (on the agent, or the chat); "answered"
 *  sends an AskUserQuestion's `answers`. */
export function answerApproval(chatId: string, request: string, decision: Decision, opts: { reason?: string; patterns?: string[]; answers?: Record<string, string> } = {}) {
  const patterns = decision === "always" ? opts.patterns : undefined;
  if (patterns) {
    const saved = saveAllows(agents, chats, chatId, patterns);
    if (!saved) return;
    agents = saved.agents;
    chats = saved.chats;
  }
  const chat = chats.find((c) => c.id === chatId);
  // a task thread that gave its slot away while waiting takes one back before it goes on
  if (chat?.task && chat.agentId && decision !== "denied" && busyTasks(chat.agentId) >= TASK_LIMIT) {
    held = [...held.filter((h) => h.request !== request), { chatId, request, decision, reason: opts.reason, patterns, answers: opts.answers }];
    commit();
    return;
  }
  sendAnswer(chatId, request, decision, opts.reason, patterns, opts.answers);
}

/** Whether an answer waits for a free slot. */
export const isHeld = (request: string) => held.some((h) => h.request === request);

/** Removes a saved "Always allow" pattern. */
export function removeAllow(owner: { agentId?: string; chatId?: string }, pattern: string) {
  if (owner.agentId) agents = agents.map((a) => (a.id === owner.agentId ? { ...a, allow: (a.allow ?? []).filter((p) => p !== pattern) } : a));
  if (owner.chatId) chats = chats.map((c) => (c.id === owner.chatId ? { ...c, allow: (c.allow ?? []).filter((p) => p !== pattern) } : c));
  commit();
}

type ApprovalEvent = {
  request: string; agentId: string; chatId: string; tool: string; input: Record<string, unknown>;
  risk: { level: ApprovalItem["risk"]; reasons: string[]; host?: string | null }; suggest?: string[] | null; cwd?: string | null;
  browser?: BrowserContext | null;
};

/** Settles when `approval_reset` has returned. It clears the browser pane's watchers too, so a pane
 *  sends its first "watch on" only after this. */
let resetDone!: () => void;
export const approvalReset: Promise<void> = new Promise((r) => { resetDone = r; });

/** Shows agents' questions in their threads. App starts it once. */
export function startApprovals() {
  // questions open before a reload show as stopped; tell the CLI so too
  void invoke("approval_reset").catch(() => {}).finally(resetDone);
  loadBrowserTabs();
  loadBrowserDialogs();
  const offs = [
    ...browserEvents(),
    listen<ApprovalEvent>("approval-request", ({ payload: e }) => {
      if (!chats.some((c) => c.id === e.chatId)) { void invoke("approval_reply", { request: e.request, decision: "denied", reason: "The thread is gone." }); return; }
      push(e.chatId, {
        // a question is kept whole: its texts are the keys of the answers
        role: "approval", request: e.request, tool: e.tool, input: storedApprovalInput(e.tool, e.input ?? {}), risk: e.risk.level, reasons: e.risk.reasons,
        host: e.risk.host ?? undefined, suggest: e.suggest?.length ? e.suggest : undefined, cwd: e.cwd ?? undefined, browser: e.browser ?? undefined, state: "pending",
      });
      if (!document.hasFocus()) {
        const who = agents.find((a) => a.id === e.agentId)?.name ?? tr("agents.approvalChat");
        const what = typeof e.input?.command === "string" ? e.input.command : e.tool === ASK_TOOL ? askQuestions(e.input ?? {})[0]?.question ?? e.tool : e.tool;
        void notify(tr("agents.approvalNotify", { name: who }), what.slice(0, 120));
      }
    }),
    listen<{ request: string; chatId?: string }>("approval-closed", ({ payload: e }) => {
      held = held.filter((h) => h.request !== e.request);
      const c = chats.find((x) => x.id === e.chatId);
      if (c?.items.some((i) => i.role === "approval" && i.request === e.request && i.state === "pending")) {
        chats = applyAnswer(chats, c.id, e.request, "stopped");
        commit();
      }
    }),
  ];
  return () => offs.forEach((o) => void o.then((f) => f()));
}

// ---------- the browser beside the thread ----------
// What the page knows of the built-in browser (browser_pane.rs, board_mcp.rs): the handoff cards, the
// agents' open tabs, and whether each chat's pane is open. Pure rules are in browserHandoff.ts.

type BrowserUi = {
  /** Open handoffs: the agent waits for the user in the browser. They are not kept over a reload. */
  handoffs: Handoff[];
  /** Dialogs of pages (also of the user's own tab) that wait for the user's answer. */
  dialogs: PageDialog[];
  tabs: AgentTab[];
  /** Chats whose pane is open beside the thread. */
  open: ReadonlySet<string>;
  /** Chats where the user closed the pane since the app started: the pane does not open by itself there. */
  closed: ReadonlySet<string>;
  /** The chat on screen that can have a browser (a Claude agent's own thread), if any. */
  screen: string | null;
  /** The pane would cover the thread in the window as it is now. */
  covers: boolean;
  /** A chat shown elsewhere: a task thread in the drawer, or an agent's tab in the Browser view. */
  viewing: string | null;
  /** The on-screen chat used the browser while the pane could not open by itself: the Globe button says so. */
  blocked: ReadonlySet<string>;
  /** Chats that used the browser (first page) or asked for a handoff while not on screen: the list says so. */
  attention: ReadonlySet<string>;
};
let browserUi: BrowserUi = { handoffs: [], dialogs: [], tabs: [], open: new Set(), closed: new Set(), screen: null, viewing: null, covers: false, blocked: new Set(), attention: new Set() };
const browserSubs = new Set<() => void>();

/** `agentsToo`: the change shows in the agents' views too (a waiting handoff, a mark). Nothing here is stored. */
function setBrowserUi(next: Partial<BrowserUi>, agentsToo = false) {
  browserUi = { ...browserUi, ...next };
  browserSubs.forEach((f) => f());
  if (agentsToo) subs.forEach((f) => f());
}

const browserSubscribe = (f: () => void) => { browserSubs.add(f); return () => { browserSubs.delete(f); }; };
export const useBrowserUi = () => useSyncExternalStore(browserSubscribe, () => browserUi);
export const getBrowserUi = () => browserUi;
/** The agents' listeners, for views that follow chats (the Board). */
export function subscribeAgents(f: () => void) { subs.add(f); return () => { subs.delete(f); }; }
export const getChat = (id: string) => chats.find((c) => c.id === id);

const without = (set: ReadonlySet<string>, id: string) => { const n = new Set(set); n.delete(id); return n; };

/** The chat on screen that can have a browser, or null. Showing a chat clears its mark in the list. */
export function setScreenChat(id: string | null) {
  if (browserUi.screen === id) return;
  setBrowserUi({ screen: id, ...(id && browserUi.attention.has(id) ? { attention: without(browserUi.attention, id) } : {}) }, true);
}

/** A chat shown in the drawer or the Browser view: it gets no mark, and loses the one it had. */
export function setViewingChat(id: string | null) {
  if (browserUi.viewing === id) return;
  setBrowserUi({ viewing: id, ...(id && browserUi.attention.has(id) ? { attention: without(browserUi.attention, id) } : {}) }, true);
}

/** The window is too narrow for the pane beside the thread: it would cover it. */
export function setPaneCovers(covers: boolean) {
  if (browserUi.covers !== covers) setBrowserUi({ covers });
}

/** Opens or closes a chat's pane. Closing it makes the pane stay shut there until the app restarts,
 *  unless the user opens it again. */
export function setPane(chatId: string, on: boolean) {
  const open = new Set(browserUi.open);
  const closed = new Set(browserUi.closed);
  if (on) { open.add(chatId); closed.delete(chatId); } else { open.delete(chatId); closed.add(chatId); }
  setBrowserUi({ open, closed, blocked: without(browserUi.blocked, chatId) });
}

/** What the user has typed in a handoff card so far (kept while the card lives, in memory only). */
export function setHandoffNote(request: string, text: string) {
  setBrowserUi({ handoffs: handoffsReduce(browserUi.handoffs, { type: "note", request, text }) });
}

/** The backend's answer for a request that is not open any more (board_mcp.rs `HANDOFF_OVER`). */
const HANDOFF_OVER = "This handoff is already over.";

/** Done on a handoff card: the note goes to the agent only through `browser_handoff_done`, and is kept
 *  nowhere else. A second Done while one is on its way sends nothing. When it fails the card stays, with
 *  the note and the reason; when the request is already over the card goes. */
export async function finishHandoff(request: string) {
  const h = browserUi.handoffs.find((x) => x.request === request);
  if (!h || h.sending) return;
  setBrowserUi({ handoffs: handoffsReduce(browserUi.handoffs, { type: "sending", request }) });
  try {
    await invoke("browser_handoff_done", { request, note: h.note.trim() || null });
    setBrowserUi({ handoffs: handoffsReduce(browserUi.handoffs, { type: "done", request }) }, true);
  } catch (e) {
    const error = String(e);
    setBrowserUi({ handoffs: handoffsReduce(browserUi.handoffs, error.includes(HANDOFF_OVER) ? { type: "done", request } : { type: "failed", request, error }) }, true);
  }
}

/** Tabs that went away while the list was being loaded. */
let goneWhileLoading: Set<string> | null = null;

/** The agents' open tabs, listed again from the backend (after a reload). */
export function loadBrowserTabs() {
  const gone = (goneWhileLoading = new Set<string>());
  void invoke<AgentTab[]>("browser_tabs").then((tabs) => {
    setBrowserUi({ tabs: tabsReduce(browserUi.tabs, { type: "list", tabs, gone: [...gone] }) });
  }, () => {}).finally(() => { if (goneWhileLoading === gone) goneWhileLoading = null; });
}

/** Dialogs that closed while the list was being loaded. */
let endedWhileLoading: number[] | null = null;

/** The pages' dialogs that wait, listed again from the backend (after a reload). */
export function loadBrowserDialogs() {
  const ended: number[] = (endedWhileLoading = []);
  void invoke<PageDialog[] | null>("browser_dialogs").then((list) => setDialogs({ type: "list", list: list ?? [], ended }), () => {})
    .finally(() => { if (endedWhileLoading === ended) endedWhileLoading = null; });
}

function setDialogs(e: DialogEvent) {
  const next = dialogsReduce(browserUi.dialogs, e);
  if (next !== browserUi.dialogs) setBrowserUi({ dialogs: next }, true);
}

const shownNow = (id: string) => browserUi.screen === id || browserUi.viewing === id;

function browserEvents() {
  const on = <T,>(name: string, f: (p: T) => void) => listen<T>(name, ({ payload }) => f(payload));
  const tabs = (e: Parameters<typeof tabsReduce>[1]) => {
    const next = tabsReduce(browserUi.tabs, e);
    if (next !== browserUi.tabs) setBrowserUi({ tabs: next });
  };
  return [
    on<{ request: string; chatId: string; reason: string }>("browser-handoff", (e) => {
      // a thread that is gone has no card to answer: let the agent go on
      if (!chats.some((c) => c.id === e.chatId)) { void invoke("browser_handoff_done", { request: e.request, note: null }).catch(() => {}); return; }
      const next = handoffsReduce(browserUi.handoffs, { type: "open", ...e });
      if (next === browserUi.handoffs) return;
      setBrowserUi({ handoffs: next, ...(!shownNow(e.chatId) ? { attention: new Set(browserUi.attention).add(e.chatId) } : {}) }, true);
      // the same call for attention as an approval gets
      if (!document.hasFocus()) {
        const chat = chats.find((c) => c.id === e.chatId);
        const who = agents.find((a) => a.id === chat?.agentId)?.name ?? tr("agents.approvalChat");
        void notify(tr("browser.handoffNotify", { name: who }), tr("browser.handoffReason", { reason: pageText(e.reason, 120) }));
      }
    }),
    on<{ request: string }>("browser-handoff-closed", (e) => {
      const next = handoffsReduce(browserUi.handoffs, { type: "closed", request: e.request });
      if (next !== browserUi.handoffs) setBrowserUi({ handoffs: next }, true);
    }),
    on<PageDialog>("browser-dialog", (e) => {
      setDialogs({ type: "open", dialog: e });
      const chat = chats.find((c) => c.id === e.chatId);
      // the user's own tab has no thread to mark; of dialogs in a row only the first calls
      if (!chat || e.row > 1) return;
      if (!shownNow(e.chatId)) setBrowserUi({ attention: new Set(browserUi.attention).add(e.chatId) }, true);
      if (!document.hasFocus()) {
        const who = agents.find((a) => a.id === chat.agentId)?.name ?? tr("agents.approvalChat");
        void notify(tr("browser.dialogNotify", { name: who }), pageText(e.host));
      }
    }),
    on<{ dialog: number }>("browser-dialog-closed", (e) => { endedWhileLoading?.push(e.dialog); setDialogs({ type: "closed", dialog: e.dialog }); }),
    on<{ chatId: string; url: string; title: string }>("browser-page", (e) => {
      const first = !browserUi.tabs.some((t) => t.chatId === e.chatId);
      tabs({ type: "page", ...e });
      const onScreen = shownNow(e.chatId);
      // the agent's first browser use shows its pane, if this is the chat on screen and the pane can sit beside the thread
      if (opensPane({ chatId: e.chatId, screen: browserUi.screen, open: browserUi.open.has(e.chatId), closedByUser: browserUi.closed.has(e.chatId), covers: browserUi.covers })) {
        setBrowserUi({ open: new Set(browserUi.open).add(e.chatId) });
      } else if (first && browserUi.screen === e.chatId && browserUi.covers && !browserUi.open.has(e.chatId) && !browserUi.closed.has(e.chatId)) {
        setBrowserUi({ blocked: new Set(browserUi.blocked).add(e.chatId) });
      } else if (first && !onScreen) {
        // a chat that is not on screen: only a mark in the list
        setBrowserUi({ attention: new Set(browserUi.attention).add(e.chatId) }, true);
      }
    }),
    on<{ chatId: string; control: "agent" | "user" }>("browser-control", (e) => tabs({ type: "control", ...e })),
    on<{ chatId: string }>("browser-gone", (e) => { goneWhileLoading?.add(e.chatId); tabs({ type: "gone", ...e }); setDialogs({ type: "gone", chatId: e.chatId }); }),
  ];
}

// ---------- board tools ----------
// Agent turns get board tools through a small MCP server in OpenTerm (board_mcp.rs); each call comes
// here as a `board-tool` event naming the agent and chat, and its answer goes back with board_tool_reply.

/** The open cards as an agent sees them, newest first. */
function boardLines(agentId: string): string[] {
  return cards.filter((c) => c.column !== "done").sort((p, q) => q.updated - p.updated).slice(0, BOARD_IN_PROMPT).map((c) => `- ${cardLine(c, agentId)}`);
}

function cardLine(c: Card, me: string): string {
  const who = c.agentId ? (c.agentId === me ? "you" : agents.find((x) => x.id === c.agentId)?.name ?? "?") : "anybody";
  const proj = c.project ? `, project ${c.project.split("/").filter(Boolean).pop()}` : "";
  return `[${c.id}] ${c.title} (${COLUMN_NAME[c.column]}, for ${who}${proj}${c.jira ? `, Jira ${c.jira.key}` : ""})`;
}

function boardTool(agentId: string, chatId: string, name: string, args: Record<string, unknown>, request: string = crypto.randomUUID()): string {
  const str = (k: string) => (typeof args[k] === "string" ? (args[k] as string).trim() : "");
  if (!agentId) throw new Error("Board tools need an agent.");
  if (!agents.some((a) => a.id === agentId)) throw new Error("This agent no longer exists.");
  switch (name) {
    case "board_list": {
      const open = cards.filter((c) => c.column !== "done").sort((p, q) => q.updated - p.updated).slice(0, 100);
      return open.length ? open.map((c) => cardLine(c, agentId)).join("\n") : "The board has no open cards.";
    }
    case "memory_search": {
      const a = agents.find((x) => x.id === agentId)!;
      if (!a.memoryOn) throw new Error("Memory is off for this agent.");
      const found = searchMemories(a.memories, str("query"));
      return found.length ? found.map((t) => `- ${t}`).join("\n") : "No saved memory matches.";
    }
    case "board_add_card": {
      const title = str("title").replace(/\s+/g, " ").slice(0, CARD_TITLE);
      if (!title) throw new Error("A card needs a title.");
      const forName = str("for").toLowerCase();
      const target = forName ? agents.find((x) => x.name.toLowerCase() === forName) : undefined;
      if (forName && !target) throw new Error(`No agent is called "${str("for")}". Agents: ${agents.map((a) => a.name).join(", ")}.`);
      const chat = chats.find((c) => c.id === chatId);
      push(chatId, { role: "card", act: "propose", title, body: str("description") || undefined, agentId: target?.id, project: chat?.cwd || undefined });
      return `Proposed "${title}" to the user. It shows in this chat with Add and Skip, and goes on the board when they add it.`;
    }
    case "agent_propose": {
      const item = proposalItem(args, library, request);
      if (typeof item === "string") throw new Error(item);
      push(chatId, item);
      return `Proposed the agent "${item.name}" to the user. It shows in this chat with Add and Skip; nothing is created until they add it.`;
    }
    case "board_take_card": {
      const card = cards.find((c) => c.id === str("id"));
      if (!card) throw new Error(`No card ${str("id")}; call board_list for the ids.`);
      if (!takeCard(card.id, agentId)) throw new Error(card.column === "done" ? "That card is done." : "That card is already being worked on.");
      push(chatId, { role: "card", act: "take", cardId: card.id, title: card.title });
      return `Started a new task on [${card.id}] ${card.title}; the card is in progress.`;
    }
    case "board_move_card": {
      const card = cards.find((c) => c.id === str("id"));
      const to = str("column") as Column;
      if (!card) throw new Error(`No card ${str("id")}; call board_list for the ids.`);
      if (!COLUMNS.includes(to)) throw new Error("column must be todo, doing, review or done.");
      patchCard(card.id, { column: to });
      push(chatId, { role: "card", act: "move", cardId: card.id, title: card.title, to });
      return `Moved [${card.id}] ${card.title} to ${COLUMN_NAME[to]}.`;
    }
  }
  throw new Error(`Unknown tool ${name}`);
}

/** Answers board tool calls from agent turns. App starts it once. */
export function startBoardTools() {
  const un = listen<{ request: string; agentId: string; chatId: string; name: string; args: Record<string, unknown> }>("board-tool", async (e) => {
    const { request, agentId, chatId, name, args } = e.payload;
    // a proposal keeps only skills the user has: check against the library as it is now
    if (name === "agent_propose") await loadSkills();
    let ok = true, text: string;
    try { text = boardTool(agentId, chatId, name, args ?? {}, request); } catch (err) { ok = false; text = err instanceof Error ? err.message : String(err); }
    void invoke("board_tool_reply", { request, ok, text });
  });
  return () => { void un.then((f) => f()); };
}

/** The user answers a card the agent proposed in a chat: adds it to the board or skips it. */
export function answerProposal(chatId: string, index: number, add: boolean) {
  const chat = chats.find((c) => c.id === chatId);
  const it = chat?.items[index];
  if (!chat || it?.role !== "card" || it.act !== "propose" || it.state) return;
  const cardId = add ? addCard({ title: it.title, body: it.body, agentId: it.agentId, project: it.project, by: chat.agentId }) ?? undefined : undefined;
  update(chatId, (c) => ({ ...c, items: c.items.map((x, i) => (i === index ? { ...it, state: add ? "added" : "skipped", cardId } : x)) }));
}

/** The user answers an agent proposed in a chat: Add creates it the way a new agent is made in the
 *  Agents view (blankAgent + saveAgent), Skip drops it. */
export function answerAgentProposal(chatId: string, id: string, add: boolean) {
  const chat = chats.find((c) => c.id === chatId);
  const index = chat ? findProposal(chat.items, id) : -1;
  const it = chat?.items[index];
  if (!chat || it?.role !== "agent-proposal" || it.state) return;
  let agentId: string | undefined;
  if (add) {
    const by = agents.find((a) => a.id === chat.agentId);
    const a = proposedAgent(it, blankAgent(it.name, by?.cwd ?? "", COLORS[agents.length % COLORS.length]), library);
    saveAgent(a);
    agentId = a.id;
  }
  update(chatId, (c) => ({ ...c, items: c.items.map((x) => (x.role === "agent-proposal" && x.id === id ? { ...it, state: add ? "added" : "skipped", agentId } : x)) }));
}

/** The agent's system instructions: who it is, its rules and what it remembers. `remember`: told how
 *  to save memories (not in team turns, which write none). */
function systemPrompt(a: Agent, team = false, remember = !team): string {
  const parts = [`You are "${a.name}", an agent working in OpenTerm.`, WORK_RULES];
  if (a.instructions.trim()) parts.push(`Your instructions:\n${a.instructions.trim()}`);
  const skills = attached(a);
  if (skills.length) {
    parts.push([
      "You have these skills. When a task matches one, read its SKILL.md before you start and follow it; files it mentions sit next to it.",
      ...skills.map((s) => `- ${s.name}: ${s.description || "(no description)"} (${s.path})`),
    ].join("\n"));
  }
  if (a.memoryOn) {
    parts.push(memoryBlock(a.memories));
    // team turns don't write memory, so they aren't told how
    if (remember) parts.push([
      "To save a fact that will matter in later conversations (a preference, a decision, how this project works), write it on its own line as <remember>the fact</remember>.",
      `Keep each fact under ${MEMORY_TEXT} characters and self-contained. To drop a saved fact that is wrong or outdated, write <forget>its exact text</forget>.`,
      "Do not save secrets, passwords or tokens.",
    ].join(" "));
  }
  parts.push(boardPrompt(team));
  parts.push(AGENT_PROPOSE_RULE);
  parts.push(ASK_RULE);
  return parts.join("\n\n");
}

export const AGENT_PROPOSE_RULE = "To create OpenTerm agents, propose each one with the agent_propose tool; the user adds it from this chat. Do not write .claude/agents files for that: those are Claude Code subagents, not OpenTerm agents.";

/** Codex turns get it too but have no AskUserQuestion tool, hence "if you have it": they write the options as before. */
export const ASK_RULE = "When you offer the user a choice between options, ask with the AskUserQuestion tool (if you have it) instead of writing the options as text.";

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

/** `plain`: a plain turn even when the agent has loop rules (a routine's run). */
export function sendChat(id: string, text: string, files: string[] = [], plain = false) {
  const chat = chats.find((c) => c.id === id);
  if (!chat || running.has(id) || chat.pending !== undefined || (!text.trim() && !files.length)) return;
  const title = text.trim().split("\n")[0].slice(0, 80) || files.map((f) => f.split("/").pop()).join(", ").slice(0, 80);
  update(id, (c) => ({
    ...c, title: c.title || title, archived: undefined,
    items: [...c.items, { role: "user" as const, text: text.trim(), ...(files.length ? { files } : {}) }].slice(-MAX_ITEMS), updated: Date.now(),
  }));
  // move the thread to the top
  chats = [chats.find((c) => c.id === id)!, ...chats.filter((c) => c.id !== id)];
  const loop = agents.find((a) => a.id === chat.agentId)?.loop;
  // loop rules run in the agent's main conversation only; task threads and groups keep plain turns
  if (loop && !plain && !chat.task && !chat.groupId) runFlow(id, loop, text, files);
  else run(id, text, files);
}

/** A flow run started from a thread: its run id once Rust gave it, and events that came before. */
type FlowRun = { runId: string | null; early: FlowEvent[] };
/** The flow run of each thread running one, by chat id. */
const flows = new Map<string, FlowRun>();

/** Runs the agent's loop rules (automation `loop`) as this turn; a missing automation runs a plain turn. */
function runFlow(id: string, loop: string, text: string, files: string[]) {
  const chat = chats.find((c) => c.id === id);
  if (!chat) return;
  const agent = agents.find((a) => a.id === chat.agentId);
  // the agent was removed meanwhile: a plain turn answers the way it does for a thread with no agent
  if (!agent) { run(id, text, files); return; }
  const fr: FlowRun = { runId: null, early: [] };
  let stopped = false;
  flows.set(id, fr);
  running.set(id, () => {
    stopped = true;
    if (fr.runId) void invoke("automation_cancel", { runId: fr.runId }).catch(() => {});
  });
  commit();
  const end = () => {
    if (flows.get(id) === fr) flows.delete(id);
    running.delete(id);
    commit();
  };
  void (async () => {
    let autos: { id: string }[];
    try {
      autos = await invoke<{ id: string }[]>("automations_get");
    } catch (err) {
      push(id, { role: "error", text: tr("agents.flowNoList", { error: String(err) }) });
      end();
      return;
    }
    // the automation was deleted: the agent answers with a plain turn
    if (!autos.some((a) => a.id === loop)) {
      end();
      if (!stopped) run(id, text, files);
      return;
    }
    if (stopped) { end(); return; }
    const [type, val] = chat.pick.split(":");
    const cwd = chat.cwd || workspaces.get(agent.id) || "";
    const ctx = {
      chatId: id, agentId: agent.id, agentName: agent.name, cwd, mode: chat.mode,
      allow: [...(agent.allow ?? []), ...(chat.allow ?? [])],
      // no <take> in a flow, as in team turns; memory is still applied at the end
      system: systemPrompt(agent, true, true),
      skills: attached(agent).length > 0, mcp: agent.mcp ?? [], files,
      providerId: chat.account ?? (type === "id" ? val : undefined),
      kind: chat.account ? undefined : type === "kind" ? (val as Kind) : undefined,
      model: agent.model || undefined,
      message: turnPrompt(text, files),
      nodeSessions: chat.flowSessions ?? {},
    };
    let runId: string;
    try {
      runId = await invoke<string>("automation_run_thread", { id: loop, ctx });
    } catch (err) {
      push(id, { role: "error", text: String(err) });
      end();
      return;
    }
    fr.runId = runId;
    push(id, { role: "flow", runId, stages: [], status: "running" });
    // a stop pressed while the run was starting
    if (stopped) void invoke("automation_cancel", { runId }).catch(() => {});
    const early = fr.early.filter((e) => e.runId === runId);
    fr.early = [];
    early.forEach((e) => flowEvent(id, agent.id, e));
  })();
}

/** One event of a thread's flow run. */
function flowEvent(chatId: string, agentId: string, ev: FlowEvent) {
  if (ev.kind === "session") {
    update(chatId, (c) => ({ ...c, flowSessions: { ...c.flowSessions, [ev.nodeId]: ev.session } }));
    return;
  }
  if (ev.kind === "answer") {
    // cards the agent proposes or moves apply now; memory tags are hidden: <remember> in an answer that is
    // not the last one is dropped on purpose, since memory is written once, from the final answer
    const { text, items } = applyBoard(agentId, ev.text, chats.find((c) => c.id === chatId)?.cwd || undefined, true);
    update(chatId, (c) => ({ ...c, items: [...applyFlowEvent(c.items, { ...ev, text: text.replace(REMEMBER, "").replace(FORGET, "").trim() }), ...items].slice(-MAX_ITEMS), updated: Date.now() }));
    return;
  }
  update(chatId, (c) => ({ ...c, items: applyFlowEvent(c.items, ev).slice(-MAX_ITEMS), updated: Date.now() }));
  if (ev.kind !== "done") return;
  if (ev.status === "ok" && ev.text) {
    const { saved, dropped } = applyMemory(agentId, ev.text);
    saved.forEach((f) => push(chatId, { role: "memory", text: f }));
    if (dropped.length) push(chatId, { role: "memory", text: `− ${dropped.join("; ")}` });
  }
  if (ev.status === "failed") push(chatId, { role: "error", text: ev.text?.trim() || tr("agents.flowFailed") });
  flows.delete(chatId);
  running.delete(chatId);
  commit();
}

/** Shows flow runs in their threads. App starts it once. */
export function startFlows() {
  // runs started before a reload can't be stopped from here any more
  void invoke("automation_reset_chat_runs").catch(() => {});
  const un = listen<FlowEvent>("flow-event", ({ payload: e }) => {
    const fr = flows.get(e.chatId);
    // a run this page did not start (one from before a reload)
    if (!fr) return;
    const chat = chats.find((c) => c.id === e.chatId);
    // the thread was removed mid-run (its stop already went out): forget the run
    if (!chat?.agentId) { flows.delete(e.chatId); running.delete(e.chatId); commit(); return; }
    if (fr.runId === null) { fr.early.push(e); return; }
    if (e.runId === fr.runId) flowEvent(e.chatId, chat.agentId, e);
  });
  return () => { void un.then((f) => f()); };
}

/** Runs one turn of a thread whose user message is already in it. */
function run(id: string, text: string, files: string[] = []) {
  const chat = chats.find((c) => c.id === id);
  if (!chat) return;
  const agent = agents.find((a) => a.id === chat.agentId);
  const [type, val] = chat.pick.split(":");
  let answered = false;
  const agentText = (raw: string) => {
    const mem = applyMemory(chat.agentId, raw);
    const { saved, dropped } = mem;
    const { text: shown, items } = applyBoard(chat.agentId, mem.text, chat.cwd || undefined);
    if (shown) push(id, { role: "agent", text: shown });
    items.forEach((it) => push(id, it));
    saved.forEach((f) => push(id, { role: "memory", text: f }));
    if (dropped.length) push(id, { role: "memory", text: `− ${dropped.join("; ")}` });
  };
  // the open cards ride along with the message when they changed since this conversation last got them
  const board = agent ? boardUpdate(boardLines(agent.id), chat.boardSent, !chat.started) : { block: "", sent: "" };
  if (agent) update(id, (c) => ({ ...c, boardSent: board.sent }));
  const handle = runAgent({
    prompt: board.block ? `${board.block}\n\n${turnPrompt(text, files)}` : turnPrompt(text, files),
    files,
    system: agent ? systemPrompt(agent) : undefined,
    skills: agent ? attached(agent).length > 0 : false,
    mcp: agent?.mcp ?? [],
    cwd: chat.cwd || (agent && workspaces.get(agent.id)) || "",
    permissionMode: chat.mode,
    // the model set in the agent's profile, also for threads started before it changed
    model: (agent ? agent.model : chat.model) || undefined,
    board: { agentId: chat.agentId ?? "", chatId: id, agentName: agent?.name ?? "", cwd: chat.cwd || (agent && workspaces.get(agent.id)) || undefined },
    allow: [...(agent?.allow ?? []), ...(chat.allow ?? [])],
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
    cardThreadEnded(id);
    if (chat.agentId) drain(chat.agentId);
    pickCards();
  });
}

// ---------- teams ----------
// A group is a Claude orchestrator and members. A team thread keeps one CLI conversation per agent. The
// user's message goes to the agent it starts with an @mention of, else to the orchestrator. The
// orchestrator hands work out with the team_ask tool (board_mcp.rs): each ask comes here as `team-ask`,
// runs as the member's turn in the same thread once mayStart allows it, and the member's last answer
// goes back with team_reply. Team turns write no memory.

/** A running orchestrator turn: the member turns started for it, and the names it was given. */
type Lead = { members: Set<string>; names: Record<string, string> };
/** The orchestrator turn running in each team thread. */
const leads = new Map<string, Lead>();
/** A turn waiting for mayStart; `request` is the team_ask it answers. */
type Waiting = { chatId: string; agentId: string; prompt: string; lead?: Lead; request?: string };
let waiting: Waiting[] = [];
type TurnEnd = { answer: string; error?: string; stopped: boolean };

export function saveGroup(g: Group) {
  groups = groups.some((x) => x.id === g.id) ? groups.map((x) => (x.id === g.id ? g : x)) : [...groups, g];
  commit();
  // a member taken out of the group is answered at once; a changed role may let a waiting turn start
  pump();
}

/** Removes the group and its threads. */
export function deleteGroup(id: string) {
  chats.filter((c) => c.groupId === id).forEach((c) => stopGroup(c.id));
  chats = chats.filter((c) => c.groupId !== id);
  groups = groups.filter((g) => g.id !== id);
  commit();
}

export function newGroupChat(groupId: string): string {
  const g = groups.find((x) => x.id === groupId)!;
  const chat: Chat = {
    id: crypto.randomUUID(), title: "", cwd: g.cwd, pick: "", account: null, accountName: null, mode: "default",
    session: "", started: false, items: [], updated: Date.now(), groupId, sessions: {},
  };
  chats = [chat, ...chats];
  commit();
  return chat.id;
}

const groupOf = (chatId: string) => {
  const chat = chats.find((c) => c.id === chatId);
  return chat?.groupId ? groups.find((g) => g.id === chat.groupId) : undefined;
};

/** The agents with a turn running in any thread of the group: they share its folder. */
function runningIn(g: Group): Set<string> {
  const own = new Set(chats.filter((c) => c.groupId === g.id).map((c) => c.id));
  const ids = [...running.keys()].filter((k) => own.has(k.slice(0, k.indexOf(":")))).map((k) => k.slice(k.indexOf(":") + 1));
  return new Set(ids);
}

/** The user writes in a team thread: to the agent the message @mentions first, else the orchestrator. */
export function sendGroup(chatId: string, text: string) {
  const g = groupOf(chatId);
  if (!g || !text.trim()) return;
  const agentId = mentionTarget(text, g, agents) ?? g.orchestratorId;
  if (running.has(`${chatId}:${agentId}`) || waiting.some((w) => w.chatId === chatId && w.agentId === agentId)) return;
  update(chatId, (c) => ({
    ...c, title: c.title || text.trim().split("\n")[0].slice(0, 80), archived: undefined,
    items: [...c.items, { role: "user" as const, text: text.trim() }].slice(-MAX_ITEMS), updated: Date.now(),
  }));
  chats = [chats.find((c) => c.id === chatId)!, ...chats.filter((c) => c.id !== chatId)];
  wait({ chatId, agentId, prompt: text.trim() });
}

function wait(w: Waiting) {
  waiting = [...waiting, w];
  pump();
}

/** Starts waiting turns in order; within a group, one that may not start yet holds back the ones after it. */
function pump() {
  const held = new Set<string>();
  for (const w of waiting) {
    const g = groupOf(w.chatId);
    const agent = agents.find((a) => a.id === w.agentId);
    if (!g || !agent || !teamRole(g, w.agentId)) {
      waiting = waiting.filter((x) => x !== w);
      const name = agent?.name ?? w.lead?.names[w.agentId] ?? "This agent";
      // the orchestrator reads English; the user reads their own language
      if (w.request) void invoke("team_reply", { request: w.request, text: `${name} is no longer in this group.` });
      else if (chats.some((c) => c.id === w.chatId)) push(w.chatId, { role: "error", text: tr("agents.teamNotInGroup", { name }) });
      continue;
    }
    if (held.has(g.id)) continue;
    if (!mayStart(g, w.agentId, runningIn(g))) { held.add(g.id); continue; }
    waiting = waiting.filter((x) => x !== w);
    w.lead?.members.add(`${w.chatId}:${w.agentId}`);
    const name = agent.name;
    void groupTurn(w.chatId, w.agentId, w.prompt).then((end) => {
      w.lead?.members.delete(`${w.chatId}:${w.agentId}`);
      if (w.request) void invoke("team_reply", { request: w.request, text: memberReply(name, end) });
    });
  }
}

/** Runs one agent's turn in a team thread whose prompt is already in it. */
function groupTurn(chatId: string, agentId: string, prompt: string): Promise<TurnEnd> {
  const chat = chats.find((c) => c.id === chatId);
  const g = groupOf(chatId);
  const agent = agents.find((a) => a.id === agentId);
  const role = g ? teamRole(g, agentId) : null;
  if (!chat || !g || !agent || !role) return Promise.resolve({ answer: "", error: "This agent is no longer in this group.", stopped: false });
  const key = `${chatId}:${agentId}`;
  const session = chat.sessions?.[agentId] ?? { id: crypto.randomUUID(), started: false };
  const setSession = (patch: Partial<typeof session>) =>
    update(chatId, (c) => ({ ...c, sessions: { ...c.sessions, [agentId]: { ...(c.sessions?.[agentId] ?? session), ...patch } } }));
  setSession({});
  const [type, val] = agent.pick.split(":");
  const cwd = g.cwd || workspaces.get(agent.id) || "";
  // the answer is what this agent says after the last item that stays put (approvals and cards change)
  const mark = [...chat.items].reverse().find((i) => i.role !== "approval" && i.role !== "card");
  const members = g.members.flatMap((m) => {
    const a = agents.find((x) => x.id === m.agentId);
    return a ? [{ agentId: a.id, name: a.name }] : [];
  });
  const lead: Lead | undefined = role === "orchestrator" ? { members: new Set(), names: Object.fromEntries(members.map((m) => [m.agentId, m.name])) } : undefined;
  if (lead) leads.set(chatId, lead);
  let answered = false, error = "", stopped = false;
  const say = (raw: string) => {
    const { text, items } = applyBoard(agentId, raw, cwd || undefined, true);
    if (text) push(chatId, { role: "agent", agentId, text });
    items.forEach((it) => push(chatId, it));
  };
  const fail = (text: string) => { error = text; push(chatId, { role: "error", text }); };
  const handle = runAgent({
    prompt,
    system: lead ? `${systemPrompt(agent, true)}\n\n${teamBrief(g, agents)}` : systemPrompt(agent, true),
    skills: attached(agent).length > 0,
    mcp: agent.mcp ?? [],
    cwd,
    permissionMode: agent.mode,
    model: agent.model || undefined,
    teamRole: role,
    board: { agentId, chatId, agentName: agent.name, cwd: cwd || undefined, ...(lead ? { team: { members, maxRounds: g.maxRounds } } : {}) },
    allow: [...(lead ? agent.allow ?? [] : g.allow), ...(chat.allow ?? [])],
    providerId: session.account ?? (type === "id" ? val : undefined),
    kind: session.account ? undefined : type === "kind" ? (val as Kind) : undefined,
    sessionId: session.id,
    resume: session.started,
  }, (e) => {
    switch (e.type) {
      case "account": setSession({ account: e.id }); break;
      case "session": setSession({ id: e.id }); break;
      case "text": answered = true; say(e.text); setSession({ started: true }); break;
      case "tool": push(chatId, { role: "tool", name: e.name }); setSession({ started: true }); break;
      case "done":
        setSession({ started: true });
        if (e.is_error) fail(e.result);
        else if (!answered && e.result.trim()) say(e.result);
        break;
      case "error": if (e.message === "Stopped") stopped = true; else fail(e.message); break;
    }
  });
  running.set(key, () => { stopped = true; void handle.cancel(); });
  commit();
  return handle.done.catch((err) => { if (!stopped) fail(String(err)); }).then(() => {
    running.delete(key);
    if (lead) {
      // nobody reads a member's answer once its orchestrator turn is over (Rust answered "stopped")
      if (leads.get(chatId) === lead) leads.delete(chatId);
      waiting = waiting.filter((w) => w.lead !== lead);
      lead.members.forEach((k) => running.get(k)?.());
    }
    commit();
    pump();
    const items = chats.find((c) => c.id === chatId)?.items ?? [];
    return { answer: answerAfter(items, agentId, mark), error: error || undefined, stopped };
  });
}

/** The agents of a team thread with a turn running, and those waiting to start one. */
export function teamTurns(chatId: string): { running: string[]; waiting: string[] } {
  const pre = `${chatId}:`;
  return {
    running: [...running.keys()].filter((k) => k.startsWith(pre)).map((k) => k.slice(pre.length)),
    waiting: waiting.filter((w) => w.chatId === chatId).map((w) => w.agentId),
  };
}

/** Stops every turn of a team thread, and the ones waiting to start. */
export function stopGroup(chatId: string) {
  waiting = waiting.filter((w) => w.chatId !== chatId);
  [...running].filter(([k]) => k.startsWith(`${chatId}:`)).forEach(([, stop]) => stop());
}

type TeamAsk = { request: string; chatId: string; agentId: string; task: string };

/** Runs the orchestrators' asks as member turns. App starts it once. */
export function startTeams() {
  // asks open before a reload can't be answered any more
  void invoke("team_reset").catch(() => {});
  const un = listen<TeamAsk>("team-ask", ({ payload: e }) => {
    const reply = (text: string) => void invoke("team_reply", { request: e.request, text });
    const lead = leads.get(e.chatId);
    const g = groupOf(e.chatId);
    if (!lead || !g) { reply("The team thread is gone."); return; }
    const agent = agents.find((a) => a.id === e.agentId);
    if (!agent || !teamRole(g, e.agentId)) { reply(`${agent?.name ?? lead.names[e.agentId] ?? "This agent"} is no longer in this group.`); return; }
    push(e.chatId, { role: "handoff", from: g.orchestratorId, to: e.agentId, task: e.task });
    wait({ chatId: e.chatId, agentId: e.agentId, prompt: e.task, lead, request: e.request });
  });
  return () => { void un.then((f) => f()); };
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
    sendChat(main, r.prompt, [], true);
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

window.setInterval(() => { tickRoutines(); pickCards(); }, 30_000);
window.setTimeout(tickRoutines, 5_000);
void loadSkills();
agents.forEach((a) => void workspace(a));
