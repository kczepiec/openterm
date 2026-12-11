import { useState } from "react";
import { useT } from "../i18n";
import type { TFn } from "../i18n";

/** v1 step; templates and old saved data are written this way and migrated into nodes. */
export interface Step { name?: string; command: string; continue_on_error: boolean; timeout_secs?: number }
export type Target = { kind: "local"; cwd?: string } | { kind: "ssh"; conns: string[] };
export type Schedule = { kind: "interval"; minutes: number } | { kind: "daily"; time: string };

export type CondTest = "exit_ok" | "output_contains" | "agent";
/** Provider kind an agent picks an account from (see Providers.tsx). */
export type AgentKind = "claude" | "codex";
/** Filled in by the runner, never asked for: the previous step's output. */
export const PREV_OUTPUT = "{{prev.output}}";
export type NodeKind =
  | { kind: "command"; command: string; continue_on_error: boolean; timeout_secs?: number }
  | { kind: "condition"; test: CondTest; value?: string; provider?: string; agent_kind?: AgentKind }
  /** `continue`: resume the conversation of the most recent Agent node of this run on the same account and kind;
   *  `fresh`: in an agent's thread, start a new conversation on every message. */
  | { kind: "agent"; prompt: string; model: string; permission: string; timeout_secs?: number; provider?: string; agent_kind?: AgentKind; continue?: boolean; fresh?: boolean }
  | { kind: "notify"; title: string; body: string };
/** `max_runs`: how often a loop may run the node in one run (1–10, default `MAX_RUNS`). */
export type WfNode = { id: string; name?: string; x: number; y: number; max_runs?: number } & NodeKind;
export type Branch = "yes" | "no" | "fail";
/** `from` is a node id or "trigger"; no branch = the success path. */
export interface WfEdge { from: string; to: string; branch?: Branch }
export interface WfNote { id: string; x: number; y: number; w: number; h: number; text: string }
export type DrawKind = "pen" | "rect" | "ellipse" | "arrow" | "text";
/** A canvas drawing; `points` (pen, arrow) are relative to x, y. Never run. */
export interface WfDrawing { id: string; kind: DrawKind; x: number; y: number; w: number; h: number; points?: [number, number][]; text?: string }

export interface Automation {
  id: string; name: string; description?: string; target: Target;
  schedule?: Schedule; enabled: boolean; params?: string[];
  nodes: WfNode[]; edges: WfEdge[]; notes?: WfNote[]; drawings?: WfDrawing[];
  /** v1 only */
  steps?: Step[];
}
export interface SshConn { id: string; name: string; host: string; user?: string; port?: number }

export const TRIGGER_ID = "trigger";
/** A node's run limit when it sets none (as automations.rs). */
export const MAX_RUNS = 3;
/** Filled in from the thread when the automation is an agent's loop rules. */
export const MESSAGE = "{{message}}";
/** Horizontal distance between nodes laid out in a row. */
export const GAP_X = 340;

/** Same as the backend: a v1 step list becomes a left-to-right chain of command nodes. */
export function migrate(a: Automation): Automation {
  const { steps, ...rest } = a;
  if (a.nodes?.length || !steps?.length) return { ...rest, nodes: a.nodes ?? [], edges: a.edges ?? [] };
  const nodes: WfNode[] = steps.map((s, i) => ({
    id: `n${i + 1}`, name: s.name, x: (i + 1) * GAP_X, y: 0,
    kind: "command", command: s.command, continue_on_error: s.continue_on_error, timeout_secs: s.timeout_secs,
  }));
  const edges: WfEdge[] = nodes.map((n, i) => ({ from: i === 0 ? TRIGGER_ID : nodes[i - 1].id, to: n.id }));
  return { ...rest, nodes, edges };
}

/** Text of a node that can hold {{params}}. */
export function nodeTexts(n: WfNode): string[] {
  switch (n.kind) {
    case "command": return [n.command];
    case "condition": return [n.value ?? ""];
    case "agent": return [n.prompt];
    case "notify": return [n.title, n.body];
  }
}

const PLACEHOLDER_RE = /\{\{([^{}\s]+)\}\}/g;

/** Params a run asks for. Never `message`: it is reserved (the thread's message, empty on other runs). */
export function findParams(nodes: WfNode[]): string[] {
  const set = new Set<string>();
  for (const n of nodes) for (const text of nodeTexts(n)) for (const m of text.matchAll(PLACEHOLDER_RE)) if (!m[1].startsWith("prev.") && m[1] !== "message") set.add(m[1]);
  return [...set];
}

/** Command nodes in order when the flow is one straight chain of commands, else null. */
export function linearCommands(a: Automation): string[] | null {
  if (a.edges.some((e) => e.branch)) return null;
  const out: string[] = [];
  const seen = new Set<string>();
  let cur = a.edges.find((e) => e.from === TRIGGER_ID)?.to;
  while (cur && !seen.has(cur)) {
    seen.add(cur);
    const n = a.nodes.find((x) => x.id === cur);
    if (!n || n.kind !== "command") return null;
    out.push(n.command);
    const id: string = cur;
    cur = a.edges.find((e) => e.from === id)?.to;
  }
  return out.length && seen.size === a.nodes.length ? out : null;
}

export function fill(cmd: string, values: Record<string, string>) {
  return cmd.replace(PLACEHOLDER_RE, (_, k) => values[k] ?? "");
}

export function scheduleText(t: TFn, s?: Schedule) {
  if (!s) return "";
  return s.kind === "interval" ? t("automations.schedInterval", { minutes: s.minutes }) : t("automations.schedDaily", { time: s.time });
}

export function targetText(t: TFn, tg: Target, conns: SshConn[]) {
  if (tg.kind === "local") return t("automations.local");
  if (tg.conns.length === 1) return conns.find((c) => c.id === tg.conns[0])?.name ?? t("automations.servers", { count: 1 });
  return t("automations.servers", { count: tg.conns.length });
}

/** Local/SSH switch; shared by the form and the canvas inspector. */
export function TargetSwitch({ target, onChange }: { target: Target; onChange: (t: Target) => void }) {
  const t = useT();
  return (
    <div className="seg compact">
      <button className={target.kind === "local" ? "on" : ""} onClick={() => onChange({ kind: "local" })}>{t("automations.local")}</button>
      <button className={target.kind === "ssh" ? "on" : ""} onClick={() => onChange({ kind: "ssh", conns: [] })}>{t("automations.sshServers")}</button>
    </div>
  );
}

/** Fields of the chosen target: working directory or SSH servers. */
export function TargetFields({ target, conns, onChange }: { target: Target; conns: SshConn[]; onChange: (t: Target) => void }) {
  const t = useT();
  return (
    <>
      {target.kind === "local" ? (
        <label className="ae-field"><span>{t("automations.cwd")}</span>
          <input className="ae-input mono" placeholder="~/Projects/app" value={target.cwd ?? ""}
            onChange={(e) => onChange({ kind: "local", cwd: e.target.value || undefined })} />
        </label>
      ) : conns.length === 0 ? (
        <div className="ae-empty">{t("automations.noConns")}</div>
      ) : (
        <div className="ae-conns">
          {conns.map((c) => {
            const on = target.conns.includes(c.id);
            return (
              <label key={c.id} className="ae-conn" data-on={on}>
                <input type="checkbox" checked={on}
                  onChange={(e) => onChange({ kind: "ssh", conns: e.target.checked ? [...target.conns, c.id] : target.conns.filter((x) => x !== c.id) })} />
                <span className="ae-conn-text"><b>{c.name}</b><small className="mono">{c.user ? `${c.user}@` : ""}{c.host}</small></span>
              </label>
            );
          })}
        </div>
      )}
    </>
  );
}

/** Schedule kind select plus its value field; shared by the form and the canvas inspector. */
export function ScheduleFields({ schedule, onChange }: { schedule?: Schedule; onChange: (s?: Schedule) => void }) {
  const t = useT();
  return (
    <div className="ae-sched">
      <select className="ae-input ae-select" value={schedule?.kind ?? "none"} onChange={(e) => {
        const k = e.target.value;
        onChange(k === "interval" ? { kind: "interval", minutes: 60 } : k === "daily" ? { kind: "daily", time: "03:00" } : undefined);
      }}>
        <option value="none">{t("automations.schedNone")}</option>
        <option value="interval">{t("automations.schedEveryN")}</option>
        <option value="daily">{t("automations.schedDailyAt")}</option>
      </select>
      {schedule?.kind === "interval" && (
        <div className="ae-unit">
          <input type="number" min={1} className="ae-input" value={schedule.minutes}
            onChange={(e) => onChange({ kind: "interval", minutes: Math.max(0, Number(e.target.value) || 0) })} />
          <span>{t("automations.minutesUnit")}</span>
        </div>
      )}
      {schedule?.kind === "daily" && (
        <input type="time" className="ae-input ae-time" value={schedule.time} onChange={(e) => onChange({ kind: "daily", time: e.target.value })} />
      )}
    </div>
  );
}

/** Asks for `{{name}}` values before a run. */
export function ParamDialog({ names, title, onSubmit, onClose }: {
  names: string[]; title: string; onSubmit: (v: Record<string, string>) => void; onClose: () => void;
}) {
  const t = useT();
  const [values, setValues] = useState<Record<string, string>>({});
  const missing = names.some((n) => !values[n]?.trim());
  return (
    <div className="overlay" onMouseDown={onClose}>
      <form className="palette run-dialog" onMouseDown={(e) => e.stopPropagation()}
        onSubmit={(e) => { e.preventDefault(); if (!missing) onSubmit(values); }}
        onKeyDown={(e) => e.key === "Escape" && onClose()}>
        <div className="run-head">{title}</div>
        {names.map((n, i) => (
          <label key={n} className="run-field">
            <span>{n}</span>
            <input autoFocus={i === 0} className="mono" value={values[n] ?? ""} onChange={(e) => setValues({ ...values, [n]: e.target.value })} />
          </label>
        ))}
        <div className="form-actions">
          <button className="btn" type="button" onClick={onClose}>{t("common.cancel")}</button>
          <button className="btn primary" type="submit" disabled={missing}>{t("common.run")}</button>
        </div>
      </form>
    </div>
  );
}
