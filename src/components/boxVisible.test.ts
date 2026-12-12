import { describe, expect, it } from "vitest";
import { boxSeen, readToEnd, SAYS, type Block, type Probe } from "./boxVisible";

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

describe("readToEnd: the command block scrolls inside, so its lines may be hidden while the box is in view", () => {
  const block = (over: Partial<Block> = {}): Block => ({ scrollTop: 0, clientHeight: 300, scrollHeight: 900, cut: false, ...over });
  it("a block that fits is read", () => expect(readToEnd(null, block({ scrollHeight: 300 }))).not.toBeNull());
  it("a block with lines below is not, at the top or on the way", () => {
    expect(readToEnd(null, block())).toBeNull();
    expect(readToEnd(null, block({ scrollTop: 400 }))).toBeNull();
  });
  it("scrolled to its end it is read (a pixel of slack), and stays so when scrolled back", () => {
    const read = readToEnd(null, block({ scrollTop: 599.4 }));
    expect(read).not.toBeNull();
    expect(readToEnd(read, block())).toBe(read);
  });
  it("with lines left out behind \"Show all\" it is not read, even at its end", () => {
    expect(readToEnd(null, block({ scrollTop: 600, cut: true }))).toBeNull();
    const shown = readToEnd(null, block({ scrollTop: 600 }));
    expect(readToEnd(shown, block({ cut: true }))).toBeNull();
  });
  it("when its size changes and lines are hidden again it must be read again", () => {
    const fitted = readToEnd(null, block({ scrollHeight: 300 }));
    expect(readToEnd(fitted, block({ scrollHeight: 700 }))).toBeNull();
    const read = readToEnd(null, block({ scrollTop: 600 }));
    expect(readToEnd(read, block({ clientHeight: 200 }))).toBeNull();
  });
});

it("the line with the folder and the remote host is among what must be in view", () => {
  expect(SAYS.split(", ")).toEqual([".apv-head", ".apv-where", ".apv-code"]);
});
