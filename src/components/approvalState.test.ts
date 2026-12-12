import { describe, expect, it } from "vitest";
import type { Agent, ApprovalItem, Chat } from "./agentChat";
import { patternLabel, parsePatterns, saveAllows, suggestList } from "./approvalState";
import { browserBox, browserHeadline, browserLines, redactForStorage, storedApprovalInput, storedAddress, stripQuery } from "./approvalState";
import agents from "../locales/agents";
import { approvalKey, pageText, applyAnswer, askAnswer, askAnswers, askQuestions, closeStale, emptyPick, isRefused, keysAnswer, saveAllow, SKIPPED, storedInput, waitingChats } from "./approvalState";

const q = (request: string, state: ApprovalItem["state"] = "pending"): ApprovalItem =>
  ({ role: "approval", request, tool: "Bash", input: { command: "git push" }, risk: "medium", reasons: [], state });
const chat = (id: string, items: Chat["items"], agentId?: string): Chat =>
  ({ id, title: "", cwd: "", pick: "", account: null, accountName: null, mode: "default", session: "", started: true, items, updated: 0, agentId });
const agent = (id: string): Agent =>
  ({ id, name: id, color: "", instructions: "", cwd: "", pick: "", mode: "default", model: "", memoryOn: false, memories: [], routines: [], created: 0 });

describe("approval state", () => {
  it("marks open questions stopped on load and leaves answered ones", () => {
    const out = closeStale([chat("c", [q("a"), q("b", "allowed"), { role: "user", text: "hi" }])]);
    expect(out[0].items.map((i) => (i.role === "approval" ? i.state : i.role))).toEqual(["stopped", "allowed", "user"]);
  });

  it("applies an answer with its reason to the right question", () => {
    const out = applyAnswer([chat("c", [q("a"), q("b")])], "c", "b", "denied", "not now");
    const items = out[0].items as ApprovalItem[];
    expect(items[0].state).toBe("pending");
    expect(items[1]).toMatchObject({ state: "denied", reason: "not now" });
  });

  it("saves a pattern on the chat's agent, once", () => {
    const r = saveAllow([agent("x")], [chat("c", [], "x")], "c", "Bash(git push:*)");
    const r2 = saveAllow(r!.agents, r!.chats, "c", "Bash(git push:*)");
    expect(r2!.agents[0].allow).toEqual(["Bash(git push:*)"]);
    expect(r2!.chats[0].allow).toBeUndefined();
  });

  it("saves a pattern on a chat with no agent", () => {
    const r = saveAllow([], [chat("c", [])], "c", "Edit");
    expect(r!.chats[0].allow).toEqual(["Edit"]);
  });

  it("refuses patterns that would allow anything", () => {
    for (const p of ["Bash(rm:*)", "Bash(sudo:*)", "Bash(ssh:*)", "mcp__a", "Bash(*)", "", "Bash(ls:*)\nEdit", "Read(/etc/**)"]) {
      expect(isRefused(p), p).toBe(true);
      expect(saveAllow([agent("x")], [chat("c", [], "x")], "c", p)).toBeNull();
    }
    for (const p of ["Bash(git push:*)", "Edit", "Write", "MultiEdit", "NotebookEdit", "mcp__a__b"]) expect(isRefused(p), p).toBe(false);
  });

  it("finds threads waiting on a question", () => {
    expect([...waitingChats([chat("a", [q("1")]), chat("b", [q("2", "denied")])])]).toEqual(["a"]);
  });
});


it("big inputs are cut before they are saved", () => {
  const s = storedInput({ file_path: "/a", content: "x".repeat(200_000) });
  expect(s.file_path).toBe("/a");
  expect((s.content as string).length).toBeLessThan(2100);
  expect(JSON.stringify(s).length).toBeLessThan(3000);
});

describe("agent questions", () => {
  const input = { questions: [
    { question: "Tea or coffee?", header: "Drink", options: [{ label: "Tea", description: "Hot leaves" }, { label: "Coffee", description: "" }], multiSelect: false },
    { question: "Which sides?", header: "Sides", options: [{ label: "Milk" }, { label: "Sugar" }], multiSelect: true },
    { header: "broken" }, "nonsense",
  ] };
  const qs = askQuestions(input);

  it("reads the questions and drops malformed ones", () => {
    expect(qs.map((q) => q.question)).toEqual(["Tea or coffee?", "Which sides?"]);
    expect(qs[0].options[0]).toEqual({ label: "Tea", description: "Hot leaves" });
    expect(qs[1].options[1]).toEqual({ label: "Sugar", description: "" });
    expect(qs[1].multiSelect).toBe(true);
    expect(askQuestions({})).toEqual([]);
  });

  it("answers with a label, several labels, the user's own words or a skip", () => {
    expect(askAnswer(qs[0], { ...emptyPick(), picked: ["Tea"] })).toBe("Tea");
    expect(askAnswer(qs[0], { picked: ["Tea"], other: "  Water ", skipped: false })).toBe("Water");
    expect(askAnswer(qs[1], { picked: ["Milk", "Sugar"], other: "", skipped: false })).toBe("Milk, Sugar");
    expect(askAnswer(qs[1], { picked: ["Milk"], other: "honey", skipped: false })).toBe("Milk, honey");
    expect(askAnswer(qs[0], { picked: ["Tea"], other: "", skipped: true })).toBe(SKIPPED);
    expect(askAnswer(qs[0], emptyPick())).toBeNull();
    expect(askAnswer(qs[0], { ...emptyPick(), other: "x".repeat(5000) })!.length).toBe(2000);
  });

  it("sends only when every question has an answer", () => {
    expect(askAnswers(qs, [{ ...emptyPick(), picked: ["Tea"] }, emptyPick()])).toBeNull();
    expect(askAnswers(qs, [{ ...emptyPick(), picked: ["Tea"] }, { ...emptyPick(), skipped: true }])).toEqual({ "Tea or coffee?": "Tea", "Which sides?": SKIPPED });
    expect(askAnswers([], [])).toBeNull();
  });

  it("keeps the answers on the answered question, and an open one stops on load", () => {
    const ask: ApprovalItem = { role: "approval", request: "r", tool: "AskUserQuestion", input, risk: "low", reasons: [], state: "pending" };
    const out = applyAnswer([chat("c", [ask])], "c", "r", "answered", undefined, { "Tea or coffee?": "Tea" });
    expect(out[0].items[0]).toMatchObject({ state: "answered", answers: { "Tea or coffee?": "Tea" } });
    expect((closeStale([chat("c", [ask])])[0].items[0] as ApprovalItem).state).toBe("stopped");
  });
});

describe("always allow, several patterns", () => {
  it("offers every pattern of a compound command, and old single strings", () => {
    expect(suggestList(["Bash(cd:*)", "Bash(git pull:*)", "Bash(tail:*)", "Bash(cd:*)"])).toEqual(["Bash(cd:*)", "Bash(git pull:*)", "Bash(tail:*)"]);
    expect(suggestList("Bash(git push:*)")).toEqual(["Bash(git push:*)"]);
    expect(suggestList(undefined)).toEqual([]);
    expect(suggestList(null)).toEqual([]);
    // one refused pattern: nothing is offered
    expect(suggestList(["Bash(ls:*)", "Bash(rm:*)"])).toEqual([]);
    expect(suggestList(["Bash(ls:*)", "Bash(find:*)"])).toEqual([]);
  });

  it("shows Bash patterns by their command", () => {
    expect(patternLabel("Bash(git pull:*)")).toBe("git pull");
    expect(patternLabel("Edit")).toBe("Edit");
    expect(patternLabel("mcp__a__b")).toBe("mcp__a__b");
  });

  it("reads the edited field back into patterns", () => {
    expect(parsePatterns(" Bash(git pull:*), Bash(tail:*),, Bash(tail:*) ")).toEqual(["Bash(git pull:*)", "Bash(tail:*)"]);
    expect(parsePatterns("")).toEqual([]);
  });

  it("saves all patterns on the agent, or none when one is refused", () => {
    const r = saveAllows([agent("x")], [chat("c", [], "x")], "c", ["Bash(cd:*)", "Bash(git pull:*)"]);
    expect(r!.agents[0].allow).toEqual(["Bash(cd:*)", "Bash(git pull:*)"]);
    expect(saveAllows([agent("x")], [chat("c", [], "x")], "c", ["Bash(cd:*)", "Bash(rm:*)"])).toBeNull();
    expect(saveAllows([agent("x")], [chat("c", [], "x")], "c", [])).toBeNull();
    for (const p of ["Bash(nohup:*)", "Bash(timeout:*)", "Bash(watch:*)"]) expect(isRefused(p), p).toBe(true);
  });

  it("keeps the saved patterns on the answered question", () => {
    const out = applyAnswer([chat("c", [q("a")])], "c", "a", "always", undefined, undefined, ["Bash(cd:*)", "Bash(tail:*)"]);
    expect(out[0].items[0]).toMatchObject({ state: "always", saved: ["Bash(cd:*)", "Bash(tail:*)"] });
  });
});

const nav = "mcp__openterm_board__browser_navigate";
const typ = "mcp__openterm_board__browser_type";
const key = "mcp__openterm_board__browser_key";
const approval = (tool: string, input: Record<string, unknown>, state: ApprovalItem["state"] = "pending"): ApprovalItem =>
  ({ role: "approval", request: "r", tool, input, risk: "medium", reasons: [], state });

describe("browser approvals", () => {
  it("shows every field, so a decoy cannot hide the real one", () => {
    const lines = browserLines({ url: "https://evil.example", text: "https://example.com" });
    expect(lines).toEqual(['url: "https://evil.example"', 'text: "https://example.com"']);
    expect(browserLines({ text: "hi", ref: "e3" })).toEqual(['text: "hi"', 'ref: "e3"']);
  });

  it("makes control and bidi characters visible", () => {
    expect(browserLines({ text: "a\nb\u202ec" })).toEqual(['text: "a\\nb\\u202ec"']);
  });

  it("redacts typed text and keys in what is stored, open questions too, and keeps the memory whole", () => {
    const open = approval(typ, { text: "hunter2", ref: "e1" });
    const items: Chat["items"] = [open, approval(key, { keys: "x" }, "allowed"), approval(key, { keys: "Enter" }), approval(nav, { url: "https://a.com" })];
    const stored = redactForStorage([chat("c", items)])[0].items as ApprovalItem[];
    expect(stored[0].input).toEqual({ text: "[7 characters]", ref: "e1" });
    expect(stored[1].input).toEqual({ keys: "[key]" });
    expect(stored[2].input).toEqual({ keys: "Enter" });
    expect(stored[3].input).toEqual({ url: "https://a.com" });
    expect(open.input).toEqual({ text: "hunter2", ref: "e1" });
    expect(JSON.stringify(stored)).not.toContain("hunter2");
  });

  it("redacts text of any type and keys that name no key", () => {
    const out = redactForStorage([chat("c", [approval(typ, { text: ["pw"] }), approval(key, { keys: "pw!" }), approval(key, { keys: 5 }), approval(key, { keys: "Ctrl+a" })])])[0].items as ApprovalItem[];
    expect(out.map((i) => i.input)).toEqual([{ text: "[redacted]" }, { keys: "[key]" }, { keys: "[key]" }, { keys: "Ctrl+a" }]);
  });

  it("shows invisible characters as escapes", () => {
    expect(browserLines({ text: "a\u200db\u200bc\ufeff\u{e0041}" })).toEqual(['text: "a\\u200db\\u200bc\\ufeff\\u{e0041}"']);
  });

  it("does not cut what a browser grant covers", () => {
    const text = `${"😀".repeat(1_100)} hidden`;
    expect(storedApprovalInput(typ, { text }).text).toBe(text);
    expect(browserLines({ text })[0].endsWith('hidden"')).toBe(true);
    // other tools are still cut
    expect((storedApprovalInput("Write", { content: "x".repeat(5_000) }).content as string).length).toBeLessThan(2_100);
  });
});

const tool = (name: string) => `mcp__openterm_board__browser_${name}`;

describe("what a browser approval is for", () => {
  const page = { url: "https://shop.example/cart?token=abc#top", host: "shop.example", title: "Cart" };

  it("says what happens, to what, and on which page, for each of the six actions", () => {
    const at = { host: "shop.example", url: page.url };
    expect(browserBox(tool("click"), { ...page, target: 'button "Pay"' })).toEqual({ verb: "click", target: 'button "Pay"', ...at });
    expect(browserBox(tool("type"), { ...page, target: 'textbox "Search"' })).toEqual({ verb: "type", target: 'textbox "Search"', ...at });
    expect(browserBox(tool("key"), { ...page, target: 'textbox "Search"' })).toEqual({ verb: "key", target: 'textbox "Search"', ...at });
    expect(browserBox(tool("scroll"), page)).toEqual({ verb: "scroll", ...at });
    expect(browserBox(tool("back"), page)).toEqual({ verb: "back", ...at });
  });

  it("shows where an Open really goes, with its host on its own", () => {
    const box = browserBox(tool("navigate"), { ...page, opens: { url: "https://example.com", host: "example.com" } });
    expect(box).toEqual({ verb: "navigate", target: '"https://example.com"', host: "example.com" });
    // the page it leaves is not what the user is asked about
    expect(box.url).toBeUndefined();
  });

  it("still says what happens when there is no context", () => {
    expect(browserBox(tool("click"), undefined)).toEqual({ verb: "click" });
    expect(browserBox(tool("click"), null)).toEqual({ verb: "click" });
    expect(browserBox(tool("navigate"), {})).toEqual({ verb: "navigate" });
    expect(browserBox(tool("scroll"), { url: "not a url", title: "" })).toEqual({ verb: "scroll", url: "not a url" });
  });

  it("shows the host the backend parsed from the whole address, never one parsed here from a cut address", () => {
    const long = `${"a".repeat(60)}.${"b".repeat(60)}.${"c".repeat(60)}.${"d".repeat(60)}.example`;
    expect(browserBox(tool("click"), { url: `https://${long}/${"p".repeat(500)}`, host: long }).host).toBe(long);
    expect(browserBox(tool("navigate"), { opens: { url: `https://${long}/`, host: long } }).host).toBe(long);
    expect(browserBox(tool("click"), { url: "https://a.example/", host: "xn--bcher-kva.example:8443" }).host).toBe("xn--bcher-kva.example:8443");
    // no host from the backend: none is made up from the address
    expect(browserBox(tool("scroll"), { url: "https://shop.example/x" })).toEqual({ verb: "scroll", url: "https://shop.example/x" });
  });

  it("marks a cut address, and keeps the closing quote of a cut name", () => {
    const url = browserBox(tool("scroll"), { url: `https://a.example/${"p".repeat(500)}`, host: "a.example" }).url!;
    expect(url).toHaveLength(300);
    expect(url.endsWith("…")).toBe(true);
    const target = browserBox(tool("click"), { target: `button "${"x".repeat(500)}"` }).target!;
    expect(target).toHaveLength(300);
    expect(target.endsWith('…"')).toBe(true);
    const navigate = browserBox(tool("navigate"), { opens: { url: `https://a.example/${"p".repeat(500)}`, host: "a.example" } }).target!;
    expect(navigate).toHaveLength(300);
    expect(navigate.endsWith('…"')).toBe(true);
    // escapes make it longer than the backend counted: still cut, still closed
    const hidden = browserBox(tool("click"), { target: `button "${"\u202e".repeat(100)}"` }).target!;
    expect(hidden.length).toBeLessThanOrEqual(300);
    expect(hidden.endsWith('"')).toBe(true);
  });

  it("shows every invisible character as an escape, as the backend counts them", () => {
    for (const c of ["\u2061", "\u2064", "\u3164", "\u115f", "\u1160", "\uffa0", "\u2800", "\ufe0f", "\ufe00", "\u{e0100}"]) {
      const code = c.codePointAt(0)!;
      const escaped = code > 0xffff ? `\\u{${code.toString(16)}}` : `\\u${code.toString(16).padStart(4, "0")}`;
      expect(browserBox(tool("click"), { target: `link "a${c}b"` }).target).toBe(`link "a${escaped}b"`);
      expect(browserLines({ text: `a${c}b` })[0]).toBe(`text: "a${escaped}b"`);
    }
  });

  it("words each action as a sentence, with and without an element, in English and Polish", () => {
    const say = (lang: "en" | "pl", verb: string, browser: Parameters<typeof browserBox>[1], input: Record<string, unknown> = {}) => {
      const t = (key: string, vars?: Record<string, string | number>) =>
        (agents[lang] as Record<string, string>)[key.replace(/^agents\./, "")].replace(/\{(\w+)\}/g, (m, n) => (vars && n in vars ? String(vars[n]) : m));
      const box = browserBox(tool(verb), browser);
      return [browserHeadline(t, tool(verb), box, input), box.target].filter(Boolean).join(" ");
    };
    {
      expect(say("en", "key", { target: 'textbox "Search"' }, { keys: "Enter" })).toBe('Press "Enter" in textbox "Search"');
      expect(say("en", "key", {}, { keys: "Enter" })).toBe('Press "Enter"');
      expect(say("en", "type", { target: 'textbox "Search"' })).toBe('Type into textbox "Search"');
      expect(say("en", "type", {})).toBe("Type into the page");
      expect(say("en", "click", { target: 'button "Pay"' })).toBe('Click button "Pay"');
      expect(say("en", "click", {})).toBe("Click on the page");
      expect(say("en", "scroll", page)).toBe("Scroll the page");
      expect(say("en", "back", page)).toBe("Go back");
      expect(say("en", "navigate", { opens: { url: "https://a.example/", host: "a.example" } })).toBe('Open "https://a.example/"');
      expect(say("pl", "key", { target: 'textbox "Search"' }, { keys: "Enter" })).toBe('Naciśnij "Enter" w textbox "Search"');
      expect(say("pl", "key", {}, { keys: "Enter" })).toBe('Naciśnij "Enter"');
      expect(say("pl", "type", { target: 'textbox "Search"' })).toBe('Wpisz w textbox "Search"');
      expect(say("pl", "type", {})).toBe("Wpisz na stronie");
      expect(say("pl", "click", {})).toBe("Kliknij na stronie");
      expect(say("pl", "scroll", page)).toBe("Przewiń stronę");
      // the key name is the agent's text: escaped like the rest
      expect(say("en", "key", {}, { keys: "a\u202e" })).toBe('Press "a\\u202e"');
    }
  });

  it("shows the page's own text as plain text: one line, escapes for what cannot be seen", () => {
    const box = browserBox(tool("click"), { url: "https://a.example/\u202e", target: 'link "Say \\"hi\\"\nnow\u202eevil\u200b"' });
    expect(box.target).toBe('link "Say \\"hi\\" now\\u202eevil\\u200b"');
    expect(box.target).not.toMatch(/[\n\u202e\u200b]/);
    expect(box.url).toBe("https://a.example/\\u202e");
    expect(browserBox(tool("click"), { target: "x".repeat(1000) }).target).toHaveLength(300);
  });

  it("keeps the address without its query and fragment, and not the title, in storage", () => {
    const open = approval(tool("click"), { ref: "e1" });
    open.browser = { ...page, target: 'button "Pay"' };
    const nav = approval(tool("navigate"), { url: "https://a.example/x?k=1" }, "allowed");
    nav.browser = { ...page, opens: { url: "https://a.example/x?k=1#f", host: "a.example" } };
    const stored = redactForStorage([chat("c", [open, nav])])[0].items as ApprovalItem[];
    expect(stored[0].browser).toEqual({ url: "https://shop.example/cart", target: 'button "Pay"' });
    expect(stored[1].browser).toEqual({ url: "https://shop.example/cart", opens: { url: "https://a.example/x", host: "a.example" } });
    expect(JSON.stringify(stored)).not.toContain("token=abc");
    expect(JSON.stringify(stored)).not.toContain("Cart");
    // the open question keeps what the box shows
    expect(open.browser.url).toBe(page.url);
  });

  it("keeps neither query, fragment nor user info of the page or of a refused address", () => {
    expect(stripQuery("https://u:pw@a.example/p?q=1#f")).toBe("https://a.example/p");
    expect(stripQuery("https://a.example/p#f?x")).toBe("https://a.example/p");
    expect(stripQuery("a.example/p?q=1")).toBe("a.example/p");
    expect(storedAddress("https://a.example/p?token=1#f")).toBe("https://a.example/p");
    expect(storedAddress("a.example?token=1")).toBe("a.example");
    expect(storedAddress("file:///x?y=1")).toBe("file:///x");
    expect(storedAddress("https://u:p@a.example/")).toBe("https://a.example/");
    expect(storedAddress("https://exa mple.com/?t=1")).toBe("[address]");
    expect(storedAddress("https://evil.example\\@google.com/?t=1")).toBe("[address]");
    expect(storedAddress("")).toBe("[address]");
    const nav = approval(tool("navigate"), { url: "https://u:pw@a.example/x?k=1#f" }, "denied");
    nav.browser = { opens: { url: "https://a.example/x?k=1", host: "a.example" }, url: "https://u:pw@shop.example/c?t=1" };
    const bad = approval(tool("navigate"), { url: "https://exa mple.com/?t=1" }, "denied");
    const stored = redactForStorage([chat("c", [nav, bad])])[0].items as ApprovalItem[];
    expect(stored[0].input).toEqual({ url: "https://a.example/x" });
    expect(stored[1].input).toEqual({ url: "[address]" });
    expect(stored[0].browser).toEqual({ url: "https://shop.example/c", opens: { url: "https://a.example/x", host: "a.example" } });
    // the open question shows the whole address
    expect(approval(tool("navigate"), { url: "https://a.example/x?k=1" }).input.url).toBe("https://a.example/x?k=1");
  });

  it("stores the typed text nowhere, the page context included", () => {
    const typed = approval(tool("type"), { text: "hunter2", ref: "e1" });
    typed.browser = { ...page, target: 'textbox "Name"' };
    expect(JSON.stringify(redactForStorage([chat("c", [typed])]))).not.toContain("hunter2");
  });
});

describe("pageText limit", () => {
  it("keeps 300 characters by default and as many as asked for a longer text", () => {
    const long = "x".repeat(500);
    expect(pageText(long)).toHaveLength(300);
    expect(pageText(long, 500)).toBe(long);
    expect(pageText(long + "y", 500)).toHaveLength(500);
  });
});

describe("approvalKey: what a key in an open box asks for", () => {
  const base = { key: "Enter", shiftKey: false, repeat: false, at: "box" as "box" | "field" | "button", mode: "ask" as "ask" | "always" | "deny", risk: "low" };
  it("Enter on the box itself allows, but not a high-risk request, and not with Shift", () => {
    expect(approvalKey(base)).toBe("allow");
    expect(approvalKey({ ...base, risk: "high" })).toBe("nothing");
    expect(approvalKey({ ...base, shiftKey: true })).toBeNull();
  });
  it("Enter on a button is the button's own action", () => expect(approvalKey({ ...base, at: "button" })).toBeNull());
  it("Enter in a field saves the pattern or denies with the reason", () => {
    expect(approvalKey({ ...base, at: "field", mode: "always" })).toBe("always");
    expect(approvalKey({ ...base, at: "field", mode: "deny" })).toBe("deny");
  });
  it("Escape denies from anywhere in the box, and goes back from a field", () => {
    expect(approvalKey({ ...base, key: "Escape" })).toBe("deny");
    expect(approvalKey({ ...base, key: "Escape", at: "button" })).toBe("deny");
    expect(approvalKey({ ...base, key: "Escape", at: "field", mode: "deny" })).toBe("back");
    expect(approvalKey({ ...base, key: "Escape", at: "field", mode: "always" })).toBe("back");
  });
  it("a held key (auto-repeat) does nothing, on a button too", () => {
    for (const at of ["box", "field", "button"] as const) for (const key of ["Enter", "Escape"]) for (const mode of ["ask", "always", "deny"] as const) {
      expect(approvalKey({ ...base, key, at, mode, repeat: true })).toBe("nothing");
    }
  });
  it("Space and other keys mean nothing here", () => {
    expect(approvalKey({ ...base, key: " " })).toBeNull();
    expect(approvalKey({ ...base, key: " ", at: "button" })).toBeNull();
  });
});

describe("keysAnswer: the one rule for every answer made with the keyboard", () => {
  it("only on a box the user sees", () => expect(keysAnswer(null, 5000)).toBe(false));
  it("only once it has been seen for a second", () => {
    expect(keysAnswer(1000, 1500)).toBe(false);
    expect(keysAnswer(1000, 2000)).toBe(true);
  });
});
