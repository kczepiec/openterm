import { describe, expect, it } from "vitest";
import type { Agent, ApprovalItem, Chat } from "./agentChat";
import { applyAnswer, closeStale, enterAllows, isRefused, saveAllow, storedInput, waitingChats } from "./approvalState";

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

it("Enter never allows a high-risk question, nor one just shown", () => {
  expect(enterAllows("high", 0, 5000)).toBe(false);
  expect(enterAllows("medium", 1000, 1500)).toBe(false);
  expect(enterAllows("medium", 1000, 2200)).toBe(true);
});
