import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  Camera, Check, DatabaseBackup, KeyRound, MoreHorizontal, Pencil, Play, Plus, Power, RefreshCw, RotateCcw,
  Search, Server, SquareTerminal, Trash2, X, Monitor, Box, Clock, Activity,
} from "lucide-react";
import { SshConn, sshCommand } from "../ssh";
import { locale, useT } from "../i18n";
import "./ProxmoxView.css";

interface Cluster {
  id: string; name: string; host: string; port: number; token_id: string;
  verify_tls: boolean; ssh_conn?: string | null; has_secret?: boolean;
}
interface PveNode { node: string; status: string; cpu: number; maxcpu: number; mem: number; maxmem: number; disk: number; maxdisk: number; uptime: number }
interface Guest {
  vmid: number; name: string; type: "qemu" | "lxc"; node: string; status: string;
  cpu: number; maxcpu: number; mem: number; maxmem: number; uptime: number; tags: string[];
}
interface Overview { nodes: PveNode[]; guests: Guest[] }
interface Snapshot { name: string; description: string; snaptime: number | null; vmstate: number | null; parent: string | null }
interface PveTask { upid: string; node: string; type: string; id: string; user: string; status: string | null; starttime: number; endtime: number | null; running: boolean; ok: boolean }
interface TaskStatus { running: boolean; ok: boolean; exitstatus: string | null }
interface Confirm { title: string; text: string; label: string; danger?: boolean; onOk: () => void }

const EMPTY: Cluster = { id: "", name: "", host: "", port: 8006, token_id: "", verify_tls: false, ssh_conn: null };

const TASK_TYPES = new Set([
  "qmstart", "qmstop", "qmshutdown", "qmreboot", "qmsuspend", "qmresume", "qmsnapshot", "qmrollback", "qmdelsnapshot",
  "vzstart", "vzstop", "vzshutdown", "vzreboot", "vzsuspend", "vzresume", "vzsnapshot", "vzrollback", "vzdelsnapshot",
  "vzdump", "qmigrate", "vzmigrate",
]);

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const gib = (b: number) => (b / 1073741824).toFixed(b >= 10737418240 ? 0 : 1);
const pct = (a: number, b: number) => (b > 0 ? Math.min(100, (a / b) * 100) : 0);
const when = (s: number) => new Date(s * 1000).toLocaleString(locale(), { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit" });

function uptime(s: number): string {
  if (!s) return "—";
  const d = Math.floor(s / 86400), h = Math.floor((s % 86400) / 3600), m = Math.floor((s % 3600) / 60);
  return d ? `${d} d ${h} h` : h ? `${h} h ${m} min` : `${m} min`;
}

function Ring({ value, label, detail, color }: { value: number; label: string; detail: string; color: string }) {
  const v = Math.min(100, Math.max(0, value)), r = 30, c = 2 * Math.PI * r;
  const tone = v > 90 ? "var(--red)" : v > 75 ? "var(--amber)" : color;
  return (
    <div className="pxm-ring">
      <svg viewBox="0 0 72 72" width="72" height="72">
        <circle cx="36" cy="36" r={r} className="pxm-ring-track" />
        <circle cx="36" cy="36" r={r} className="pxm-ring-val" stroke={tone} strokeDasharray={`${(v / 100) * c} ${c}`} />
      </svg>
      <div className="pxm-ring-num">{v.toFixed(0)}<small>%</small></div>
      <div className="pxm-ring-label">{label}</div>
      <div className="pxm-ring-detail">{detail}</div>
    </div>
  );
}

function Meter({ label, value, text, color }: { label: string; value: number; text: string; color: string }) {
  const v = Math.min(100, Math.max(0, value));
  const tone = v > 90 ? "var(--red)" : v > 75 ? "var(--amber)" : color;
  return (
    <div className="pxm-meter">
      <div className="pxm-meter-top"><span>{label}</span><span>{text}</span></div>
      <div className="pxm-meter-bar"><i style={{ width: `${Math.max(v, 1.5)}%`, background: tone }} /></div>
    </div>
  );
}

const C_CPU = "#a78bfa", C_RAM = "#60a5fa", C_DISK = "#34d399";

export default function ProxmoxView({ onCommand }: { onCommand: (command: string, title: string) => void }) {
  const t = useT();
  const [clusters, setClusters] = useState<Cluster[] | null>(null);
  const [activeId, setActiveId] = useState("");
  const [ov, setOv] = useState<Overview | null>(null);
  const [tasks, setTasks] = useState<PveTask[]>([]);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [q, setQ] = useState("");
  const [statusFilter, setStatusFilter] = useState<"" | "running" | "stopped">("");
  const [conns, setConns] = useState<SshConn[]>([]);
  const [form, setForm] = useState<Cluster | null>(null);
  const [secret, setSecret] = useState("");
  const [formMsg, setFormMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [menu, setMenu] = useState("");
  const [snapGuest, setSnapGuest] = useState<Guest | null>(null);
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const alive = useRef(true);

  const cluster = clusters?.find((c) => c.id === activeId) ?? null;

  useEffect(() => () => { alive.current = false; }, []);

  const loadClusters = useCallback(async () => {
    const list = await invoke<Cluster[]>("proxmox_clusters");
    setClusters(list);
    setActiveId((cur) => (list.some((c) => c.id === cur) ? cur : list[0]?.id ?? ""));
    return list;
  }, []);

  useEffect(() => {
    loadClusters().then((l) => { if (!l.length) setForm({ ...EMPTY }); }).catch((e) => setError(String(e)));
    invoke<SshConn[]>("ssh_conns_get").then(setConns).catch(() => {});
  }, [loadClusters]);

  // overview polling (5 s)
  const refresh = useCallback(async () => {
    if (!activeId) return;
    try {
      const o = await invoke<Overview>("proxmox_overview", { id: activeId });
      if (alive.current) { setOv(o); setError(""); }
    } catch (e) { if (alive.current) setError(String(e)); }
  }, [activeId]);

  const refreshTasks = useCallback(async () => {
    if (!activeId) return;
    try {
      const t = await invoke<PveTask[]>("proxmox_tasks", { id: activeId });
      if (alive.current) setTasks(t);
    } catch { /* overview already surfaces connection errors */ }
  }, [activeId]);

  useEffect(() => {
    setOv(null); setTasks([]); setError("");
    if (!activeId) return;
    refresh();
    const t = setInterval(refresh, 5000);
    return () => clearInterval(t);
  }, [activeId, refresh]);

  const hasRunning = tasks.some((t) => t.running);
  useEffect(() => {
    if (!activeId) return;
    refreshTasks();
    const t = setInterval(refreshTasks, hasRunning ? 2000 : 6000);
    return () => clearInterval(t);
  }, [activeId, hasRunning, refreshTasks]);

  useEffect(() => {
    if (!menu) return;
    const close = (e: PointerEvent) => { if (!(e.target as HTMLElement).closest(".pxm-menu, .pxm-more")) setMenu(""); };
    document.addEventListener("pointerdown", close);
    return () => document.removeEventListener("pointerdown", close);
  }, [menu]);

  useEffect(() => {
    if (!notice) return;
    const t = setTimeout(() => setNotice(""), 4000);
    return () => clearTimeout(t);
  }, [notice]);

  // ---- actions ----
  const act = async (call: () => Promise<string>, ok: string) => {
    try {
      await call();
      setNotice(ok); setError("");
      refresh(); refreshTasks();
    } catch (e) { setError(String(e)); }
  };

  const guestAction = (g: Guest, action: string, ok: string) =>
    act(() => invoke<string>("proxmox_guest_action", { id: activeId, node: g.node, kind: g.type, vmid: g.vmid, action }), `${g.name || g.vmid}: ${ok}`);

  const askConfirm = (c: Confirm) => { setMenu(""); setConfirm(c); };

  const openConsole = (g: Guest) => {
    setMenu("");
    const conn = conns.find((c) => c.id === cluster?.ssh_conn);
    if (!conn) return;
    const remote = g.type === "qemu" ? `qm terminal ${g.vmid}` : `pct enter ${g.vmid}`;
    onCommand(`${sshCommand(conn).replace(/^ssh /, "ssh -t ")} ${remote}`, t("proxmox.console_title", { name: g.name || g.vmid }));
  };

  // ---- form ----
  const draft = (): Cluster => ({ ...form!, port: Number(form!.port) || 8006, ssh_conn: form!.ssh_conn || null, has_secret: undefined });

  const testForm = async () => {
    setBusy(true); setFormMsg(null);
    try {
      const v = await invoke<string>("proxmox_test", { cluster: draft(), secret: secret || null });
      setFormMsg({ ok: true, text: t("proxmox.connected", { version: v }) });
    } catch (e) { setFormMsg({ ok: false, text: String(e) }); }
    setBusy(false);
  };

  const saveForm = async () => {
    setBusy(true); setFormMsg(null);
    try {
      const saved = await invoke<Cluster>("proxmox_cluster_save", { cluster: draft(), secret: secret || null });
      await loadClusters();
      setActiveId(saved.id); setForm(null); setSecret("");
    } catch (e) { setFormMsg({ ok: false, text: String(e) }); }
    setBusy(false);
  };

  const deleteCluster = (c: Cluster) =>
    askConfirm({
      title: t("proxmox.del_title"), text: t("proxmox.del_text", { name: c.name }), label: t("common.delete"), danger: true,
      onOk: async () => {
        try { await invoke("proxmox_cluster_delete", { id: c.id }); const l = await loadClusters(); if (!l.length) setForm({ ...EMPTY }); }
        catch (e) { setError(String(e)); }
      },
    });

  // ---- derived ----
  const groups = useMemo(() => {
    if (!ov) return [];
    const needle = q.trim().toLowerCase();
    const match = (g: Guest) =>
      (!statusFilter || (statusFilter === "running" ? g.status === "running" : g.status !== "running")) &&
      (!needle || `${g.vmid} ${g.name} ${g.tags.join(" ")}`.toLowerCase().includes(needle));
    const filtering = !!needle || !!statusFilter;
    return ov.nodes
      .map((n) => ({ node: n, guests: ov.guests.filter((g) => g.node === n.node && match(g)) }))
      .filter((x) => !filtering || x.guests.length);
  }, [ov, q, statusFilter]);

  const field = (patch: Partial<Cluster>) => setForm((f) => (f ? { ...f, ...patch } : f));

  // ---- render ----
  if (clusters === null) return <div className="view"><p className="empty big">{t("common.loading")}</p></div>;

  if (form) {
    const editing = !!form.id;
    return (
      <div className="view">
        <header className="view-head">
          <div><h1>Proxmox</h1><p>{editing ? t("proxmox.edit_cluster") : t("proxmox.connect_sub")}</p></div>
          <div className="view-actions">
            {clusters.length > 0 && <button className="btn" onClick={() => { setForm(null); setSecret(""); setFormMsg(null); }}>{t("common.cancel")}</button>}
          </div>
        </header>
        {!editing && (
          <div className="card pxm-help">
            <div className="card-head"><KeyRound size={16} /><span>{t("proxmox.help_title")}</span></div>
            <ol>
              <li>{t("proxmox.help1")}<b>Datacenter → Permissions → API Tokens → Add</b>.</li>
              <li>{t("proxmox.help2_a")}<span className="mono">root@pam</span>{t("proxmox.help2_b")}<span className="mono">openterm</span>{t("proxmox.help2_c")}</li>
              <li><b>Privilege Separation:</b>{t("proxmox.help3_a")}<b>Datacenter → Permissions</b>{t("proxmox.help3_b")}<span className="mono">PVEVMAdmin</span>{t("proxmox.help3_c")}<span className="mono">/</span>.</li>
              <li>{t("proxmox.help4_a")}<span className="mono">{t("proxmox.help4_fmt")}</span>{t("proxmox.help4_b")}<span className="mono">root@pam!openterm</span>{t("proxmox.help4_c")}</li>
            </ol>
          </div>
        )}
        <div className="form-grid pxm-form">
          <label className="span3">{t("common.name")}<input value={form.name} placeholder="Homelab" onChange={(e) => field({ name: e.target.value })} /></label>
          <label className="span3">Host<input value={form.host} placeholder="192.168.1.10" onChange={(e) => field({ host: e.target.value })} /></label>
          <label className="span2">Port<input type="number" value={form.port} onChange={(e) => field({ port: Number(e.target.value) })} /></label>
          <label className="span4">{t("proxmox.token_id")}<input value={form.token_id} placeholder="root@pam!openterm" onChange={(e) => field({ token_id: e.target.value })} /></label>
          <label className="span3">
            {t("proxmox.token_secret")}
            <input type="password" autoComplete="off" value={secret} placeholder={form.has_secret ? t("proxmox.secret_saved") : "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"} onChange={(e) => setSecret(e.target.value)} />
          </label>
          <label className="span3">
            {t("proxmox.ssh_conn")}
            <select value={form.ssh_conn ?? ""} onChange={(e) => field({ ssh_conn: e.target.value || null })}>
              <option value="">{t("proxmox.none")}</option>
              {conns.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}
            </select>
          </label>
          <label className="span6 pxm-check">
            <span><input type="checkbox" checked={form.verify_tls} onChange={(e) => field({ verify_tls: e.target.checked })} /> {t("proxmox.verify_tls")}</span>
            <small className="dim">{t("proxmox.tls_hint")}</small>
          </label>
          {formMsg && <div className={`span6 ${formMsg.ok ? "pxm-ok" : "mcp-error"}`}>{formMsg.text}</div>}
          <div className="form-actions">
            <button className="btn" disabled={busy || !form.host || !form.token_id} onClick={testForm}>{t("proxmox.test_conn")}</button>
            <button className="btn primary" disabled={busy || !form.host || !form.token_id} onClick={saveForm}>{t("common.save")}</button>
          </div>
        </div>
      </div>
    );
  }

  const conn = conns.find((c) => c.id === cluster?.ssh_conn);

  return (
    <div className="view">
      <header className="view-head">
        <div><h1>Proxmox</h1><p>{cluster ? `${cluster.host}:${cluster.port}` : t("proxmox.no_cluster")}</p></div>
        <div className="view-actions">
          {clusters.length > 1 && (
            <select className="select" value={activeId} onChange={(e) => setActiveId(e.target.value)}>
              {clusters.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}
            </select>
          )}
          <button className="icon-btn" title={t("common.refresh")} onClick={() => { refresh(); refreshTasks(); }}><RefreshCw size={15} /></button>
          {cluster && <button className="icon-btn" title={t("proxmox.edit_cluster_tip")} onClick={() => { setForm({ ...cluster }); setSecret(""); setFormMsg(null); }}><Pencil size={15} /></button>}
          {cluster && <button className="icon-btn" title={t("proxmox.delete_cluster_tip")} onClick={() => deleteCluster(cluster)}><Trash2 size={15} /></button>}
          <button className="btn" onClick={() => { setForm({ ...EMPTY }); setSecret(""); setFormMsg(null); }}><Plus size={14} /> {t("proxmox.add_cluster")}</button>
        </div>
      </header>

      {error && <div className="mcp-error pxm-banner">{error}</div>}
      {notice && <div className="pxm-ok pxm-banner">{notice}</div>}
      {!ov && !error && <p className="empty big">{t("proxmox.fetching")}</p>}

      {ov && (() => {
        const run = ov.guests.filter((g) => g.status === "running");
        const vms = ov.guests.filter((g) => g.type === "qemu"), cts = ov.guests.filter((g) => g.type === "lxc");
        return (
        <>
          {ov.nodes.map((n) => {
            const online = n.status === "online";
            return (
              <section className={`pxm-hero ${online ? "" : "down"}`} key={n.node}>
                <div className="pxm-hero-id">
                  <div className="pxm-hero-icon"><Server size={20} /></div>
                  <div>
                    <div className="pxm-hero-name">{n.node} <span className={`pxm-pill ${online ? "on" : "off"}`}><i />{online ? "online" : n.status || "offline"}</span></div>
                    <div className="pxm-hero-sub"><Clock size={12} /> {online ? `uptime ${uptime(n.uptime)}` : t("proxmox.node_down")} · {t("proxmox.cores", { n: n.maxcpu })} · {gib(n.maxmem)} GiB RAM</div>
                  </div>
                </div>
                {online && (
                  <div className="pxm-rings">
                    <Ring label="CPU" value={n.cpu * 100} detail={t("proxmox.cores_short", { n: n.maxcpu })} color={C_CPU} />
                    <Ring label="RAM" value={pct(n.mem, n.maxmem)} detail={`${gib(n.mem)} / ${gib(n.maxmem)} GiB`} color={C_RAM} />
                    <Ring label={t("proxmox.disk")} value={pct(n.disk, n.maxdisk)} detail={`${gib(n.disk)} / ${gib(n.maxdisk)} GiB`} color={C_DISK} />
                  </div>
                )}
              </section>
            );
          })}

          <div className="pxm-stats">
            <div className="pxm-stat-tile"><Activity size={16} /><div><b>{run.length}<span>/{ov.guests.length}</span></b><small>{t("proxmox.stat_running")}</small></div></div>
            <div className="pxm-stat-tile vm"><Monitor size={16} /><div><b>{vms.filter((g) => g.status === "running").length}<span>/{vms.length}</span></b><small>{t("proxmox.stat_vms")}</small></div></div>
            <div className="pxm-stat-tile ct"><Box size={16} /><div><b>{cts.filter((g) => g.status === "running").length}<span>/{cts.length}</span></b><small>{t("proxmox.stat_cts")}</small></div></div>
          </div>

          <div className="pxm-toolbar">
            <div className="search-field"><Search size={15} /><input placeholder={t("proxmox.search_ph")} value={q} onChange={(e) => setQ(e.target.value)} /></div>
            <div className="seg pxm-seg">
              {([["", t("proxmox.f_all")], ["running", t("proxmox.f_running")], ["stopped", t("proxmox.f_stopped")]] as const).map(([v, l]) => (
                <button key={v} className={statusFilter === v ? "on" : ""} onClick={() => setStatusFilter(v)}>{l}</button>
              ))}
            </div>
          </div>

          {groups.map(({ node, guests }) => (
            <section key={node.node} className="pxm-group">
              {ov.nodes.length > 1 && <div className="section-title">{node.node} <span className="dim">· {guests.length}</span></div>}
              {guests.length === 0 && <p className="empty">{t("proxmox.no_guests")}</p>}
              <div className="pxm-grid">
              {guests.map((g) => {
                const key = `${g.node}/${g.vmid}`;
                const running = g.status === "running";
                const stopped = g.status === "stopped";
                const Icon = g.type === "qemu" ? Monitor : Box;
                return (
                  <article className={`pxm-card ${running ? "on" : "off"} ${g.type} ${menu === key ? "menu-open" : ""}`} key={key}>
                    <header className="pxm-card-head">
                      <div className="pxm-card-icon"><Icon size={16} /><span className={`pxm-dot ${running ? "on" : stopped ? "off" : "mid"}`} title={g.status} /></div>
                      <div className="pxm-card-title">
                        <div className="pxm-name" title={g.name}>{g.name || `(${g.type} ${g.vmid})`}</div>
                        <div className="pxm-card-sub"><span className="mono">{g.vmid}</span> · {g.type === "qemu" ? "VM" : "LXC"} · {running ? uptime(g.uptime) : stopped ? t("proxmox.stopped_lc") : g.status}</div>
                      </div>
                      <span className="pxm-menu-wrap">
                        <button className="icon-btn pxm-act" title={t("proxmox.more")} onClick={() => setMenu(menu === key ? "" : key)}><MoreHorizontal size={15} /></button>
                        {menu === key && (
                          <div className="pxm-menu">
                            {!stopped && (
                              <button className="danger" onClick={() => askConfirm({
                                title: t("proxmox.force_title"), text: t("proxmox.force_text", { name: g.name || g.vmid }),
                                label: t("proxmox.force_label"), danger: true, onOk: () => guestAction(g, "stop", t("proxmox.ok_stop")),
                              })}><X size={13} /> {t("proxmox.force_label")}</button>
                            )}
                            <button onClick={() => { setMenu(""); setSnapGuest(g); }}><Camera size={13} /> {t("proxmox.snapshots")}</button>
                            <button onClick={() => { setMenu(""); act(() => invoke<string>("proxmox_backup", { id: activeId, node: g.node, vmid: g.vmid }), `${g.name || g.vmid}: ${t("proxmox.ok_backup")}`); }}><DatabaseBackup size={13} /> {t("proxmox.backup_now")}</button>
                            <button disabled={!conn} title={conn ? "" : t("proxmox.console_tip")} onClick={() => openConsole(g)}><SquareTerminal size={13} /> {t("proxmox.console")}</button>
                          </div>
                        )}
                      </span>
                    </header>

                    {running ? (
                      <div className="pxm-card-meters">
                        <Meter label="CPU" value={g.cpu * 100} text={`${(g.cpu * 100).toFixed(1)}%`} color={C_CPU} />
                        <Meter label="RAM" value={pct(g.mem, g.maxmem)} text={`${gib(g.mem)} / ${gib(g.maxmem)} GiB`} color={C_RAM} />
                      </div>
                    ) : (
                      <div className="pxm-card-idle">{t("proxmox.allocated", { ram: gib(g.maxmem), cpu: g.maxcpu || "?" })}</div>
                    )}

                    <footer className="pxm-card-foot">
                      <div className="pxm-tags">{g.tags.map((tag) => <span className="pxm-tag" key={tag}>{tag}</span>)}</div>
                      <div className="pxm-actions">
                        {stopped && <button className="pxm-start" onClick={() => guestAction(g, "start", t("proxmox.ok_start"))}><Play size={12} /> {t("proxmox.start")}</button>}
                        {g.status === "paused" && <button className="pxm-start" onClick={() => guestAction(g, "resume", t("proxmox.ok_resume"))}><Play size={12} /> {t("proxmox.resume")}</button>}
                        {running && conn && <button className="icon-btn pxm-act" title={t("proxmox.console")} onClick={() => openConsole(g)}><SquareTerminal size={14} /></button>}
                        {running && <button className="icon-btn pxm-act" title={t("proxmox.restart")} onClick={() => guestAction(g, "reboot", t("proxmox.ok_reboot"))}><RotateCcw size={14} /></button>}
                        {running && <button className="icon-btn pxm-act" title={t("proxmox.shutdown")} onClick={() => guestAction(g, "shutdown", t("proxmox.ok_shutdown"))}><Power size={14} /></button>}
                      </div>
                    </footer>
                  </article>
                );
              })}
              </div>
            </section>
          ))}
          {groups.length === 0 && <p className="empty">{t("proxmox.nothing")}</p>}

          <div className="section-title">{t("proxmox.recent")} {hasRunning && <span className="badge">{t("proxmox.running_badge")}</span>}</div>
          <div className="pxm-tasks">
            {tasks.length === 0 && <p className="empty">{t("proxmox.no_tasks")}</p>}
            {tasks.map((task) => (
              <div className="pxm-task" key={task.upid} title={task.upid}>
                <span className={`pxm-dot ${task.running ? "mid pulse" : task.ok ? "on" : "bad"}`} />
                <span className="pxm-tname">{TASK_TYPES.has(task.type) ? t(`proxmox.task_${task.type}`) : task.type}{task.id ? <span className="dim"> · {task.id}</span> : null}</span>
                <span className={`pxm-tstatus ${task.running ? "run" : task.ok ? "ok" : "bad"}`}>{task.running ? t("proxmox.in_progress") : task.ok ? "OK" : task.status ?? "?"}</span>
                <span className="dim small mono">{when(task.starttime)}</span>
              </div>
            ))}
          </div>
        </>
        );
      })()}

      {snapGuest && cluster && (
        <SnapshotDialog
          clusterId={cluster.id} guest={snapGuest} alive={alive}
          onClose={() => setSnapGuest(null)} onChanged={() => { refresh(); refreshTasks(); }} askConfirm={setConfirm}
        />
      )}

      {confirm && (
        <div className="pxm-overlay" style={{ zIndex: 60 }} onClick={() => setConfirm(null)}>
          <div className="pxm-dialog small" onClick={(e) => e.stopPropagation()}>
            <h3>{confirm.title}</h3>
            <p className="dim">{confirm.text}</p>
            <div className="pxm-dialog-actions">
              <button className="btn" onClick={() => setConfirm(null)}>{t("common.cancel")}</button>
              <button className={`btn primary ${confirm.danger ? "danger" : ""}`} onClick={() => { const c = confirm; setConfirm(null); c.onOk(); }}>{confirm.label}</button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

function SnapshotDialog({ clusterId, guest, alive, onClose, onChanged, askConfirm }: {
  clusterId: string; guest: Guest; alive: React.RefObject<boolean>;
  onClose: () => void; onChanged: () => void; askConfirm: (c: Confirm) => void;
}) {
  const t = useT();
  const [snaps, setSnaps] = useState<Snapshot[] | null>(null);
  const [name, setName] = useState("");
  const [desc, setDesc] = useState("");
  const [vmstate, setVmstate] = useState(false);
  const [error, setError] = useState("");
  const [working, setWorking] = useState("");
  const base = { id: clusterId, node: guest.node, kind: guest.type, vmid: guest.vmid };

  const load = useCallback(() =>
    invoke<Snapshot[]>("proxmox_snapshots", base)
      .then((s) => { if (alive.current) { setSnaps(s); setError(""); } })
      .catch((e) => { if (alive.current) setError(String(e)); }),
  // eslint-disable-next-line react-hooks/exhaustive-deps
  [clusterId, guest.node, guest.type, guest.vmid]);

  useEffect(() => { load(); }, [load]);

  // runs a snapshot task and waits until Proxmox finishes it, then reloads the list
  const run = async (label: string, upidCall: () => Promise<string>) => {
    setWorking(label); setError("");
    try {
      const upid = await upidCall();
      onChanged();
      for (let i = 0; i < 300 && alive.current; i++) {
        const s = await invoke<TaskStatus>("proxmox_task_status", { id: clusterId, node: guest.node, upid });
        if (!s.running) {
          if (!s.ok) setError(t("proxmox.task_failed", { error: s.exitstatus ?? t("proxmox.unknown") }));
          break;
        }
        await sleep(1000);
      }
      await load();
      onChanged();
    } catch (e) { setError(String(e)); }
    if (alive.current) setWorking("");
  };

  const create = () => {
    const n = name.trim();
    if (!/^[A-Za-z][A-Za-z0-9_-]*$/.test(n)) { setError(t("proxmox.snap_name_err")); return; }
    run(t("proxmox.creating"), () => invoke<string>("proxmox_snapshot_create", { ...base, name: n, description: desc.trim() || null, vmstate: vmstate && guest.type === "qemu" }))
      .then(() => { setName(""); setDesc(""); });
  };

  return (
    <div className="pxm-overlay" onClick={onClose}>
      <div className="pxm-dialog" onClick={(e) => e.stopPropagation()}>
        <div className="pxm-dialog-head">
          <h3>{t("proxmox.snap_title", { name: guest.name || guest.vmid })} <span className="dim mono">#{guest.vmid}</span></h3>
          <button className="icon-btn sm" onClick={onClose}><X size={15} /></button>
        </div>
        {error && <div className="mcp-error">{error}</div>}
        {working && <div className="dim small pxm-working"><RefreshCw size={12} className="pxm-spin" /> {working}</div>}
        <div className="pxm-snaps">
          {snaps === null && <p className="empty">{t("common.loading")}</p>}
          {snaps?.length === 0 && <p className="empty">{t("proxmox.no_snaps")}</p>}
          {snaps?.map((s) => (
            <div className="snip-row pxm-snap" key={s.name}>
              <div className="snip-text">
                <div className="snip-name">{s.name}{s.vmstate ? <span className="tag">{t("proxmox.with_ram")}</span> : null}</div>
                <div className="snip-cmd dim">{s.snaptime ? when(s.snaptime) : ""}{s.description ? ` · ${s.description}` : ""}</div>
              </div>
              <button className="btn sm" disabled={!!working} onClick={() => askConfirm({
                title: t("proxmox.restore_title"), text: t("proxmox.restore_text", { name: guest.name || guest.vmid, snap: s.name }),
                label: t("proxmox.restore"), danger: true, onOk: () => run(t("proxmox.restoring"), () => invoke<string>("proxmox_snapshot_rollback", { ...base, name: s.name })),
              })}><RotateCcw size={12} /> {t("proxmox.restore")}</button>
              <button className="icon-btn sm" title={t("common.delete")} disabled={!!working} onClick={() => askConfirm({
                title: t("proxmox.del_snap_title"), text: t("proxmox.del_snap_text", { snap: s.name }), label: t("common.delete"), danger: true,
                onOk: () => run(t("proxmox.deleting"), () => invoke<string>("proxmox_snapshot_delete", { ...base, name: s.name })),
              })}><Trash2 size={14} /></button>
            </div>
          ))}
        </div>
        <div className="pxm-snap-new">
          <input placeholder={t("proxmox.snap_name_ph")} value={name} onChange={(e) => setName(e.target.value)} />
          <input placeholder={t("proxmox.snap_desc_ph")} value={desc} onChange={(e) => setDesc(e.target.value)} />
          {guest.type === "qemu" && <label className="pxm-vmstate"><input type="checkbox" checked={vmstate} onChange={(e) => setVmstate(e.target.checked)} /> {t("proxmox.with_ram")}</label>}
          <button className="btn primary" disabled={!!working || !name.trim()} onClick={create}><Check size={14} /> {t("proxmox.create")}</button>
        </div>
      </div>
    </div>
  );
}
