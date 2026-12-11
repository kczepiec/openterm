import { describe, expect, it, vi } from "vitest";

vi.mock("../i18n", () => ({ useT: () => (k: string) => k }));
import { findParams, type WfNode } from "./automationShared";

describe("findParams", () => {
  it("never lists the reserved message", () => {
    const nodes: WfNode[] = [
      { id: "a", x: 0, y: 0, kind: "command", command: 'echo "{{message}}" {{host}}' },
      { id: "b", x: 0, y: 0, kind: "agent", prompt: "do {{message}} with {{prev.output}}" },
    ] as WfNode[];
    expect(findParams(nodes)).toEqual(["host"]);
  });
});
