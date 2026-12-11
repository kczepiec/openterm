import { describe, expect, it } from "vitest";
import { WORK_RULES } from "./agentPrompt";

describe("WORK_RULES", () => {
  it("states done, checks, asking and the answer shape", () => {
    expect(WORK_RULES).toMatch(/^## How you work/);
    for (const s of ["AGENTS.md", "Done means checked", "Ask first", "stop and ask", "result first"]) expect(WORK_RULES).toContain(s);
  });
  it("stays short", () => {
    expect(WORK_RULES.split(/\s+/).length).toBeLessThan(150);
  });
});
