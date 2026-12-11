// Loops in an automation's graph: which Agent node a step would continue. Pure, so it can be tested
// without the app (automationShared.tsx loads i18n).
import type { Automation, WfNode } from "./automationShared";

export type AgentNode = Extract<WfNode, { kind: "agent" }>;

/** The Agent node `id` would continue with "Continue the conversation": the nearest Agent node found
 *  walking edges backwards. `same`: it uses the same account and kind. Null when there is none, or when
 *  several are equally near (the graph alone can't tell which ran last). */
export function continuesFrom(a: Pick<Automation, "nodes" | "edges">, id: string): { node: AgentNode; same: boolean } | null {
  const self = a.nodes.find((n) => n.id === id);
  if (self?.kind !== "agent") return null;
  const seen = new Set([id]);
  let ring = [id];
  while (ring.length) {
    const next = [...new Set(a.edges.filter((e) => ring.includes(e.to) && !seen.has(e.from)).map((e) => e.from))];
    next.forEach((n) => seen.add(n));
    const found = a.nodes.filter((n): n is AgentNode => n.kind === "agent" && next.includes(n.id));
    if (found.length > 1) return null;
    if (found.length === 1) {
      const n = found[0];
      return { node: n, same: (n.provider ?? "") === (self.provider ?? "") && (n.agent_kind ?? "") === (self.agent_kind ?? "") };
    }
    ring = next;
  }
  return null;
}

/** Edges that lead back to a node already on the way from the trigger (a loop), as indexes into `edges`.
 *  The layout leaves them out so a loop doesn't push its nodes to the right. */
export function backEdges(a: Pick<Automation, "edges">, start: string): Set<number> {
  const back = new Set<number>();
  const onPath = new Set<string>();
  const done = new Set<string>();
  const visit = (id: string) => {
    onPath.add(id);
    a.edges.forEach((e, i) => {
      if (e.from !== id) return;
      if (onPath.has(e.to)) back.add(i);
      else if (!done.has(e.to)) visit(e.to);
    });
    onPath.delete(id);
    done.add(id);
  };
  visit(start);
  return back;
}
