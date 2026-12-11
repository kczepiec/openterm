import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  ArrowDown, ArrowUp, Check, ChevronDown, ChevronRight, Clock, List, Loader2, Pencil, Play, Plus, Square,
  Terminal, Trash2, Workflow, X, FileText,
} from "lucide-react";
import { locale, useT } from "../i18n";
import type { TFn } from "../i18n";
import { fill, findParams, ScheduleFields, scheduleText, TargetFields, TargetSwitch, targetText } from "./automationShared";
import type { Automation, SshConn, Step } from "./automationShared";
import AutomationCanvas from "./AutomationCanvas";
import "./AutomationsView.css";

interface StepRun { name: string; command: string; status: string; exit_code?: number | null; output: string; duration_ms: number }
interface HostRun { target: string; steps: StepRun[] }
interface Run {
  id: string; automation_id: string; automation_name: string; trigger: string;
  started: number; finished?: number | null; status: string; hosts: HostRun[];
}

const TEMPLATES: { label: string; make: (t: TFn) => Omit<Automation, "id"> }[] = [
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
const TRIGGER_KEY: Record<string, string> = { manual: "automations.trigManual", schedule: "automations.trigSchedule" };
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

function StepRow({ s }: { s: StepRun }) {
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
        <span className="auto-step-name">{s.name}</span>
        <code className="auto-step-cmd mono">{s.command}</code>
        {s.status !== "pending" && s.status !== "running" && s.status !== "skipped" && <span className="dim small">{fmtDur(s.duration_ms)}</span>}
        {s.exit_code != null && s.exit_code !== 0 && <span className="tag danger">exit {s.exit_code}</span>}
        {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
      </button>
      {open && <pre ref={pre} className="auto-output mono">{s.output || t("automations.noResult")}</pre>}
    </div>
  );
}

function RunPanel({ run, onCancel }: { run: Run; onCancel?: () => void }) {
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
            {h.steps.map((s, i) => <StepRow key={i} s={s} />)}
          </div>
        ))}
      </div>
    </div>
  );
}

function ParamDialog({ names, title, onSubmit, onClose }: {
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

type EditorMode = "canvas" | "form";
const MODE_KEY = "openterm.automations.editorMode";

function Editor({ initial, conns, onSave, onCancel }: {
  initial: Automation; conns: SshConn[]; onSave: (a: Automation) => void; onCancel: () => void;
}) {
  const t = useT();
  const [a, setA] = useState<Automation>(initial);
  // stable identities for steps, so canvas nodes keep their state across reorders
  const [keys, setKeys] = useState<string[]>(() => initial.steps.map(() => newId()));
  const [mode, setModeState] = useState<EditorMode>(() => (localStorage.getItem(MODE_KEY) === "form" ? "form" : "canvas"));
  const setMode = (m: EditorMode) => { setModeState(m); localStorage.setItem(MODE_KEY, m); };
  const patch = (p: Partial<Automation>) => setA((cur) => ({ ...cur, ...p }));
  const setStep = (i: number, p: Partial<Step>) => setA((cur) => ({ ...cur, steps: cur.steps.map((s, j) => (j === i ? { ...s, ...p } : s)) }));
  const moveTo = (from: number, to: number) => {
    if (to < 0 || to >= a.steps.length || from === to) return;
    const reorder = <T,>(xs: T[]) => { const out = [...xs]; const [x] = out.splice(from, 1); out.splice(to, 0, x); return out; };
    setA((cur) => ({ ...cur, steps: reorder(cur.steps) }));
    setKeys(reorder);
  };
  const move = (i: number, d: number) => moveTo(i, i + d);
  const removeStep = (i: number) => {
    setA((cur) => ({ ...cur, steps: cur.steps.filter((_, j) => j !== i) }));
    setKeys((ks) => ks.filter((_, j) => j !== i));
  };
  const addStep = () => {
    const key = newId();
    setA((cur) => ({ ...cur, steps: [...cur.steps, { command: "", continue_on_error: false }] }));
    setKeys((ks) => [...ks, key]);
    return key;
  };
  const target = a.target;
  const valid = a.name.trim() && a.steps.length > 0 && a.steps.every((s) => s.command.trim()) &&
    (target.kind === "local" || target.conns.length > 0) &&
    (a.schedule?.kind !== "interval" || a.schedule.minutes > 0);

  const save = () => {
    const params = findParams(a.steps);
    onSave({
      ...a, name: a.name.trim(), description: a.description?.trim() || undefined,
      params: params.length ? params : undefined,
      enabled: a.schedule ? a.enabled : false,
    });
  };

  return (
    <div className="ae" data-mode={mode}>
      <div className="ae-modebar">
        <div className="seg compact">
          <button className={mode === "canvas" ? "on" : ""} onClick={() => setMode("canvas")}><Workflow size={13} /> {t("automations.viewCanvas")}</button>
          <button className={mode === "form" ? "on" : ""} onClick={() => setMode("form")}><List size={13} /> {t("automations.viewForm")}</button>
        </div>
      </div>
      <section className="ae-card ae-basics">
        <label className="ae-field"><span>{t("automations.name")}</span>
          <input className="ae-input" autoFocus value={a.name} onChange={(e) => patch({ name: e.target.value })} />
        </label>
        <label className="ae-field"><span>{t("automations.description")}</span>
          <input className="ae-input" value={a.description ?? ""} onChange={(e) => patch({ description: e.target.value })} />
        </label>
      </section>

      {mode === "canvas" ? (
        <AutomationCanvas a={a} keys={keys} conns={conns} onPatch={patch} onStep={setStep} onMove={moveTo} onRemove={removeStep} onAdd={addStep} />
      ) : (<>
      <section className="ae-card">
        <header className="ae-head">
          <h3>{t("automations.target")}</h3>
          <TargetSwitch target={target} onChange={(tg) => patch({ target: tg })} />
        </header>
        <TargetFields target={target} conns={conns} onChange={(tg) => patch({ target: tg })} />
      </section>

      <section className="ae-card">
        <header className="ae-head ae-head-col">
          <h3>{t("automations.steps")}</h3>
          <p>{t("automations.stepsHint")}</p>
        </header>
        <ol className="ae-steps">
          {a.steps.map((s, i) => (
            <li key={keys[i]} className="ae-step">
              <div className="ae-step-row">
                <span className="ae-num">{i + 1}</span>
                <input className="ae-step-name" placeholder={t("automations.stepName")} value={s.name ?? ""} onChange={(e) => setStep(i, { name: e.target.value || undefined })} />
                <label className="ae-chip" data-on={s.continue_on_error}>
                  <input type="checkbox" checked={s.continue_on_error} onChange={(e) => setStep(i, { continue_on_error: e.target.checked })} />
                  {t("automations.continueOnError")}
                </label>
                <div className="ae-step-tools">
                  <button className="icon-btn sm" title={t("automations.moveUp")} disabled={i === 0} onClick={() => move(i, -1)}><ArrowUp size={14} /></button>
                  <button className="icon-btn sm" title={t("automations.moveDown")} disabled={i === a.steps.length - 1} onClick={() => move(i, 1)}><ArrowDown size={14} /></button>
                  <button className="icon-btn sm" title={t("automations.removeStep")} disabled={a.steps.length === 1} onClick={() => removeStep(i)}><Trash2 size={14} /></button>
                </div>
              </div>
              <div className="ae-cmd">
                <span className="ae-prompt mono">$</span>
                <input className="mono" placeholder={t("automations.command")} value={s.command} onChange={(e) => setStep(i, { command: e.target.value })} />
              </div>
            </li>
          ))}
        </ol>
        <button className="ae-add" onClick={() => addStep()}><Plus size={14} /> {t("automations.addStep")}</button>
      </section>

      <section className="ae-card">
        <header className="ae-head">
          <h3>{t("automations.schedule")}</h3>
          {a.schedule && (
            <label className="ae-chip" data-on={a.enabled}>
              <input type="checkbox" checked={a.enabled} onChange={(e) => patch({ enabled: e.target.checked })} /> {t("automations.schedEnabled")}
            </label>
          )}
        </header>
        <ScheduleFields schedule={a.schedule} onChange={(schedule) => patch({ schedule })} />
        {a.schedule && findParams(a.steps).length > 0 && (
          <div className="ae-warn">{t("automations.paramsNoSchedule")}</div>
        )}
      </section>
      </>)}

      <footer className="ae-foot">
        <button className="btn" onClick={onCancel}>{t("common.cancel")}</button>
        <button className="btn primary" disabled={!valid} onClick={save}>{t("common.save")}</button>
      </footer>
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
    invoke<Automation[]>("automations_get").then(setList).catch(fail);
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
    const body = a.steps.map((s) => fill(s.command, values)).join(" && ");
    if (a.target.kind === "local") return a.target.cwd ? `cd ${q(a.target.cwd)} && ${body}` : body;
    if (a.target.conns.length !== 1) return null;
    const c = conns.find((x) => x.id === (a.target as { conns: string[] }).conns[0]);
    if (!c) return null;
    const tgt = c.user ? `${c.user}@${c.host}` : c.host;
    return `ssh -t ${c.port ? `-p ${c.port} ` : ""}${tgt} -- ${q(body)}`;
  };

  const canTerminal = (a: Automation) => a.target.kind === "local" || a.target.conns.length === 1;

  const startOrAsk = (a: Automation, terminal: boolean) => {
    const names = a.params?.length ? a.params : findParams(a.steps);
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

  const blank = (): Automation => ({ id: newId(), name: "", steps: [{ command: "", continue_on_error: false }], target: { kind: "local" }, enabled: false });
  const selectedRun = runs.find((r) => r.id === selected);

  return (
    <div className="view">
      <header className="view-head">
        <div><h1>{t("automations.title")}</h1><p>{t("automations.subtitle")}</p></div>
        {!editing && (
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
                    <button key={tpl.label} className="auto-tpl-item" onClick={() => { setShowTemplates(false); setEditing({ id: newId(), ...tpl.make(t) }); }}>{t(tpl.label)}</button>
                  ))}
                </div>
              )}
            </div>
            <button className="btn primary" onClick={() => setEditing(blank())}><Plus size={14} /> {t("automations.new")}</button>
          </div>
        )}
      </header>

      {error && <div className="mcp-error">{error}</div>}

      {editing ? (
        <Editor initial={editing} conns={conns} onSave={saveEdited} onCancel={() => setEditing(null)} />
      ) : tab === "list" ? (
        <>
          {running.map((r) => <RunPanel key={r.id} run={r} onCancel={() => cancel(r.id)} />)}
          {list.length === 0 ? (
            <div className="empty big"><Workflow size={28} /><p>{t("automations.empty")}</p></div>
          ) : (
            <div className="auto-list">
              {list.map((a) => {
                const last = lastRun(a.id);
                const busy = running.some((r) => r.automation_id === a.id);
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
                      {t("automations.stepsCount", { count: a.steps.length })}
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
          {selectedRun && <RunPanel run={selectedRun} onCancel={() => cancel(selectedRun.id)} />}
        </div>
      )}

      {asking && (
        <ParamDialog names={asking.a.params?.length ? asking.a.params : findParams(asking.a.steps)}
          title={asking.a.name} onSubmit={submitParams} onClose={() => setAsking(null)} />
      )}
    </div>
  );
}
