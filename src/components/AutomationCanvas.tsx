import { useEffect, useMemo, useRef, useState } from "react";
import {
  Background, BackgroundVariant, Handle, Panel, Position, ReactFlow, useNodesState, useReactFlow,
} from "@xyflow/react";
import type { Connection, Edge, Node, NodeProps, ReactFlowInstance } from "@xyflow/react";
import "@xyflow/react/dist/base.css";
import { ArrowDown, ArrowUp, Clock, Maximize, Monitor, Play, Plus, Server, Trash2, ZoomIn, ZoomOut } from "lucide-react";
import { useT } from "../i18n";
import type { TFn } from "../i18n";
import { findParams, ScheduleFields, scheduleText, TargetFields, TargetSwitch, targetText } from "./automationShared";
import type { Automation, SshConn, Step } from "./automationShared";
import "./AutomationCanvas.css";

/** Vertical distance between node slots; nodes have a fixed height in CSS. */
const ROW = 96;
const FIRST_STEP_ROW = 2;

type NodeData = {
  kind: "trigger" | "target" | "step" | "add";
  title: string;
  sub?: string;
  num?: number;
  warn?: string;
  tag?: string;
  icon?: "play" | "clock" | "local" | "ssh";
  onAdd?: () => void;
  [k: string]: unknown;
};
type FlowNode = Node<NodeData>;

const stepId = (key: string) => `s:${key}`;
const keyOf = (id: string) => (id.startsWith("s:") ? id.slice(2) : null);

const ICONS = { play: Play, clock: Clock, local: Monitor, ssh: Server };

function FlowNodeView({ data }: NodeProps<FlowNode>) {
  const t = useT();
  if (data.kind === "add") {
    return (
      <>
        <Handle type="target" position={Position.Top} isConnectable={false} />
        <button className="aen-add nodrag" onClick={data.onAdd}><Plus size={14} /> {t("automations.addStep")}</button>
      </>
    );
  }
  const Icon = data.icon ? ICONS[data.icon] : null;
  return (
    <>
      {data.kind !== "trigger" && <Handle type="target" position={Position.Top} isConnectable={data.kind === "step"} />}
      <div className="aen-body" data-kind={data.kind}>
        {data.kind === "step"
          ? <span className="ae-num">{data.num}</span>
          : <span className="aen-icon">{Icon && <Icon size={14} />}</span>}
        <span className="aen-text">
          <span className="aen-title-row">
            <b className="aen-title">{data.title}</b>
            {data.tag && <span className="aen-tag">{data.tag}</span>}
          </span>
          {data.warn
            ? <span className="aen-warn">{data.warn}</span>
            : <span className={`aen-sub ${data.kind === "step" ? "mono" : ""}`}>{data.sub}</span>}
        </span>
      </div>
      <Handle type="source" position={Position.Bottom} isConnectable={data.kind !== "trigger"} />
    </>
  );
}

const nodeTypes = { ae: FlowNodeView };

function buildNodes(a: Automation, order: string[], keys: string[], conns: SshConn[], t: TFn, onAdd: () => void): FlowNode[] {
  const sched = a.schedule;
  const tg = a.target;
  const nodes: FlowNode[] = [
    {
      id: "trigger", type: "ae", position: { x: 0, y: 0 }, draggable: false,
      data: {
        kind: "trigger", title: t("automations.trigger"), icon: sched ? "clock" : "play",
        sub: sched ? scheduleText(t, sched) + (a.enabled ? "" : t("automations.disabledSuffix")) : t("automations.triggerManual"),
      },
    },
    {
      id: "target", type: "ae", position: { x: 0, y: ROW }, draggable: false,
      data: {
        kind: "target", title: t("automations.target"), icon: tg.kind === "local" ? "local" : "ssh",
        sub: tg.kind === "local" ? (tg.cwd ? `${t("automations.local")} · ${tg.cwd}` : t("automations.local")) : targetText(t, tg, conns),
        warn: tg.kind === "ssh" && tg.conns.length === 0 ? t("automations.pickServers") : undefined,
      },
    },
  ];
  order.forEach((key, slot) => {
    const i = keys.indexOf(key);
    const s: Step | undefined = a.steps[i];
    if (!s) return;
    nodes.push({
      id: stepId(key), type: "ae", position: { x: 0, y: (slot + FIRST_STEP_ROW) * ROW },
      data: {
        kind: "step", num: slot + 1, title: s.name || t("automations.stepN", { n: slot + 1 }),
        sub: s.command, warn: s.command.trim() ? undefined : t("automations.noCommand"),
        tag: s.continue_on_error ? t("automations.continueOnError") : undefined,
      },
    });
  });
  nodes.push({
    id: "add", type: "ae", position: { x: 0, y: (order.length + FIRST_STEP_ROW) * ROW }, draggable: false, selectable: false,
    data: { kind: "add", title: "", onAdd },
  });
  return nodes;
}

function buildEdges(a: Automation, order: string[], keys: string[]): Edge[] {
  const ids = ["trigger", "target", ...order.map(stepId)];
  const edges: Edge[] = [];
  for (let i = 1; i < ids.length; i++) {
    const prevKey = keyOf(ids[i - 1]);
    const cont = prevKey != null && a.steps[keys.indexOf(prevKey)]?.continue_on_error;
    edges.push({ id: `${ids[i - 1]}>${ids[i]}`, source: ids[i - 1], target: ids[i], type: "straight", className: cont ? "aee-cont" : undefined });
  }
  edges.push({ id: `${ids[ids.length - 1]}>add`, source: ids[ids.length - 1], target: "add", type: "straight", className: "aee-add" });
  return edges;
}

function ZoomBar() {
  const t = useT();
  const rf = useReactFlow();
  return (
    <Panel position="top-right" className="ae-zoom">
      <button className="icon-btn sm" title={t("automations.zoomIn")} onClick={() => rf.zoomIn({ duration: 150 })}><ZoomIn size={14} /></button>
      <button className="icon-btn sm" title={t("automations.zoomOut")} onClick={() => rf.zoomOut({ duration: 150 })}><ZoomOut size={14} /></button>
      <button className="icon-btn sm" title={t("automations.fitView")} onClick={() => rf.fitView({ duration: 200, maxZoom: 1 })}><Maximize size={14} /></button>
    </Panel>
  );
}

export default function AutomationCanvas({ a, keys, conns, onPatch, onStep, onMove, onRemove, onAdd }: {
  a: Automation;
  keys: string[];
  conns: SshConn[];
  onPatch: (p: Partial<Automation>) => void;
  onStep: (i: number, p: Partial<Step>) => void;
  onMove: (from: number, to: number) => void;
  onRemove: (i: number) => void;
  /** Appends an empty step and returns its key. */
  onAdd: () => string;
}) {
  const t = useT();
  const [selected, setSelected] = useState<string | null>(null);
  // step key order shown while a step is dragged; committed on drop
  const [live, setLive] = useState<string[] | null>(null);
  const [dragId, setDragId] = useState<string | null>(null);
  const rf = useRef<ReactFlowInstance<FlowNode> | null>(null);

  const add = () => setSelected(stepId(onAdd()));
  const order = live ?? keys;
  // `add` only calls the stable-in-effect onAdd, so it is left out of the deps
  const built = useMemo(() => buildNodes(a, order, keys, conns, t, add), [a, order, keys, conns, t]);
  const edges = useMemo(() => buildEdges(a, order, keys), [a, order, keys]);
  const [nodes, setNodes, onNodesChange] = useNodesState<FlowNode>(built);

  // Layout comes from the step list; keep what React Flow measured and the dragged node's own position.
  useEffect(() => {
    setNodes((prev) => {
      const byId = new Map(prev.map((n) => [n.id, n]));
      return built.map((n) => {
        const p = byId.get(n.id);
        return { ...n, measured: p?.measured, selected: n.id === selected, position: n.id === dragId && p ? p.position : n.position };
      });
    });
  }, [built, selected, dragId, setNodes]);

  // a new step lands below the view: bring it in
  const count = keys.length;
  const prevCount = useRef(count);
  useEffect(() => {
    if (count > prevCount.current) {
      const id = window.setTimeout(() => rf.current?.fitView({ duration: 250, maxZoom: 1 }), 60);
      prevCount.current = count;
      return () => clearTimeout(id);
    }
    prevCount.current = count;
  }, [count]);

  // refit when the main area narrows or widens (side panels toggled)
  const flowEl = useRef<HTMLElement>(null);
  useEffect(() => {
    const el = flowEl.current;
    if (!el) return;
    let width = el.clientWidth;
    let frame = 0;
    const ro = new ResizeObserver(() => {
      if (el.clientWidth === width) return;
      width = el.clientWidth;
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => rf.current?.fitView({ maxZoom: 1, padding: 32 }));
    });
    ro.observe(el);
    return () => { ro.disconnect(); cancelAnimationFrame(frame); };
  }, []);

  const slotOf = (y: number) => Math.max(0, Math.min(keys.length - 1, Math.round(y / ROW) - FIRST_STEP_ROW));

  const onDrag = (_: unknown, node: FlowNode) => {
    const key = keyOf(node.id);
    if (!key) return;
    const next = keys.filter((k) => k !== key);
    next.splice(slotOf(node.position.y), 0, key);
    setLive((cur) => (cur && cur.join() === next.join() ? cur : next));
  };

  const onDragStop = (_: unknown, node: FlowNode) => {
    const key = keyOf(node.id);
    if (key && live) {
      const from = keys.indexOf(key);
      const to = live.indexOf(key);
      if (from !== to) onMove(from, to);
    }
    setLive(null);
    setDragId(null);
  };

  const validConnection = (c: Connection | Edge) =>
    c.source !== c.target && keyOf(c.target) != null && (c.source === "target" || keyOf(c.source) != null);

  // Linear flow: connecting A to B means "B runs right after A".
  const onConnect = (c: Connection) => {
    const moved = keyOf(c.target);
    if (!moved || !validConnection(c)) return;
    const rest = keys.filter((k) => k !== moved);
    const src = keyOf(c.source);
    const to = src ? rest.indexOf(src) + 1 : 0;
    const from = keys.indexOf(moved);
    if (from !== to) onMove(from, to);
    setSelected(stepId(moved));
  };

  const selKey = selected ? keyOf(selected) : null;
  const selIndex = selKey ? keys.indexOf(selKey) : -1;
  const sel = selIndex >= 0 ? a.steps[selIndex] : null;

  return (
    <div className="ae-flowwrap">
      <section ref={flowEl} className="ae-flow" aria-label={t("automations.viewCanvas")}>
        <ReactFlow<FlowNode>
          nodes={nodes}
          edges={edges}
          nodeTypes={nodeTypes}
          onNodesChange={onNodesChange}
          onInit={(inst) => { rf.current = inst; }}
          onNodeClick={(_, n) => n.data.kind !== "add" && setSelected(n.id)}
          onPaneClick={() => setSelected(null)}
          onNodeDragStart={(_, n) => { if (keyOf(n.id)) { setDragId(n.id); setSelected(n.id); } }}
          onNodeDrag={onDrag}
          onNodeDragStop={onDragStop}
          onConnect={onConnect}
          isValidConnection={validConnection}
          connectionRadius={36}
          deleteKeyCode={null}
          selectionKeyCode={null}
          multiSelectionKeyCode={null}
          edgesFocusable={false}
          zoomOnDoubleClick={false}
          panOnScroll
          minZoom={0.4}
          maxZoom={1.5}
          fitView
          fitViewOptions={{ maxZoom: 1, padding: 32 }}
          proOptions={{ hideAttribution: true }}
        >
          <Background variant={BackgroundVariant.Dots} gap={20} size={1.4} color="color-mix(in srgb, var(--text) 16%, transparent)" className="ae-flow-bg" />
          <ZoomBar />
        </ReactFlow>
      </section>

      <aside className="ae-card ae-insp">
        {selected === "trigger" ? (
          <>
            <header className="ae-head">
              <h3>{t("automations.trigger")}</h3>
              {a.schedule && (
                <label className="ae-chip" data-on={a.enabled}>
                  <input type="checkbox" checked={a.enabled} onChange={(e) => onPatch({ enabled: e.target.checked })} /> {t("automations.schedEnabled")}
                </label>
              )}
            </header>
            <div className="ae-field"><span>{t("automations.schedule")}</span>
              <ScheduleFields schedule={a.schedule} onChange={(schedule) => onPatch({ schedule })} />
            </div>
            {!a.schedule && <p className="ae-insp-hint">{t("automations.triggerManualHint")}</p>}
            {a.schedule && findParams(a.steps).length > 0 && <div className="ae-warn">{t("automations.paramsNoSchedule")}</div>}
          </>
        ) : selected === "target" ? (
          <>
            <header className="ae-head">
              <h3>{t("automations.target")}</h3>
              <TargetSwitch target={a.target} onChange={(target) => onPatch({ target })} />
            </header>
            <TargetFields target={a.target} conns={conns} onChange={(target) => onPatch({ target })} />
          </>
        ) : sel ? (
          <>
            <header className="ae-head">
              <h3>{t("automations.stepN", { n: selIndex + 1 })}</h3>
              <div className="ae-step-tools">
                <button className="icon-btn sm" title={t("automations.moveUp")} disabled={selIndex === 0} onClick={() => onMove(selIndex, selIndex - 1)}><ArrowUp size={14} /></button>
                <button className="icon-btn sm" title={t("automations.moveDown")} disabled={selIndex === keys.length - 1} onClick={() => onMove(selIndex, selIndex + 1)}><ArrowDown size={14} /></button>
                <button className="icon-btn sm" title={t("automations.removeStep")} disabled={keys.length === 1}
                  onClick={() => { onRemove(selIndex); setSelected(null); }}><Trash2 size={14} /></button>
              </div>
            </header>
            <label className="ae-field"><span>{t("automations.stepName")}</span>
              <input className="ae-input" value={sel.name ?? ""} onChange={(e) => onStep(selIndex, { name: e.target.value || undefined })} />
            </label>
            <label className="ae-field"><span>{t("automations.commandLabel")}</span>
              <textarea className="ae-input ae-textarea mono" rows={4} spellCheck={false} autoFocus={!sel.command} value={sel.command}
                onChange={(e) => onStep(selIndex, { command: e.target.value })} />
            </label>
            <label className="ae-chip" data-on={sel.continue_on_error}>
              <input type="checkbox" checked={sel.continue_on_error} onChange={(e) => onStep(selIndex, { continue_on_error: e.target.checked })} />
              {t("automations.continueOnError")}
            </label>
            <p className="ae-insp-hint">{t("automations.stepsHint")}</p>
          </>
        ) : (
          <>
            <header className="ae-head"><h3>{t("automations.viewCanvas")}</h3></header>
            <p className="ae-insp-hint">{t("automations.canvasHint")}</p>
          </>
        )}
      </aside>
    </div>
  );
}
