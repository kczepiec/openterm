import { describe, expect, it } from "vitest";
import { codexRow, type CodexInstall } from "./codexInstall";

const base: CodexInstall = { supported: true, own: false, version: null, phase: { state: "idle" }, finishing: null, checked: null };
const at = (o: Partial<CodexInstall>, accounts = 1) => codexRow({ ...base, ...o }, accounts);

describe("codexRow", () => {
  it("says nothing more than the source while nothing happens", () => {
    expect(at({}, 0)).toEqual({ note: null, action: null });
    expect(at({ version: "1.0.0" })).toEqual({ note: null, action: "check" });
    expect(at({ version: "1.0.0", checked: 5 })).toEqual({ note: { key: "codexUpToDate" }, action: "check" });
  });
  it("shows the work without an action", () => {
    expect(at({ phase: { state: "downloading", percent: 42 } })).toEqual({ note: { key: "codexDownloading", vars: { percent: 42 } }, action: null });
    expect(at({ version: "1.0.0", phase: { state: "checking" } })).toEqual({ note: { key: "codexChecking" }, action: null });
    expect(at({ phase: { state: "elsewhere" } })).toEqual({ note: { key: "codexElsewhere" }, action: null });
    expect(at({ phase: { state: "verifying" } })).toEqual({ note: { key: "codexVerifying" }, action: null });
  });
  it("offers another try after a failure, with the reason", () => {
    expect(at({ phase: { state: "failed", error: "GitHub could not be reached." } })).toEqual({ error: "GitHub could not be reached.", note: null, action: "retry" });
  });
  it("names the version running turns still use", () => {
    expect(at({ version: "1.0.1", finishing: "1.0.0", checked: 5 })).toEqual({ note: { key: "codexFinishing", vars: { old: "1.0.0" } }, action: "check" });
  });
  it("asks GitHub nothing without an account, and can remove the copy", () => {
    expect(at({ version: "1.0.0", checked: 5 }, 0)).toEqual({ note: null, action: "remove" });
    expect(at({ phase: { state: "failed", error: "x" } }, 0)).toEqual({ note: null, action: null });
    expect(at({ version: "1.0.0", phase: { state: "failed", error: "x" } }, 0)).toEqual({ note: null, action: "remove" });
  });
  it("leaves the user's own copy to the user", () => {
    expect(at({ own: true })).toEqual({ note: { key: "codexOwn" }, action: null });
    expect(at({ own: true, version: "1.0.0" })).toEqual({ note: { key: "codexOwn" }, action: null });
    expect(at({ own: true, version: "1.0.0" }, 0)).toEqual({ note: { key: "codexOwn" }, action: "remove" });
  });
  it("is silent where OpenTerm can't install", () => {
    expect(at({ supported: false })).toEqual({ note: null, action: null });
    expect(at({ supported: false, own: true })).toEqual({ note: null, action: null });
  });
});
