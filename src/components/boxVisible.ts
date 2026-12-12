/** What the user sees of an approval box. Every keyboard answer depends on it (ApprovalBox.tsx):
 *  "whole": all it says (heading, page, command or fields, folder and host) is in view with nothing on top;
 *  "part": the box is there, but some of that is scrolled away or covered;
 *  "no": not seen. The window is hidden or not in front, the box is not rendered, inert, scrolled out of
 *  its thread, or under something else (the side panel, the palette, the covering pane). */
export type Seen = "whole" | "part" | "no";
export type Rect = { left: number; top: number; right: number; bottom: number };
export type Probe = {
  /** The window is hidden, or the user is in another one. */
  away: boolean;
  rendered: boolean;
  inert: boolean;
  box: Rect;
  /** The parts that say what the answer is for. */
  says: Rect[];
  /** The window and every area the box scrolls in. */
  clips: Rect[];
  /** What is on top at a point of the window: the box (or something inside it) or something else. */
  topAt: (x: number, y: number) => "box" | "other";
};

export function boxSeen(p: Probe): Seen {
  if (p.away || !p.rendered || p.inert) return "no";
  const clip = p.clips.reduce((a, b) => ({ left: Math.max(a.left, b.left), top: Math.max(a.top, b.top), right: Math.min(a.right, b.right), bottom: Math.min(a.bottom, b.bottom) }));
  // the middle of the part of the box that is in view
  const left = Math.max(p.box.left, clip.left), right = Math.min(p.box.right, clip.right);
  const top = Math.max(p.box.top, clip.top), bottom = Math.min(p.box.bottom, clip.bottom);
  if (left >= right || top >= bottom || p.topAt((left + right) / 2, (top + bottom) / 2) !== "box") return "no";
  // a pixel of slack for fractions; the corners are looked at just inside
  const inView = (r: Rect) => r.left >= clip.left - 1 && r.top >= clip.top - 1 && r.right <= clip.right + 1 && r.bottom <= clip.bottom + 1
    && [r.left + 3, (r.left + r.right) / 2, r.right - 3].every((x) => [r.top + 3, (r.top + r.bottom) / 2, r.bottom - 3].every((y) => p.topAt(x, y) === "box"));
  return p.says.every(inView) ? "whole" : "part";
}

export const SAYS = ".apv-head, .apv-where, .apv-code";

/** The command block, which scrolls inside the box. `cut`: lines are left out behind "Show all". */
export type Block = { scrollTop: number; clientHeight: number; scrollHeight: number; cut: boolean };

/** Whether the user has had the block at its end: the size it had then, or null. It stays read when
 *  scrolled back, but not when its size changes, which may hide lines that were never seen. */
export function readToEnd(was: string | null, b: Block): string | null {
  if (b.cut) return null;
  const size = `${b.clientHeight}/${b.scrollHeight}`;
  return was === size || b.scrollTop + b.clientHeight >= b.scrollHeight - 1 ? size : null;
}

/** `readToEnd` for an approval box on the page. */
export function readNow(el: HTMLElement, was: string | null, cut: boolean): string | null {
  const code = el.querySelector(".apv-code");
  return code && readToEnd(was, { scrollTop: code.scrollTop, clientHeight: code.clientHeight, scrollHeight: code.scrollHeight, cut });
}

/** Scrolls the command block on by what fits in it, less a line or so that stays for the eye. */
export function readOn(el: HTMLElement) {
  const code = el.querySelector(".apv-code");
  code?.scrollBy({ top: Math.max(18, code.clientHeight - 36), behavior: "instant" });
}

/** `boxSeen` for an approval box on the page. */
export function seenNow(el: HTMLElement): Seen {
  const clips: Rect[] = [{ left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight }];
  for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) {
    if (getComputedStyle(p).overflow !== "visible") clips.push(p.getBoundingClientRect());
  }
  return boxSeen({
    away: document.visibilityState !== "visible" || !document.hasFocus(),
    rendered: el.checkVisibility ? el.checkVisibility({ checkVisibilityCSS: true }) : el.getClientRects().length > 0,
    inert: !!el.closest("[inert]"),
    box: el.getBoundingClientRect(),
    says: [...el.querySelectorAll(SAYS)].map((x) => x.getBoundingClientRect()),
    clips,
    topAt: (x, y) => { const t = document.elementFromPoint(x, y); return t && el.contains(t) ? "box" : "other"; },
  });
}

/** Scrolls a box that is seen in part into view. When it is taller than its thread, what it says goes
 *  before its buttons, and the heading before the rest. */
export function bringIntoView(el: HTMLElement) {
  for (const x of [el, ...[...el.querySelectorAll(SAYS)].reverse()]) x.scrollIntoView({ block: "nearest" });
}
