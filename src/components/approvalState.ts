// Pure helpers for approval questions in threads (see board_mcp.rs `approve`). Kept apart from
// agentChat.ts so they can be tested without the Tauri runtime.
import type { Agent, ApprovalItem, BrowserContext, Chat } from "./agentChat";

export type Decision = "allowed" | "always" | "denied" | "answered";

const isQuestion = (i: Chat["items"][number]): i is ApprovalItem => i.role === "approval";

/** On load: questions left open belong to turns that are gone, so they show as stopped. */
export function closeStale(chats: Chat[]): Chat[] {
  return chats.map((c) => (c.items.some((i) => isQuestion(i) && i.state === "pending")
    ? { ...c, items: c.items.map((i) => (isQuestion(i) && i.state === "pending" ? { ...i, state: "stopped" as const } : i)) }
    : c));
}

/** `saved`: the "Always allow" patterns saved with the answer. */
export function applyAnswer(chats: Chat[], chatId: string, request: string, state: ApprovalItem["state"], reason?: string, answers?: Record<string, string>, saved?: string[]): Chat[] {
  return chats.map((c) => (c.id !== chatId ? c : {
    ...c, items: c.items.map((i) => (isQuestion(i) && i.request === request
      ? { ...i, state, ...(reason ? { reason } : {}), ...(answers ? { answers } : {}), ...(saved?.length ? { saved } : {}) } : i)),
  }));
}

// ---------- AskUserQuestion ----------
// Claude's question tool reaches the permission prompt; its answer is the user's choices (board_mcp.rs `ask_answers`).

export const ASK_TOOL = "AskUserQuestion";
export type AskQuestion = { question: string; header: string; options: { label: string; description: string }[]; multiSelect: boolean };
/** What the agent reads for a skipped question. */
export const SKIPPED = "The user skipped this question";
/** Longest answer to one question; the backend refuses longer ones. */
export const ASK_MAX = 2000;

/** The questions of an AskUserQuestion input; malformed parts are dropped. */
export function askQuestions(input: Record<string, unknown>): AskQuestion[] {
  const qs = Array.isArray(input.questions) ? input.questions : [];
  const s = (v: unknown) => (typeof v === "string" ? v : "");
  return qs.flatMap((q: Record<string, unknown>) => (q && typeof q.question === "string" && q.question ? [{
    question: q.question, header: s(q.header), multiSelect: q.multiSelect === true,
    options: (Array.isArray(q.options) ? q.options : []).flatMap((o: Record<string, unknown>) => (o && typeof o.label === "string" && o.label ? [{ label: o.label, description: s(o.description) }] : [])),
  }] : []));
}

/** One question's state on screen: the labels picked, the user's own words, or skipped. */
export type AskPick = { picked: string[]; other: string; skipped: boolean };
export const emptyPick = (): AskPick => ({ picked: [], other: "", skipped: false });

/** The answer the agent gets for one question, or null while it has none. Several labels are joined with ", ". */
export function askAnswer(q: AskQuestion, p: AskPick): string | null {
  if (p.skipped) return SKIPPED;
  const own = p.other.trim();
  const parts = q.multiSelect ? [...p.picked, ...(own ? [own] : [])] : own ? [own] : p.picked.slice(0, 1);
  return parts.length ? parts.join(", ").slice(0, ASK_MAX) : null;
}

/** All answers keyed by question text, or null while any question has none. */
export function askAnswers(qs: AskQuestion[], picks: AskPick[]): Record<string, string> | null {
  const out: Record<string, string> = {};
  for (const [i, q] of qs.entries()) {
    const a = askAnswer(q, picks[i] ?? emptyPick());
    if (a === null) return null;
    out[q.question] = a;
  }
  return qs.length ? out : null;
}

/** Words never saved as "Always allow": they would allow anything. Mirrors approval.rs. */
const REFUSED = ["rm", "sudo", "doas", "su", "ssh", "scp", "sh", "bash", "zsh", "eval", "xargs", "env", "dd",
  "nohup", "timeout", "nice", "time", "command", "exec", "find", "stdbuf", "watch"];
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

/** Saves several patterns at once (one per part of a compound command); null when any is refused. */
export function saveAllows(agents: Agent[], chats: Chat[], chatId: string, patterns: string[]): { agents: Agent[]; chats: Chat[] } | null {
  if (!patterns.length || patterns.some(isRefused)) return null;
  let out: { agents: Agent[]; chats: Chat[] } | null = { agents, chats };
  for (const p of patterns) out = out && saveAllow(out.agents, out.chats, chatId, p);
  return out;
}

/** The patterns a question offers for "Always allow": old items kept one string. None when any is refused. */
export function suggestList(suggest: string | string[] | undefined | null): string[] {
  const list = suggest == null ? [] : typeof suggest === "string" ? [suggest] : suggest;
  return list.some(isRefused) ? [] : [...new Set(list)];
}

/** A pattern as the button shows it: `Bash(git pull:*)` reads `git pull`. */
export function patternLabel(p: string): string {
  return /^Bash\((.+):\*\)$/.exec(p)?.[1] ?? p;
}

/** The edit field's text back to patterns: comma separated, blanks dropped. */
export function parsePatterns(text: string): string[] {
  return [...new Set(text.split(",").map((p) => p.trim()).filter(Boolean))];
}

/** Threads with a question waiting for the user. */
export function waitingChats(chats: Chat[]): Set<string> {
  return new Set(chats.filter((c) => c.items.some((i) => isQuestion(i) && i.state === "pending")).map((c) => c.id));
}

/** What a thread keeps of a request's input. A question and a browser action are kept whole: the
 *  user's yes covers all of the input, so it is never cut. */
export function storedApprovalInput(tool: string, input: Record<string, unknown>): Record<string, unknown> {
  return tool === ASK_TOOL || isBrowserTool(tool) ? input : storedInput(input);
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

const BROWSER_PREFIX = "mcp__openterm_board__browser_";
export const isBrowserTool = (tool: string) => tool.startsWith(BROWSER_PREFIX);

// Bidi controls, marks and invisible characters: shown as escapes, so text cannot read differently
// from what it is.
const HIDDEN = /[\u00ad\u061c\u115f\u1160\u200b-\u200f\u2028-\u202e\u2060-\u2064\u2066-\u2069\u2800\u3164\ufe00-\ufe0f\ufeff\uffa0]|[\u{e0000}-\u{e007f}\u{e0100}-\u{e01ef}]/gu;

/** Every field of a browser tool's input, one `name: value` line each. Values are JSON, so control
 *  and bidi characters show as escapes. The grant covers the whole input, so the box shows all of it. */
export function browserLines(input: Record<string, unknown>): string[] {
  return Object.entries(input).map(([k, v]) => `${k}: ${escapeHidden(JSON.stringify(v))}`);
}

export const escapeHidden = (text: string) => text.replace(HIDDEN, (c) => { const n = c.codePointAt(0)!; return n > 0xffff ? `\\u{${n.toString(16)}}` : `\\u${n.toString(16).padStart(4, "0")}`; });
const PAGE_TEXT_MAX = 300;

/** Text the page wrote (address, element name) for the box: one line, what cannot be seen shown as
 *  escapes, and cut at 300 characters (or `limit`) with a mark. It is data: the box never styles it as its own
 *  words. A text that ends in a closing quote keeps it when it is cut. */
export function pageText(text: string, limit = PAGE_TEXT_MAX): string {
  // eslint-disable-next-line no-control-regex
  const one = escapeHidden(text.replace(/[\u0000-\u001f\u007f-\u009f]/g, " ")).replace(/\s+/g, " ").trim();
  if (one.length <= limit) return one;
  const closed = one.endsWith('"');
  return `${one.slice(0, limit - (closed ? 2 : 1))}…${closed ? '"' : ""}`;
}

/** The short name of a browser tool: `click` for `mcp__openterm_board__browser_click`. */
export const browserVerb = (tool: string) => tool.slice(BROWSER_PREFIX.length);

export type BrowserBox = { verb: string; target?: string; host?: string; url?: string };

/** What a browser question says besides its fields: what happens (a key of `agents.apvBrowser_*`),
 *  to which element, and on which page. For `navigate` the target is the address it will really open
 *  and the page is that address's host. The host is the one the backend parsed from the whole
 *  address: never made here from an address that may be cut. Without a context there is only what
 *  happens. */
export function browserBox(tool: string, browser: BrowserContext | null | undefined): BrowserBox {
  const verb = browserVerb(tool);
  const box: BrowserBox = { verb };
  if (verb === "navigate") {
    if (browser?.opens) {
      box.target = pageText(`"${browser.opens.url.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`);
      box.host = pageText(browser.opens.host);
    }
    return box;
  }
  if (browser?.target) box.target = pageText(browser.target);
  if (browser?.url) box.url = pageText(browser.url);
  if (browser?.host) box.host = pageText(browser.host);
  return box;
}

/** The sentence a browser question starts with, before the element it names (the box puts the
 *  element after it, as page text). With no element it says "the page". `t` is `useT()`. */
export function browserHeadline(t: (key: string, vars?: Record<string, string | number>) => string, tool: string, box: BrowserBox, input: Record<string, unknown>): string {
  const verb = browserVerb(tool);
  const keys = typeof input.keys === "string" ? pageText(JSON.stringify(input.keys)) : "";
  const key = ["navigate", "click", "type", "key"].includes(verb) && !box.target ? `agents.apvBrowser_${verb}_page` : `agents.apvBrowser_${verb}`;
  return t(key, { keys });
}

/** An address without its query and fragment (they can carry tokens) and its user info. Mirrors
 *  browser_tools.rs `strip_query`. */
export function stripQuery(url: string): string {
  const cut = url.split(/[?#]/)[0];
  const i = cut.indexOf("://");
  const [scheme, rest] = i < 0 ? ["", cut] : [cut.slice(0, i + 3), cut.slice(i + 3)];
  const slash = rest.indexOf("/");
  const [authority, path] = slash < 0 ? [rest, ""] : [rest.slice(0, slash), rest.slice(slash)];
  return `${scheme}${authority.slice(authority.lastIndexOf("@") + 1)}${path}`;
}

/** The address an agent gave `browser_navigate` as a thread keeps it: no query, fragment or user
 *  info, and "[address]" for one that does not parse. Mirrors browser_tools.rs `stored_address`. */
export function storedAddress(raw: string): string {
  const s = raw.trim();
  // eslint-disable-next-line no-control-regex
  if (!s || s.includes("\\") || /[\s\u0000-\u001f\u007f-\u009f]/.test(s)) return "[address]";
  try { new URL(s.includes("://") ? s : `https://${s}`); } catch { return "[address]"; }
  return stripQuery(s);
}

/** The context as it is written to storage: the address without its query and fragment (they can
 *  carry tokens), no title. */
function storedBrowserContext(b: BrowserContext): BrowserContext {
  const out: BrowserContext = {};
  if (b.url) out.url = stripQuery(b.url);
  if (b.target) out.target = b.target;
  if (b.opens) out.opens = { url: stripQuery(b.opens.url), host: b.opens.host };
  return out;
}

const KEY_MODS: Record<string, number> = { alt: 1, option: 1, ctrl: 2, control: 2, meta: 4, cmd: 4, command: 4, shift: 8 };
const KEY_NAMED = ["enter", "tab", "escape", "backspace", "delete", "arrowleft", "arrowup", "arrowright", "arrowdown", "home", "end", "pageup", "pagedown"];

/** A named key or a shortcut, which types nothing: safe to keep. Mirrors browser_tools.rs `names_no_typed_key`. */
function namesNoTypedKey(keys: string): boolean {
  let rest = keys.trim();
  let mods = 0;
  for (;;) {
    const i = rest.indexOf("+");
    const m = i < 0 ? undefined : KEY_MODS[rest.slice(0, i).toLowerCase()];
    if (m === undefined || i === rest.length - 1) break;
    mods |= m;
    rest = rest.slice(i + 1);
  }
  if (KEY_NAMED.includes(rest.toLowerCase())) return true;
  return [...rest].length === 1 && (mods & 7) !== 0;
}

/** The input as it is written to storage: what the agent typed into a page is not kept (the open
 *  question shows it from memory). Mirrors the audit log (board_mcp.rs `audit_input`). */
function storedBrowserInput(tool: string, input: Record<string, unknown>): Record<string, unknown> {
  const out = { ...input };
  if (tool === `${BROWSER_PREFIX}navigate` && "url" in out) out.url = typeof out.url === "string" ? storedAddress(out.url) : "[redacted]";
  if (tool === `${BROWSER_PREFIX}type` && "text" in out) out.text = typeof out.text === "string" ? `[${[...out.text].length} characters]` : "[redacted]";
  if (tool === `${BROWSER_PREFIX}key` && "keys" in out && !(typeof out.keys === "string" && namesNoTypedKey(out.keys))) out.keys = "[key]";
  return out;
}

/** The chats as they are written to storage. */
export function redactForStorage(chats: Chat[]): Chat[] {
  const redact = (i: ApprovalItem): ApprovalItem => {
    const { browser, ...rest } = { ...i, input: storedBrowserInput(i.tool, i.input) };
    return browser ? { ...rest, browser: storedBrowserContext(browser) } : rest;
  };
  return chats.map((c) => (c.items.some((i) => i.role === "approval" && isBrowserTool(i.tool))
    ? { ...c, items: c.items.map((i) => (i.role === "approval" && isBrowserTool(i.tool) ? redact(i) : i)) }
    : c));
}

/** What a key asks for in an open approval box; whether it may is `keysAnswer`. "nothing" is a key that is
 *  ours but does nothing: one that is held down (so the press that closed a field or an overlay never
 *  goes on to answer), and Enter on a high-risk box. Null is not ours: a focused button does its own action. */
export function approvalKey(a: { key: string; shiftKey: boolean; repeat: boolean; at: "box" | "field" | "button"; mode: "ask" | "always" | "deny"; risk: string }): "allow" | "always" | "deny" | "back" | "nothing" | null {
  if (a.key !== "Enter" && a.key !== "Escape") return null;
  if (a.repeat) return "nothing";
  if (a.key === "Escape") return a.mode === "ask" ? "deny" : "back";
  if (a.at === "field") return a.mode === "always" ? "always" : "deny";
  if (a.at === "button" || a.mode !== "ask" || a.shiftKey) return null;
  return a.risk === "high" ? "nothing" : "allow";
}

/** The rule for every answer made with the keyboard, allow, always and deny alike: the user has seen the
 *  whole box (boxVisible.ts) for a second. `seenSince` is null while they do not. For a yes it counts only
 *  from when they have also had the command block at its end. */
export function keysAnswer(seenSince: number | null, now: number): boolean {
  return seenSince !== null && now - seenSince >= 1000;
}
