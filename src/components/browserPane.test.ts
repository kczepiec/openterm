import { describe, expect, it } from "vitest";
import {
  InputQueue, clickCount, createWatchChain, isEscapeHatch, isNoBrowser, keyInput, keyUpOf, modifiers, onGone, pasteText,
  toPage, toPageClamped, urlShown, wheelPixels, type PaneInput,
} from "./browserPane";

const PAGE = { width: 1280, height: 800 };
const key = (o: Partial<Parameters<typeof keyInput>[1]> & { key: string }) =>
  ({ code: "", altKey: false, ctrlKey: false, metaKey: false, shiftKey: false, isComposing: false, keyCode: 0, ...o });
const move = (x: number): PaneInput => ({ kind: "mouse", type: "mouseMoved", x, y: 0, button: "none", clickCount: 0, modifiers: 0 });
const press = (x: number): PaneInput => ({ kind: "mouse", type: "mousePressed", x, y: 0, button: "left", clickCount: 1, modifiers: 0 });
const wheel = (dy: number): PaneInput => ({ kind: "wheel", x: 1, y: 1, dx: 0, dy });
const tick = () => new Promise((r) => setTimeout(r, 0));

describe("toPage", () => {
  it("maps centre", () => {
    expect(toPage(320, 200, { left: 0, top: 0, width: 640, height: 400 }, PAGE)).toEqual({ x: 640, y: 400 });
  });
  it("letterboxed", () => {
    const rect = { left: 0, top: 0, width: 1000, height: 400 }; // image is 640 wide, offset 180
    expect(toPage(180, 0, rect, PAGE)).toEqual({ x: 0, y: 0 });
    expect(toPage(170, 10, rect, PAGE)).toBeNull();
  });
  it("is independent of devicePixelRatio (CSS pixels only)", () => {
    const rect = { left: 10, top: 20, width: 640, height: 400 };
    const before = toPage(330, 220, rect, PAGE);
    Object.defineProperty(globalThis, "devicePixelRatio", { value: 2, configurable: true });
    expect(toPage(330, 220, rect, PAGE)).toEqual(before);
    Object.defineProperty(globalThis, "devicePixelRatio", { value: 1, configurable: true });
  });
  it("the far edge is the last pixel; beyond it is outside", () => {
    const rect = { left: 0, top: 0, width: 640, height: 400 };
    expect(toPage(640, 400, rect, PAGE)).toEqual({ x: 1279, y: 799 });
    expect(toPage(640.5, 400, rect, PAGE)).toBeNull();
    expect(toPage(NaN, 0, rect, PAGE)).toBeNull();
  });
  it("clamped variant keeps a release outside the image on the edge", () => {
    const rect = { left: 0, top: 0, width: 640, height: 400 };
    expect(toPageClamped(900, -50, rect, PAGE)).toEqual({ x: 1279, y: 0 });
    expect(toPageClamped(1, 1, { left: 0, top: 0, width: 0, height: 0 }, PAGE)).toBeNull();
  });
});

describe("modifiers", () => {
  it("bits", () => {
    expect(modifiers({ altKey: false, ctrlKey: false, metaKey: true, shiftKey: true })).toBe(12);
    expect(modifiers({ altKey: true, ctrlKey: true, metaKey: false, shiftKey: false })).toBe(3);
  });
});

describe("keyInput", () => {
  it("a letter is one keyDown with its text", () => {
    expect(keyInput("keyDown", key({ key: "a", code: "KeyA" }))).toEqual({ kind: "key", type: "keyDown", key: "a", code: "KeyA", text: "a", modifiers: 0 });
    expect(keyInput("keyUp", key({ key: "a", code: "KeyA" }))).toEqual({ kind: "key", type: "keyUp", key: "a", code: "KeyA", modifiers: 0 });
  });
  it("Shift letter keeps the Shift bit", () => {
    expect(keyInput("keyDown", key({ key: "A", code: "KeyA", shiftKey: true }))).toMatchObject({ key: "A", text: "A", modifiers: 8 });
  });
  it("Enter has no text of its own", () => {
    const k = keyInput("keyDown", key({ key: "Enter", code: "Enter" }));
    expect(k).toEqual({ kind: "key", type: "keyDown", key: "Enter", code: "Enter", modifiers: 0 });
  });
  it("Option letter arrives as that letter without the Alt bit", () => {
    expect(keyInput("keyDown", key({ key: "ą", code: "KeyA", altKey: true }))).toMatchObject({ key: "ą", text: "ą", modifiers: 0 });
    expect(keyInput("keyDown", key({ key: "Ą", code: "KeyA", altKey: true, shiftKey: true }))).toMatchObject({ text: "Ą", modifiers: 8 });
  });
  it("AltGr letter (Ctrl+Alt) loses both bits", () => {
    expect(keyInput("keyDown", key({ key: "ł", code: "KeyL", altKey: true, ctrlKey: true }))).toMatchObject({ text: "ł", modifiers: 0 });
  });
  it("Alt with an arrow keeps Alt", () => {
    expect(keyInput("keyDown", key({ key: "ArrowLeft", code: "ArrowLeft", altKey: true }))).toMatchObject({ modifiers: 1 });
  });
  it("a dead key, composition and IME keys send nothing", () => {
    expect(keyInput("keyDown", key({ key: "Dead", code: "KeyE", altKey: true }))).toBeNull();
    expect(keyInput("keyDown", key({ key: "e", isComposing: true }))).toBeNull();
    expect(keyInput("keyDown", key({ key: "Enter", keyCode: 229 }))).toBeNull();
    expect(keyInput("keyDown", key({ key: "Process" }))).toBeNull();
  });
  it("lone modifier keys send nothing", () => {
    expect(keyInput("keyDown", key({ key: "Shift", code: "ShiftLeft", shiftKey: true }))).toBeNull();
  });
  it("Cmd+A, Cmd+Z, Cmd+Shift+Z, Cmd+arrow, Cmd+Backspace go to the page, without text", () => {
    expect(keyInput("keyDown", key({ key: "a", code: "KeyA", metaKey: true }))).toEqual({ kind: "key", type: "keyDown", key: "a", code: "KeyA", modifiers: 4 });
    expect(keyInput("keyDown", key({ key: "z", code: "KeyZ", metaKey: true }))).not.toBeNull();
    expect(keyInput("keyDown", key({ key: "Z", code: "KeyZ", metaKey: true, shiftKey: true }))).toMatchObject({ modifiers: 12 });
    expect(keyInput("keyDown", key({ key: "ArrowLeft", code: "ArrowLeft", metaKey: true }))).not.toBeNull();
    expect(keyInput("keyDown", key({ key: "Backspace", code: "Backspace", metaKey: true }))).not.toBeNull();
  });
  it("other Cmd shortcuts stay with OpenTerm", () => {
    for (const k of ["w", "t", "q", "c", "v", "x", "r", "l", "k"]) expect(keyInput("keyDown", key({ key: k, code: "Key" + k.toUpperCase(), metaKey: true }))).toBeNull();
  });
  it("Ctrl+V is not forwarded: the paste event carries the text", () => {
    expect(keyInput("keyDown", key({ key: "v", code: "KeyV", ctrlKey: true }))).toBeNull();
  });
  it("Tab and Escape go to the page", () => {
    expect(keyInput("keyDown", key({ key: "Tab", code: "Tab" }))).not.toBeNull();
    expect(keyInput("keyDown", key({ key: "Escape", code: "Escape" }))).not.toBeNull();
  });
  it("Shift+Escape is the way out of the picture", () => {
    expect(isEscapeHatch(key({ key: "Escape", shiftKey: true }))).toBe(true);
    expect(isEscapeHatch(key({ key: "Escape" }))).toBe(false);
    expect(isEscapeHatch(key({ key: "Escape", shiftKey: true, metaKey: true }))).toBe(false);
  });
  it("the keyUp of a pressed key repeats it without text", () => {
    const down = keyInput("keyDown", key({ key: "ą", code: "KeyA", altKey: true }))!;
    expect(keyUpOf(down)).toEqual({ kind: "key", type: "keyUp", key: "ą", code: "KeyA", modifiers: 0 });
  });
});

describe("clickCount and wheel", () => {
  it("clickCount comes from detail, 1 to 3", () => {
    expect([0, 1, 2, 3, 4, 9].map(clickCount)).toEqual([1, 1, 2, 3, 3, 3]);
  });
  it("wheel converts lines and pages to pixels", () => {
    expect(wheelPixels({ deltaX: 3, deltaY: 7, deltaMode: 0 })).toEqual({ dx: 3, dy: 7 });
    expect(wheelPixels({ deltaX: 0, deltaY: 3, deltaMode: 1 })).toEqual({ dx: 0, dy: 120 });
    expect(wheelPixels({ deltaX: 1, deltaY: 1, deltaMode: 2 })).toEqual({ dx: 1280, dy: 800 });
  });
});

describe("paste", () => {
  it("passes short text, cuts long text at 10,000 characters and says so", () => {
    expect(pasteText("hello")).toEqual({ text: "hello", cut: false });
    const long = pasteText("a".repeat(10_001));
    expect(long.cut).toBe(true);
    expect([...long.text]).toHaveLength(10_000);
  });
  it("counts characters, not UTF-16 units", () => {
    expect(pasteText("😀".repeat(10_000)).cut).toBe(false);
    expect(pasteText("😀".repeat(10_001)).cut).toBe(true);
  });
});

describe("InputQueue", () => {
  it("sends one at a time, in order", async () => {
    const log: string[] = [];
    let release!: () => void;
    const gate = new Promise<void>((r) => { release = r; });
    const q = new InputQueue(async (i) => { log.push(`s${(i as { x: number }).x}`); if (log.length === 1) await gate; });
    q.push(press(1)); q.push(press(2)); q.push(press(3));
    await tick();
    expect(log).toEqual(["s1"]);
    release();
    await tick(); await tick();
    expect(log).toEqual(["s1", "s2", "s3"]);
  });
  it("merges waiting moves into the last one and sums waiting wheel steps", async () => {
    const sent: PaneInput[] = [];
    let release!: () => void;
    const gate = new Promise<void>((r) => { release = r; });
    const q = new InputQueue(async (i) => { sent.push(i); if (sent.length === 1) await gate; });
    q.push(press(1));              // in flight
    q.push(move(2)); q.push(move(3)); q.push(move(4));
    q.push(wheel(10)); q.push(wheel(5));
    release();
    await tick(); await tick(); await tick();
    expect(sent.map((s) => s.kind === "mouse" ? `${s.type}${s.x}` : `wheel${(s as { dy: number }).dy}`)).toEqual(["mousePressed1", "mouseMoved4", "wheel15"]);
  });
  it("never merges across a press, release or key", async () => {
    const sent: PaneInput[] = [];
    let release!: () => void;
    const gate = new Promise<void>((r) => { release = r; });
    const q = new InputQueue(async (i) => { sent.push(i); if (sent.length === 1) await gate; });
    q.push(press(0));
    q.push(move(1)); q.push(press(2)); q.push(move(3)); q.push(move(4));
    release();
    await tick(); await tick(); await tick(); await tick();
    expect(sent.map((s) => (s as { x: number }).x)).toEqual([0, 1, 2, 4]);
  });
  it("drops what waits after an error and keeps working", async () => {
    const sent: number[] = [];
    let fail = true;
    const q = new InputQueue(async (i) => { sent.push((i as { x: number }).x); if (fail) { fail = false; throw new Error("x"); } });
    q.push(press(1)); q.push(press(2)); q.push(press(3));
    await tick(); await tick();
    expect(sent).toEqual([1]);
    q.push(press(4));
    await tick();
    expect(sent).toEqual([1, 4]);
  });
});

describe("reopen rule", () => {
  it("reopens once, and again only after a frame arrived", () => {
    let can = true;
    expect(onGone(can)).toBe("reopen"); can = false;
    expect(onGone(can)).toBe("empty");
    expect(onGone(can)).toBe("empty");
    can = true; // a frame arrived
    expect(onGone(can)).toBe("reopen");
  });
});

describe("URL field", () => {
  it("follows the page unless the user is typing; Escape (no draft) restores the page", () => {
    expect(urlShown(null, "https://a.test/")).toBe("https://a.test/");
    expect(urlShown("https://b.", "https://a.test/")).toBe("https://b.");
    expect(urlShown("", "https://a.test/")).toBe("");
    expect(urlShown(null, "https://c.test/")).toBe("https://c.test/");
  });
});

describe("watch chain", () => {
  it("waits for the reset, keeps on/off in order and ends with one watcher after a double mount", async () => {
    const log: string[] = [];
    let reset!: () => void;
    const ready = new Promise<void>((r) => { reset = r; });
    const chain = createWatchChain(async (on) => { log.push(on ? "on" : "off"); await tick(); }, ready);
    chain.set(true); chain.set(false); chain.set(true);
    await tick();
    expect(log).toEqual([]);
    reset();
    for (let i = 0; i < 6; i++) await tick();
    expect(log).toEqual(["on", "off", "on"]);
  });
  it("skips a repeat of the same state and survives an error", async () => {
    const log: boolean[] = [];
    const chain = createWatchChain(async (on) => { log.push(on); if (log.length === 1) throw new Error("x"); }, Promise.resolve());
    chain.set(true); chain.set(true); chain.set(false);
    for (let i = 0; i < 4; i++) await tick();
    expect(log).toEqual([true, false]);
  });
});

describe("isNoBrowser", () => {
  it("recognises the missing-browser error", () => {
    expect(isNoBrowser("No Chromium browser found. Install Google Chrome, Microsoft Edge, Brave or Chromium to use the OpenTerm browser.")).toBe(true);
    expect(isNoBrowser("something else")).toBe(false);
  });
});
