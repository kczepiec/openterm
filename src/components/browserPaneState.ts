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
export type PaneInput = MouseInput | WheelInput | KeyInput | TextInput;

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

/** What the URL field shows: what the user is typing, else the page's address as shown. */
export const urlShown = (draft: string | null, shown: string): string => draft ?? shown;

/** On focus: the draft starts from the raw address only when the shown text differs from it (cut,
 *  hidden characters escaped); otherwise there is no draft and the field keeps following the page. */
export const urlOnFocus = (raw: string, shown: string): string | null => (raw === shown ? null : raw);

/** The address to open on Enter, or null when the user changed nothing. */
export const urlSubmit = (draft: string | null, raw: string): string | null => (draft !== null && draft !== raw ? draft : null);

/** Text that arrived as an `input` event and no key event sent: emoji picker, dictation, accent
 *  popups. Composition is sent once, at compositionend, never here. */
export function inputText(inputType: string, isComposing: boolean, value: string): string | null {
  if (isComposing || (inputType !== "insertText" && inputType !== "insertReplacementText") || !value) return null;
  return pasteText(value).text;
}

// ---------- presses ----------

type Held = { button: "left" | "middle" | "right"; pt: Point; count: number; mods: number; sent: boolean; released: boolean; cancelled: boolean };

/** The mouse buttons held down, by button. A press waits (`down`) while the take over from the agent
 *  is answered, then `ready` gives what to send. Whatever the outcome, no press is left without its
 *  release: cancelled before it was sent it is never sent; sent, `cancelAll` releases it. */
export class Presses {
  private held = new Map<string, Held>();

  down(button: Held["button"], pt: Point, count: number, mods: number): Held {
    const old = this.held.get(button);
    if (old) old.cancelled = true;
    const h: Held = { button, pt, count, mods, sent: false, released: false, cancelled: false };
    this.held.set(button, h);
    return h;
  }

  private mouse(type: "mousePressed" | "mouseReleased", h: Held, pt = h.pt, mods = h.mods): MouseInput {
    return { kind: "mouse", type, x: pt.x, y: pt.y, button: h.button, clickCount: h.count, modifiers: mods };
  }

  /** After the take over was answered: the press (and its release, if the button was let go meanwhile). */
  ready(h: Held): MouseInput[] {
    if (h.cancelled || this.held.get(h.button) !== h) return [];
    h.sent = true;
    const out = [this.mouse("mousePressed", h)];
    if (h.released) { out.push(this.mouse("mouseReleased", h)); this.held.delete(h.button); }
    return out;
  }

  /** The take over failed: forget the press. */
  fail(h: Held): void {
    h.cancelled = true;
    if (this.held.get(h.button) === h) this.held.delete(h.button);
  }

  /** The button went up: the release to send, or null (not held, or its press is still waiting). */
  up(button: Held["button"], pt: Point, mods: number): MouseInput | null {
    const h = this.held.get(button);
    if (!h) return null;
    if (!h.sent) { h.released = true; return null; }
    this.held.delete(button);
    return this.mouse("mouseReleased", h, pt, mods);
  }

  /** The button to report on a move: "none", the held one, or null while a press is waiting. */
  moveButton(): MouseInput["button"] | null {
    let button: MouseInput["button"] = "none";
    for (const h of this.held.values()) { if (!h.sent) return null; button = h.button; }
    return button;
  }

  /** Remembers where the pointer is, for a release that comes without a position. */
  track(pt: Point): void { for (const h of this.held.values()) if (h.sent) h.pt = pt; }

  /** Focus lost, pane closed: waiting presses are cancelled, sent ones released. */
  cancelAll(): MouseInput[] {
    const out: MouseInput[] = [];
    for (const h of this.held.values()) { if (h.sent) out.push(this.mouse("mouseReleased", h)); else h.cancelled = true; }
    this.held.clear();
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
  /** A `browser-control` event came since the open started; a later answer of the open is older. */
  controlSeen: boolean;
};
export type TabEvent =
  | { type: "start" } | { type: "opened"; control: "agent" | "user" } | { type: "failed"; noBrowser: boolean }
  | { type: "frame" } | { type: "control"; control: "agent" | "user" } | { type: "gone" } | { type: "retry" };

export const initialTab = (control: "agent" | "user" = "agent"): Tab => ({ phase: "starting", hasFrame: false, canReopen: true, control, controlSeen: false });

/** The pane's state: open, picture, control and the reopen rule. `gone` reopens once (phase goes to
 *  "starting", the caller opens again), and again only after a frame arrived; otherwise the empty
 *  state shows. The picture is dropped while reopening. */
export function tabReduce(s: Tab, e: TabEvent): Tab {
  switch (e.type) {
    case "start": return { ...s, phase: "starting", controlSeen: false };
    case "opened": return { ...s, phase: "live", control: s.controlSeen ? s.control : e.control };
    case "failed": return { ...s, phase: e.noBrowser ? "nobrowser" : "failed" };
    case "frame": return { ...s, phase: s.phase === "gone" ? "live" : s.phase, hasFrame: true, canReopen: true };
    case "control": return { ...s, control: e.control, controlSeen: true };
    case "gone": return s.canReopen ? { ...s, phase: "starting", hasFrame: false, canReopen: false, controlSeen: false } : { ...s, phase: "gone", hasFrame: false };
    case "retry": return { ...s, phase: "starting", hasFrame: false, canReopen: false, controlSeen: false };
  }
}

/** True for the backend's "no browser installed" error. */
export const isNoBrowser = (err: unknown): boolean => String(err).startsWith("No Chromium browser found");
