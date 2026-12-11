import { describe, expect, it } from "vitest";
import { askPattern, autoMigration, codexPick, isAskPattern } from "./autoMode";
import type { PermissionMode } from "./Providers";

const a = (mode: PermissionMode, pick = "") => ({ id: mode + pick, mode, pick });
const c = (mode: PermissionMode, pick = "", account: string | null = null, groupId?: string) => ({ mode, pick, account, groupId });
const codex = (p: string) => codexPick(p, [{ id: "cx", kind: "codex" }, { id: "cl", kind: "claude" }], "claude");

describe("auto mode migration", () => {
  it("moves default and acceptEdits Claude agents to auto, once", () => {
    const out = autoMigration(null, [a("default"), a("acceptEdits", "kind:claude"), a("plan"), a("bypassPermissions"), a("default", "kind:codex"), a("acceptEdits", "id:cx"), a("default", "id:cl")], [], codex)!;
    expect(out.agents.map((x) => x.mode)).toEqual(["auto", "auto", "plan", "bypassPermissions", "default", "acceptEdits", "auto"]);
    expect(autoMigration("1", [a("default")], [], codex)).toBeNull();
  });

  it("moves threads the same way, but not group threads", () => {
    const out = autoMigration(null, [], [c("acceptEdits"), c("default", "", "cx"), c("default", "", "cl"), c("plan"), c("default", "", null, "g")], codex)!;
    expect(out.chats.map((x) => x.mode)).toEqual(["auto", "default", "auto", "plan", "default"]);
  });

  it("knows Codex picks", () => {
    expect(codex("kind:codex")).toBe(true);
    expect(codex("id:cx")).toBe(true);
    expect(codex("id:gone")).toBe(false);
    expect(codexPick("", [], "codex")).toBe(true);
    expect(codexPick("", [], "claude")).toBe(false);
  });
});

describe("always ask list", () => {
  it("accepts refused words and wildcards, refuses odd characters", () => {
    for (const p of ["Bash(rm:*)", "Bash(sudo:*)", "Bash(git branch -D:*)", "Bash(git diff *--output*)", "Edit", "mcp__a__b"]) expect(isAskPattern(p), p).toBe(true);
    for (const p of ["", "Bash()", "Bash(rm \"x\":*)", "Bash(rm:*)\nEdit", "Bash(a'b)", "Read", "mcp__a", "rm"]) expect(isAskPattern(p), p).toBe(false);
  });

  it("reads a bare command as a Bash pattern", () => {
    expect(askPattern(" kubectl delete ")).toBe("Bash(kubectl delete:*)");
    expect(askPattern("Bash(rm:*)")).toBe("Bash(rm:*)");
    expect(askPattern("Write")).toBe("Write");
  });
});
