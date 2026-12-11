import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  Check, ChevronDown, ChevronRight, Clock, Loader2, Pencil, Play, Plus, Square,
  Terminal, Trash2, Workflow, X, FileText,
} from "lucide-react";
import { locale, useT } from "../i18n";
import type { TFn } from "../i18n";
import { fill, findParams, linearCommands, MAX_RUNS, migrate, ParamDialog, scheduleText, targetText } from "./automationShared";
import type { Automation, SshConn, Step } from "./automationShared";
import WorkflowEditor from "./AutomationCanvas";
import "./AutomationsView.css";

/** `run_no`: which run of its node this is, in a flow with loops. */
interface StepRun { node_id?: string; name: string; command: string; status: string; exit_code?: number | null; output: string; duration_ms: number; run_no?: number }
interface HostRun { target: string; steps: StepRun[] }
interface Run {
  id: string; automation_id: string; automation_name: string; trigger: string;
  started: number; finished?: number | null; status: string; hosts: HostRun[];
}

type Template = Omit<Automation, "id" | "nodes" | "edges"> & { steps: Step[] };
const TEMPLATES: { label: string; make: (t: TFn) => Template }[] = [
  {
    label: "automations.tplDeploy",
    make: (t) => ({
      name: t("automations.tplDeploy"), description: t("automations.tplDeployDesc"), enabled: false,
      target: { kind: "ssh", conns: [] },
      steps: [
        { name: t("automations.tplDeployPull"), command: "git pull", continue_on_error: false },
        { name: t("automations.tplDeployImages"), command: "docker compose pull", continue_on_error: false },
        { name: t("automations.tplDeployUp"), command: "docker compose up -d", continue_on_error: false },
        { name: t("automations.tplDeployPrune"), command: "docker image prune -f", continue_on_error: true },
      ],
    }),
  },
  {
    label: "automations.tplApt",
    make: (t) => ({
      name: t("automations.tplAptName"), description: t("automations.tplAptDesc"), enabled: false,
      target: { kind: "ssh", conns: [] },
      steps: [
        { name: "apt update", command: "sudo apt update", continue_on_error: false },
        { name: "apt upgrade", command: "sudo apt -y upgrade", continue_on_error: false },
      ],
    }),
  },
  {
    label: "automations.tplBackup",
    make: (t) => {
      const dir = t("automations.tplBackupParam");
      return {
        name: t("automations.tplBackup"), description: t("automations.tplBackupDesc"), enabled: false,
        target: { kind: "local" }, params: [dir],
        steps: [
          { name: t("automations.tplBackupMkdir"), command: "mkdir -p ~/backups", continue_on_error: false },
          { name: t("automations.tplBackupPack"), command: `tar czf ~/backups/{{${dir}}}-$(date +%F).tar.gz {{${dir}}}`, continue_on_error: false },
        ],
      };
    },
  },
  {
    label: "automations.tplGit",
    make: (t) => ({
      name: t("automations.tplGit"), enabled: false, target: { kind: "local" },
      steps: [{ name: t("automations.tplGitStep"), command: 'for d in ~/Projects/*/; do git -C "$d" pull --ff-only; done', continue_on_error: true }],
    }),
  },
  {
    label: "automations.tplDocker",
    make: (t) => ({
      name: t("automations.tplDocker"), enabled: false, target: { kind: "local" },
      steps: [
        { name: t("automations.tplDockerUsage"), command: "docker system df", continue_on_error: true },
        { name: t("automations.tplDockerPrune"), command: "docker image prune -f", continue_on_error: false },
      ],
    }),
  },
];

const q = (s: string) => `'${s.replace(/'/g, `'\\''`)}'`;

const fmtTime = (ts: number) => new Date(ts * 1000).toLocaleString(locale(), { dateStyle: "short", timeStyle: "short" });
const fmtDur = (ms: number) => (ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(1)} s`);
const STATUS_KEY: Record<string, string> = { running: "automations.statusRunning", ok: "automations.statusOk", failed: "automations.statusFailed", cancelled: "automations.statusCancelled" };
const TRIGGER_KEY: Record<string, string> = { manual: "automations.trigManual", schedule: "automations.trigSchedule", chat: "automations.trigChat" };
const statusText = (t: TFn, s: string) => (STATUS_KEY[s] ? t(STATUS_KEY[s]) : s);
const triggerText = (t: TFn, s: string) => (s === "mcp" ? "MCP" : TRIGGER_KEY[s] ? t(TRIGGER_KEY[s]) : s);

function newId() {
  return crypto.randomUUID();
}

function StepIcon({ status }: { status: string }) {
  const t = useT();
  if (status === "running") return <Loader2 size={14} className="auto-spin" />;
  if (status === "ok") return <Check size={14} className="auto-ok" />;
  if (status === "failed") return <X size={14} className="auto-bad" />;
  return <span className="auto-dot" title={status === "skipped" ? t("automations.stepSkipped") : t("automations.stepPending")} />;
}

/** `limit`: the node's run limit, when its automation still has it. */
function StepRow({ s, limit }: { s: StepRun; limit?: number }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const pre = useRef<HTMLPreElement>(null);
  useEffect(() => {
    if (open && pre.current) pre.current.scrollTop = pre.current.scrollHeight;
  }, [open, s.output]);
  return (
    <div className={`auto-step ${s.status}`}>
      <button className="auto-step-head" onClick={() => setOpen(!open)}>
        <StepIcon status={s.status} />
        <span className="auto-step-name">{s.name}{s.run_no && s.run_no > 1 ? ` (${limit ? `${s.run_no}/${limit}` : s.run_no})` : ""}</span>
        <code className="auto-step-cmd mono">{s.command}</code>
        {s.status !== "pending" && s.status !== "running" && s.status !== "skipped" && <span className="dim small">{fmtDur(s.duration_ms)}</span>}
        {s.exit_code != null && s.exit_code !== 0 && <span className="tag danger">exit {s.exit_code}</span>}
        {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
      </button>
      {open && <pre ref={pre} className="auto-output mono">{s.output || t("automations.noResult")}</pre>}
    </div>
  );
}

function RunPanel({ run, auto, onCancel }: { run: Run; auto?: Automation; onCancel?: () => void }) {
  const t = useT();
  return (
    <div className="card auto-run">
      <div className="card-head">
        <strong>{run.automation_name}</strong>
        <span className={`badge ${run.status === "ok" ? "ok" : ""} auto-st-${run.status}`}>{statusText(t, run.status)}</span>
        <span className="dim small">{triggerText(t, run.trigger)} · {fmtTime(run.started)}</span>
        <span className="grow" />
        {run.status === "running" && onCancel && (
          <button className="btn sm" onClick={onCancel}><Square size={12} /> {t("common.cancel")}</button>
        )}
      </div>
      <div className="auto-hosts">
        {run.hosts.map((h) => (
          <div key={h.target} className="auto-host">
            <div className="auto-host-name">{h.target}</div>
            {h.steps.map((s, i) => {
              const n = auto?.nodes.find((x) => x.id === s.node_id);
              return <StepRow key={i} s={s} limit={n ? n.max_runs ?? MAX_RUNS : undefined} />;
            })}
          </div>
        ))}
      </div>
    </div>
  );
}

export default function AutomationsView({ onCommand }: { onCommand: (command: string, title: string) => void }) {
  const t = useT();
  const [list, setList] = useState<Automation[]>([]);
  const [conns, setConns] = useState<SshConn[]>([]);
  const [runs, setRuns] = useState<Run[]>([]);
  const [tab, setTab] = useState<"list" | "history">("list");
  const [editing, setEditing] = useState<Automation | null>(null);
  const [asking, setAsking] = useState<{ a: Automation; terminal: boolean } | null>(null);
  const [confirmDel, setConfirmDel] = useState<string | null>(null);
  const [showTemplates, setShowTemplates] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);
  const [error, setError] = useState("");
  const timer = useRef<number | null>(null);

  const fail = (e: unknown) => setError(String(e));

  const refreshRuns = useCallback(() => {
    invoke<Run[]>("automation_runs", { limit: 100 }).then(setRuns).catch(fail);
  }, []);

  // throttled: progress events can arrive many times per second
  const scheduleRefresh = useCallback(() => {
    if (timer.current != null) return;
    timer.current = window.setTimeout(() => { timer.current = null; refreshRuns(); }, 300);
  }, [refreshRuns]);

  useEffect(() => {
    invoke<Automation[]>("automations_get").then((l) => setList(l.map(migrate))).catch(fail);
    invoke<SshConn[]>("ssh_conns_get").then(setConns).catch(() => setConns([]));
    refreshRuns();
    let alive = true;
    const unlisten: (() => void)[] = [];
    listen("automation-progress", scheduleRefresh).then((u) => (alive ? unlisten.push(u) : u()));
    listen("automation-finished", refreshRuns).then((u) => (alive ? unlisten.push(u) : u()));
    return () => {
      alive = false;
      unlisten.forEach((u) => u());
      if (timer.current != null) clearTimeout(timer.current);
    };
  }, [refreshRuns, scheduleRefresh]);

  const persist = (next: Automation[]) => {
    setList(next);
    invoke("automations_set", { list: next }).catch(fail);
  };

  const running = runs.filter((r) => r.status === "running");
  const lastRun = (id: string) => runs.find((r) => r.automation_id === id);

  const run = (a: Automation, params: Record<string, string>) => {
    setError("");
    invoke<string>("automation_run", { id: a.id, params })
      .then(() => { setTab("list"); refreshRuns(); })
      .catch(fail);
  };

  const cancel = (id: string) => invoke("automation_cancel", { runId: id }).catch(fail);

  const terminalCommand = (a: Automation, values: Record<string, string>): string | null => {
    const cmds = linearCommands(a);
    if (!cmds) return null;
    const body = cmds.map((c) => fill(c, values)).join(" && ");
    if (a.target.kind === "local") return a.target.cwd ? `cd ${q(a.target.cwd)} && ${body}` : body;
    if (a.target.conns.length !== 1) return null;
    const c = conns.find((x) => x.id === (a.target as { conns: string[] }).conns[0]);
    if (!c) return null;
    const tgt = c.user ? `${c.user}@${c.host}` : c.host;
    return `ssh -t ${c.port ? `-p ${c.port} ` : ""}${tgt} -- ${q(body)}`;
  };

  const canTerminal = (a: Automation) => linearCommands(a) != null && (a.target.kind === "local" || a.target.conns.length === 1);

  const startOrAsk = (a: Automation, terminal: boolean) => {
    const names = a.params?.length ? a.params : findParams(a.nodes);
    if (names.length) { setAsking({ a, terminal }); return; }
    if (terminal) { const c = terminalCommand(a, {}); if (c) onCommand(c, a.name); } else run(a, {});
  };

  const submitParams = (values: Record<string, string>) => {
    if (!asking) return;
    const { a, terminal } = asking;
    setAsking(null);
    if (terminal) { const c = terminalCommand(a, values); if (c) onCommand(c, a.name); } else run(a, values);
  };

  const saveEdited = (a: Automation) => {
    const exists = list.some((x) => x.id === a.id);
    persist(exists ? list.map((x) => (x.id === a.id ? a : x)) : [...list, a]);
    setEditing(null);
  };

  const blank = (): Automation => ({ id: newId(), name: "", nodes: [], edges: [], target: { kind: "local" }, enabled: false });
  const selectedRun = runs.find((r) => r.id === selected);

  if (editing) {
    return (
      <div className="view wf-view">
        <WorkflowEditor initial={editing} conns={conns} onSave={saveEdited} onCancel={() => setEditing(null)} />
      </div>
    );
  }

  return (
    <div className="view">
      <header className="view-head">
        <div><h1>{t("automations.title")}</h1><p>{t("automations.subtitle")}</p></div>
        <div className="view-actions auto-actions">
          <div className="seg">
            <button className={tab === "list" ? "on" : ""} onClick={() => setTab("list")}>{t("automations.tabList")}</button>
            <button className={tab === "history" ? "on" : ""} onClick={() => setTab("history")}>{t("automations.tabHistory")}</button>
          </div>
          <div className="auto-tpl-wrap">
            <button className="btn" onClick={() => setShowTemplates(!showTemplates)}><FileText size={14} /> {t("automations.fromTemplate")}</button>
            {showTemplates && (
              <div className="auto-tpl-menu card" onMouseLeave={() => setShowTemplates(false)}>
                {TEMPLATES.map((tpl) => (
                  <button key={tpl.label} className="auto-tpl-item" onClick={() => { setShowTemplates(false); setEditing(migrate({ id: newId(), nodes: [], edges: [], ...tpl.make(t) })); }}>{t(tpl.label)}</button>
                ))}
              </div>
            )}
          </div>
          <button className="btn primary" onClick={() => setEditing(blank())}><Plus size={14} /> {t("automations.new")}</button>
        </div>
      </header>

      {error && <div className="mcp-error">{error}</div>}

      {tab === "list" ? (
        <>
          {running.map((r) => <RunPanel key={r.id} run={r} auto={list.find((a) => a.id === r.automation_id)} onCancel={() => cancel(r.id)} />)}
          {list.length === 0 ? (
            <div className="empty big"><Workflow size={28} /><p>{t("automations.empty")}</p></div>
          ) : (
            <div className="auto-list">
              {list.map((a) => {
                const last = lastRun(a.id);
                // runs from an agent's thread don't hold back a manual run (automations.rs `already_running`)
                const busy = running.some((r) => r.automation_id === a.id && r.trigger !== "chat");
                return (
                  <div key={a.id} className="card auto-card">
                    <div className="card-head">
                      <strong>{a.name}</strong>
                      <span className="tag">{targetText(t, a.target, conns)}</span>
                      {a.schedule && (
                        <span className={`tag ${a.enabled ? "" : "dim"}`}><Clock size={11} /> {scheduleText(t, a.schedule)}{a.enabled ? "" : t("automations.disabledSuffix")}</span>
                      )}
                    </div>
                    {a.description && <div className="dim small">{a.description}</div>}
                    <div className="card-meta small">
                      {t("automations.stepsCount", { count: a.nodes.length })}
                      {last && (
                        <>{t("automations.lastRun")}<span className={`auto-st-${last.status}`}>{statusText(t, last.status)}</span>, {fmtTime(last.started)}</>
                      )}
                    </div>
                    <div className="auto-card-actions">
                      <button className="btn primary sm" disabled={busy} onClick={() => startOrAsk(a, false)}><Play size={12} /> {t("common.run")}</button>
                      <button className="btn sm" onClick={() => setEditing(a)}><Pencil size={12} /> {t("common.edit")}</button>
                      {canTerminal(a) && (
                        <button className="btn sm" onClick={() => startOrAsk(a, true)}><Terminal size={12} /> {t("automations.openInTerminal")}</button>
                      )}
                      <span className="grow" />
                      {confirmDel === a.id ? (
                        <>
                          <span className="small">{t("automations.deleteQ")}</span>
                          <button className="btn primary danger sm" onClick={() => { persist(list.filter((x) => x.id !== a.id)); setConfirmDel(null); }}>{t("common.delete")}</button>
                          <button className="btn sm" onClick={() => setConfirmDel(null)}>{t("common.no")}</button>
                        </>
                      ) : (
                        <button className="icon-btn sm" title={t("common.delete")} onClick={() => setConfirmDel(a.id)}><Trash2 size={14} /></button>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </>
      ) : (
        <div className="auto-history">
          {runs.length === 0 ? (
            <div className="empty big"><Clock size={28} /><p>{t("automations.noRuns")}</p></div>
          ) : (
            <div className="snip-list">
              {runs.map((r) => (
                <button key={r.id} className={`snip-row auto-hist-row ${selected === r.id ? "on" : ""}`} onClick={() => setSelected(selected === r.id ? null : r.id)}>
                  <span className="snip-text">
                    <span className="snip-name">{r.automation_name}</span>
                    <span className="snip-cmd dim small">{triggerText(t, r.trigger)} · {fmtTime(r.started)}{r.finished ? ` · ${r.finished - r.started} s` : ""}</span>
                  </span>
                  <span className={`auto-st-${r.status}`}>{statusText(t, r.status)}</span>
                </button>
              ))}
            </div>
          )}
          {selectedRun && <RunPanel run={selectedRun} auto={list.find((a) => a.id === selectedRun.automation_id)} onCancel={() => cancel(selectedRun.id)} />}
        </div>
      )}

      {asking && (
        <ParamDialog names={asking.a.params?.length ? asking.a.params : findParams(asking.a.nodes)}
          title={asking.a.name} onSubmit={submitParams} onClose={() => setAsking(null)} />
      )}
    </div>
  );
}
