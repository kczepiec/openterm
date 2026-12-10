import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  ArrowDown, ArrowUp, Check, ChevronDown, ChevronRight, Clock, Loader2, Pencil, Play, Plus, Square,
  Terminal, Trash2, Workflow, X, FileText,
} from "lucide-react";
import "./AutomationsView.css";

interface Step { name?: string; command: string; continue_on_error: boolean; timeout_secs?: number }
type Target = { kind: "local"; cwd?: string } | { kind: "ssh"; conns: string[] };
type Schedule = { kind: "interval"; minutes: number } | { kind: "daily"; time: string };
interface Automation {
  id: string; name: string; description?: string; steps: Step[]; target: Target;
  schedule?: Schedule; enabled: boolean; params?: string[];
}
interface StepRun { name: string; command: string; status: string; exit_code?: number | null; output: string; duration_ms: number }
interface HostRun { target: string; steps: StepRun[] }
interface Run {
  id: string; automation_id: string; automation_name: string; trigger: string;
  started: number; finished?: number | null; status: string; hosts: HostRun[];
}
interface SshConn { id: string; name: string; host: string; user?: string; port?: number }

const TEMPLATES: { label: string; make: () => Omit<Automation, "id"> }[] = [
  {
    label: "Deploy docker compose",
    make: () => ({
      name: "Deploy docker compose", description: "Aktualizacja i restart stosu docker compose", enabled: false,
      target: { kind: "ssh", conns: [] },
      steps: [
        { name: "Pobierz kod", command: "git pull", continue_on_error: false },
        { name: "Pobierz obrazy", command: "docker compose pull", continue_on_error: false },
        { name: "Uruchom", command: "docker compose up -d", continue_on_error: false },
        { name: "Sprzątanie obrazów", command: "docker image prune -f", continue_on_error: true },
      ],
    }),
  },
  {
    label: "Aktualizacja systemu Debian/Ubuntu",
    make: () => ({
      name: "Aktualizacja systemu", description: "apt update i upgrade", enabled: false,
      target: { kind: "ssh", conns: [] },
      steps: [
        { name: "apt update", command: "sudo apt update", continue_on_error: false },
        { name: "apt upgrade", command: "sudo apt -y upgrade", continue_on_error: false },
      ],
    }),
  },
  {
    label: "Backup katalogu",
    make: () => ({
      name: "Backup katalogu", description: "Archiwum tar.gz w ~/backups", enabled: false,
      target: { kind: "local" }, params: ["katalog"],
      steps: [
        { name: "Utwórz katalog", command: "mkdir -p ~/backups", continue_on_error: false },
        { name: "Spakuj", command: "tar czf ~/backups/{{katalog}}-$(date +%F).tar.gz {{katalog}}", continue_on_error: false },
      ],
    }),
  },
  {
    label: "Git pull we wszystkich projektach",
    make: () => ({
      name: "Git pull we wszystkich projektach", enabled: false, target: { kind: "local" },
      steps: [{ name: "Pull", command: 'for d in ~/Projects/*/; do git -C "$d" pull --ff-only; done', continue_on_error: true }],
    }),
  },
  {
    label: "Sprzątanie Dockera",
    make: () => ({
      name: "Sprzątanie Dockera", enabled: false, target: { kind: "local" },
      steps: [
        { name: "Zajętość", command: "docker system df", continue_on_error: true },
        { name: "Usuń nieużywane obrazy", command: "docker image prune -f", continue_on_error: false },
      ],
    }),
  },
];

const PLACEHOLDER_RE = /\{\{([^{}\s]+)\}\}/g;

function findParams(steps: Step[]): string[] {
  const set = new Set<string>();
  for (const s of steps) for (const m of s.command.matchAll(PLACEHOLDER_RE)) set.add(m[1]);
  return [...set];
}

function fill(cmd: string, values: Record<string, string>) {
  return cmd.replace(PLACEHOLDER_RE, (_, k) => values[k] ?? "");
}

const q = (s: string) => `'${s.replace(/'/g, `'\\''`)}'`;

function scheduleText(s?: Schedule) {
  if (!s) return "";
  return s.kind === "interval" ? `co ${s.minutes} min` : `codziennie o ${s.time}`;
}

function targetText(t: Target, conns: SshConn[]) {
  if (t.kind === "local") return "Lokalnie";
  if (t.conns.length === 1) return conns.find((c) => c.id === t.conns[0])?.name ?? "1 serwer";
  const n = t.conns.length;
  return `${n} ${n >= 2 && n <= 4 ? "serwery" : "serwerów"}`;
}

const fmtTime = (ts: number) => new Date(ts * 1000).toLocaleString("pl-PL", { dateStyle: "short", timeStyle: "short" });
const fmtDur = (ms: number) => (ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(1)} s`);
const STATUS_TEXT: Record<string, string> = { running: "w trakcie", ok: "sukces", failed: "błąd", cancelled: "anulowano" };
const TRIGGER_TEXT: Record<string, string> = { manual: "ręcznie", schedule: "harmonogram", mcp: "MCP" };

function newId() {
  return crypto.randomUUID();
}

function StepIcon({ status }: { status: string }) {
  if (status === "running") return <Loader2 size={14} className="auto-spin" />;
  if (status === "ok") return <Check size={14} className="auto-ok" />;
  if (status === "failed") return <X size={14} className="auto-bad" />;
  return <span className="auto-dot" title={status === "skipped" ? "pominięty" : "oczekuje"} />;
}

function StepRow({ s }: { s: StepRun }) {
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
      {open && <pre ref={pre} className="auto-output mono">{s.output || "(brak wyniku)"}</pre>}
    </div>
  );
}

function RunPanel({ run, onCancel }: { run: Run; onCancel?: () => void }) {
  return (
    <div className="card auto-run">
      <div className="card-head">
        <strong>{run.automation_name}</strong>
        <span className={`badge ${run.status === "ok" ? "ok" : ""} auto-st-${run.status}`}>{STATUS_TEXT[run.status] ?? run.status}</span>
        <span className="dim small">{TRIGGER_TEXT[run.trigger] ?? run.trigger} · {fmtTime(run.started)}</span>
        <span className="grow" />
        {run.status === "running" && onCancel && (
          <button className="btn sm" onClick={onCancel}><Square size={12} /> Anuluj</button>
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
          <button className="btn" type="button" onClick={onClose}>Anuluj</button>
          <button className="btn primary" type="submit" disabled={missing}>Uruchom</button>
        </div>
      </form>
    </div>
  );
}

function Editor({ initial, conns, onSave, onCancel }: {
  initial: Automation; conns: SshConn[]; onSave: (a: Automation) => void; onCancel: () => void;
}) {
  const [a, setA] = useState<Automation>(initial);
  const patch = (p: Partial<Automation>) => setA({ ...a, ...p });
  const setStep = (i: number, p: Partial<Step>) => patch({ steps: a.steps.map((s, j) => (j === i ? { ...s, ...p } : s)) });
  const move = (i: number, d: number) => {
    const steps = [...a.steps];
    const j = i + d;
    if (j < 0 || j >= steps.length) return;
    [steps[i], steps[j]] = [steps[j], steps[i]];
    patch({ steps });
  };
  const schedKind = a.schedule?.kind ?? "none";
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
    <div className="auto-editor">
      <div className="form-grid">
        <label className="span3"><span>Nazwa</span>
          <input autoFocus value={a.name} onChange={(e) => patch({ name: e.target.value })} />
        </label>
        <label className="span3"><span>Opis</span>
          <input value={a.description ?? ""} onChange={(e) => patch({ description: e.target.value })} />
        </label>
      </div>

      <div className="section-title">Cel</div>
      <div className="seg">
        <button className={target.kind === "local" ? "on" : ""} onClick={() => patch({ target: { kind: "local" } })}>Lokalnie</button>
        <button className={target.kind === "ssh" ? "on" : ""} onClick={() => patch({ target: { kind: "ssh", conns: [] } })}>Serwery SSH</button>
      </div>
      {target.kind === "local" ? (
        <label className="auto-field"><span>Katalog roboczy (opcjonalnie)</span>
          <input className="mono" placeholder="~/Projects/app" value={target.cwd ?? ""}
            onChange={(e) => patch({ target: { kind: "local", cwd: e.target.value || undefined } })} />
        </label>
      ) : conns.length === 0 ? (
        <div className="empty small">Brak zapisanych połączeń SSH. Dodaj je w zakładce Serwery.</div>
      ) : (
        <div className="auto-conns">
          {conns.map((c) => (
            <label key={c.id} className="auto-check">
              <input type="checkbox" checked={target.conns.includes(c.id)}
                onChange={(e) => patch({ target: { kind: "ssh", conns: e.target.checked ? [...target.conns, c.id] : target.conns.filter((x) => x !== c.id) } })} />
              <span>{c.name}</span> <span className="dim small mono">{c.user ? `${c.user}@` : ""}{c.host}</span>
            </label>
          ))}
        </div>
      )}

      <div className="section-title">Kroki <span className="dim small">— użyj {"{{nazwa}}"} dla wartości podawanych przy uruchomieniu</span></div>
      {a.steps.map((s, i) => (
        <div key={i} className="auto-edit-step">
          <div className="auto-edit-row">
            <span className="auto-num">{i + 1}</span>
            <input className="auto-step-title" placeholder="Nazwa kroku (opcjonalnie)" value={s.name ?? ""} onChange={(e) => setStep(i, { name: e.target.value || undefined })} />
            <label className="auto-check small"><input type="checkbox" checked={s.continue_on_error} onChange={(e) => setStep(i, { continue_on_error: e.target.checked })} /> kontynuuj przy błędzie</label>
            <button className="icon-btn sm" title="W górę" disabled={i === 0} onClick={() => move(i, -1)}><ArrowUp size={14} /></button>
            <button className="icon-btn sm" title="W dół" disabled={i === a.steps.length - 1} onClick={() => move(i, 1)}><ArrowDown size={14} /></button>
            <button className="icon-btn sm" title="Usuń krok" onClick={() => patch({ steps: a.steps.filter((_, j) => j !== i) })}><Trash2 size={14} /></button>
          </div>
          <input className="mono auto-cmd" placeholder="komenda" value={s.command} onChange={(e) => setStep(i, { command: e.target.value })} />
        </div>
      ))}
      <button className="btn sm" onClick={() => patch({ steps: [...a.steps, { command: "", continue_on_error: false }] })}><Plus size={13} /> Dodaj krok</button>

      <div className="section-title">Harmonogram</div>
      <div className="auto-sched">
        <select className="select" value={schedKind} onChange={(e) => {
          const k = e.target.value;
          patch({ schedule: k === "interval" ? { kind: "interval", minutes: 60 } : k === "daily" ? { kind: "daily", time: "03:00" } : undefined });
        }}>
          <option value="none">brak</option>
          <option value="interval">co N minut</option>
          <option value="daily">codziennie o</option>
        </select>
        {a.schedule?.kind === "interval" && (
          <input type="number" min={1} className="auto-num-input" value={a.schedule.minutes}
            onChange={(e) => patch({ schedule: { kind: "interval", minutes: Math.max(0, Number(e.target.value) || 0) } })} />
        )}
        {a.schedule?.kind === "daily" && (
          <input type="time" value={a.schedule.time} onChange={(e) => patch({ schedule: { kind: "daily", time: e.target.value } })} />
        )}
        {a.schedule && (
          <label className="auto-check"><input type="checkbox" checked={a.enabled} onChange={(e) => patch({ enabled: e.target.checked })} /> harmonogram włączony</label>
        )}
      </div>
      {a.schedule && findParams(a.steps).length > 0 && (
        <div className="mcp-error small">Automatyzacje z parametrami {"{{…}}"} nie uruchamiają się z harmonogramu.</div>
      )}

      <div className="form-actions">
        <button className="btn" onClick={onCancel}>Anuluj</button>
        <button className="btn primary" disabled={!valid} onClick={save}>Zapisz</button>
      </div>
    </div>
  );
}

export default function AutomationsView({ onCommand }: { onCommand: (command: string, title: string) => void }) {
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
        <div><h1>Automatyzacje</h1><p>Zapisane przepływy poleceń: ręcznie, z harmonogramu lub na wielu serwerach</p></div>
        {!editing && (
          <div className="view-actions auto-actions">
            <div className="seg">
              <button className={tab === "list" ? "on" : ""} onClick={() => setTab("list")}>Automatyzacje</button>
              <button className={tab === "history" ? "on" : ""} onClick={() => setTab("history")}>Historia</button>
            </div>
            <div className="auto-tpl-wrap">
              <button className="btn" onClick={() => setShowTemplates(!showTemplates)}><FileText size={14} /> Z szablonu</button>
              {showTemplates && (
                <div className="auto-tpl-menu card" onMouseLeave={() => setShowTemplates(false)}>
                  {TEMPLATES.map((t) => (
                    <button key={t.label} className="auto-tpl-item" onClick={() => { setShowTemplates(false); setEditing({ id: newId(), ...t.make() }); }}>{t.label}</button>
                  ))}
                </div>
              )}
            </div>
            <button className="btn primary" onClick={() => setEditing(blank())}><Plus size={14} /> Nowa</button>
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
            <div className="empty big"><Workflow size={28} /><p>Brak automatyzacji. Utwórz nową albo zacznij od szablonu.</p></div>
          ) : (
            <div className="auto-list">
              {list.map((a) => {
                const last = lastRun(a.id);
                const busy = running.some((r) => r.automation_id === a.id);
                return (
                  <div key={a.id} className="card auto-card">
                    <div className="card-head">
                      <strong>{a.name}</strong>
                      <span className="tag">{targetText(a.target, conns)}</span>
                      {a.schedule && (
                        <span className={`tag ${a.enabled ? "" : "dim"}`}><Clock size={11} /> {scheduleText(a.schedule)}{a.enabled ? "" : " (wyłączony)"}</span>
                      )}
                    </div>
                    {a.description && <div className="dim small">{a.description}</div>}
                    <div className="card-meta small">
                      {a.steps.length} {a.steps.length === 1 ? "krok" : a.steps.length < 5 ? "kroki" : "kroków"}
                      {last && (
                        <> · ostatnio: <span className={`auto-st-${last.status}`}>{STATUS_TEXT[last.status]}</span>, {fmtTime(last.started)}</>
                      )}
                    </div>
                    <div className="auto-card-actions">
                      <button className="btn primary sm" disabled={busy} onClick={() => startOrAsk(a, false)}><Play size={12} /> Uruchom</button>
                      <button className="btn sm" onClick={() => setEditing(a)}><Pencil size={12} /> Edytuj</button>
                      {canTerminal(a) && (
                        <button className="btn sm" onClick={() => startOrAsk(a, true)}><Terminal size={12} /> Otwórz w terminalu</button>
                      )}
                      <span className="grow" />
                      {confirmDel === a.id ? (
                        <>
                          <span className="small">Usunąć?</span>
                          <button className="btn primary danger sm" onClick={() => { persist(list.filter((x) => x.id !== a.id)); setConfirmDel(null); }}>Usuń</button>
                          <button className="btn sm" onClick={() => setConfirmDel(null)}>Nie</button>
                        </>
                      ) : (
                        <button className="icon-btn sm" title="Usuń" onClick={() => setConfirmDel(a.id)}><Trash2 size={14} /></button>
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
            <div className="empty big"><Clock size={28} /><p>Brak uruchomień.</p></div>
          ) : (
            <div className="snip-list">
              {runs.map((r) => (
                <button key={r.id} className={`snip-row auto-hist-row ${selected === r.id ? "on" : ""}`} onClick={() => setSelected(selected === r.id ? null : r.id)}>
                  <span className="snip-text">
                    <span className="snip-name">{r.automation_name}</span>
                    <span className="snip-cmd dim small">{TRIGGER_TEXT[r.trigger] ?? r.trigger} · {fmtTime(r.started)}{r.finished ? ` · ${r.finished - r.started} s` : ""}</span>
                  </span>
                  <span className={`auto-st-${r.status}`}>{STATUS_TEXT[r.status] ?? r.status}</span>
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
