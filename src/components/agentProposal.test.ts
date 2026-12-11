import { describe, expect, it } from "vitest";
import type { Agent, Skill } from "./agentChat";
import { proposalItem, proposedAgent } from "./agentProposal";

const lib: Skill[] = [
  { slug: "git-flow", name: "Git flow", description: "", path: "/s/git-flow", files: 1 },
  { slug: "docs", name: "Docs", description: "", path: "/s/docs", files: 1 },
];

// what blankAgent gives a new agent in the UI
const base = (): Agent => ({ id: "n", name: "Agent 3", color: "#fff", instructions: "", cwd: "/p", pick: "", mode: "acceptEdits", model: "", memoryOn: true, memories: [], routines: [], created: 1 });

describe("agent proposals", () => {
  it("keeps a proposal as the agent sent it, with known skills only", () => {
    const it = proposalItem({ name: "Reviewer", description: "Reviews PRs", instructions: "Review.\nBe brief.", mode: "plan", skills: ["git flow", "DOCS", "nope"] }, lib);
    expect(it).toEqual({ role: "agent-proposal", name: "Reviewer", description: "Reviews PRs", instructions: "Review.\nBe brief.", mode: "plan", skills: ["git-flow", "docs"] });
  });

  it("cuts lengths again and never takes a mode that skips questions", () => {
    const it = proposalItem({ name: " a\n b ".padEnd(100, "x"), description: "d".repeat(300), instructions: "i".repeat(9000), mode: "bypassPermissions", skills: "git-flow" }, lib);
    expect(typeof it).toBe("object");
    if (typeof it === "string") return;
    expect(it.name.length).toBe(60);
    expect(it.name.startsWith("a b")).toBe(true);
    expect(it.description?.length).toBe(200);
    expect(it.instructions.length).toBe(8000);
    expect(it.mode).toBe("default");
    expect(it.skills).toEqual([]);
  });

  it("refuses a proposal without a name", () => {
    expect(proposalItem({ name: "  " }, lib)).toBe("An agent needs a name.");
    expect(proposalItem({}, lib)).toBe("An agent needs a name.");
  });

  it("makes the agent a new one gets in the UI, with the proposal's name, role, mode and skills", () => {
    const a = proposedAgent({ role: "agent-proposal", name: "Reviewer", instructions: "Review.", mode: "plan", skills: ["docs", "gone"] }, base(), lib);
    expect(a).toMatchObject({ name: "Reviewer", instructions: "Review.", mode: "plan", skills: ["docs"], cwd: "/p", color: "#fff", pick: "", model: "", memoryOn: true, id: "n" });
    expect(a.allow).toBeUndefined();
    expect(a.mcp).toBeUndefined();
    expect(a.loop).toBeUndefined();
    expect(a.boardAuto).toBeUndefined();
    const b = proposedAgent({ role: "agent-proposal", name: "x", instructions: "", mode: "bypassPermissions" as never }, base(), lib);
    expect(b.mode).toBe("default");
    expect(b.skills).toBeUndefined();
  });
});
