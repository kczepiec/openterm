import { beforeEach, describe, expect, it, vi } from "vitest";

// the store lives in agentChat.ts; the backend and its events are replaced by a recorder
const calls: { cmd: string; args: Record<string, unknown> }[] = [];
let failDone: string | null = null;
let tabsReply: unknown[] = [];
let dialogsReply: unknown[] = [];
const handlers = new Map<string, (p: unknown) => void>();
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class { onmessage = () => {}; },
  invoke: (cmd: string, args: Record<string, unknown> = {}) => {
    calls.push({ cmd, args });
    if (cmd === "browser_handoff_done" && failDone) return Promise.reject(failDone);
    if (cmd === "skills_list") return Promise.resolve([]);
    if (cmd === "browser_dialogs") return Promise.resolve(dialogsReply);
    if (cmd === "browser_tabs") return Promise.resolve(tabsReply);
    return Promise.resolve(cmd === "agent_workspace" ? "" : null);
  },
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, f: (e: { payload: unknown }) => void) => { handlers.set(name, (payload) => f({ payload })); return Promise.resolve(() => {}); },
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: () => Promise.resolve(null) }));

// the store only needs a few browser globals
const mem = new Map<string, string>();
vi.stubGlobal("localStorage", { getItem: (k: string) => mem.get(k) ?? null, setItem: (k: string, v: string) => void mem.set(k, v), removeItem: (k: string) => void mem.delete(k) });
vi.stubGlobal("document", { documentElement: { lang: "", style: { setProperty() {} } }, hasFocus: () => true, addEventListener() {}, visibilityState: "visible" });
vi.stubGlobal("navigator", { language: "en-US", userAgent: "Mac" });
vi.stubGlobal("window", { addEventListener() {}, setTimeout: () => 0, setInterval: () => 0, clearTimeout() {}, matchMedia: () => ({ matches: false, addEventListener() {} }) });

const store = await import("./agentChat");
const fire = (name: string, payload: unknown) => handlers.get(name)!(payload);
const done = () => calls.filter((c) => c.cmd === "browser_handoff_done");
let chatId = "";

beforeEach(async () => {
  calls.length = 0; failDone = null; tabsReply = []; dialogsReply = [];
  const a = store.blankAgent("Ada", "/tmp", "#fff");
  store.saveAgent(a);
  chatId = store.mainThread(a.id);
  store.startApprovals();
  await Promise.resolve();
});

describe("handoffs in the store", () => {
  it("a handoff shows a card; Done sends once with the note, and a second Done sends nothing", async () => {
    fire("browser-handoff", { request: "r1", chatId, reason: "Log in" });
    store.setHandoffNote("r1", "I am in");
    const first = store.finishHandoff("r1");
    const second = store.finishHandoff("r1");
    await Promise.all([first, second]);
    expect(done()).toEqual([{ cmd: "browser_handoff_done", args: { request: "r1", note: "I am in" } }]);
    expect(store.getBrowserUi().handoffs).toEqual([]);
  });
  it("a handoff for a chat that is gone lets the agent go on at once and shows no card", () => {
    const before = store.getBrowserUi().handoffs.length;
    fire("browser-handoff", { request: "r9", chatId: "nope", reason: "x" });
    expect(store.getBrowserUi().handoffs.length).toBe(before);
    expect(done()).toEqual([{ cmd: "browser_handoff_done", args: { request: "r9", note: null } }]);
  });
  it("a failed Done keeps the card and the note and shows the error", async () => {
    fire("browser-handoff", { request: "r2", chatId, reason: "Log in" });
    store.setHandoffNote("r2", "keep");
    failDone = "Could not reach the agent";
    await store.finishHandoff("r2");
    expect(store.getBrowserUi().handoffs[0]).toMatchObject({ request: "r2", note: "keep", error: "Could not reach the agent" });
  });
  it("when the backend says the request is already over the card goes", async () => {
    fire("browser-handoff", { request: "r3", chatId, reason: "Log in" });
    failDone = "This handoff is already over.";
    await store.finishHandoff("r3");
    expect(store.getBrowserUi().handoffs.some((h) => h.request === "r3")).toBe(false);
  });
  it("browser-handoff-closed twice, or for an unknown request, is no error", () => {
    fire("browser-handoff", { request: "r4", chatId, reason: "x" });
    fire("browser-handoff-closed", { request: "r4" });
    fire("browser-handoff-closed", { request: "r4" });
    fire("browser-handoff-closed", { request: "nope" });
    expect(store.getBrowserUi().handoffs.some((h) => h.request === "r4")).toBe(false);
  });
  it("the agents' listeners are told, so the Board sees the waiting card", () => {
    const seen = vi.fn();
    const off = store.subscribeAgents(seen);
    fire("browser-handoff", { request: "r5", chatId, reason: "x" });
    expect(seen).toHaveBeenCalled();
    expect(store.threadStatus(store.getChat(chatId)!)).toBe("waiting");
    seen.mockClear();
    fire("browser-handoff-closed", { request: "r5" });
    expect(seen).toHaveBeenCalled();
    off();
  });
});

describe("page dialogs in the store", () => {
  const open = (dialog: number, more = {}) => fire("browser-dialog", { chatId, dialog, kind: "confirm", host: "a.test", text: "Sure?", cut: false, preset: "", row: 1, ...more });
  const waiting = () => store.getBrowserUi().dialogs.filter((d) => d.chatId === chatId).map((d) => d.dialog);
  it("one that waits gives the same signs as a handoff, until it closes", () => {
    store.setScreenChat(null);
    const agent = store.getChat(chatId)!.agentId!;
    const seen = vi.fn();
    const off = store.subscribeAgents(seen);
    open(101);
    expect(waiting()).toEqual([101]);
    expect(store.threadStatus(store.getChat(chatId)!)).toBe("waiting");
    expect(store.agentMood(agent)).toBe("waiting");
    expect(store.getBrowserUi().attention.has(chatId)).toBe(true);
    expect(seen).toHaveBeenCalled();
    fire("browser-dialog-closed", { chatId, dialog: 101 });
    expect(waiting()).toEqual([]);
    expect(store.threadStatus(store.getChat(chatId)!)).not.toBe("waiting");
    off();
  });
  it("goes with its tab", () => {
    open(102);
    fire("browser-gone", { chatId });
    expect(waiting()).toEqual([]);
  });
  it("the user's own page marks no agent", () => {
    fire("browser-dialog", { chatId: "user", dialog: 103, kind: "alert", host: "a.test", text: "hi", cut: false, preset: "", row: 1 });
    expect(store.getBrowserUi().dialogs.some((d) => d.chatId === "user")).toBe(true);
    expect(store.getBrowserUi().attention.has("user")).toBe(false);
    fire("browser-dialog-closed", { chatId: "user", dialog: 103 });
  });
  it("is found again after a reload, but not when it closed meanwhile", async () => {
    const waits = (dialog: number) => ({ chatId, dialog, kind: "alert", host: "a.test", text: "hi", cut: false, preset: "", row: 1 });
    dialogsReply = [waits(104)];
    store.loadBrowserDialogs();
    await new Promise((r) => setTimeout(r, 0));
    expect(waiting()).toEqual([104]);
    fire("browser-dialog-closed", { chatId, dialog: 104 });
    dialogsReply = [waits(105)];
    store.loadBrowserDialogs();
    fire("browser-dialog-closed", { chatId, dialog: 105 });
    await new Promise((r) => setTimeout(r, 0));
    expect(waiting()).toEqual([]);
  });
});

describe("the pane opens by itself", () => {
  it("for the chat on screen on its first page, not after the user closed it, and not when it would cover the thread", () => {
    store.setScreenChat(chatId);
    store.setPaneCovers(true);
    fire("browser-page", { chatId, url: "https://a.test/", title: "A" });
    expect(store.getBrowserUi().open.has(chatId)).toBe(false);
    expect(store.getBrowserUi().blocked.has(chatId)).toBe(true);
    store.setPaneCovers(false);
    fire("browser-page", { chatId, url: "https://a.test/2", title: "A" });
    expect(store.getBrowserUi().open.has(chatId)).toBe(true);
    store.setPane(chatId, false);
    fire("browser-page", { chatId, url: "https://a.test/3", title: "A" });
    expect(store.getBrowserUi().open.has(chatId)).toBe(false);
  });
  it("a task thread whose drawer is closed (viewing cleared) gets the mark again", () => {
    store.setScreenChat(null);
    store.setViewingChat(chatId);
    store.setViewingChat(null);
    fire("browser-page", { chatId, url: "https://a.test/", title: "A" });
    expect(store.getBrowserUi().attention.has(chatId)).toBe(true);
  });
  it("the Globe's blocked mark is for the chat on screen, not for one shown in the drawer or the Browser view", () => {
    store.setScreenChat(null);
    store.setPaneCovers(true);
    store.setViewingChat(chatId);
    fire("browser-page", { chatId, url: "https://a.test/", title: "A" });
    expect(store.getBrowserUi().blocked.has(chatId)).toBe(false);
    store.setViewingChat(null);
    store.setPaneCovers(false);
  });
  it("another chat only gets the mark, cleared when it is shown", () => {
    store.setScreenChat(null);
    fire("browser-page", { chatId, url: "https://a.test/", title: "A" });
    expect(store.getBrowserUi().open.has(chatId)).toBe(false);
    expect(store.getBrowserUi().attention.has(chatId)).toBe(true);
    store.setScreenChat(chatId);
    expect(store.getBrowserUi().attention.has(chatId)).toBe(false);
  });
  it("a tab that is gone while the list loads stays gone", async () => {
    // the list the backend answers still holds the tab; its `browser-gone` arrives before the answer is read
    tabsReply = [{ chatId, url: "https://a.test/", title: "A", control: "agent" }];
    store.loadBrowserTabs();
    fire("browser-gone", { chatId });
    await new Promise((r) => setTimeout(r, 0));
    expect(store.getBrowserUi().tabs.some((t) => t.chatId === chatId)).toBe(false);
  });
  it("a chat shown in the drawer or the Browser view gets no mark, and loses the one it had", () => {
    store.setScreenChat(null);
    fire("browser-page", { chatId, url: "https://a.test/", title: "A" });
    expect(store.getBrowserUi().attention.has(chatId)).toBe(true);
    store.setViewingChat(chatId);
    expect(store.getBrowserUi().attention.has(chatId)).toBe(false);
    fire("browser-handoff", { request: "v1", chatId, reason: "x" });
    expect(store.getBrowserUi().attention.has(chatId)).toBe(false);
    store.setViewingChat(null);
  });
});

describe("a deleted chat closes its browser tab", () => {
  const closed = () => calls.filter((c) => c.cmd === "browser_close").map((c) => c.args.chatId);
  it("not when it is archived: an archived thread can be opened and continued", () => {
    store.archiveChat(chatId, true);
    expect(closed()).toEqual([]);
  });
  it("when its thread is deleted, and only that one", () => {
    const agent = store.getChat(chatId)!.agentId!;
    const task = store.startTask(agent, "look something up");
    store.removeChat(task);
    expect(closed()).toEqual([task]);
  });
  it("when its agent is deleted: every thread of the agent", () => {
    const agent = store.getChat(chatId)!.agentId!;
    const task = store.startTask(agent, "look something up");
    store.removeAgent(agent);
    expect(closed().sort()).toEqual([chatId, task].sort());
  });
  it("when it is dropped as the oldest over the limit", () => {
    for (let i = 0; i < 200; i++) {
      const a = store.blankAgent(`A${i}`, "/tmp", "#fff");
      store.saveAgent(a);
      store.mainThread(a.id);
    }
    expect(store.getChat(chatId)).toBeUndefined();
    expect(closed()).toContain(chatId);
    expect(new Set(closed()).size).toBe(closed().length);
  });
});
