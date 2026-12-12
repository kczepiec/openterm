/** Whether an approval box is really visible: rendered, not under an inert ancestor, in the window, and
 *  with nothing on top of it (the side panel, Settings, the command palette, the covering pane). The
 *  box takes the focus, and its keys act, only then. */
export type Probe = {
  rendered: boolean;
  inert: boolean;
  rect: { left: number; top: number; right: number; bottom: number };
  viewport: { width: number; height: number };
  /** What is on top at a point of the window: the box (or something inside it) or something else. */
  topAt: (x: number, y: number) => "box" | "other";
};

export function isShown(p: Probe): boolean {
  if (!p.rendered || p.inert) return false;
  // the middle of the part of the box that is in the window
  const left = Math.max(p.rect.left, 0), right = Math.min(p.rect.right, p.viewport.width);
  const top = Math.max(p.rect.top, 0), bottom = Math.min(p.rect.bottom, p.viewport.height);
  if (left >= right || top >= bottom) return false;
  return p.topAt((left + right) / 2, (top + bottom) / 2) === "box";
}

/** `isShown` for an element on the page. */
export function boxShown(el: HTMLElement): boolean {
  return isShown({
    rendered: el.checkVisibility ? el.checkVisibility({ checkVisibilityCSS: true }) : el.getClientRects().length > 0,
    inert: !!el.closest("[inert]"),
    rect: el.getBoundingClientRect(),
    viewport: { width: window.innerWidth, height: window.innerHeight },
    topAt: (x, y) => { const t = document.elementFromPoint(x, y); return t && el.contains(t) ? "box" : "other"; },
  });
}
