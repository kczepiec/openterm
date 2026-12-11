// An agent's loop rules running in its thread: how `flow-event`s from automations.rs become thread
// items. Pure, so it can be tested without the app.
import type { ChatItem, FlowItem, FlowStage, NodeSession } from "./agentChat";

type Node = { runId: string; chatId: string; nodeId: string; name: string; runNo: number };

/** Progress of a flow run started from a thread (automations.rs `run_host` and `execute`). */
export type FlowEvent =
  | (Node & { kind: "stage"; status: FlowStage["status"]; limit: number; text: string | null })
  | (Node & { kind: "answer"; text: string })
  | (Node & { kind: "step"; status: "ok" | "failed"; text: string })
  | (Node & { kind: "session"; session: NodeSession })
  | { runId: string; chatId: string; nodeId: null; name: null; runNo: null; kind: "done"; status: "ok" | "failed" | "cancelled"; text: string | null };

const mapFlow = (items: ChatItem[], runId: string, f: (it: FlowItem) => FlowItem): ChatItem[] =>
  items.map((it) => (it.role === "flow" && it.runId === runId ? f(it) : it));

/** The thread's items after one event: the run's flow item tracks stages and status (one stage per
 *  node, in the order they first ran); answers and step results are appended. */
export function applyFlowEvent(items: ChatItem[], ev: FlowEvent): ChatItem[] {
  switch (ev.kind) {
    case "stage": {
      const s: FlowStage = { nodeId: ev.nodeId, name: ev.name, runNo: ev.runNo, limit: ev.limit, status: ev.status };
      return mapFlow(items, ev.runId, (it) => ({
        ...it,
        stages: it.stages.some((x) => x.nodeId === s.nodeId) ? it.stages.map((x) => (x.nodeId === s.nodeId ? s : x)) : [...it.stages, s],
      }));
    }
    case "answer": return ev.text.trim() ? [...items, { role: "agent", text: ev.text, node: ev.name }] : items;
    case "step": return [...items, { role: "step", name: ev.name, text: ev.text, ok: ev.status === "ok" }];
    case "done": return mapFlow(items, ev.runId, (it) => ({ ...it, status: ev.status }));
    case "session": return items;
  }
}

/** The stages in one line, e.g. "Plan → Do (2/3) → Check"; the run number shows once a stage ran again. */
export function stageLine(item: FlowItem): string {
  return item.stages.map((s) => (s.runNo > 1 ? `${s.name} (${s.runNo}/${s.limit})` : s.name)).join(" → ");
}

/** A run still marked running after a reload was cut off: it and its running stage show as stopped. */
export function staleFlows(items: ChatItem[]): ChatItem[] {
  if (!items.some((it) => it.role === "flow" && it.status === "running")) return items;
  return items.map((it) => (it.role === "flow" && it.status === "running"
    ? { ...it, status: "stopped", stages: it.stages.map((s) => (s.status === "running" ? { ...s, status: "cancelled" } : s)) }
    : it));
}

/** What the agent reads for a message: its text, then the attached files by path (plain turns and flows). */
export function turnPrompt(text: string, files: string[]): string {
  return files.length
    ? `${text.trim()}\n\nAttached files (read them as needed):\n${files.map((f) => `- ${f}`).join("\n")}`.trim()
    : text.trim();
}
