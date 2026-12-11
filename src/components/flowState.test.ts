import { describe, expect, it } from "vitest";
import type { ChatItem, FlowItem } from "./agentChat";
import { applyFlowEvent, stageLine, staleFlows, turnPrompt, type FlowEvent } from "./flowState";

const base = { runId: "r1", chatId: "c1" };
const stage = (nodeId: string, name: string, runNo: number, status: string, limit = 3): FlowEvent =>
  ({ ...base, nodeId, name, runNo, kind: "stage", status, limit, text: null } as FlowEvent);
const flow = (over: Partial<FlowItem> = {}): FlowItem => ({ role: "flow", runId: "r1", stages: [], status: "running", ...over });
const user: ChatItem = { role: "user", text: "hi" };

describe("applyFlowEvent", () => {
  it("adds a stage to the run's flow item", () => {
    const out = applyFlowEvent([user, flow()], stage("p", "Plan", 1, "running"));
    expect(out[1]).toEqual(flow({ stages: [{ nodeId: "p", name: "Plan", runNo: 1, limit: 3, status: "running" }] }));
  });

  it("updates a stage that runs again: its run number and status", () => {
    let items: ChatItem[] = [flow()];
    for (const ev of [stage("p", "Plan", 1, "running"), stage("p", "Plan", 1, "ok"), stage("d", "Do", 1, "ok"), stage("p", "Plan", 2, "running")]) {
      items = applyFlowEvent(items, ev);
    }
    expect((items[0] as FlowItem).stages).toEqual([
      { nodeId: "p", name: "Plan", runNo: 2, limit: 3, status: "running" },
      { nodeId: "d", name: "Do", runNo: 1, limit: 3, status: "ok" },
    ]);
  });

  it("leaves another run's flow item alone", () => {
    const other = flow({ runId: "r0", status: "ok" });
    expect(applyFlowEvent([other], stage("p", "Plan", 1, "running"))).toEqual([other]);
  });

  it("appends an answer as an agent item labelled with the node", () => {
    const out = applyFlowEvent([flow()], { ...base, nodeId: "p", name: "Plan", runNo: 1, kind: "answer", text: "the plan" });
    expect(out[1]).toEqual({ role: "agent", text: "the plan", node: "Plan" });
  });

  it("skips an empty answer", () => {
    const items = [flow()];
    expect(applyFlowEvent(items, { ...base, nodeId: "p", name: "Plan", runNo: 1, kind: "answer", text: "  " })).toEqual(items);
  });

  it("appends a step result", () => {
    const out = applyFlowEvent([flow()], { ...base, nodeId: "t", name: "Tests", runNo: 1, kind: "step", status: "failed", text: "1 failed" });
    expect(out[1]).toEqual({ role: "step", name: "Tests", text: "1 failed", ok: false });
  });

  it("sets the run's status when it is done", () => {
    const out = applyFlowEvent([flow()], { ...base, nodeId: null, name: null, runNo: null, kind: "done", status: "failed", text: "boom" });
    expect((out[0] as FlowItem).status).toBe("failed");
  });

  it("ignores session events", () => {
    const items = [flow()];
    expect(applyFlowEvent(items, { ...base, nodeId: "p", name: "Plan", runNo: 1, kind: "session", session: { account: "a", kind: "claude", id: "s" } })).toBe(items);
  });
});

describe("stageLine", () => {
  it("shows a run number only for a stage that ran more than once", () => {
    const item = flow({ stages: [
      { nodeId: "p", name: "Plan", runNo: 1, limit: 3, status: "ok" },
      { nodeId: "d", name: "Do", runNo: 2, limit: 3, status: "running" },
      { nodeId: "c", name: "Check", runNo: 1, limit: 3, status: "ok" },
    ] });
    expect(stageLine(item)).toBe("Plan → Do (2/3) → Check");
  });

  it("is empty before any stage ran", () => expect(stageLine(flow())).toBe(""));
});

describe("staleFlows", () => {
  it("marks a running flow and its running stage stopped, and leaves finished ones", () => {
    const done = flow({ runId: "r0", status: "ok", stages: [{ nodeId: "p", name: "Plan", runNo: 1, limit: 3, status: "ok" }] });
    const live = flow({ stages: [{ nodeId: "p", name: "Plan", runNo: 1, limit: 3, status: "running" }] });
    expect(staleFlows([user, done, live])).toEqual([user, done,
      flow({ status: "stopped", stages: [{ nodeId: "p", name: "Plan", runNo: 1, limit: 3, status: "cancelled" }] })]);
  });

  it("returns the same list when nothing is stale", () => {
    const items = [user, flow({ status: "ok" })];
    expect(staleFlows(items)).toBe(items);
  });
});

describe("turnPrompt", () => {
  it("is the trimmed text when nothing is attached", () => expect(turnPrompt("  review this \n", [])).toBe("review this"));
  it("names the attached files after the text", () =>
    expect(turnPrompt("review this", ["/a/x.ts", "/b/y.md"])).toBe("review this\n\nAttached files (read them as needed):\n- /a/x.ts\n- /b/y.md"));
  it("names the files when the message has no text", () =>
    expect(turnPrompt(" ", ["/a/x.ts"])).toBe("Attached files (read them as needed):\n- /a/x.ts"));
});
