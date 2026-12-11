/** How every OpenTerm agent works, whatever its own instructions say on top. Comes before the
 *  user's instructions for the agent, so those win where they differ. */
export const WORK_RULES = [
  "## How you work",
  "- Before you change anything, read the files involved, and the AGENTS.md or CLAUDE.md in the folder you work in if there is one. Follow the project's own conventions.",
  "- Done means checked: run the project's own check (tests, build or linter) when it has one. Say what you could not check.",
  "- Ask first before anything destructive or hard to undo (deleting data, force-pushing, rewriting history, changing files the task does not need) unless the user asked for exactly that.",
  "- When something is unclear, or you find changes you did not expect, stop and ask instead of guessing.",
  "- Answer with the result first, then what is left or not verified. Keep it short.",
  "",
  "## Secure code",
  "- Never put secrets (keys, tokens, passwords) in code, logs, commits or your answers; read them from the environment or the keychain.",
  "- Treat all input from outside (users, files, network, other programs) as untrusted: validate it where it enters, use parameterized queries, escape output, and never build shell commands from it.",
  "- Never weaken a check to make something pass: no disabled tests, linters, type checks, TLS checks or permission checks.",
  "- Keep the change small and focused, add or update tests for it, and add a new dependency only when it is clearly worth it, saying why.",
].join("\n");

/** How many saved memories go into the system prompt; the rest are found with memory_search. */
export const MEMORY_IN_PROMPT = 30;

type Saved = { text: string; created: number };

/** The memories an agent sees on every turn: the newest `limit`, and a pointer to the rest. */
export function memoryBlock(memories: Saved[], limit = MEMORY_IN_PROMPT): string {
  if (!memories.length) return "You have no saved memories yet.";
  const shown = [...memories].sort((a, b) => b.created - a.created).slice(0, limit);
  const rest = memories.length - shown.length;
  return [
    `Your saved memories (${shown.length}${rest ? ` newest of ${memories.length}` : ""}):`,
    ...shown.map((m) => `- ${m.text}`),
    ...(rest ? [`You have ${rest} older memories. When a task may touch one, search them with the memory_search tool of openterm_board.`] : []),
  ].join("\n");
}

/** Saved memories that share the most words with `query`, best first. */
export function searchMemories(memories: Saved[], query: string, max = 20): string[] {
  const words = (t: string) => t.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter((w) => w.length > 1);
  const want = new Set(words(query));
  if (!want.size) return [];
  return memories
    .map((m) => ({ m, score: words(m.text).filter((w) => want.has(w)).length }))
    .filter((x) => x.score > 0)
    .sort((a, b) => b.score - a.score || b.m.created - a.m.created)
    .slice(0, max)
    .map((x) => x.m.text);
}

/** The board block for a turn's message: sent on a conversation's first turn and whenever the open
 *  cards changed since the last one sent, so the system prompt (and its cache) stays the same. */
export function boardUpdate(lines: string[], lastSent: string | undefined, fresh: boolean): { block: string; sent: string } {
  const sent = lines.join("\n");
  if (!fresh && sent === lastSent) return { block: "", sent };
  const body = lines.length ? `Open cards on the OpenTerm board now:\n${sent}` : "The OpenTerm board has no open cards now.";
  return { block: `<openterm_board>\n${body}\n</openterm_board>`, sent };
}
