// Pure helpers of the browser pane (BrowserPane.tsx): picture geometry, key and mouse mapping, the
// input queue and the watch chain. No Tauri and no DOM, so they can be tested alone. What the user
// types only ever passes through these functions into `browser_input`: nothing here stores or logs it.

/** The size of the page the backend drives (CSS pixels). */
export const PAGE = { width: 1280, height: 800 };

type Rect = { left: number; top: number; width: number; height: number };
type Size = { width: number; height: number };
export type Point = { x: number; y: number };

/** Where the picture sits in `rect` (CSS pixels): it is fitted like `object-fit: contain`, centred. */
function fitted(rect: Rect, page: Size): Rect | null {
  const scale = Math.min(rect.width / page.width, rect.height / page.height);
  if (!(scale > 0) || !Number.isFinite(scale)) return null;
  const width = page.width * scale;
  const height = page.height * scale;
  return { left: rect.left + (rect.width - width) / 2, top: rect.top + (rect.height - height) / 2, width, height };
}

/** A point of the page for a pointer position, or null outside the picture (the letterbox bars).
 *  Client coordinates and `rect` are CSS pixels, so the screen's devicePixelRatio plays no part.
 *  The far edge belongs to the picture and maps to the last pixel. */
export function toPage(clientX: number, clientY: number, rect: Rect, page: Size): Point | null {
  const f = fitted(rect, page);
  if (!f) return null;
  const fx = (clientX - f.left) / f.width;
  const fy = (clientY - f.top) / f.height;
  if (!(fx >= 0 && fx <= 1 && fy >= 0 && fy <= 1)) return null;
  return { x: Math.min(Math.floor(fx * page.width), page.width - 1), y: Math.min(Math.floor(fy * page.height), page.height - 1) };
}

/** Like `toPage`, but a point outside the picture is moved to its edge (a button released outside). */
export function toPageClamped(clientX: number, clientY: number, rect: Rect, page: Size): Point | null {
  const f = fitted(rect, page);
  if (!f) return null;
  const fx = Math.min(1, Math.max(0, (clientX - f.left) / f.width)) || 0;
  const fy = Math.min(1, Math.max(0, (clientY - f.top) / f.height)) || 0;
  return { x: Math.min(Math.floor(fx * page.width), page.width - 1), y: Math.min(Math.floor(fy * page.height), page.height - 1) };
}

type ModKeys = { altKey: boolean; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean };

/** CDP modifier bits: Alt 1, Ctrl 2, Meta 4, Shift 8. */
export function modifiers(e: ModKeys): number {
  return (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);
}

// ---------- what goes to `browser_input` ----------

export type MouseInput = { kind: "mouse"; type: "mouseMoved" | "mousePressed" | "mouseReleased"; x: number; y: number; button: "left" | "middle" | "right" | "none"; clickCount: number; modifiers: number };
export type WheelInput = { kind: "wheel"; x: number; y: number; dx: number; dy: number };
export type KeyInput = { kind: "key"; type: "keyDown" | "keyUp"; key: string; code: string; text?: string; modifiers: number };
export type TextInput = { kind: "text"; text: string };
/** Not an input of the page: the pane copies its selection (`browser_copy`). It waits in the same line, so
 *  the keys that made the selection come first. */
export type CopyInput = { kind: "copy"; cut: boolean };
export type PaneInput = MouseInput | WheelInput | KeyInput | TextInput | CopyInput;

export const buttonName = (n: number): "left" | "middle" | "right" | null => (n === 0 ? "left" : n === 1 ? "middle" : n === 2 ? "right" : null);

/** The click count of a mouse event (`detail`), 1 to 3. */
export const clickCount = (detail: number): number => Math.min(3, Math.max(1, Math.trunc(detail) || 1));

const LINE_PX = 40;

/** Wheel deltas in pixels: lines (deltaMode 1) and pages (2) are converted. */
export function wheelPixels(e: { deltaX: number; deltaY: number; deltaMode: number }): { dx: number; dy: number } {
  const [fx, fy] = e.deltaMode === 1 ? [LINE_PX, LINE_PX] : e.deltaMode === 2 ? [PAGE.width, PAGE.height] : [1, 1];
  return { dx: e.deltaX * fx, dy: e.deltaY * fy };
}

type KeyLike = ModKeys & { key: string; code: string; isComposing?: boolean; keyCode?: number };

const MODIFIER_KEYS = new Set(["Shift", "Control", "Alt", "Meta", "AltGraph", "CapsLock", "NumLock", "ScrollLock", "Fn", "FnLock", "OS", "Hyper", "Super", "Symbol", "SymbolLock"]);
/** What still goes to the page when Cmd is held; every other Cmd shortcut stays with OpenTerm. */
const CMD_KEYS = new Set(["a", "z", "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Backspace"]);

/** Shift+Escape moves focus out of the picture to the toolbar. */
export const isEscapeHatch = (e: KeyLike): boolean => e.key === "Escape" && e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey;

/** The letter or digit a physical key stands for (`KeyA` is "a"), or null for other keys. */
const baseOf = (code: string): string | null => (/^Key[A-Z]$/.test(code) ? code.slice(3).toLowerCase() : /^Digit\d$/.test(code) ? code.slice(5) : null);

/** The `browser_input` key event for a key, or null when it is not sent: lone modifiers, dead keys and
 *  composition (the text arrives with compositionend), Cmd shortcuts of OpenTerm, and Ctrl+V (the paste
 *  event carries the text). A printable key is one keyDown with its `text`. On macOS, when Option made
 *  another character than the key's own, the Alt bit is dropped so the page sees the character; with
 *  AltGr (Ctrl+Alt, a non-ASCII character) both bits go. Elsewhere Alt+D stays a shortcut: no text. */
export function keyInput(type: "keyDown" | "keyUp", e: KeyLike, mac = false): KeyInput | null {
  if (e.isComposing || e.keyCode === 229 || e.key === "Dead" || e.key === "Process" || e.key === "Unidentified" || MODIFIER_KEYS.has(e.key)) return null;
  const printable = [...e.key].length === 1;
  const name = printable ? e.key.toLowerCase() : e.key;
  if (e.metaKey && !CMD_KEYS.has(name)) return null;
  if (e.ctrlKey && !e.altKey && name === "v") return null;
  let mods = modifiers(e);
  const altGr = printable && e.ctrlKey && e.altKey && !e.metaKey && e.key.codePointAt(0)! > 127;
  const base = baseOf(e.code);
  const optionChar = mac && printable && e.altKey && !e.ctrlKey && !e.metaKey && (base === null ? e.key !== " " : e.key.toLowerCase() !== base);
  const typed = printable && ((!e.ctrlKey && !e.metaKey && (!e.altKey || optionChar)) || altGr);
  if (altGr) mods &= ~3;
  else if (optionChar) mods &= ~1;
  const out: KeyInput = { kind: "key", type, key: e.key, code: e.code, modifiers: mods };
  if (typed && type === "keyDown") out.text = e.key;
  return out;
}

/** Cmd+C and Cmd+X on a Mac: OpenTerm copies the page's selection, and the page does not see the key. */
export function copyKey(e: KeyLike & { repeat: boolean }, mac: boolean): CopyInput | null {
  if (!mac || !e.metaKey || e.altKey || e.ctrlKey || e.shiftKey || e.repeat) return null;
  const key = e.key.toLowerCase();
  return key === "c" || key === "x" ? { kind: "copy", cut: key === "x" } : null;
}

/** The keyUp that matches a keyDown sent earlier. */
export function keyUpOf(down: KeyInput): KeyInput {
  return { kind: "key", type: "keyUp", key: down.key, code: down.code, modifiers: down.modifiers };
}

export const PASTE_MAX = 10_000;

/** Pasted text as `text` input: at most 10,000 characters; `cut` says it was shortened. */
export function pasteText(raw: string): { text: string; cut: boolean } {
  const chars = Array.from(raw);
  return chars.length > PASTE_MAX ? { text: chars.slice(0, PASTE_MAX).join(""), cut: true } : { text: raw, cut: false };
}

// ---------- the input queue ----------

/** Two waiting inputs as one, or null when they must both be sent: only moves (the last wins) and
 *  wheel steps (summed) merge, never a press, release or key. */
function merged(prev: PaneInput, next: PaneInput): PaneInput | null {
  if (prev.kind === "mouse" && next.kind === "mouse" && prev.type === "mouseMoved" && next.type === "mouseMoved") return next;
  if (prev.kind === "wheel" && next.kind === "wheel") return { ...next, dx: prev.dx + next.dx, dy: prev.dy + next.dy };
  return null;
}

/** A release: kept when an error drops the queue, so no button or key stays down in the page. */
const isRelease = (i: PaneInput): boolean => (i.kind === "mouse" && i.type === "mouseReleased") || (i.kind === "key" && i.type === "keyUp");

/** All `browser_input` calls of a pane go through one queue, one after another. What waits is merged
 *  (see `merged`); on an error what waits is dropped, except releases. */
export class InputQueue {
  private waiting: PaneInput[] = [];
  private busy = false;
  constructor(private readonly send: (input: PaneInput) => Promise<unknown>) {}

  push(input: PaneInput): void {
    const last = this.waiting[this.waiting.length - 1];
    const m = last ? merged(last, input) : null;
    if (m) this.waiting[this.waiting.length - 1] = m;
    else this.waiting.push(input);
    if (!this.busy) void this.run();
  }

  private async run(): Promise<void> {
    this.busy = true;
    while (this.waiting.length) {
      try { await this.send(this.waiting.shift()!); } catch { this.waiting = this.waiting.filter(isRelease); }
    }
    this.busy = false;
  }
}

// ---------- watching and reopening ----------

/** Sends "watch on/off" for one pane in order, one call after the other. The first call waits for
 *  `ready` (the reset of OpenTerm's page load, which clears every watcher). The same state twice is
 *  one call; an error does not stop the chain. Keep one chain for the life of the pane, so a double
 *  mount ends with its last state. */
export function createWatchChain(send: (on: boolean) => Promise<unknown>, ready: Promise<unknown>): { set: (on: boolean) => void } {
  let tail: Promise<unknown> = ready.catch(() => {});
  let last = false;
  return {
    set(on) {
      if (on === last) return;
      last = on;
      tail = tail.then(() => send(on)).catch(() => {});
    },
  };
}

/** What the URL field shows. Focused with You in control: the draft, else the raw address (so a first
 *  change starts from the real address, not from the cut or escaped display text). Otherwise the display
 *  text, which follows the page. The draft is set only by a change, never by focus. */
export const urlShown = (draft: string | null, focused: boolean, isUser: boolean, raw: string, display: string): string =>
  focused && isUser ? draft ?? raw : display;

/** The address to open on Enter, or null when the user changed nothing. */
export const urlSubmit = (draft: string | null): string | null => (draft ? draft : null);

/** Text that arrived as an `input` event and no key event sent: emoji picker, dictation, accent
 *  popups. Composition is sent once, at compositionend, never here. */
export function inputText(inputType: string, isComposing: boolean, value: string): string | null {
  if (isComposing || (inputType !== "insertText" && inputType !== "insertReplacementText") || !value) return null;
  return pasteText(value).text;
}

// ---------- presses ----------

type Held = { button: "left" | "middle" | "right"; pt: Point; count: number; mods: number; ok: boolean; sent: boolean; released: boolean; cancelled: boolean };

/** The mouse buttons held down. A press waits (`down`) while the take over from the agent is
 *  answered; `ready` then gives what to send, always from the front of the line, so presses never go
 *  out of order (a press whose take over answered first waits for the one before it). A press already
 *  let go stays in line (a fast double click keeps its first click). A button that goes down again
 *  while its earlier press is still down (its release was lost) gets that release first. Whatever
 *  the outcome, no press is left without its release: cancelled before it was sent it is never sent;
 *  sent, `cancelAll` releases it. */
export class Presses {
  private held: Held[] = [];
  /** Releases of dropped presses, handed out with the next result of `ready`, `fail` or `cancelAll`. */
  private stale: MouseInput[] = [];

  down(button: Held["button"], pt: Point, count: number, mods: number): Held {
    for (const o of this.held) {
      if (o.button !== button || o.released) continue;
      // a button still down when it goes down again is stale
      if (o.sent) this.stale.push(this.mouse("mouseReleased", o));
      o.cancelled = true;
    }
    this.held = this.held.filter((o) => !o.cancelled);
    const h: Held = { button, pt, count, mods, ok: false, sent: false, released: false, cancelled: false };
    this.held.push(h);
    return h;
  }

  private mouse(type: "mousePressed" | "mouseReleased", h: Held, pt = h.pt, mods = h.mods): MouseInput {
    return { kind: "mouse", type, x: pt.x, y: pt.y, button: h.button, clickCount: h.count, modifiers: mods };
  }

  private take(): MouseInput[] {
    const out = this.stale;
    this.stale = [];
    return out;
  }

  /** What may go out now: the presses at the front of the line whose take over has been answered. */
  private flush(): MouseInput[] {
    const out = this.take();
    for (const h of [...this.held]) {
      if (h.sent) continue;
      if (!h.ok) break;
      h.sent = true;
      out.push(this.mouse("mousePressed", h));
      if (h.released) { out.push(this.mouse("mouseReleased", h)); this.held = this.held.filter((o) => o !== h); }
    }
    return out;
  }

  /** After the take over was answered: the press (and its release, if the button was let go meanwhile),
   *  and any press behind it that was only waiting for this one. */
  ready(h: Held): MouseInput[] {
    if (h.cancelled || !this.held.includes(h)) return this.take();
    h.ok = true;
    return this.flush();
  }

  /** The take over failed: forget the press. Presses behind it that were waiting go out now. */
  fail(h: Held): MouseInput[] {
    h.cancelled = true;
    this.held = this.held.filter((o) => o !== h);
    return this.flush();
  }

  /** The button went up: the release to send, or null (not held, or its press is still waiting). */
  up(button: Held["button"], pt: Point, mods: number): MouseInput | null {
    const h = [...this.held].reverse().find((o) => o.button === button && !o.released);
    if (!h) return null;
    if (!h.sent) { h.released = true; return null; }
    this.held = this.held.filter((o) => o !== h);
    return this.mouse("mouseReleased", h, pt, mods);
  }

  /** The button to report on a move: "none", the held one, or null while a press is waiting. */
  moveButton(): MouseInput["button"] | null {
    let button: MouseInput["button"] = "none";
    for (const h of this.held) { if (!h.sent) { if (!h.released) return null; } else button = h.button; }
    return button;
  }

  /** Remembers where the pointer is, for a release that comes without a position. */
  track(pt: Point): void { for (const h of this.held) if (h.sent) h.pt = pt; }

  /** Focus lost, pane closed, tab gone: waiting presses are cancelled, sent ones released. */
  cancelAll(): MouseInput[] {
    const out = this.take();
    for (const h of this.held) { if (h.sent) out.push(this.mouse("mouseReleased", h)); else h.cancelled = true; }
    this.held = [];
    return out;
  }
}

// ---------- the tab ----------

export type Tab = {
  phase: "starting" | "live" | "gone" | "nobrowser" | "failed";
  /** A picture has arrived since the tab was (re)opened. */
  hasFrame: boolean;
  /** The one automatic reopen after `browser-gone` is free: true at the start and after every frame. */
  canReopen: boolean;
  control: "agent" | "user";
  page: { url: string; title: string };
  /** Count of opens started; an answer of an older one is ignored. */
  attempt: number;
  /** A `browser-control` / `browser-page` event came since the open started; the open's answer is older. */
  controlSeen: boolean;
  pageSeen: boolean;
};
export type TabEvent =
  | { type: "start" } | { type: "opened"; attempt: number; control: "agent" | "user"; url: string; title: string }
  | { type: "failed"; attempt: number; noBrowser: boolean }
  | { type: "frame" } | { type: "control"; control: "agent" | "user" } | { type: "page"; url: string; title: string }
  | { type: "gone" } | { type: "retry" };

export const initialTab = (control: "agent" | "user" = "agent"): Tab =>
  ({ phase: "starting", hasFrame: false, canReopen: true, control, page: { url: "", title: "" }, attempt: 0, controlSeen: false, pageSeen: false });

/** The pane's state: open, picture, control, page and the reopen rule. `start` begins an open (read
 *  `attempt` after it); only the answer of the newest open counts, and it never overwrites what a
 *  newer event set. `gone` reopens once (phase goes to "starting", the caller opens again), and again
 *  only after a frame arrived; otherwise the empty state shows. The picture is dropped while reopening.
 *  A frame shows the page whatever the open said so far. */
export function tabReduce(s: Tab, e: TabEvent): Tab {
  switch (e.type) {
    case "start": return { ...s, phase: "starting", attempt: s.attempt + 1, controlSeen: false, pageSeen: false };
    case "opened":
      if (e.attempt !== s.attempt) return s;
      return { ...s, phase: "live", control: s.controlSeen ? s.control : e.control, page: s.pageSeen ? s.page : { url: e.url, title: e.title } };
    case "failed":
      if (e.attempt !== s.attempt || s.hasFrame) return s;
      return { ...s, phase: e.noBrowser ? "nobrowser" : "failed" };
    case "frame": return { ...s, phase: s.phase === "nobrowser" ? s.phase : "live", hasFrame: true, canReopen: true };
    case "control": return { ...s, control: e.control, controlSeen: true };
    case "page": return { ...s, page: { url: e.url, title: e.title }, pageSeen: true };
    case "gone": return s.canReopen ? { ...s, phase: "starting", hasFrame: false, canReopen: false } : { ...s, phase: "gone", hasFrame: false };
    case "retry": return { ...s, phase: "starting", hasFrame: false, canReopen: false };
  }
}

/** True for the backend's errors "no browser installed" and "not available on this system": trying again is no use. */
export const isNoBrowser = (err: unknown): boolean => /^(No Chromium browser found|The built-in browser is not available)/.test(String(err));

/** What removing the screenshots from the conversations did (src-tauri/src/transcripts.rs). `removed`
 *  counts screenshots; the others count conversations that were left, each for its own reason. */
export interface ScreenshotReport { removed: number; unsure: number; busy: number; failed: number }

/** The lines that tell the user what happened: a text key and its count. */
export function screenshotLines(r: ScreenshotReport): [string, number][] {
  const lines: [string, number][] = [["browser.shotsRemoved", r.removed], ["browser.shotsUnsure", r.unsure], ["browser.shotsBusy", r.busy], ["browser.shotsFailed", r.failed]];
  const said = lines.filter(([, n]) => n > 0);
  return said.length ? said : [["browser.shotsNone", 0]];
}
