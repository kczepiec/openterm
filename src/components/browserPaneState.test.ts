import { describe, expect, it } from "vitest";
import {
  InputQueue, Presses, clickCount, createWatchChain, initialTab, inputText, isEscapeHatch, isNoBrowser, keyInput, keyUpOf, modifiers, pasteText,
  tabReduce, toPage, toPageClamped, urlShown, urlSubmit, wheelPixels, type PaneInput, type Tab, copyKey, screenshotLines
} from "./browserPaneState";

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
    expect(keyInput("keyDown", key({ key: "ą", code: "KeyA", altKey: true }), true)).toMatchObject({ key: "ą", text: "ą", modifiers: 0 });
    expect(keyInput("keyDown", key({ key: "Ą", code: "KeyA", altKey: true, shiftKey: true }), true)).toMatchObject({ text: "Ą", modifiers: 8 });
  });
  it("AltGr letter (Ctrl+Alt) loses both bits", () => {
    expect(keyInput("keyDown", key({ key: "ł", code: "KeyL", altKey: true, ctrlKey: true }))).toMatchObject({ text: "ł", modifiers: 0 });
  });
  it("on Windows and Linux Alt+D is a shortcut, not the letter d", () => {
    expect(keyInput("keyDown", key({ key: "d", code: "KeyD", altKey: true }))).toEqual({ kind: "key", type: "keyDown", key: "d", code: "KeyD", modifiers: 1 });
  });
  it("on macOS Option+D that produced another character is that character", () => {
    expect(keyInput("keyDown", key({ key: "∂", code: "KeyD", altKey: true }), true)).toMatchObject({ text: "∂", modifiers: 0 });
    expect(keyInput("keyDown", key({ key: "ą", code: "KeyA", altKey: true }), true)).toMatchObject({ text: "ą", modifiers: 0 });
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
    const down = keyInput("keyDown", key({ key: "ą", code: "KeyA", altKey: true }), true)!;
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

describe("URL field", () => {
  const raw = "https://a.test/\u202e", display = "https://a.test/\\u202e";
  it("focus alone shows the display text when not editing, and keeps following the page", () => {
    expect(urlShown(null, false, true, raw, display)).toBe(display);
    expect(urlShown(null, true, false, raw, display)).toBe(display);
  });
  it("focused with You: the raw address until the first change, then the draft (also when control became You while focused)", () => {
    expect(urlShown(null, true, true, raw, display)).toBe(raw);
    expect(urlShown("https://b.", true, true, raw, display)).toBe("https://b.");
    expect(urlShown("", true, true, raw, display)).toBe("");
  });
  it("Enter with no draft does nothing; with a draft it goes", () => {
    expect(urlSubmit(null)).toBeNull();
    expect(urlSubmit("")).toBeNull();
    expect(urlSubmit("https://b.test/")).toBe("https://b.test/");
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
    expect(isNoBrowser("The built-in browser is not available on this system.")).toBe(true);
    expect(isNoBrowser("something else")).toBe(false);
  });
});

describe("insertText outside key events", () => {
  it("queues text of insertText and insertReplacementText, never composition", () => {
    expect(inputText("insertText", false, "😀")).toBe("😀");
    expect(inputText("insertReplacementText", false, "é")).toBe("é");
    expect(inputText("insertText", true, "x")).toBeNull();
    expect(inputText("insertFromComposition", false, "x")).toBeNull();
    expect(inputText("insertCompositionText", false, "x")).toBeNull();
    expect(inputText("insertText", false, "")).toBeNull();
    expect(inputText("insertFromPaste", false, "x")).toBeNull();
  });
});

describe("InputQueue after an error", () => {
  it("keeps waiting releases and drops the rest", async () => {
    const sent: PaneInput[] = [];
    let n = 0;
    const q = new InputQueue(async (i) => { sent.push(i); if (++n === 1) throw new Error("x"); });
    const up: PaneInput = { kind: "mouse", type: "mouseReleased", x: 9, y: 0, button: "left", clickCount: 1, modifiers: 0 };
    const keyUp: PaneInput = { kind: "key", type: "keyUp", key: "a", code: "KeyA", modifiers: 0 };
    q.push(press(1)); q.push(press(2)); q.push(up); q.push(wheel(1)); q.push(keyUp);
    await tick(); await tick(); await tick();
    expect(sent.map((s) => s.kind + (s.kind === "mouse" ? s.type : s.kind === "key" ? s.type : ""))).toEqual(["mousemousePressed", "mousemouseReleased", "keykeyUp"]);
  });
});

describe("Presses", () => {
  const pt = { x: 5, y: 6 };
  it("two buttons at once are two presses, each released by its own button", () => {
    const p = new Presses();
    const l = p.down("left", pt, 1, 0), r = p.down("right", pt, 1, 0);
    expect(p.ready(l)).toHaveLength(1); expect(p.ready(r)).toHaveLength(1);
    expect(p.up("left", pt, 0)).toMatchObject({ type: "mouseReleased", button: "left" });
    expect(p.up("right", pt, 0)).toMatchObject({ type: "mouseReleased", button: "right" });
    expect(p.up("left", pt, 0)).toBeNull();
  });
  it("a button let go while the take over is pending makes a whole click", () => {
    const p = new Presses();
    const h = p.down("left", pt, 1, 0);
    expect(p.up("left", pt, 0)).toBeNull();
    expect(p.ready(h).map((i) => (i as { type: string }).type)).toEqual(["mousePressed", "mouseReleased"]);
    expect(p.cancelAll()).toEqual([]);
  });
  it("a fast second press does not cancel a first one already released", () => {
    const p = new Presses();
    const a = p.down("left", pt, 1, 0);
    p.up("left", pt, 0);
    const b = p.down("left", pt, 2, 0);
    expect(p.ready(a).map((i) => i.type)).toEqual(["mousePressed", "mouseReleased"]);
    expect(p.ready(b).map((i) => i.type)).toEqual(["mousePressed"]);
    expect(p.up("left", pt, 0)).toMatchObject({ type: "mouseReleased", clickCount: 2 });
  });
  it("a press cancelled while pending is never sent", () => {
    const p = new Presses();
    const h = p.down("left", pt, 1, 0);
    expect(p.cancelAll()).toEqual([]);
    expect(p.ready(h)).toEqual([]);
  });
  it("cancelAll releases presses already sent", () => {
    const p = new Presses();
    p.ready(p.down("left", { x: 7, y: 8 }, 2, 4));
    expect(p.cancelAll()).toEqual([{ kind: "mouse", type: "mouseReleased", x: 7, y: 8, button: "left", clickCount: 2, modifiers: 4 }]);
  });
  it("a failed take over forgets the press", () => {
    const p = new Presses();
    const h = p.down("left", pt, 1, 0);
    p.fail(h);
    expect(p.up("left", pt, 0)).toBeNull();
    expect(p.ready(h)).toEqual([]);
  });
  it("presses go out in the order they went down, even when the take over answers late", () => {
    const p = new Presses();
    const a = p.down("left", pt, 1, 0), b = p.down("right", pt, 1, 0);
    expect(p.ready(b)).toEqual([]);
    expect(p.ready(a).map((i) => (i as { button: string }).button)).toEqual(["left", "right"]);
    expect(p.up("right", pt, 0)).toMatchObject({ type: "mouseReleased", button: "right" });
  });
  it("a press behind one whose take over failed goes out when that one is forgotten", () => {
    const p = new Presses();
    const a = p.down("left", pt, 1, 0), b = p.down("right", pt, 1, 0);
    expect(p.ready(b)).toEqual([]);
    expect(p.fail(a).map((i) => (i as { button: string }).button)).toEqual(["right"]);
  });
  it("a press sent twice without a release in between releases the first one first", () => {
    const p = new Presses();
    p.ready(p.down("left", { x: 1, y: 2 }, 1, 0));
    const second = p.down("left", { x: 9, y: 9 }, 1, 0);
    const out = p.ready(second);
    expect(out.map((i) => i.type)).toEqual(["mouseReleased", "mousePressed"]);
    expect(out[0]).toMatchObject({ x: 1, y: 2, button: "left" });
    // only the second is held now: one release for it
    expect(p.cancelAll()).toHaveLength(1);
  });
  it("the release of a dropped press is also given when the second one fails", () => {
    const p = new Presses();
    p.ready(p.down("left", pt, 1, 0));
    const second = p.down("left", pt, 1, 0);
    expect(p.fail(second).map((i) => i.type)).toEqual(["mouseReleased"]);
    expect(p.moveButton()).toBe("none");
  });
  it("moves report the held button, nothing while a press is pending", () => {
    const p = new Presses();
    expect(p.moveButton()).toBe("none");
    const h = p.down("left", pt, 1, 0);
    expect(p.moveButton()).toBeNull();
    p.ready(h);
    expect(p.moveButton()).toBe("left");
  });
});

describe("tab state", () => {
  const run = (s: Tab, ...evs: Parameters<typeof tabReduce>[1][]) => evs.reduce(tabReduce, s);
  const opened = (attempt: number, control: "agent" | "user" = "agent", url = "u", title = "t"): Parameters<typeof tabReduce>[1] => ({ type: "opened", attempt, control, url, title });
  it("shows starting until the first frame", () => {
    let s = run(initialTab(), { type: "start" }, opened(1));
    expect(s).toMatchObject({ phase: "live", hasFrame: false });
    s = run(s, { type: "frame" });
    expect(s.hasFrame).toBe(true);
  });
  it("reopens once on gone, again only after a frame; the picture goes away while reopening", () => {
    let s = run(initialTab(), { type: "start" }, opened(1), { type: "frame" });
    s = run(s, { type: "gone" });
    expect(s).toMatchObject({ phase: "starting", hasFrame: false, canReopen: false });
    s = run(s, { type: "start" }, opened(2), { type: "gone" });
    expect(s.phase).toBe("gone");
    s = run(s, { type: "retry" });
    expect(s).toMatchObject({ phase: "starting", canReopen: false });
    s = run(s, { type: "start" }, opened(3), { type: "frame" }, { type: "gone" });
    expect(s.phase).toBe("starting");
  });
  it("a late open answer does not overwrite a newer control event or page event", () => {
    let s = run(initialTab(), { type: "start" }, { type: "control", control: "user" }, { type: "page", url: "new", title: "N" }, opened(1, "agent", "old", "O"));
    expect(s).toMatchObject({ control: "user", page: { url: "new", title: "N" } });
    s = run(s, { type: "start" }, opened(2, "agent", "again", "A"));
    expect(s).toMatchObject({ control: "agent", page: { url: "again", title: "A" } });
  });
  it("an answer of an older attempt is ignored", () => {
    const s = run(initialTab(), { type: "start" }, { type: "start" }, opened(1, "user"), { type: "failed", attempt: 1, noBrowser: true });
    expect(s).toMatchObject({ phase: "starting", control: "agent" });
    expect(run(s, opened(2, "user")).control).toBe("user");
  });
  it("tells no browser from other failures", () => {
    expect(run(initialTab(), { type: "start" }, { type: "failed", attempt: 1, noBrowser: true }).phase).toBe("nobrowser");
    expect(run(initialTab(), { type: "start" }, { type: "failed", attempt: 1, noBrowser: false }).phase).toBe("failed");
  });
  it("a frame lifts failed and gone, and one before the open answer is not a blank stage", () => {
    expect(run(initialTab(), { type: "start" }, { type: "failed", attempt: 1, noBrowser: false }, { type: "frame" }).phase).toBe("live");
    expect(run(initialTab(), { type: "start" }, { type: "frame" })).toMatchObject({ phase: "live", hasFrame: true });
  });
  it("a failed answer after a frame does not hide the picture", () => {
    expect(run(initialTab(), { type: "start" }, { type: "frame" }, { type: "failed", attempt: 1, noBrowser: false }).phase).toBe("live");
  });
});

describe("copy and cut", () => {
  const ev = (key: string, more = {}) => ({ key, code: `Key${key.toUpperCase()}`, altKey: false, ctrlKey: false, metaKey: true, shiftKey: false, repeat: false, ...more });
  it("are the user's own Cmd+C and Cmd+X on a Mac, pressed once", () => {
    expect(copyKey(ev("c"), true)).toEqual({ kind: "copy", cut: false });
    expect(copyKey(ev("x"), true)).toEqual({ kind: "copy", cut: true });
    for (const other of [ev("v"), ev("c", { shiftKey: true }), ev("c", { altKey: true }), ev("c", { ctrlKey: true }), ev("c", { metaKey: false }), ev("c", { repeat: true })]) expect(copyKey(other, true)).toBeNull();
    expect(copyKey(ev("c"), false)).toBeNull();
  });
  it("wait for the keys before them, so the selection is the one the user made", async () => {
    const sent: string[] = [];
    const q = new InputQueue(async (i) => { sent.push(i.kind); await Promise.resolve(); });
    q.push({ kind: "key", type: "keyDown", key: "ArrowRight", code: "ArrowRight", modifiers: 8 });
    q.push({ kind: "copy", cut: false });
    await new Promise((r) => setTimeout(r, 0));
    expect(sent).toEqual(["key", "copy"]);
  });
});

describe("what removing the screenshots did", () => {
  const none = { removed: 0, unsure: 0, busy: 0, failed: 0 };
  it("says what was removed, and names every reason a conversation was left", () => {
    expect(screenshotLines({ ...none, removed: 3 })).toEqual([["browser.shotsRemoved", 3]]);
    expect(screenshotLines({ removed: 1, unsure: 2, busy: 1, failed: 4 })).toEqual([["browser.shotsRemoved", 1], ["browser.shotsUnsure", 2], ["browser.shotsBusy", 1], ["browser.shotsFailed", 4]]);
  });
  it("says so when there was nothing to remove", () => {
    expect(screenshotLines(none)).toEqual([["browser.shotsNone", 0]]);
    expect(screenshotLines({ ...none, busy: 1 })).toEqual([["browser.shotsBusy", 1]]);
  });
});
