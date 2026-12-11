// Pure rules for agent teams (groups): who may lead, who may edit, @mentions. Kept apart from
// agentChat.ts so they can be tested without the Tauri runtime.
import type { Agent, ChatItem } from "./agentChat";
import { isRefused } from "./approvalState";

export type GroupMember = { agentId: string; role: string; edits: boolean };

export type Group = {
  id: string;
  name: string;
  orchestratorId: string;
  members: GroupMember[];
  maxRounds: number;
  /** Claude permission patterns the team may use without asking. */
  allow: string[];
  cwd: string;
};

export type TeamRole = "orchestrator" | "reader" | "editor";

/** An i18n key for the first rule the group breaks, or null. `kindOf` resolves an agent's provider ("claude", "codex"), including `id:` picks. */
export function validateGroup(g: Group, agents: Agent[], kindOf: (a: Agent) => string | undefined): string | null {
  const byId = new Map(agents.map((a) => [a.id, a]));
  const lead = byId.get(g.orchestratorId);
  if (!lead || g.members.some((m) => !byId.has(m.agentId))) return "agents.teamMissing";
  if (g.members.some((m) => m.agentId === g.orchestratorId)) return "agents.teamLeadNotMember";
  const named = [lead, ...g.members.map((m) => byId.get(m.agentId)!)].map((a) => a.name.trim().toLowerCase());
  if (new Set(named).size < named.length) return "agents.teamDuplicateName";
  if (kindOf(lead) !== "claude") return "agents.teamClaudeLead";
  if (g.members.filter((m) => m.edits).length > 1) return "agents.teamOneEditor";
  if (g.allow.some(isRefused)) return "agents.teamBadAllow";
  return null;
}

export function teamRole(g: Group, agentId: string): TeamRole | null {
  if (agentId === g.orchestratorId) return "orchestrator";
  const m = g.members.find((x) => x.agentId === agentId);
  return m ? (m.edits ? "editor" : "reader") : null;
}

const WORD = /[A-Za-z0-9_]/;

/** Splits text into plain parts and `@Name` chips. Whole names only, longest first, so "@Coder 2" beats "@Coder". */
export function mentions(text: string, names: Record<string, string>): { text: string; agentId?: string }[] {
  const sorted = Object.keys(names).sort((a, b) => b.length - a.length);
  const out: { text: string; agentId?: string }[] = [];
  let plain = "";
  let i = 0;
  while (i < text.length) {
    const hit = text[i] === "@" ? sorted.find((n) => text.startsWith(n, i + 1) && !WORD.test(text[i + 1 + n.length] ?? "")) : undefined;
    if (hit === undefined) { plain += text[i++]; continue; }
    if (plain) out.push({ text: plain });
    plain = "";
    out.push({ text: `@${hit}`, agentId: names[hit] });
    i += hit.length + 1;
  }
  if (plain) out.push({ text: plain });
  return out;
}

/** The team agent a message is addressed to: the text must start with `@Name`. */
export function mentionTarget(text: string, g: Group, agents: Agent[]): string | null {
  const names: Record<string, string> = {};
  for (const a of agents) if (teamRole(g, a.id)) names[a.name] = a.id;
  const first = mentions(text.trimStart(), names)[0];
  return first?.agentId ?? null;
}

/** One editor at a time, and never beside a reader: readers see a stable tree. */
export function mayStart(g: Group, agentId: string, running: Set<string>): boolean {
  const role = teamRole(g, agentId);
  if (!role) return false;
  if (role === "orchestrator") return true;
  if (running.has(agentId)) return false;
  const other = role === "editor" ? "reader" : "editor";
  return ![...running].some((id) => teamRole(g, id) === other);
}

/** The text of the agent's last answer after index `since`, or "". */
export function lastAnswer(items: ChatItem[], agentId: string, since: number): string {
  for (let i = items.length - 1; i > since; i--) {
    const it = items[i];
    if (it.role === "agent" && it.agentId === agentId) return it.text;
  }
  return "";
}

/** The agent's last answer after `mark`, the last item that stays put at the start of its turn. Found by
 *  identity, so trimming the thread's front can't shift it; a mark trimmed away means every item left
 *  came after it. */
export function answerAfter(items: ChatItem[], agentId: string, mark: ChatItem | undefined): string {
  return lastAnswer(items, agentId, mark ? items.indexOf(mark) : -1);
}

/** What goes back to the orchestrator when a member's turn ends; never empty. */
export function memberReply(name: string, end: { answer: string; error?: string; stopped: boolean }): string {
  if (end.stopped) return `${name} stopped.`;
  if (end.error) return end.error;
  return end.answer.trim() ? end.answer : `${name} gave no answer.`;
}
