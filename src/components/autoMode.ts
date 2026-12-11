// Auto mode for agents (providers.rs `claude_permission_args`): Claude's own classifier allows what it
// judges safe and the user is asked only for the rest and for the "Always ask" list. Pure helpers,
// kept apart from agentChat.ts so they can be tested without the Tauri runtime.
import type { PermissionMode } from "./Providers";

/** Set once the one-time move to Auto has run; a mode picked after it is kept. */
export const AUTO_MIGRATION_KEY = "openterm.autoMode.v1";

type HasMode = { mode: PermissionMode; pick: string };

/** One-time move of Claude agents and their threads from "default"/"acceptEdits" to "auto". Plan
 *  (read-only agents) and bypassPermissions stay; Codex ones stay (`isCodex` gets a pick or `id:<account>`).
 *  Group threads keep theirs: their modes come from the group roles. Null when it already ran. */
export function autoMigration<A extends HasMode, C extends HasMode & { account: string | null; groupId?: string }>(
  done: string | null, agents: A[], chats: C[], isCodex: (pick: string) => boolean,
): { agents: A[]; chats: C[] } | null {
  if (done) return null;
  const move = (mode: PermissionMode, pick: string) => ((mode === "default" || mode === "acceptEdits") && !isCodex(pick) ? "auto" : mode);
  return {
    agents: agents.map((a) => ({ ...a, mode: move(a.mode, a.pick) })),
    chats: chats.map((c) => (c.groupId ? c : { ...c, mode: move(c.mode, c.account ? `id:${c.account}` : c.pick) })),
  };
}

/** Whether a pick runs on Codex: `kind:codex`, a Codex account, or no pick while Codex is the default. */
export function codexPick(pick: string, accounts: { id: string; kind: string }[], defaultKind: string): boolean {
  if (pick.startsWith("kind:")) return pick === "kind:codex";
  if (pick.startsWith("id:")) return accounts.find((a) => a.id === pick.slice(3))?.kind === "codex";
  return defaultKind === "codex";
}

/** Mirrors approval.rs `valid_ask_pattern`: refused words are fine in an ask rule, odd characters are not. */
export function isAskPattern(p: string): boolean {
  if (p.length > 200 || /\p{Cc}/u.test(p)) return false;
  if (["Edit", "Write", "MultiEdit", "NotebookEdit"].includes(p)) return true;
  if (p.startsWith("mcp__")) return /^mcp__[A-Za-z0-9_-]+__[A-Za-z0-9_-]+$/.test(p) && p.slice(5).includes("__");
  const m = /^Bash\((.*)\)$/.exec(p);
  return !!m && m[1].trim() !== "" && /^[A-Za-z0-9 \-_./:*=@~+,]+$/.test(m[1]);
}

/** What the user typed as an "Always ask" pattern: a bare command becomes `Bash(<command>:*)`. */
export function askPattern(text: string): string {
  const s = text.trim();
  return /^(Bash\(|mcp__)/.test(s) || ["Edit", "Write", "MultiEdit", "NotebookEdit"].includes(s) ? s : `Bash(${s}:*)`;
}
