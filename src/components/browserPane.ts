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

/** The `browser_input` key event for a key, or null when it is not sent: lone modifiers, dead keys and
 *  composition (the text arrives with compositionend), Cmd shortcuts of OpenTerm, and Ctrl+V (the paste
 *  event carries the text). A printable key is one keyDown with its `text`. When Option (or AltGr) only
 *  produced the character, the Alt bit is dropped so the page sees the letter, not a shortcut. */
export function keyInput(type: "keyDown" | "keyUp", e: KeyLike): KeyInput | null {
  if (e.isComposing || e.keyCode === 229 || e.key === "Dead" || e.key === "Process" || e.key === "Unidentified" || MODIFIER_KEYS.has(e.key)) return null;
  const printable = [...e.key].length === 1;
  const name = printable ? e.key.toLowerCase() : e.key;
  if (e.metaKey && !CMD_KEYS.has(name)) return null;
  if (e.ctrlKey && !e.altKey && name === "v") return null;
  let mods = modifiers(e);
  const altGr = printable && e.ctrlKey && e.altKey && !e.metaKey && e.key.codePointAt(0)! > 127;
  const typed = printable && ((!e.ctrlKey && !e.metaKey) || altGr);
  if (altGr) mods &= ~3;
  else if (typed && e.altKey) mods &= ~1;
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

/** All `browser_input` calls of a pane go through one queue, one after another. What waits is merged
 *  (see `merged`); on an error what waits is dropped. */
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
      try { await this.send(this.waiting.shift()!); } catch { this.waiting = []; }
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

/** `browser-gone`: reopen the tab, but only once until a frame has arrived since. `canReopen` is true
 *  at the start and after every frame, and false after a reopen. */
export const onGone = (canReopen: boolean): "reopen" | "empty" => (canReopen ? "reopen" : "empty");

/** What the URL field shows: what the user is typing, else the page's address. */
export const urlShown = (draft: string | null, pageUrl: string): string => draft ?? pageUrl;

/** True for the backend's "no browser installed" error. */
export const isNoBrowser = (err: unknown): boolean => String(err).startsWith("No Chromium browser found");
