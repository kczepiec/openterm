import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Plus, Pencil, RotateCw, Terminal, Trash2, X } from "lucide-react";
import { locale, useT } from "../i18n";
import "./MonitorView.css";

interface Conn { id: string; name: string; host: string; user?: string; port?: number; identity?: string }
interface MHost { conn_id: string; services: string[]; enabled: boolean }
interface Cfg { hosts: MHost[]; interval_secs: number; thresholds: { disk: number; mem: number; load_per_cpu: number } }
interface Sample { ts: number; cpu: number | null; mem: number | null; disk: number | null; load1: number | null }
interface HostState {
  conn_id: string; name: string; online: boolean; error: string | null; last_update: number;
  hostname: string | null; uptime_secs: number | null; cpus: number | null;
  load1: number | null; load5: number | null; load15: number | null; cpu: number | null;
  mem_total: number | null; mem_available: number | null; swap_total: number | null; swap_free: number | null;
  disk_total: number | null; disk_used: number | null;
  failed_count: number | null; failed_units: string[];
  services: { name: string; state: string; ok: boolean }[];
  history: Sample[];
}

const sq = (s: string) => `'${s.replace(/'/g, "'\\''")}'`;
const parseServices = (s: string) => s.split(/[,\s]+/).map((x) => x.trim()).filter(Boolean);

function sshCommand(c: Conn) {
  const parts = ["ssh"];
  if (c.port && c.port !== 22) parts.push("-p", String(c.port));
  if (c.identity) parts.push("-i", sq(c.identity));
  parts.push(sq(c.user ? `${c.user}@${c.host}` : c.host));
  return parts.join(" ");
}

function uptime(s: number | null) {
  if (s == null) return "—";
  const d = Math.floor(s / 86400), h = Math.floor((s % 86400) / 3600), m = Math.floor((s % 3600) / 60);
  return d ? `${d} d ${h} h` : h ? `${h} h ${m} min` : `${m} min`;
}

function gb(n: number | null) {
  return n == null ? "?" : `${(n / 1024 ** 3).toFixed(n >= 10 * 1024 ** 3 ? 0 : 1)} GB`;
}

const pct = (a: number | null, b: number | null) => (a == null || b == null || b <= 0 ? null : (a / b) * 100);

function Spark({ data }: { data: (number | null)[] }) {
  const pts = data.map((v, i) => (v == null ? null : [i, v] as const)).filter((p): p is readonly [number, number] => !!p);
  if (pts.length < 2) return <svg className="mon-spark" viewBox="0 0 100 24" />;
  const n = Math.max(data.length - 1, 1);
  const line = pts.map(([i, v]) => `${((i / n) * 100).toFixed(1)},${(23 - Math.min(Math.max(v, 0), 100) * 0.22).toFixed(1)}`).join(" ");
  return (
    <svg className="mon-spark" viewBox="0 0 100 24" preserveAspectRatio="none">
      <polyline points={line} fill="none" stroke="currentColor" strokeWidth="1.5" vectorEffect="non-scaling-stroke" />
    </svg>
  );
}

function Bar({ label, value, detail, warn, history }: { label: string; value: number | null; detail?: string; warn: number; history?: (number | null)[] }) {
  const cls = value == null ? "" : value >= warn ? "bad" : value >= warn * 0.8 ? "mid" : "ok";
  return (
    <div className="mon-metric">
      <div className="mon-metric-head">
        <span>{label}</span>
        <span className="mono">{value == null ? "—" : `${value.toFixed(0)}%`}{detail && <span className="dim"> · {detail}</span>}</span>
      </div>
      <div className="mon-bar"><i className={cls} style={{ width: `${Math.min(value ?? 0, 100)}%` }} /></div>
      {history && <div className={`mon-spark-wrap ${cls}`}><Spark data={history} /></div>}
    </div>
  );
}

export default function MonitorView({ onCommand }: { onCommand: (command: string, title: string) => void }) {
  const t = useT();
  const [cfg, setCfg] = useState<Cfg | null>(null);
  const [conns, setConns] = useState<Conn[]>([]);
  const [states, setStates] = useState<Record<string, HostState>>({});
  const [error, setError] = useState("");
  const [refreshing, setRefreshing] = useState(false);
  const [adding, setAdding] = useState(false);
  const [addConn, setAddConn] = useState("");
  const [addSvc, setAddSvc] = useState("");
  const [editing, setEditing] = useState<{ id: string; value: string } | null>(null);
  const [confirmDel, setConfirmDel] = useState("");
  const [openFailed, setOpenFailed] = useState<Record<string, boolean>>({});

  const applySnapshot = useCallback((list: HostState[]) => {
    setStates(Object.fromEntries(list.map((h) => [h.conn_id, h])));
  }, []);

  useEffect(() => {
    let dead = false;
    let un: (() => void) | undefined;
    invoke<Cfg>("monitor_config_get").then(setCfg).catch((e) => setError(String(e)));
    invoke<Conn[]>("ssh_conns_get").then(setConns).catch(() => {});
    invoke<HostState[]>("monitor_snapshot").then(applySnapshot).catch(() => {});
    listen<HostState[]>("monitor-update", (e) => applySnapshot(e.payload)).then((u) => (dead ? u() : (un = u)));
    return () => { dead = true; un?.(); };
  }, [applySnapshot]);

  const saveCfg = async (next: Cfg) => {
    setCfg(next);
    setError("");
    try {
      await invoke("monitor_config_set", { config: next });
    } catch (e) {
      setError(String(e));
    }
  };

  const refresh = async () => {
    setRefreshing(true);
    setError("");
    try {
      applySnapshot(await invoke<HostState[]>("monitor_refresh"));
    } catch (e) {
      setError(String(e));
    } finally {
      setRefreshing(false);
    }
  };

  if (!cfg) return <div className="view"><div className="empty big">{error || t("common.loading")}</div></div>;

  const connOf = (id: string) => conns.find((c) => c.id === id);
  const free = conns.filter((c) => !cfg.hosts.some((h) => h.conn_id === c.id));
  const th = cfg.thresholds;
  const setTh = (k: keyof Cfg["thresholds"], v: string) => {
    const n = parseFloat(v);
    if (Number.isFinite(n) && n > 0) saveCfg({ ...cfg, thresholds: { ...th, [k]: n } });
  };

  return (
    <div className="view mon-view">
      <header className="view-head">
        <div>
          <h1>{t("monitor.title")}</h1>
          <p>{t("monitor.subtitle")}</p>
        </div>
        <div className="view-actions">
          <button className="btn" onClick={refresh} disabled={refreshing || !cfg.hosts.length}>
            <RotateCw size={14} className={refreshing ? "mon-spin" : ""} /> {t("monitor.refresh")}
          </button>
          <button className="btn primary" onClick={() => { setAdding(true); setAddConn(free[0]?.id ?? ""); }} disabled={!free.length}>
            <Plus size={14} /> {t("monitor.addHost")}
          </button>
        </div>
      </header>

      {error && <div className="mcp-error">{error}</div>}

      <div className="mon-settings">
        <label>{t("monitor.interval")}
          <select className="select" value={cfg.interval_secs} onChange={(e) => saveCfg({ ...cfg, interval_secs: Number(e.target.value) })}>
            {[10, 30, 60, 120, 300].map((s) => <option key={s} value={s}>{s < 60 ? `${s} s` : `${s / 60} min`}</option>)}
            {![10, 30, 60, 120, 300].includes(cfg.interval_secs) && <option value={cfg.interval_secs}>{cfg.interval_secs} s</option>}
          </select>
        </label>
        <label>{t("monitor.diskThreshold")}<input type="number" min={1} max={100} defaultValue={th.disk} key={`d${th.disk}`} onBlur={(e) => setTh("disk", e.target.value)} /></label>
        <label>{t("monitor.memThreshold")}<input type="number" min={1} max={100} defaultValue={th.mem} key={`m${th.mem}`} onBlur={(e) => setTh("mem", e.target.value)} /></label>
        <label>{t("monitor.loadPerCore")}<input type="number" min={0.1} step={0.1} defaultValue={th.load_per_cpu} key={`l${th.load_per_cpu}`} onBlur={(e) => setTh("load_per_cpu", e.target.value)} /></label>
      </div>

      {adding && (
        <div className="card mon-add">
          <div className="form-grid">
            <label className="span3">{t("monitor.host")}
              <select className="select" value={addConn} onChange={(e) => setAddConn(e.target.value)}>
                {free.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}
              </select>
            </label>
            <label className="span3">{t("monitor.services")}
              <input value={addSvc} placeholder="nginx, docker, sshd" onChange={(e) => setAddSvc(e.target.value)} />
            </label>
            <div className="form-actions">
              <button className="btn primary" disabled={!addConn} onClick={() => {
                saveCfg({ ...cfg, hosts: [...cfg.hosts, { conn_id: addConn, services: parseServices(addSvc), enabled: true }] });
                setAdding(false); setAddSvc("");
              }}>{t("monitor.add")}</button>
              <button className="btn" onClick={() => setAdding(false)}>{t("monitor.cancel")}</button>
            </div>
          </div>
        </div>
      )}

      {!cfg.hosts.length ? (
        <div className="empty big">{t("monitor.empty")}</div>
      ) : (
        <div className="mon-grid">
          {cfg.hosts.map((h) => {
            const c = connOf(h.conn_id);
            const s = states[h.conn_id];
            const name = c?.name ?? s?.name ?? h.conn_id;
            const memPct = s ? pct((s.mem_total ?? 0) - (s.mem_available ?? 0), s.mem_total) : null;
            const diskPct = s ? pct(s.disk_used, s.disk_total) : null;
            const dot = !s ? "wait" : s.online ? "up" : "down";
            const loadPer = s?.load1 != null && s.cpus ? s.load1 / s.cpus : null;
            return (
              <div key={h.conn_id} className={`card mon-card ${dot}`}>
                <div className="mon-card-head">
                  <span className={`mon-dot ${dot}`} />
                  <strong className="mon-name">{name}</strong>
                  {s?.hostname && s.hostname !== name && <span className="dim small mono">{s.hostname}</span>}
                  <div className="grow" />
                  {c && <button className="icon-btn sm" title="SSH" onClick={() => onCommand(sshCommand(c), name)}><Terminal size={14} /></button>}
                  <button className="icon-btn sm" title={t("monitor.editServices")} onClick={() => setEditing({ id: h.conn_id, value: h.services.join(", ") })}><Pencil size={14} /></button>
                  {confirmDel === h.conn_id ? (
                    <>
                      <button className="btn primary danger sm" onClick={() => { setConfirmDel(""); saveCfg({ ...cfg, hosts: cfg.hosts.filter((x) => x.conn_id !== h.conn_id) }); }}>{t("monitor.delete")}</button>
                      <button className="btn sm" onClick={() => setConfirmDel("")}>{t("monitor.cancel")}</button>
                    </>
                  ) : (
                    <button className="icon-btn sm" title={t("monitor.removeHost")} onClick={() => setConfirmDel(h.conn_id)}><Trash2 size={14} /></button>
                  )}
                </div>

                {!s && <p className="dim small">{t("monitor.waiting")}</p>}
                {s && !s.online && <div className="mcp-error">{s.error}</div>}
                {s && (s.online || s.cpu != null) && (
                  <div className={s.online ? "" : "mon-stale"}>
                    <div className="mon-meta small dim">
                      <span>Uptime: {uptime(s.uptime_secs)}</span>
                      <span>Load: <span className={`mono ${loadPer != null && loadPer > th.load_per_cpu ? "mon-bad" : ""}`}>
                        {[s.load1, s.load5, s.load15].map((v) => (v == null ? "—" : v.toFixed(2))).join(" ")}
                      </span>{s.cpus ? t("monitor.cores", { count: s.cpus }) : ""}</span>
                    </div>
                    <Bar label="CPU" value={s.cpu} warn={90} history={s.history.map((x) => x.cpu)} />
                    <Bar label="RAM" value={memPct} detail={`${gb((s.mem_total ?? 0) - (s.mem_available ?? 0))} / ${gb(s.mem_total)}`} warn={th.mem} history={s.history.map((x) => x.mem)} />
                    <Bar label={t("monitor.disk")} value={diskPct} detail={`${gb(s.disk_used)} / ${gb(s.disk_total)}`} warn={th.disk} />
                    <div className="mon-failed">
                      {s.failed_count == null ? (
                        <span className="dim small">{t("monitor.noSystemd")}</span>
                      ) : s.failed_count === 0 ? (
                        <span className="dim small">{t("monitor.noFailed")}</span>
                      ) : (
                        <button className="tag danger" onClick={() => setOpenFailed({ ...openFailed, [h.conn_id]: !openFailed[h.conn_id] })}>
                          {t("monitor.failedUnits", { count: s.failed_count })}
                        </button>
                      )}
                      {openFailed[h.conn_id] && s.failed_units.length > 0 && (
                        <ul className="mon-units mono small">{s.failed_units.map((u) => <li key={u}>{u}</li>)}</ul>
                      )}
                    </div>
                    {s.services.length > 0 && (
                      <div className="mon-svcs">
                        {s.services.map((v) => <span key={v.name} className={`mon-chip ${v.ok ? "ok" : "bad"}`} title={v.state}>{v.name}</span>)}
                      </div>
                    )}
                  </div>
                )}
                {s && <div className="dim small mon-foot">{t("monitor.lastRead", { time: new Date(s.last_update * 1000).toLocaleTimeString(locale()) })}</div>}

                {editing?.id === h.conn_id && (
                  <div className="mon-edit">
                    <input autoFocus value={editing.value} placeholder="nginx, docker, sshd"
                      onChange={(e) => setEditing({ id: h.conn_id, value: e.target.value })}
                      onKeyDown={(e) => {
                        if (e.key === "Escape") setEditing(null);
                        if (e.key === "Enter") {
                          saveCfg({ ...cfg, hosts: cfg.hosts.map((x) => (x.conn_id === h.conn_id ? { ...x, services: parseServices(editing.value) } : x)) });
                          setEditing(null);
                        }
                      }} />
                    <button className="icon-btn sm" title={t("monitor.cancel")} onClick={() => setEditing(null)}><X size={14} /></button>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
