import { describe, expect, it } from "vitest";
import { isShown, type Probe } from "./boxVisible";

const probe = (over: Partial<Probe> = {}): Probe => ({
  rendered: true, inert: false, rect: { left: 100, top: 100, right: 500, bottom: 300 }, viewport: { width: 1000, height: 800 },
  topAt: () => "box", ...over,
});

describe("isShown: the box is really visible", () => {
  it("a rendered box in view with nothing over it is shown", () => expect(isShown(probe())).toBe(true));
  it("not rendered (display none, hidden ancestor) is not shown", () => expect(isShown(probe({ rendered: false }))).toBe(false));
  it("under an inert ancestor (a closed drawer, a covered thread) is not shown", () => expect(isShown(probe({ inert: true }))).toBe(false));
  it("scrolled out of the window is not shown", () => {
    expect(isShown(probe({ rect: { left: 100, top: 900, right: 500, bottom: 1100 } }))).toBe(false);
    expect(isShown(probe({ rect: { left: 1200, top: 100, right: 1500, bottom: 300 } }))).toBe(false);
  });
  it("with something else on top of it (side panel, Settings, palette) is not shown", () => expect(isShown(probe({ topAt: () => "other" }))).toBe(false));
  it("looks at the middle of the part that is in the window", () => {
    const seen: [number, number][] = [];
    isShown(probe({ rect: { left: 100, top: 700, right: 500, bottom: 1100 }, topAt: (x, y) => (seen.push([x, y]), "box") }));
    expect(seen).toEqual([[300, 750]]);
  });
});
