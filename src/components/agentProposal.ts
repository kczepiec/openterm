// Pure helpers for agents an agent proposes (board_mcp.rs `agent_propose`). Rust checks the call
// first; the page checks again before showing it and before creating anything. Kept apart from
// agentChat.ts so they can be tested without the Tauri runtime.
import type { Agent, Skill } from "./agentChat";
import type { PermissionMode } from "./Providers";

/** A proposed agent in a thread; nothing exists until the user adds it (`state`, `agentId`). */
export type AgentProposalItem = {
  role: "agent-proposal";
  /** Stable id (the tool call's request id): Add and Skip find the item by it, not by position. */
  id: string;
  name: string;
  description?: string;
  instructions: string;
  mode: PermissionMode;
  /** Slugs of library skills. */
  skills?: string[];
  state?: "added" | "skipped";
  /** The agent made from it, once added. */
  agentId?: string;
};

export const PROPOSE_NAME = 60;
export const PROPOSE_DESCRIPTION = 200;
export const PROPOSE_INSTRUCTIONS = 8000;
/** Modes a proposed agent may get: every one asks the user, or only plans. Never bypassPermissions. */
const MODES: PermissionMode[] = ["default", "acceptEdits", "plan"];

// control characters out; `lines` keeps line breaks and tabs
const clean = (s: string, lines: boolean) => (lines ? s.replace(/[^\P{Cc}\n\t]/gu, "") : s.replace(/\s+/g, " ").replace(/\p{Cc}/gu, "")).trim();
const cut = (s: string, max: number) => [...s].slice(0, max).join("").trimEnd();
const safeMode = (m: unknown): PermissionMode => (MODES.includes(m as PermissionMode) ? (m as PermissionMode) : "default");
const key = (s: string) => s.trim().toLowerCase().replace(/[\s_-]+/g, "-");

/** Library skills a proposal names, by slug or name; unknown names are dropped. */
function knownSkills(names: unknown, library: Skill[]): string[] {
  if (!Array.isArray(names)) return [];
  const out: string[] = [];
  for (const n of names) {
    if (typeof n !== "string") continue;
    const s = library.find((x) => key(x.slug) === key(n) || key(x.name) === key(n));
    if (s && !out.includes(s.slug)) out.push(s.slug);
  }
  return out;
}

/** Where the proposal `id` sits in a thread's items; -1 when it is gone. */
export function findProposal(items: { role: string; id?: string }[], id: string): number {
  return items.findIndex((x) => x.role === "agent-proposal" && x.id === id);
}

/** The thread item for an `agent_propose` call (`id`: its request id), or why it is refused. */
export function proposalItem(args: Record<string, unknown>, library: Skill[], id: string): AgentProposalItem | string {
  const str = (k: string, lines = false) => (typeof args[k] === "string" ? clean(args[k] as string, lines) : "");
  const name = cut(str("name"), PROPOSE_NAME);
  if (!name) return "An agent needs a name.";
  return {
    role: "agent-proposal", id, name,
    description: cut(str("description"), PROPOSE_DESCRIPTION) || undefined,
    instructions: cut(str("instructions", true), PROPOSE_INSTRUCTIONS),
    mode: safeMode(args.mode),
    skills: knownSkills(args.skills, library),
  };
}

/** The agent the user adds: `base` is what a new agent gets in the UI (blankAgent), with the
 *  proposal's name, instructions, mode and the skills that still exist. Nothing else: no allow
 *  list, connectors, loop rules or board automation. */
export function proposedAgent(item: AgentProposalItem, base: Agent, library: Skill[]): Agent {
  const skills = knownSkills(item.skills ?? [], library);
  return {
    ...base,
    name: cut(clean(item.name, false), PROPOSE_NAME) || base.name,
    instructions: cut(clean(item.instructions, true), PROPOSE_INSTRUCTIONS),
    mode: safeMode(item.mode),
    ...(skills.length ? { skills } : {}),
  };
}
