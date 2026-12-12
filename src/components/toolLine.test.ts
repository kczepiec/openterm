import { describe, expect, it } from "vitest";
import { toolLabel, toolLine } from "./toolLine";

describe("tool names in a thread", () => {
  it("reads OpenTerm's own tools without their server", () => {
    expect(toolLabel("mcp__openterm_board__team_ask")).toBe("team ask");
  });
  it("keeps another server's name in front", () => {
    expect(toolLabel("mcp__git_hub__create_issue")).toBe("git hub: create issue");
  });
  it("leaves built-in and odd names alone", () => {
    expect(toolLabel("Bash")).toBe("Bash");
    expect(toolLabel("mcp__broken")).toBe("mcp__broken");
  });
  it("counts runs", () => {
    expect(toolLine(["Bash", "Bash", "mcp__openterm_board__team_ask", "Bash"])).toBe("Bash ×2 · team ask · Bash");
  });
});
