import { describe, expect, it } from "vitest";
import { backEdges, continuesFrom } from "./automationLoop";
import type { WfEdge, WfNode } from "./automationShared";

const agent = (id: string, over: Partial<Extract<WfNode, { kind: "agent" }>> = {}): WfNode =>
  ({ id, name: id, x: 0, y: 0, kind: "agent", prompt: "p", model: "", permission: "acceptEdits", ...over });
const cmd = (id: string): WfNode => ({ id, x: 0, y: 0, kind: "command", command: "true", continue_on_error: false });
const edge = (from: string, to: string, branch?: WfEdge["branch"]): WfEdge => ({ from, to, ...(branch ? { branch } : {}) });

describe("continuesFrom", () => {
  it("finds the nearest earlier Agent node past other steps", () => {
    const a = { nodes: [agent("plan"), cmd("lint"), agent("do")], edges: [edge("trigger", "plan"), edge("plan", "lint"), edge("lint", "do")] };
    expect(continuesFrom(a, "do")).toEqual({ node: a.nodes[0], same: true });
  });

  it("follows a back edge: a fix step after a failed check continues the step before the check", () => {
    const a = {
      nodes: [agent("do"), cmd("test"), agent("fix")],
      edges: [edge("trigger", "do"), edge("do", "test"), edge("test", "fix", "fail"), edge("fix", "test")],
    };
    expect(continuesFrom(a, "fix")?.node.id).toBe("do");
  });

  it("tells when the nearest Agent node uses another account or kind", () => {
    const a = { nodes: [agent("plan", { agent_kind: "codex" }), agent("do")], edges: [edge("trigger", "plan"), edge("plan", "do")] };
    expect(continuesFrom(a, "do")?.same).toBe(false);
    const b = { nodes: [agent("plan", { provider: "p1" }), agent("do", { provider: "p2" })], edges: [edge("plan", "do")] };
    expect(continuesFrom(b, "do")?.same).toBe(false);
  });

  it("is null with no earlier Agent node, or two equally near", () => {
    expect(continuesFrom({ nodes: [cmd("c"), agent("do")], edges: [edge("trigger", "c"), edge("c", "do")] }, "do")).toBeNull();
    const two = { nodes: [agent("a"), agent("b"), agent("do")], edges: [edge("a", "do"), edge("b", "do", "fail")] };
    expect(continuesFrom(two, "do")).toBeNull();
  });

  it("stops on a loop of steps with no Agent node", () => {
    const a = { nodes: [cmd("x"), cmd("y"), agent("do")], edges: [edge("x", "y"), edge("y", "x"), edge("y", "do")] };
    expect(continuesFrom(a, "do")).toBeNull();
  });
});

describe("backEdges", () => {
  it("finds the edge that goes back, and none in a flow without loops", () => {
    const edges = [edge("trigger", "do"), edge("do", "test"), edge("test", "fix", "fail"), edge("fix", "test")];
    expect([...backEdges({ edges }, "trigger")]).toEqual([3]);
    expect(backEdges({ edges: edges.slice(0, 3) }, "trigger").size).toBe(0);
  });

  it("does not count two paths that meet as a loop", () => {
    const edges = [edge("trigger", "c"), edge("c", "a", "yes"), edge("c", "b", "no"), edge("a", "d"), edge("b", "d")];
    expect(backEdges({ edges }, "trigger").size).toBe(0);
  });
});
