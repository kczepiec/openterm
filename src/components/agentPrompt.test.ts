import { describe, expect, it } from "vitest";
import { boardUpdate, memoryBlock, searchMemories, WORK_RULES } from "./agentPrompt";

describe("WORK_RULES", () => {
  it("states done, checks, asking and the answer shape", () => {
    expect(WORK_RULES).toMatch(/^## How you work/);
    for (const s of ["AGENTS.md", "Done means checked", "Ask first", "stop and ask", "result first"]) expect(WORK_RULES).toContain(s);
  });
  it("asks for secure code", () => {
    for (const s of ["## Secure code", "secrets", "untrusted", "parameterized", "Never weaken a check"]) expect(WORK_RULES).toContain(s);
  });
  it("stays short", () => {
    expect(WORK_RULES.split(/\s+/).length).toBeLessThan(260);
  });
});

const mem = (text: string, created: number) => ({ text, created });

describe("memoryBlock", () => {
  it("lists all when few", () => {
    const b = memoryBlock([mem("a", 1), mem("b", 2)], 5);
    expect(b).toContain("(2)");
    expect(b).not.toContain("memory_search");
  });
  it("keeps the newest and points to the rest", () => {
    const b = memoryBlock([mem("old", 1), mem("mid", 2), mem("new", 3)], 2);
    expect(b).toContain("- new");
    expect(b).toContain("- mid");
    expect(b).not.toContain("- old");
    expect(b).toContain("1 older memories");
    expect(b).toContain("memory_search");
  });
  it("says when there are none", () => expect(memoryBlock([])).toBe("You have no saved memories yet."));
});

describe("searchMemories", () => {
  const all = [mem("Use pnpm, not npm", 1), mem("Deploys go through staging first", 2), mem("pnpm workspace has 3 packages", 3)];
  it("ranks by shared words", () => expect(searchMemories(all, "pnpm packages")).toEqual(["pnpm workspace has 3 packages", "Use pnpm, not npm"]));
  it("finds nothing for unrelated or empty queries", () => {
    expect(searchMemories(all, "kubernetes")).toEqual([]);
    expect(searchMemories(all, " ")).toEqual([]);
  });
});

describe("boardUpdate", () => {
  it("sends on the first turn and on change only", () => {
    expect(boardUpdate(["[1] a"], undefined, true).block).toContain("[1] a");
    expect(boardUpdate(["[1] a"], "[1] a", false).block).toBe("");
    expect(boardUpdate(["[1] a", "[2] b"], "[1] a", false).block).toContain("[2] b");
    expect(boardUpdate([], "[1] a", false).block).toContain("no open cards");
    expect(boardUpdate(["[1] a"], "[1] a", true).block).not.toBe("");
  });
});
