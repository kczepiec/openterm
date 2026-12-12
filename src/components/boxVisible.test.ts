import { describe, expect, it } from "vitest";
import { boxSeen, type Probe } from "./boxVisible";

const rect = (left: number, top: number, right: number, bottom: number) => ({ left, top, right, bottom });
/** A box in a window of 1000 x 800: its heading, then its command, then its buttons. */
const probe = (over: Partial<Probe> = {}): Probe => ({
  away: false, rendered: true, inert: false, box: rect(100, 100, 500, 400), says: [rect(110, 110, 490, 130), rect(110, 140, 490, 340)],
  clips: [rect(0, 0, 1000, 800)], topAt: () => "box", ...over,
});

describe("boxSeen: what the user sees of an approval box", () => {
  it("a rendered box in view with nothing over it is seen whole", () => expect(boxSeen(probe())).toBe("whole"));
  it("in a window that is hidden or not in front it is not seen", () => expect(boxSeen(probe({ away: true }))).toBe("no"));
  it("not rendered (display none, hidden ancestor) is not seen", () => expect(boxSeen(probe({ rendered: false }))).toBe("no"));
  it("under an inert ancestor (a closed drawer, a covered thread, behind Settings) is not seen", () => expect(boxSeen(probe({ inert: true }))).toBe("no"));
  it("scrolled out of the window is not seen", () => {
    expect(boxSeen(probe({ box: rect(100, 900, 500, 1100) }))).toBe("no");
    expect(boxSeen(probe({ box: rect(1200, 100, 1500, 300) }))).toBe("no");
  });
  it("scrolled out of the thread is not seen, though still inside the window", () => {
    expect(boxSeen(probe({ clips: [rect(0, 0, 1000, 800), rect(0, 450, 1000, 700)] }))).toBe("no");
  });
  it("with something else on top of it (side panel, palette) is not seen", () => expect(boxSeen(probe({ topAt: () => "other" }))).toBe("no"));
  it("with the heading scrolled out of the thread is seen in part", () => {
    expect(boxSeen(probe({ clips: [rect(0, 0, 1000, 800), rect(0, 135, 1000, 700)] }))).toBe("part");
  });
  it("with the end of the command below the thread is seen in part", () => {
    expect(boxSeen(probe({ clips: [rect(0, 0, 1000, 800), rect(0, 0, 1000, 300)] }))).toBe("part");
  });
  it("with only the buttons out of view still says everything: seen whole", () => {
    expect(boxSeen(probe({ clips: [rect(0, 0, 1000, 800), rect(0, 0, 1000, 345)] }))).toBe("whole");
  });
  it("with something over the end of the heading or the command is seen in part", () => {
    expect(boxSeen(probe({ topAt: (x, y) => (x > 400 && y < 135 ? "other" : "box") }))).toBe("part");
    expect(boxSeen(probe({ topAt: (_, y) => (y > 330 ? "other" : "box") }))).toBe("part");
  });
});
