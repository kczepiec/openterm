import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  Background, BackgroundVariant, BaseEdge, getBezierPath, getSmoothStepPath, Handle, MiniMap, NodeResizer, Panel, Position, ReactFlow, ReactFlowProvider,
  useInternalNode, useReactFlow, useViewport,
} from "@xyflow/react";
import type { Connection, Edge, EdgeChangeset, EdgeProps, InternalNode, Node, NodeChangeset, NodeProps } from "@xyflow/react";
import "@xyflow/react/dist/base.css";
import {
  ArrowLeft, Bell, Check, ChevronDown, ChevronUp, Clock, Eraser, GitBranch, Hand, LayoutDashboard, Loader2, Map as MapIcon, Maximize,
  Circle, Minus, Monitor, MousePointer2, MoveUpRight, Pencil, Play, Plus, Repeat, Search, Server, Sparkles, Square, SquareTerminal, StickyNote,
  Trash2, Type, X,
} from "lucide-react";
import { useT } from "../i18n";
import type { TFn } from "../i18n";
import {
  findParams, GAP_X, MAX_RUNS, MESSAGE, nodeTexts, ParamDialog, ScheduleFields, scheduleText, TargetFields, TargetSwitch, targetText, TRIGGER_ID,
} from "./automationShared";
import { backEdges, continuesFrom } from "./automationLoop";
import type { AgentKind, Automation, Branch, CondTest, DrawKind, SshConn, WfDrawing, WfEdge, WfNode, WfNote } from "./automationShared";
import { KINDS, UsageRings, useProviders } from "./Providers";
import type { Provider } from "./Providers";
import "./AutomationCanvas.css";

/** pending | running | ok | failed | skipped */
type NodeRun = { status: string; output: string };
/** Test run results: node id -> host -> step. */
type Live = Record<string, Record<string, NodeRun>>;
type TestRun = { id: string; node?: string; live: Live; done: boolean; error?: string };
type RunResult = { status: string; hosts: { target: string; steps: { node_id?: string; status: string; output: string }[] }[] };
type Progress = { run_id: string; host: string; node_id: string; status: string; chunk?: string | null };

type FlowData = {
  /** null for the trigger and notes */
  node: WfNode | null;
  a: Automation;
  conns: SshConn[];
  warn?: string;
  run?: NodeRun;
  note?: WfNote;
  onNote?: (id: string, text: string) => void;
  accounts?: Provider[];
  drawing?: WfDrawing;
  onText?: (id: string, text: string) => void;
  [k: string]: unknown;
};

/** Where an agent step's account comes from. */
type AccountRef = { provider?: string; agent_kind?: AgentKind };

function accountLabel(t: TFn, r: AccountRef, accounts: Provider[] | undefined) {
  if (r.provider) return accounts?.find((p) => p.id === r.provider)?.name ?? r.provider;
  if (r.agent_kind) return t("automations.accKind", { kind: KINDS.find((k) => k.id === r.agent_kind)?.label ?? r.agent_kind });
  return t("automations.accDefault");
}

/** Default provider, any account of a kind (pooled when the kind is), or one account. */
function AccountPicker({ value, accounts, onChange }: { value: AccountRef; accounts: Provider[] | null; onChange: (r: AccountRef) => void }) {
  const t = useT();
  const cur = value.provider ? `id:${value.provider}` : value.agent_kind ? `kind:${value.agent_kind}` : "";
  const chosen = value.provider ? accounts?.find((p) => p.id === value.provider) : undefined;
  const signedIn = accounts?.some((p) => p.auth.logged_in);
  return (
    <>
      <label className="ae-field"><span>{t("automations.agentAccount")}</span>
        <div className="wf-acc">
          <select className="ae-input ae-select" value={cur} onChange={(e) => {
            const v = e.target.value;
            onChange(v.startsWith("id:") ? { provider: v.slice(3), agent_kind: undefined }
              : v.startsWith("kind:") ? { provider: undefined, agent_kind: v.slice(5) as AgentKind }
              : { provider: undefined, agent_kind: undefined });
          }}>
            <option value="">{t("automations.accDefault")}</option>
            {KINDS.map((k) => <option key={k.id} value={`kind:${k.id}`}>{t("automations.accKind", { kind: k.label })}</option>)}
            {(accounts ?? []).map((p) => (
              <option key={p.id} value={`id:${p.id}`}>
                {p.auth.logged_in ? p.name : t("automations.accSignedOut", { name: p.name })} · {KINDS.find((k) => k.id === p.kind)?.label}
              </option>
            ))}
            {value.provider && !chosen && accounts && <option value={cur}>{value.provider}</option>}
          </select>
          {chosen && <UsageRings usage={chosen.usage} kind={chosen.kind} size={30} />}
        </div>
      </label>
      {accounts && !signedIn && <div className="ae-warn">{t("automations.agentNoAccount")}</div>}
    </>
  );
}
type FlowNode = Node<FlowData>;

/** Notes share the canvas with steps; their flow ids carry a prefix. */
const NOTE = "note:";
const DRAW = "draw:";
/** Notes and drawings: on the canvas, but not steps (no inspector, no connections). */
const isDeco = (id: string) => id.startsWith(NOTE) || id.startsWith(DRAW);

type Tool = "select" | "hand" | DrawKind;

/** A drawing from where the pointer went down to where it is (flow coordinates). */
function shapeFrom(kind: DrawKind, id: string, pts: [number, number][]): WfDrawing {
  const xs = pts.map((p) => p[0]);
  const ys = pts.map((p) => p[1]);
  const x = Math.min(...xs);
  const y = Math.min(...ys);
  const w = Math.max(1, Math.max(...xs) - x);
  const h = Math.max(1, Math.max(...ys) - y);
  const rel = (p: [number, number]): [number, number] => [Math.round((p[0] - x) * 10) / 10, Math.round((p[1] - y) * 10) / 10];
  if (kind === "pen") return { id, kind, x, y, w, h, points: pts.map(rel) };
  const [a, b] = [pts[0], pts[pts.length - 1]];
  if (kind === "arrow") return { id, kind, x, y, w, h, points: [rel(a), rel(b)] };
  return { id, kind, x, y, w, h };
}

function DrawView({ data, selected }: NodeProps<FlowNode>) {
  const t = useT();
  const d = data.drawing!;
  if (d.kind === "text") {
    return (
      <>
        <NodeResizer isVisible={selected} minWidth={60} minHeight={24} lineClassName="wfnote-line" handleClassName="wfnote-handle" />
        <textarea className={`wfd-text nowheel ${selected ? "nodrag" : ""}`} placeholder={t("automations.textPlaceholder")} value={d.text ?? ""}
          autoFocus={selected && !d.text} spellCheck={false} onChange={(e) => data.onText?.(d.id, e.target.value)} />
      </>
    );
  }
  const shape = (cls: string) => {
    if (d.kind === "rect") return <rect className={cls} x={1} y={1} width={Math.max(0, d.w - 2)} height={Math.max(0, d.h - 2)} rx={6} />;
    if (d.kind === "ellipse") return <ellipse className={cls} cx={d.w / 2} cy={d.h / 2} rx={Math.max(0, d.w / 2 - 1)} ry={Math.max(0, d.h / 2 - 1)} />;
    const pts = d.points ?? [];
    return <polyline className={cls} points={pts.map((p) => p.join(",")).join(" ")} />;
  };
  // arrowhead at the arrow's end
  let head: string | null = null;
  if (d.kind === "arrow" && d.points?.length === 2) {
    const [[x1, y1], [x2, y2]] = d.points;
    const ang = Math.atan2(y2 - y1, x2 - x1);
    const at = (da: number) => `${x2 - 12 * Math.cos(ang + da)},${y2 - 12 * Math.sin(ang + da)}`;
    head = `${at(0.45)} ${x2},${y2} ${at(-0.45)}`;
  }
  return (
    <>
      {(d.kind === "rect" || d.kind === "ellipse") && (
        <NodeResizer isVisible={selected} minWidth={16} minHeight={16} lineClassName="wfnote-line" handleClassName="wfnote-handle" />
      )}
      <svg className="wfd-svg" width={d.w} height={d.h} overflow="visible">
        {shape("wfd-hit")}
        {shape("wfd-line")}
        {head && <polyline className="wfd-hit" points={head} />}
        {head && <polyline className="wfd-line" points={head} />}
      </svg>
    </>
  );
}

/** Height used for layout until React Flow has measured a node. */
const DEFAULT_H = 120;
const GAP_Y = 48;

const newId = () => crypto.randomUUID().slice(0, 8);
const edgeId = (e: WfEdge) => `${e.from}>${e.to}:${e.branch ?? ""}`;
/** Handle id of the success output; React Flow needs one when a node has several source handles. */
const OUT = "out";

function kindLabel(t: TFn, kind: WfNode["kind"]) {
  return t(`automations.kind_${kind}`);
}

function nodeWarn(t: TFn, n: WfNode): string | undefined {
  if (n.kind === "command" && !n.command.trim()) return t("automations.noCommand");
  if (n.kind === "condition" && n.test !== "exit_ok" && !n.value?.trim()) return t("automations.wfNoValue");
  if (n.kind === "agent" && !n.prompt.trim()) return t("automations.noPrompt");
  return undefined;
}

function conditionText(t: TFn, n: Extract<WfNode, { kind: "condition" }>) {
  if (n.test === "exit_ok") return t("automations.condExitOk");
  if (n.test === "output_contains") return t("automations.condContainsQ", { value: n.value ?? "" });
  return n.value ?? "";
}

/** One status for a node across hosts, and its output (with host headers when there are several). */
function nodeRun(m?: Record<string, NodeRun>): NodeRun | undefined {
  const hosts = Object.entries(m ?? {});
  if (!hosts.length) return undefined;
  const ss = hosts.map(([, v]) => v.status);
  const status = ss.includes("failed") ? "failed"
    : ss.includes("running") ? "running"
    : ss.includes("pending") ? (ss.some((x) => x !== "pending") ? "running" : "pending")
    : ss.includes("ok") ? "ok" : "skipped";
  const output = hosts.length === 1 ? hosts[0][1].output
    : hosts.filter(([, v]) => v.output).map(([h, v]) => `── ${h} ──\n${v.output.replace(/\n$/, "")}`).join("\n");
  return { status, output };
}

function liveFromRun(r: RunResult): Live {
  const live: Live = {};
  for (const h of r.hosts) for (const s of h.steps) if (s.node_id) (live[s.node_id] ??= {})[h.target] = { status: s.status, output: s.output };
  return live;
}

function StatusIcon({ status }: { status: string }) {
  if (status === "running") return <Loader2 size={13} className="wf-spin" />;
  if (status === "ok") return <Check size={13} />;
  if (status === "failed") return <X size={13} />;
  return <Minus size={13} />;
}

/** Last lines of a step's output, shown on the node. */
const tail = (s: string, lines = 3) => s.replace(/\s+$/, "").split("\n").slice(-lines).join("\n");

/** What blocks saving (or, with `forRun`, a test run), or null. */
function problem(t: TFn, a: Automation, forRun = false): string | null {
  if (!forRun && !a.name.trim()) return t("automations.wfNeedName");
  if (!a.edges.some((e) => e.from === TRIGGER_ID)) return t("automations.wfNeedStart");
  for (const n of a.nodes) {
    const w = nodeWarn(t, n);
    if (w) return `${n.name || kindLabel(t, n.kind)}: ${w}`;
  }
  if (a.target.kind === "ssh" && a.target.conns.length === 0) return t("automations.pickServers");
  if (a.schedule?.kind === "interval" && a.schedule.minutes <= 0) return t("automations.schedEveryN");
  return null;
}

const KIND_ICON = { command: SquareTerminal, condition: GitBranch, agent: Sparkles, notify: Bell };

function TriggerView({ data }: NodeProps<FlowNode>) {
  const t = useT();
  const { a, conns } = data;
  const tg = a.target;
  return (
    <div className="wfn-in">
      <header className="wfn-head">{a.schedule ? <Clock size={13} /> : <Play size={13} />}<span>{t("automations.trigger")}</span></header>
      <div className="wfn-name">
        {a.schedule ? scheduleText(t, a.schedule) + (a.enabled ? "" : t("automations.disabledSuffix")) : t("automations.triggerManual")}
      </div>
      <div className="wfn-meta">
        {tg.kind === "local" ? <Monitor size={12} /> : <Server size={12} />}
        {tg.kind === "ssh" && tg.conns.length === 0
          ? <span className="wfn-warn">{t("automations.pickServers")}</span>
          : <span>{tg.kind === "local" && tg.cwd ? `${t("automations.local")} · ${tg.cwd}` : targetText(t, tg, conns)}</span>}
      </div>
      <Handle type="source" position={Position.Right} id={OUT} />
    </div>
  );
}

function StepView({ data }: NodeProps<FlowNode>) {
  const t = useT();
  const n = data.node!;
  const Icon = KIND_ICON[n.kind];
  const run = data.run;
  return (
    <div className="wfn-in">
      <Handle type="target" position={Position.Left} />
      <header className="wfn-head">
        <Icon size={13} /><span>{kindLabel(t, n.kind)}</span>
        <span className="wfn-lim" title={t("automations.maxRunsTitle", { count: n.max_runs ?? MAX_RUNS })}><Repeat size={11} />{n.max_runs ?? MAX_RUNS}</span>
        {run && <span className="wfn-st" data-st={run.status} title={t(`automations.st_${run.status}`)}><StatusIcon status={run.status} /></span>}
      </header>
      {n.name && <div className="wfn-name">{n.name}</div>}
      {n.kind === "command" && (
        <>
          <code className="wfn-code mono">{n.command || " "}</code>
          {data.warn && <div className="wfn-warn">{data.warn}</div>}
          {n.command.includes(MESSAGE) && <div className="wfn-warn">{t("automations.messageInCommand")}</div>}
          {run?.output && <pre className="wfn-log mono">{tail(run.output)}</pre>}
          <Handle type="source" position={Position.Right} id={OUT} className="wfh-main" />
          <div className="wfn-out wfn-out-fail">
            <span>{n.continue_on_error ? t("automations.onErrorContinue") : t("automations.onError")}</span>
            <Handle type="source" position={Position.Right} id="fail" />
          </div>
        </>
      )}
      {n.kind === "condition" && (
        <>
          <p className="wfn-q">{conditionText(t, n)}</p>
          {n.test === "agent" && <div className="wfn-meta"><Sparkles size={12} /><span>{accountLabel(t, n, data.accounts)}</span></div>}
          {data.warn && <div className="wfn-warn">{data.warn}</div>}
          {run?.output && n.test === "agent" && <pre className="wfn-log mono">{tail(run.output)}</pre>}
          <div className="wfn-out"><span>{t("automations.yes")}</span><Handle type="source" position={Position.Right} id="yes" /></div>
          <div className="wfn-out"><span>{t("automations.no")}</span><Handle type="source" position={Position.Right} id="no" /></div>
        </>
      )}
      {n.kind === "agent" && (
        <>
          <p className="wfn-q wfn-prompt">{n.prompt || " "}</p>
          <div className="wfn-meta"><span>{accountLabel(t, n, data.accounts)}{n.model.trim() ? ` · ${n.model.trim()}` : ""}</span></div>
          {data.warn && <div className="wfn-warn">{data.warn}</div>}
          {run?.output && <pre className="wfn-log mono">{tail(run.output)}</pre>}
          <Handle type="source" position={Position.Right} id={OUT} className="wfh-main" />
          <div className="wfn-out wfn-out-fail">
            <span>{t("automations.onError")}</span>
            <Handle type="source" position={Position.Right} id="fail" />
          </div>
        </>
      )}
      {n.kind === "notify" && (
        <>
          <p className="wfn-q wfn-title">{n.title || data.a.name || t("automations.kind_notify")}</p>
          {n.body && <p className="wfn-body">{n.body}</p>}
          <Handle type="source" position={Position.Right} id={OUT} />
        </>
      )}
    </div>
  );
}

function NoteView({ data, selected }: NodeProps<FlowNode>) {
  const t = useT();
  const note = data.note!;
  return (
    <>
      <NodeResizer isVisible={selected} minWidth={140} minHeight={72} lineClassName="wfnote-line" handleClassName="wfnote-handle" />
      <div className="wfnote-grip" />
      <textarea className="wfnote-text nodrag nowheel" placeholder={t("automations.notePlaceholder")} value={note.text} spellCheck={false}
        onChange={(e) => data.onNote?.(note.id, e.target.value)} />
    </>
  );
}

const DRAW_TOOLS: { kind: DrawKind; icon: typeof Pencil; key: string }[] = [
  { kind: "pen", icon: Pencil, key: "toolPen" },
  { kind: "rect", icon: Square, key: "toolRect" },
  { kind: "ellipse", icon: Circle, key: "toolEllipse" },
  { kind: "arrow", icon: MoveUpRight, key: "toolArrow" },
  { kind: "text", icon: Type, key: "toolText" },
];

const nodeTypes = { trigger: TriggerView, step: StepView, note: NoteView, draw: DrawView };

/** An edge: a curve, or, when it leads back to a node on the left (a loop), a path below both nodes so the
 *  nodes don't hide it. */
function FlowEdge({ source, target, sourceX, sourceY, targetX, targetY, sourcePosition, targetPosition, markerEnd, style, interactionWidth }: EdgeProps) {
  const from = useInternalNode(source);
  const to = useInternalNode(target);
  const bottom = (n?: InternalNode) => (n ? n.internals.positionAbsolute.y + (n.measured.height ?? DEFAULT_H) : -Infinity);
  const [path] = targetX < sourceX
    ? getSmoothStepPath({
        sourceX, sourceY, sourcePosition, targetX, targetY, targetPosition,
        centerY: Math.max(bottom(from), bottom(to), sourceY, targetY) + 36, offset: 24, borderRadius: 14,
      })
    : getBezierPath({ sourceX, sourceY, sourcePosition, targetX, targetY, targetPosition });
  return <BaseEdge path={path} markerEnd={markerEnd} style={style} interactionWidth={interactionWidth} />;
}

const edgeTypes = { default: FlowEdge };

/** Layered left-to-right layout: column = longest path from the trigger, rows stacked by measured height. */
function autoLayout(a: Automation, heights: Record<string, number>): WfNode[] {
  const depth: Record<string, number> = { [TRIGGER_ID]: 0 };
  // longest path over the edges that go forward; edges back into a loop are left out, and the pass cap
  // guards a loop the trigger doesn't reach
  const back = backEdges(a, TRIGGER_ID);
  const forward = a.edges.filter((_, i) => !back.has(i));
  for (let pass = 0; pass <= a.nodes.length; pass++) {
    let changed = false;
    for (const e of forward) {
      if (depth[e.from] == null) continue;
      const d = depth[e.from] + 1;
      if ((depth[e.to] ?? -1) < d) { depth[e.to] = d; changed = true; }
    }
    if (!changed) break;
  }
  const maxDepth = Math.max(0, ...Object.values(depth));
  const rank = (b?: Branch) => (b === "yes" ? 0 : b == null ? 1 : b === "no" ? 2 : 3);
  const columns = new Map<number, WfNode[]>();
  for (const n of a.nodes) {
    const d = depth[n.id] ?? maxDepth + 1;
    columns.set(d, [...(columns.get(d) ?? []), n]);
  }
  const placed: Record<string, number> = { [TRIGGER_ID]: 0 };
  const out: WfNode[] = [];
  for (const d of [...columns.keys()].sort((x, y) => x - y)) {
    const col = columns.get(d)!;
    const key = (n: WfNode) => {
      const inc = forward.find((e) => e.to === n.id && placed[e.from] != null);
      return inc ? placed[inc.from] * 10 + rank(inc.branch) : 1e9;
    };
    col.sort((x, y) => key(x) - key(y));
    const hs = col.map((n) => heights[n.id] ?? DEFAULT_H);
    const total = hs.reduce((s, h) => s + h, 0) + GAP_Y * (col.length - 1);
    let y = -total / 2 + DEFAULT_H / 2;
    col.forEach((n, i) => {
      placed[n.id] = y;
      out.push({ ...n, x: d * GAP_X, y });
      y += hs[i] + GAP_Y;
    });
  }
  return out;
}

function ZoomBar({ minimap, setMinimap, onLayout, onFit }: { minimap: boolean; setMinimap: (v: boolean) => void; onLayout: () => void; onFit: () => void }) {
  const t = useT();
  const rf = useReactFlow();
  const { zoom } = useViewport();
  return (
    <Panel position="bottom-left" className="wf-bar wf-zoom">
      <button className="icon-btn sm" title={t("automations.zoomOut")} onClick={() => rf.zoomOut({ duration: 150 })}><Minus size={15} /></button>
      <span className="wf-pct">{Math.round(zoom * 100)}%</span>
      <button className="icon-btn sm" title={t("automations.zoomIn")} onClick={() => rf.zoomIn({ duration: 150 })}><Plus size={15} /></button>
      <span className="wf-sep" />
      <button className="icon-btn sm" title={t("automations.fitView")} onClick={onFit}><Maximize size={15} /></button>
      <button className="icon-btn sm" title={t("automations.autoLayout")} onClick={onLayout}><LayoutDashboard size={15} /></button>
      <button className={`icon-btn sm ${minimap ? "on" : ""}`} title={t("automations.minimap")} aria-pressed={minimap} onClick={() => setMinimap(!minimap)}><MapIcon size={15} /></button>
    </Panel>
  );
}

function Inspector({ sel, a, conns, accounts, patch, patchNode, remove, close, run, runBlock, busy, onRunStep }: {
  sel: string;
  accounts: Provider[] | null;
  a: Automation;
  conns: SshConn[];
  patch: (p: Partial<Automation>) => void;
  patchNode: (id: string, p: Partial<WfNode>) => void;
  remove: (id: string) => void;
  close: () => void;
  run?: NodeRun;
  /** why a step cannot run now, or null */
  runBlock: string | null;
  busy: boolean;
  onRunStep: (id: string) => void;
}) {
  const t = useT();
  const n = a.nodes.find((x) => x.id === sel);
  const result = run && (
    <div className="wf-insp-sec">
      <header className="ae-head">
        <h3>{t("automations.output")}</h3>
        <span className="wf-st-label" data-st={run.status}><StatusIcon status={run.status} /> {t(`automations.st_${run.status}`)}</span>
      </header>
      {run.output && <pre className="wf-log mono">{run.output}</pre>}
    </div>
  );
  const runStep = n && n.kind !== "condition" && (
    <button className="btn wf-runstep" disabled={busy || !!runBlock || !!nodeWarn(t, n)} title={runBlock ?? t("automations.runStepHint")}
      onClick={() => onRunStep(n.id)}><Play size={14} /> {t("automations.runStep")}</button>
  );
  const head = (title: string, deletable: boolean) => (
    <header className="ae-head">
      <h3>{title}</h3>
      <div className="ae-step-tools">
        {deletable && <button className="icon-btn sm" title={t("automations.removeStep")} onClick={() => remove(sel)}><Trash2 size={14} /></button>}
        <button className="icon-btn sm" title={t("common.close")} onClick={close}><X size={14} /></button>
      </div>
    </header>
  );
  if (sel === TRIGGER_ID) {
    return (
      <>
        {head(t("automations.trigger"), false)}
        <div className="ae-field"><span>{t("automations.schedule")}</span>
          <ScheduleFields schedule={a.schedule} onChange={(schedule) => patch({ schedule })} />
        </div>
        {a.schedule ? (
          <label className="ae-chip" data-on={a.enabled}>
            <input type="checkbox" checked={a.enabled} onChange={(e) => patch({ enabled: e.target.checked })} /> {t("automations.schedEnabled")}
          </label>
        ) : <p className="ae-insp-hint">{t("automations.triggerManualHint")}</p>}
        {a.schedule && findParams(a.nodes).length > 0 && <div className="ae-warn">{t("automations.paramsNoSchedule")}</div>}
        {a.nodes.some((n) => nodeTexts(n).some((x) => x.includes(MESSAGE))) && <div className="ae-warn">{t("automations.messageParam")}</div>}
        <div className="wf-insp-sec">
          <header className="ae-head"><h3>{t("automations.target")}</h3><TargetSwitch target={a.target} onChange={(target) => patch({ target })} /></header>
          <TargetFields target={a.target} conns={conns} onChange={(target) => patch({ target })} />
        </div>
      </>
    );
  }
  if (!n) return null;
  const name = (
    <label className="ae-field"><span>{t("automations.stepName")}</span>
      <input className="ae-input" value={n.name ?? ""} onChange={(e) => patchNode(n.id, { name: e.target.value || undefined })} />
    </label>
  );
  // how often a loop may run the node; the default is left unsaved
  const limit = (
    <>
      <label className="ae-field"><span>{t("automations.maxRuns")}</span>
        <div className="ae-unit">
          <select className="ae-input ae-select wf-lim-select" value={n.max_runs ?? MAX_RUNS}
            onChange={(e) => { const v = Number(e.target.value); patchNode(n.id, { max_runs: v === MAX_RUNS ? undefined : v }); }}>
            {Array.from({ length: 10 }, (_, i) => i + 1).map((v) => <option key={v} value={v}>{v}</option>)}
          </select>
          <span>{t("automations.maxRunsUnit")}</span>
        </div>
      </label>
      <p className="ae-insp-hint">{t("automations.maxRunsHint")}</p>
    </>
  );
  if (n.kind === "command") {
    return (
      <>
        {head(kindLabel(t, n.kind), true)}
        {name}
        <label className="ae-field"><span>{t("automations.commandLabel")}</span>
          <textarea className="ae-input ae-textarea mono" rows={4} spellCheck={false} autoFocus={!n.command} value={n.command}
            onChange={(e) => patchNode(n.id, { command: e.target.value })} />
        </label>
        <label className="ae-chip" data-on={n.continue_on_error}>
          <input type="checkbox" checked={n.continue_on_error} onChange={(e) => patchNode(n.id, { continue_on_error: e.target.checked })} />
          {t("automations.continueOnError")}
        </label>
        {n.command.includes(MESSAGE) && <div className="ae-warn">{t("automations.messageInCommandLong")}</div>}
        <p className="ae-insp-hint">{t("automations.commandHint")}</p>
        {limit}
        {runStep}
        {result}
      </>
    );
  }
  if (n.kind === "condition") {
    return (
      <>
        {head(kindLabel(t, n.kind), true)}
        {name}
        <label className="ae-field"><span>{t("automations.condTest")}</span>
          <select className="ae-input ae-select" value={n.test} onChange={(e) => patchNode(n.id, { test: e.target.value as CondTest })}>
            <option value="exit_ok">{t("automations.condExitOk")}</option>
            <option value="output_contains">{t("automations.condContains")}</option>
            <option value="agent">{t("automations.condAgent")}</option>
          </select>
        </label>
        {n.test === "output_contains" && (
          <label className="ae-field"><span>{t("automations.condValue")}</span>
            <input className="ae-input mono" autoFocus={!n.value} value={n.value ?? ""} onChange={(e) => patchNode(n.id, { value: e.target.value })} />
          </label>
        )}
        {n.test === "agent" && (
          <>
            <label className="ae-field"><span>{t("automations.condAgentQ")}</span>
              <textarea className="ae-input ae-textarea" rows={2} autoFocus={!n.value} placeholder={t("automations.condAgentPh")} value={n.value ?? ""}
                onChange={(e) => patchNode(n.id, { value: e.target.value })} />
            </label>
            <AccountPicker value={n} accounts={accounts} onChange={(r) => patchNode(n.id, r)} />
          </>
        )}
        <p className="ae-insp-hint">{t(n.test === "agent" ? "automations.condAgentHint" : "automations.condHint")}</p>
        {limit}
        {result}
      </>
    );
  }
  if (n.kind === "agent") {
    return (
      <>
        {head(kindLabel(t, n.kind), true)}
        {name}
        <label className="ae-field"><span>{t("automations.agentPrompt")}</span>
          <textarea className="ae-input ae-textarea" rows={5} autoFocus={!n.prompt} value={n.prompt} onChange={(e) => patchNode(n.id, { prompt: e.target.value })} />
        </label>
        <p className="ae-insp-hint">{t("automations.agentPromptHint")}</p>
        <AccountPicker value={n} accounts={accounts} onChange={(r) => patchNode(n.id, r)} />
        <label className="ae-field"><span>{t("automations.agentModel")}</span>
          <input className="ae-input mono" list="wf-models" placeholder={t("automations.agentModelPh")} value={n.model} spellCheck={false}
            onChange={(e) => patchNode(n.id, { model: e.target.value })} />
          <datalist id="wf-models">{["haiku", "sonnet", "opus"].map((m) => <option key={m} value={m} />)}</datalist>
        </label>
        <label className="ae-field"><span>{t("automations.agentPermission")}</span>
          <select className="ae-input ae-select" value={n.permission} onChange={(e) => patchNode(n.id, { permission: e.target.value })}>
            {["acceptEdits", "plan", "default", "bypassPermissions"].map((m) => <option key={m} value={m}>{t(`automations.perm_${m}`)}</option>)}
          </select>
        </label>
        {n.permission === "bypassPermissions" && <div className="ae-warn">{t("automations.permBypassWarn")}</div>}
        {a.target.kind === "ssh" && <p className="ae-insp-hint">{t("automations.agentSshHint")}</p>}
        <div className="wf-insp-sec">
          <header className="ae-head"><h3>{t("automations.conversation")}</h3></header>
          <label className="ae-chip" data-on={!!n.continue}>
            <input type="checkbox" checked={!!n.continue} onChange={(e) => patchNode(n.id, { continue: e.target.checked || undefined })} />
            {t("automations.agentContinue")}
          </label>
          {n.continue && (() => {
            const from = continuesFrom(a, n.id);
            if (!from) return null;
            const name = from.node.name || kindLabel(t, from.node.kind);
            return from.same
              ? <p className="ae-insp-hint">{t("automations.agentContinues", { name })}</p>
              : <div className="ae-warn">{t("automations.agentContinueOther", { name })}</div>;
          })()}
          <label className="ae-chip" data-on={!!n.fresh}>
            <input type="checkbox" checked={!!n.fresh} onChange={(e) => patchNode(n.id, { fresh: e.target.checked || undefined })} />
            {t("automations.agentFresh")}
          </label>
          <p className="ae-insp-hint">{t("automations.agentSessionHint")}</p>
        </div>
        {limit}
        {runStep}
        {result}
      </>
    );
  }
  if (n.kind === "notify") {
    return (
      <>
        {head(kindLabel(t, n.kind), true)}
        {name}
        <label className="ae-field"><span>{t("automations.notifyTitle")}</span>
          <input className="ae-input" autoFocus={!n.title} placeholder={a.name} value={n.title} onChange={(e) => patchNode(n.id, { title: e.target.value })} />
        </label>
        <label className="ae-field"><span>{t("automations.notifyBody")}</span>
          <textarea className="ae-input ae-textarea" rows={3} value={n.body} onChange={(e) => patchNode(n.id, { body: e.target.value })} />
        </label>
        <p className="ae-insp-hint">{t("automations.notifyHint")}</p>
        {limit}
        {runStep}
        {result}
      </>
    );
  }
  return null;
}

/** Text a search matches against, lower case. */
function searchText(t: TFn, n: WfNode) {
  return [n.name ?? "", kindLabel(t, n.kind), ...nodeTexts(n)].join("\n").toLowerCase();
}

function SearchBar({ q, setQ, count, idx, step, close }: {
  q: string; setQ: (q: string) => void; count: number; idx: number; step: (d: number) => void; close: () => void;
}) {
  const t = useT();
  return (
    <Panel position="top-left" className="wf-bar wf-search">
      <Search size={14} className="wf-search-ic" />
      <input autoFocus value={q} placeholder={t("automations.search")} aria-label={t("automations.search")} spellCheck={false}
        onChange={(e) => setQ(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape") close();
          else if (e.key === "Enter" || e.key === "ArrowDown") { e.preventDefault(); step(e.shiftKey ? -1 : 1); }
          else if (e.key === "ArrowUp") { e.preventDefault(); step(-1); }
        }} />
      {q && <span className="wf-search-n">{count ? t("automations.searchCount", { n: Math.max(idx, 0) + 1, total: count }) : t("automations.searchNone")}</span>}
      <button className="icon-btn sm" disabled={!count} onClick={() => step(-1)} aria-label="↑"><ChevronUp size={14} /></button>
      <button className="icon-btn sm" disabled={!count} onClick={() => step(1)} aria-label="↓"><ChevronDown size={14} /></button>
      <button className="icon-btn sm" title={t("common.close")} onClick={close}><X size={14} /></button>
    </Panel>
  );
}

function Flow({ a, setA, conns, sel, setSel, live, runBlock, busy, onRunStep }: {
  a: Automation;
  setA: (f: (a: Automation) => Automation) => void;
  conns: SshConn[];
  sel: string | null;
  setSel: (id: string | null) => void;
  live: Live;
  runBlock: string | null;
  busy: boolean;
  onRunStep: (id: string) => void;
}) {
  const t = useT();
  const rf = useReactFlow<FlowNode>();
  const wrap = useRef<HTMLDivElement>(null);
  const [measured, setMeasured] = useState<Record<string, { width: number; height: number }>>({});
  const [selEdges, setSelEdges] = useState<string[]>([]);
  const [tool, setTool] = useState<Tool>("select");
  /** the shape being drawn, until the pointer goes up */
  const [draft, setDraft] = useState<{ pts: [number, number][]; shape: WfDrawing } | null>(null);
  const drawing = tool !== "select" && tool !== "hand";
  const [minimap, setMinimap] = useState(false);
  const [addOpen, setAddOpen] = useState(false);
  const [search, setSearch] = useState<{ q: string; idx: number } | null>(null);
  const accounts = useProviders().list;
  const notes = useMemo(() => a.notes ?? [], [a.notes]);
  const drawings = useMemo(() => a.drawings ?? [], [a.drawings]);

  // ids that match the search, in canvas order (top to bottom, left to right)
  const hits = useMemo(() => {
    const q = search?.q.trim().toLowerCase();
    if (!q) return [];
    const items = [
      ...a.nodes.filter((n) => searchText(t, n).includes(q)).map((n) => ({ id: n.id, x: n.x, y: n.y })),
      ...notes.filter((n) => n.text.toLowerCase().includes(q)).map((n) => ({ id: NOTE + n.id, x: n.x, y: n.y })),
      ...drawings.filter((d) => d.text?.toLowerCase().includes(q)).map((d) => ({ id: DRAW + d.id, x: d.x, y: d.y })),
    ];
    return items.sort((p, r) => p.x - r.x || p.y - r.y);
  }, [search?.q, a.nodes, notes, drawings, t]);
  const searching = !!search?.q.trim();

  const setDrawing = (id: string, p: Partial<WfDrawing>) =>
    setA((cur) => ({ ...cur, drawings: (cur.drawings ?? []).map((d) => (d.id === id ? { ...d, ...p } : d)) }));
  const setNote = (id: string, p: Partial<WfNote>) =>
    setA((cur) => ({ ...cur, notes: (cur.notes ?? []).map((n) => (n.id === id ? { ...n, ...p } : n)) }));

  const nodes: FlowNode[] = useMemo(() => {
    const cls = (id: string, run?: NodeRun) => [
      run ? `wfs-${run.status}` : "",
      searching ? (hits.some((h) => h.id === id) ? "wf-hit" : "wf-dim") : "",
    ].join(" ").trim() || undefined;
    const drawNode = (d: WfDrawing, preview = false) => ({
      id: DRAW + d.id, type: "draw", position: { x: d.x, y: d.y }, width: d.w, height: d.h, zIndex: -1,
      selectable: !preview, draggable: !preview, selected: sel === DRAW + d.id, className: cls(DRAW + d.id) ?? (preview ? "wfd-draft" : undefined),
      data: { node: null, a, conns, drawing: d, onText: (id: string, text: string) => setDrawing(id, { text }) },
    });
    return [
      ...drawings.map((d) => drawNode(d)),
      ...(draft ? [drawNode(draft.shape, true)] : []),
      ...notes.map((n) => ({
        id: NOTE + n.id, type: "note", position: { x: n.x, y: n.y }, width: n.w, height: n.h, zIndex: -1,
        selected: sel === NOTE + n.id, className: cls(NOTE + n.id), data: { node: null, a, conns, note: n, onNote: (id: string, text: string) => setNote(id, { text }) },
      })),
      {
        id: TRIGGER_ID, type: "trigger", position: { x: 0, y: 0 }, draggable: false, deletable: false,
        selected: sel === TRIGGER_ID, measured: measured[TRIGGER_ID], className: searching ? "wf-dim" : undefined, data: { node: null, a, conns },
      },
      ...a.nodes.map((n) => {
        const run = nodeRun(live[n.id]);
        return {
          id: n.id, type: "step", position: { x: n.x, y: n.y }, selected: sel === n.id, measured: measured[n.id], className: cls(n.id, run),
          data: { node: n, a, conns, warn: nodeWarn(t, n), run, accounts: accounts ?? undefined },
        };
      }),
    ];
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [a, notes, drawings, draft, conns, sel, measured, t, live, hits, searching, accounts]);

  const edges: Edge[] = useMemo(() => a.edges.map((e) => {
    const id = edgeId(e);
    return {
      id, source: e.from, target: e.to, sourceHandle: e.branch ?? OUT, selected: selEdges.includes(id),
      className: e.branch === "fail" ? "wfe-fail" : undefined,
    };
  }), [a.edges, selEdges]);

  const removeNodes = (ids: string[]) => {
    const drop = new Set(ids.filter((id) => id !== TRIGGER_ID));
    if (!drop.size) return;
    setA((cur) => ({
      ...cur,
      nodes: cur.nodes.filter((n) => !drop.has(n.id)),
      edges: cur.edges.filter((e) => !drop.has(e.from) && !drop.has(e.to)),
      notes: (cur.notes ?? []).filter((n) => !drop.has(NOTE + n.id)),
      drawings: (cur.drawings ?? []).filter((d) => !drop.has(DRAW + d.id)),
    }));
    if (sel && drop.has(sel)) setSel(null);
  };

  const onNodesChange = (changes: NodeChangeset<FlowNode>) => {
    const moved: Record<string, { x: number; y: number }> = {};
    const dims: Record<string, { width: number; height: number }> = {};
    const removed: string[] = [];
    const resized: Record<string, { width: number; height: number }> = {};
    for (const c of changes.toArray()) {
      if (c.type === "position" && c.position) moved[c.id] = c.position;
      else if (c.type === "dimensions" && c.dimensions) (c.setAttributes ? resized : dims)[c.id] = c.dimensions;
      else if (c.type === "select" && c.selected) setSel(c.id);
      else if (c.type === "remove") removed.push(c.id);
    }
    if (Object.keys(dims).length) setMeasured((m) => ({ ...m, ...dims }));
    if (Object.keys(moved).length || Object.keys(resized).length) {
      setA((cur) => ({
        ...cur,
        nodes: cur.nodes.map((n) => (moved[n.id] ? { ...n, x: moved[n.id].x, y: moved[n.id].y } : n)),
        notes: cur.notes?.map((n) => {
          const m = moved[NOTE + n.id];
          const r = resized[NOTE + n.id];
          return m || r ? { ...n, ...(m ? { x: m.x, y: m.y } : {}), ...(r ? { w: r.width, h: r.height } : {}) } : n;
        }),
        drawings: cur.drawings?.map((d) => {
          const m = moved[DRAW + d.id];
          const r = resized[DRAW + d.id];
          return m || r ? { ...d, ...(m ? { x: m.x, y: m.y } : {}), ...(r ? { w: r.width, h: r.height } : {}) } : d;
        }),
      }));
    }
    if (removed.length) removeNodes(removed);
  };

  const onEdgesChange = (changes: EdgeChangeset<Edge>) => {
    const removed = new Set<string>();
    for (const c of changes.toArray()) {
      if (c.type === "select") setSelEdges((s) => (c.selected ? [...s.filter((x) => x !== c.id), c.id] : s.filter((x) => x !== c.id)));
      else if (c.type === "remove") removed.add(c.id);
    }
    if (removed.size) setA((cur) => ({ ...cur, edges: cur.edges.filter((e) => !removed.has(edgeId(e))) }));
  };

  const branchOf = (handle?: string | null): Branch | undefined => (handle && handle !== OUT ? (handle as Branch) : undefined);

  const validConnection = (c: Connection | Edge) =>
    c.target !== TRIGGER_ID && c.source !== c.target && !isDeco(c.source) && !isDeco(c.target);

  // one edge per output: connecting again replaces it
  const connect = (from: string, to: string, branch?: Branch) =>
    setA((cur) => ({
      ...cur,
      edges: [...cur.edges.filter((e) => !(e.from === from && e.branch === branch)), { from, to, ...(branch ? { branch } : {}) }],
    }));

  const onConnect = (c: Connection) => {
    if (validConnection(c)) connect(c.source, c.target, branchOf(c.sourceHandle));
  };

  // keep fitted nodes clear of the floating bars and, on wide canvases, the inspector
  const fit = (duration = 200) => {
    const wide = (wrap.current?.clientWidth ?? 0) > 640;
    rf.fitView({ duration, maxZoom: 1, padding: { top: 32, left: 32, bottom: 90, right: sel && wide ? 370 : 32 } });
  };

  const layout = () => {
    const heights = Object.fromEntries(Object.entries(measured).map(([k, v]) => [k, v.height]));
    setA((cur) => ({ ...cur, nodes: autoLayout(cur, heights) }));
    window.setTimeout(() => fit(250), 30);
  };

  /** Flow position of the visible canvas's centre. */
  const centre = () => {
    const r = wrap.current?.getBoundingClientRect();
    return r ? rf.screenToFlowPosition({ x: r.left + r.width / 2, y: r.top + r.height / 2 }) : { x: 0, y: 0 };
  };

  const addNote = () => {
    setAddOpen(false);
    const id = newId();
    const c = centre();
    let pos = { x: Math.round(c.x - 110), y: Math.round(c.y - 70) };
    // move up until it covers no step or other note
    const hit = (x: number, y: number, w: number, h: number) => x < pos.x + 220 && pos.x < x + w && y < pos.y + 140 && pos.y < y + h;
    const busyAt = () => hit(0, 0, 260, measured[TRIGGER_ID]?.height ?? DEFAULT_H)
      || a.nodes.some((n) => hit(n.x, n.y, 260, measured[n.id]?.height ?? DEFAULT_H))
      || notes.some((n) => hit(n.x, n.y, n.w, n.h));
    for (let i = 0; i < 30 && busyAt(); i++) pos = { ...pos, y: pos.y - 60 };
    setA((cur) => ({ ...cur, notes: [...(cur.notes ?? []), { id, ...pos, w: 220, h: 140, text: "" }] }));
    setSel(NOTE + id);
  };

  const add = (kind: "command" | "condition" | "notify" | "agent") => {
    setAddOpen(false);
    const id = newId();
    const base = kind === "command" ? { kind, command: "", continue_on_error: false }
      : kind === "notify" ? { kind, title: "", body: "" }
      : kind === "agent" ? { kind, prompt: "", model: "", permission: "acceptEdits" }
      : { kind, test: "exit_ok" as CondTest, value: "" };
    // continue from the selection, or from the trigger while nothing follows it
    const fromTrigger = sel === TRIGGER_ID || ((!sel || isDeco(sel)) && !a.edges.some((e) => e.from === TRIGGER_ID));
    const src = fromTrigger ? { id: TRIGGER_ID, x: 0, y: 0, kind: "trigger" } : a.nodes.find((n) => n.id === sel);
    let pos: { x: number; y: number };
    let link: { from: string; branch?: Branch } | null = null;
    if (src) {
      // continue from the selected node's first free output
      const outs: (Branch | undefined)[] = src.kind === "condition" ? ["yes", "no"] : [undefined];
      const slot = outs.findIndex((b) => !a.edges.some((e) => e.from === src.id && e.branch === b));
      pos = { x: src.x + GAP_X, y: src.y + Math.max(0, slot) * (DEFAULT_H + GAP_Y) };
      if (slot >= 0) link = { from: src.id, branch: outs[slot] };
    } else {
      const p = centre();
      pos = { x: p.x - 130, y: p.y - DEFAULT_H / 2 };
    }
    // step down until the spot is clear of other nodes
    while (a.nodes.some((m) => Math.abs(m.x - pos.x) < 200 && Math.abs(m.y - pos.y) < DEFAULT_H)) pos = { ...pos, y: pos.y + DEFAULT_H + GAP_Y };
    const node = { id, x: pos.x, y: pos.y, ...base } as WfNode;
    setA((cur) => ({
      ...cur,
      nodes: [...cur.nodes, node],
      edges: link ? [...cur.edges, { from: link.from, to: id, ...(link.branch ? { branch: link.branch } : {}) }] : cur.edges,
    }));
    setSel(id);
    // bring the new node into view when it lands outside it
    const r = wrap.current?.getBoundingClientRect();
    if (r) {
      const { x, y, zoom } = rf.getViewport();
      const sx = pos.x * zoom + x;
      const sy = pos.y * zoom + y;
      // wide: the inspector covers the right side; narrow: it is a sheet over the lower half
      const narrow = r.width <= 640;
      const visW = narrow ? r.width : r.width - 340;
      const visH = narrow ? r.height * 0.5 : r.height - 80;
      if (sx < 0 || sy < 0 || sx + 260 * zoom > visW || sy + DEFAULT_H * zoom > visH) {
        rf.setCenter(pos.x + 130, pos.y + DEFAULT_H / 2 + (narrow ? (r.height * 0.25) / zoom : 0), { zoom, duration: 250 });
      }
    }
  };

  // close the add menu on an outside click
  useEffect(() => {
    if (!addOpen) return;
    const off = () => setAddOpen(false);
    window.addEventListener("pointerdown", off);
    return () => window.removeEventListener("pointerdown", off);
  }, [addOpen]);

  const fitRef = useRef(fit);
  fitRef.current = fit;

  // ---- drawing: a layer over the canvas takes the pointer while a drawing tool is on ----
  const flowAt = (e: React.PointerEvent): [number, number] => {
    const p = rf.screenToFlowPosition({ x: e.clientX, y: e.clientY });
    return [Math.round(p.x * 10) / 10, Math.round(p.y * 10) / 10];
  };
  const drawDown = (e: React.PointerEvent) => {
    if (e.button !== 0 || !drawing) return;
    const p = flowAt(e);
    if (tool === "text") {
      const id = newId();
      setA((cur) => ({ ...cur, drawings: [...(cur.drawings ?? []), { id, kind: "text", x: p[0], y: p[1] - 14, w: 180, h: 32, text: "" }] }));
      setSel(DRAW + id);
      setTool("select");
      return;
    }
    e.currentTarget.setPointerCapture(e.pointerId);
    setDraft({ pts: [p], shape: shapeFrom(tool as DrawKind, "draft", [p, p]) });
  };
  const drawMove = (e: React.PointerEvent) => {
    if (!draft) return;
    const p = flowAt(e);
    const last = draft.pts[draft.pts.length - 1];
    // pencil keeps every point a little apart; shapes only need the start and the pointer
    const min = 2 / rf.getViewport().zoom;
    const pts: [number, number][] = tool === "pen"
      ? (Math.hypot(p[0] - last[0], p[1] - last[1]) < min ? draft.pts : [...draft.pts, p])
      : [draft.pts[0], p];
    setDraft({ pts, shape: shapeFrom(tool as DrawKind, "draft", pts.length > 1 ? pts : [pts[0], pts[0]]) });
  };
  const drawUp = () => {
    if (!draft) return;
    const { shape } = draft;
    setDraft(null);
    // a click without a drag draws nothing
    if (Math.max(shape.w, shape.h) < 4) return;
    const id = newId();
    setA((cur) => ({ ...cur, drawings: [...(cur.drawings ?? []), { ...shape, id }] }));
    if (tool !== "pen") { setTool("select"); setSel(DRAW + id); }
  };

  // Escape leaves a drawing tool
  useEffect(() => {
    if (!drawing) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") { setDraft(null); setTool("select"); } };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [drawing]);

  // a text left empty goes away once it is no longer selected
  const prevSel = useRef<string | null>(null);
  useEffect(() => {
    const was = prevSel.current;
    prevSel.current = sel;
    if (!was?.startsWith(DRAW) || was === sel) return;
    const id = was.slice(DRAW.length);
    setA((cur) => {
      const d = cur.drawings?.find((x) => x.id === id);
      return d?.kind === "text" && !d.text?.trim() ? { ...cur, drawings: cur.drawings!.filter((x) => x.id !== id) } : cur;
    });
  }, [sel, setA]);

  const stepSearch = (d: number) => {
    if (!search || !hits.length) return;
    // idx -1: nothing visited yet, so either direction starts at an end
    const idx = search.idx < 0 ? (d > 0 ? 0 : hits.length - 1) : (search.idx + d + hits.length) % hits.length;
    setSearch({ ...search, idx });
    const h = hits[idx];
    setSel(h.id);
    rf.setCenter(h.x + 130, h.y + DEFAULT_H / 2, { zoom: Math.max(rf.getViewport().zoom, 0.8), duration: 250 });
  };

  // ⌘F / Ctrl+F opens the search while the editor is on screen
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.key.toLowerCase() !== "f" || !wrap.current?.offsetParent) return;
      e.preventDefault();
      setSearch((s) => s ?? { q: "", idx: -1 });
      window.setTimeout(() => wrap.current?.querySelector<HTMLInputElement>(".wf-search input")?.select(), 0);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  // refit when the main area is resized (side panels toggled)
  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    let width = el.clientWidth;
    let frame = 0;
    const ro = new ResizeObserver(() => {
      if (el.clientWidth === width) return;
      width = el.clientWidth;
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => fitRef.current(0));
    });
    ro.observe(el);
    return () => { ro.disconnect(); cancelAnimationFrame(frame); };
  }, []);

  return (
    <div ref={wrap} className="wf-canvas" data-tool={tool} data-insp={sel && !isDeco(sel) ? "" : undefined}>
      <ReactFlow<FlowNode>
        nodes={nodes}
        edges={edges}
        nodeTypes={nodeTypes}
        edgeTypes={edgeTypes}
        onNodesChange={onNodesChange}
        onEdgesChange={onEdgesChange}
        onConnect={onConnect}
        isValidConnection={validConnection}
        onPaneClick={() => setSel(null)}
        connectionRadius={36}
        deleteKeyCode={["Backspace", "Delete"]}
        multiSelectionKeyCode={null}
        panOnDrag={tool === "hand" ? true : [1, 2]}
        selectionOnDrag={false}
        panOnScroll
        zoomOnDoubleClick={false}
        minZoom={0.2}
        maxZoom={1.5}
        fitView
        fitViewOptions={{ maxZoom: 1, padding: { top: 32, left: 32, bottom: 90, right: 32 } }}
        proOptions={{ hideAttribution: true }}
      >
        <Background variant={BackgroundVariant.Dots} gap={22} size={1.3} className="ae-flow-bg" />
        {drawing && (
          <div className="wf-draw-layer" data-kind={tool} onPointerDown={drawDown} onPointerMove={drawMove} onPointerUp={drawUp} onPointerCancel={drawUp} />
        )}
        {minimap && <MiniMap pannable zoomable position="bottom-left" className="wf-minimap" />}
        <ZoomBar minimap={minimap} setMinimap={setMinimap} onLayout={layout} onFit={() => fit()} />
        {search
          ? <SearchBar q={search.q} setQ={(q) => setSearch({ q, idx: -1 })} count={hits.length} idx={search.idx} step={stepSearch} close={() => setSearch(null)} />
          : (
            <Panel position="top-left" className="wf-bar wf-search-btn">
              <button className="icon-btn sm" title={`${t("automations.search")} (⌘F)`} onClick={() => setSearch({ q: "", idx: -1 })}><Search size={15} /></button>
            </Panel>
          )}
        <Panel position="bottom-center" className="wf-bar wf-tools">
          <button className={`icon-btn ${tool === "select" ? "on" : ""}`} title={t("automations.toolSelect")} aria-pressed={tool === "select"} onClick={() => setTool("select")}><MousePointer2 size={16} /></button>
          <button className={`icon-btn ${tool === "hand" ? "on" : ""}`} title={t("automations.toolHand")} aria-pressed={tool === "hand"} onClick={() => setTool("hand")}><Hand size={16} /></button>
          <span className="wf-sep" />
          {DRAW_TOOLS.map(({ kind, icon: Icon, key }) => (
            <button key={kind} className={`icon-btn wf-drawtool ${tool === kind ? "on" : ""}`} title={t(`automations.${key}`)} aria-pressed={tool === kind}
              onClick={() => setTool(tool === kind ? "select" : kind)}><Icon size={16} /></button>
          ))}
          <span className="wf-sep" />
          <div className="wf-add-wrap" onPointerDown={(e) => e.stopPropagation()}>
            <button className="btn primary wf-add" onClick={() => setAddOpen(!addOpen)} aria-expanded={addOpen}><Plus size={15} /> <span>{t("automations.addNode")}</span></button>
            {addOpen && (
              <div className="wf-menu" role="menu">
                <button role="menuitem" onClick={() => add("command")}><SquareTerminal size={15} /><span><b>{t("automations.kind_command")}</b><small>{t("automations.kindDesc_command")}</small></span></button>
                <button role="menuitem" onClick={() => add("agent")}><Sparkles size={15} /><span><b>{t("automations.kind_agent")}</b><small>{t("automations.kindDesc_agent")}</small></span></button>
                <button role="menuitem" onClick={() => add("condition")}><GitBranch size={15} /><span><b>{t("automations.kind_condition")}</b><small>{t("automations.kindDesc_condition")}</small></span></button>
                <button role="menuitem" onClick={() => add("notify")}><Bell size={15} /><span><b>{t("automations.kind_notify")}</b><small>{t("automations.kindDesc_notify")}</small></span></button>
                <button role="menuitem" onClick={addNote}><StickyNote size={15} /><span><b>{t("automations.kind_note")}</b><small>{t("automations.kindDesc_note")}</small></span></button>
              </div>
            )}
          </div>
        </Panel>
        {sel && !isDeco(sel) && (
          <Panel position="top-right" className="ae-card wf-insp">
            <Inspector sel={sel} a={a} conns={conns} accounts={accounts} run={nodeRun(live[sel])} runBlock={runBlock} busy={busy} onRunStep={onRunStep}
              patch={(p) => setA((cur) => ({ ...cur, ...p }))}
              patchNode={(id, p) => setA((cur) => ({ ...cur, nodes: cur.nodes.map((n) => (n.id === id ? { ...n, ...p } as WfNode : n)) }))}
              remove={(id) => removeNodes([id])}
              close={() => setSel(null)} />
          </Panel>
        )}
      </ReactFlow>
    </div>
  );
}

/** Full-screen workflow editor for one automation. */
export default function WorkflowEditor({ initial, conns, onSave, onCancel }: {
  initial: Automation;
  conns: SshConn[];
  onSave: (a: Automation) => void;
  onCancel: () => void;
}) {
  const t = useT();
  const [a, setAState] = useState<Automation>(initial);
  const [sel, setSel] = useState<string | null>(null);
  const [test, setTest] = useState<TestRun | null>(null);
  const [asking, setAsking] = useState<{ node?: string; names: string[] } | null>(null);
  const testId = useRef<string | null>(null);
  const issue = problem(t, a);
  const runBlock = problem(t, a, true);
  const busy = !!test && !test.done;

  const prepared = (): Automation => {
    const params = findParams(a.nodes);
    return {
      ...a, name: a.name.trim(), description: a.description?.trim() || undefined,
      params: params.length ? params : undefined,
      enabled: a.schedule ? a.enabled : false,
      notes: a.notes?.length ? a.notes : undefined,
      drawings: a.drawings?.length ? a.drawings.filter((d) => d.kind !== "text" || d.text?.trim()) : undefined,
    };
  };
  const save = () => onSave(prepared());

  // live output of the editor's own test run
  useEffect(() => {
    let alive = true;
    let off: (() => void) | undefined;
    listen<Progress>("automation-progress", ({ payload: p }) => {
      if (p.run_id !== testId.current) return;
      setTest((cur) => {
        if (!cur || cur.id !== p.run_id || cur.done) return cur;
        const byHost = { ...(cur.live[p.node_id] ?? {}) };
        const prev = byHost[p.host]?.output ?? "";
        byHost[p.host] = { status: p.status, output: p.chunk ? prev + p.chunk : prev };
        return { ...cur, live: { ...cur.live, [p.node_id]: byHost } };
      });
    }).then((u) => (alive ? (off = u) : u()));
    return () => { alive = false; off?.(); };
  }, []);

  /** Whole flow, or one step; asks for `{{params}}` first. */
  const startTest = (node?: string, params?: Record<string, string>) => {
    const scope = node ? a.nodes.filter((n) => n.id === node) : a.nodes;
    const names = findParams(scope);
    if (names.length && !params) { setAsking({ node, names }); return; }
    const id = crypto.randomUUID();
    testId.current = id;
    setTest({ id, node, live: {}, done: false });
    invoke<RunResult>("automation_test", { draft: prepared(), nodeId: node ?? null, params: params ?? {}, runId: id })
      .then((r) => setTest((cur) => (cur?.id === id ? { ...cur, live: liveFromRun(r), done: true } : cur)))
      .catch((e) => setTest((cur) => (cur?.id === id ? { ...cur, done: true, error: String(e) } : cur)));
  };
  const stopTest = () => { if (test) invoke("automation_cancel", { runId: test.id }).catch(() => {}); };

  return (
    <div className="wf">
      <header className="wf-top">
        <button className="icon-btn" title={t("common.cancel")} onClick={onCancel}><ArrowLeft size={16} /></button>
        <div className="wf-titles">
          <input className="wf-name" placeholder={t("automations.name")} autoFocus={!a.name} value={a.name}
            onChange={(e) => setAState((cur) => ({ ...cur, name: e.target.value }))} />
          <input className="wf-desc" placeholder={t("automations.description")} value={a.description ?? ""}
            onChange={(e) => setAState((cur) => ({ ...cur, description: e.target.value }))} />
        </div>
        <span className="grow" />
        {test?.error
          ? <span className="wf-issue wf-err" title={test.error}>{t("automations.runError", { error: test.error })}</span>
          : issue && <span className="wf-issue">{issue}</span>}
        {test?.done && (
          <button className="icon-btn" title={t("automations.clearRun")} onClick={() => { testId.current = null; setTest(null); }}><Eraser size={15} /></button>
        )}
        {busy
          ? <button className="btn" onClick={stopTest}><Square size={13} /> {t("common.stop")}</button>
          : (
            <button className="btn" disabled={!!runBlock} title={runBlock ?? t("automations.testRunHint")} onClick={() => startTest()}>
              <Play size={14} /> {t("automations.testRun")}
            </button>
          )}
        <span className="wf-sep" />
        <button className="btn" onClick={onCancel}>{t("common.cancel")}</button>
        <button className="btn primary" disabled={!!issue} title={issue ?? undefined} onClick={save}>{t("common.save")}</button>
      </header>
      <ReactFlowProvider>
        <Flow a={a} setA={setAState} conns={conns} sel={sel} setSel={setSel} live={test?.live ?? {}}
          runBlock={runBlock} busy={busy} onRunStep={(id) => startTest(id)} />
      </ReactFlowProvider>
      {asking && (
        <ParamDialog names={asking.names} title={a.name || t("automations.testRun")}
          onSubmit={(v) => { const node = asking.node; setAsking(null); startTest(node, v); }} onClose={() => setAsking(null)} />
      )}
    </div>
  );
}
