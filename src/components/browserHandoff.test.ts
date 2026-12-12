import { describe, expect, it } from "vitest";
import {
  PANE_MIN, THREAD_MIN, handoffs, hostOf, opensPane, paneLayout, paneWidthAfterKey, tabLabel, tabsReduce, type AgentTab, type Handoff,
} from "./browserHandoff";

const h = (request: string, chatId = "c1", reason = "Log in"): Handoff => ({ request, chatId, reason });
const open = (request: string, chatId = "c1", reason = "Log in") => ({ type: "open" as const, request, chatId, reason });

describe("handoffs", () => {
  it("adds a card on browser-handoff and removes it on browser-handoff-closed", () => {
    let s = handoffs([], open("r1"));
    expect(s).toEqual([h("r1")]);
    s = handoffs(s, { type: "closed", request: "r1" });
    expect(s).toEqual([]);
  });
  it("removes the card on the user's own Done", () => {
    expect(handoffs([h("r1"), h("r2")], { type: "done", request: "r1" })).toEqual([h("r2")]);
  });
  it("a closing that comes twice, or for an unknown request, changes nothing and keeps the same list", () => {
    const s = [h("r1")];
    expect(handoffs(s, { type: "closed", request: "nope" })).toBe(s);
    const none = handoffs(s, { type: "closed", request: "r1" });
    expect(handoffs(none, { type: "closed", request: "r1" })).toBe(none);
  });
  it("the same request opened twice is one card", () => {
    const s = handoffs([], open("r1"));
    expect(handoffs(s, open("r1"))).toBe(s);
  });
  it("keeps handoffs of other chats apart", () => {
    const s = handoffs(handoffs([], open("r1", "a")), open("r2", "b"));
    expect(s.map((x) => x.chatId)).toEqual(["a", "b"]);
  });
});

describe("agent tabs", () => {
  const tab = (chatId: string, url = "https://a.test/", title = "A", control: AgentTab["control"] = "agent"): AgentTab => ({ chatId, url, title, control });
  it("a page event adds or updates the chat's tab", () => {
    let s = tabsReduce([], { type: "page", chatId: "c1", url: "about:blank", title: "" });
    expect(s).toEqual([tab("c1", "about:blank", "")]);
    s = tabsReduce(s, { type: "page", chatId: "c1", url: "https://x.test/", title: "X" });
    expect(s).toEqual([tab("c1", "https://x.test/", "X")]);
  });
  it("never lists the user's own tab", () => {
    expect(tabsReduce([], { type: "page", chatId: "user", url: "https://x.test/", title: "X" })).toEqual([]);
    expect(tabsReduce([], { type: "list", tabs: [tab("user"), tab("c1")] })).toEqual([tab("c1")]);
  });
  it("control changes only a tab that is listed", () => {
    const s = [tab("c1")];
    expect(tabsReduce(s, { type: "control", chatId: "c1", control: "user" })).toEqual([tab("c1", "https://a.test/", "A", "user")]);
    expect(tabsReduce(s, { type: "control", chatId: "zz", control: "user" })).toBe(s);
  });
  it("gone removes the tab; an unknown one changes nothing", () => {
    const s = [tab("c1"), tab("c2")];
    expect(tabsReduce(s, { type: "gone", chatId: "c1" })).toEqual([tab("c2")]);
    expect(tabsReduce(s, { type: "gone", chatId: "zz" })).toBe(s);
  });
  it("a list from the backend adds what events did not already tell, and keeps the newer event data", () => {
    const s = tabsReduce([tab("c1", "https://new.test/", "New")], { type: "list", tabs: [tab("c1", "https://old.test/", "Old"), tab("c2")] });
    expect(s).toEqual([tab("c1", "https://new.test/", "New"), tab("c2")]);
  });
});

describe("labels", () => {
  it("names a tab by the chat's title, then the host as plain text", () => {
    expect(tabLabel("Research", "https://shop.example:8443/cart?x=1")).toEqual({ name: "Research", host: "shop.example:8443" });
  });
  it("has no host for a blank page or an address that does not parse", () => {
    expect(hostOf("about:blank")).toBe("");
    expect(hostOf("not a url")).toBe("");
    expect(hostOf("")).toBe("");
  });
  it("shows the page's text as one plain line", () => {
    expect(hostOf("https://a.test/")).toBe("a.test");
    expect(tabLabel("", "https://a.test/").name).toBe("");
  });
});

describe("when the pane opens by itself", () => {
  const base = { chatId: "c1", screen: "c1" as string | null, open: false, closedByUser: false, offered: true };
  it("opens for the chat on screen", () => expect(opensPane(base)).toBe(true));
  it("not for another chat", () => expect(opensPane({ ...base, screen: "c2" })).toBe(false));
  it("not when no chat is on screen", () => expect(opensPane({ ...base, screen: null })).toBe(false));
  it("not once the user closed it in that chat", () => expect(opensPane({ ...base, closedByUser: true })).toBe(false));
  it("not when it is open already, or the chat can have no browser", () => {
    expect(opensPane({ ...base, open: true })).toBe(false);
    expect(opensPane({ ...base, offered: false })).toBe(false);
  });
});

describe("pane width", () => {
  it("keeps the pane at least 360 px and the thread at least 420 px", () => {
    expect(paneLayout(1000, 100)).toEqual({ width: PANE_MIN, covers: false });
    expect(paneLayout(1000, 900)).toEqual({ width: 1000 - THREAD_MIN, covers: false });
    expect(paneLayout(1000, 500)).toEqual({ width: 500, covers: false });
  });
  it("covers the thread when both do not fit", () => {
    expect(paneLayout(PANE_MIN + THREAD_MIN - 1, 500)).toEqual({ width: PANE_MIN + THREAD_MIN - 1, covers: true });
    expect(paneLayout(PANE_MIN + THREAD_MIN, 500).covers).toBe(false);
  });
  it("arrow keys move the edge, Home and End go to the limits, others do nothing", () => {
    expect(paneWidthAfterKey("ArrowLeft", 500, 1200)).toBe(524);
    expect(paneWidthAfterKey("ArrowRight", 500, 1200)).toBe(476);
    expect(paneWidthAfterKey("ArrowRight", PANE_MIN, 1200)).toBe(PANE_MIN);
    expect(paneWidthAfterKey("Home", 500, 1200)).toBe(PANE_MIN);
    expect(paneWidthAfterKey("End", 500, 1200)).toBe(1200 - THREAD_MIN);
    expect(paneWidthAfterKey("a", 500, 1200)).toBeNull();
  });
});
