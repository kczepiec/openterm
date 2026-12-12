import { AiSettings } from "./AiPanel";
import { AskAlwaysSettings } from "./AskAlwaysSettings";
import { BrowserSettings } from "./BrowserSettings";
import { UPDATE_CHECK, UPDATE_RESULT, type UpdateResult } from "./UpdateIsland";
import { ProvidersSettings } from "./Providers";
import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Boxes, Copy, Pencil, Play, Plus, RotateCw, Square, Star, Terminal as TermIcon, Trash2, X, Server, ScrollText, Palette, SquareTerminal, Sparkles, Plug, Info, Globe } from "lucide-react";
import { getTauriVersion } from "@tauri-apps/api/app";
import { version as reactVersion } from "react";
import xtermPkg from "@xterm/xterm/package.json";
import appPkg from "../../package.json";
import OpenTermLogo from "./Logo";
import { Effect, getCurrentWindow } from "@tauri-apps/api/window";
import { parseQuick, SshConn, sshAddress, sshCommand } from "../ssh";
import { THEMES } from "../themes";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, Container, Port, PORT_NAMES } from "../api";
import { shortStatus } from "./RightPanel";
import { getLangSetting, LANGS, setLang, useT } from "../i18n";
import type { LangSetting } from "../i18n";

export function ViewShell({ title, subtitle, actions, children }: { title: string; subtitle?: string; actions?: React.ReactNode; children: React.ReactNode }) {
  return (
    <div className="view">
      <header className="view-head">
        <div>
          <h1>{title}</h1>
          {subtitle && <p>{subtitle}</p>}
        </div>
        <div className="view-actions">{actions}</div>
      </header>
      <div className="view-body">{children}</div>
    </div>
  );
}

export function SessionsView({ tabs, activeId, onSelect, onClose }: {
  tabs: { id: string; title: string }[]; activeId: string; onSelect: (id: string) => void; onClose: (id: string) => void;
}) {
  const t = useT();
  return (
    <ViewShell title={t("views.sessions")} subtitle={t("views.openTabs", { count: tabs.length })}>
      <ul className="list">
        {tabs.map((tb) => (
          <li key={tb.id} className={`list-item ${tb.id === activeId ? "current" : ""}`} onClick={() => onSelect(tb.id)}>
            <TermIcon size={16} />
            <span className="grow mono">{tb.title}</span>
            {tb.id === activeId && <span className="badge">{t("views.active")}</span>}
            <button className="icon-btn sm ghost" onClick={(e) => { e.stopPropagation(); onClose(tb.id); }}><X size={14} /></button>
          </li>
        ))}
      </ul>
    </ViewShell>
  );
}

export function SshView({ conns, setConns, status, configHosts, onConnect, initialEdit }: {
  conns: SshConn[]; setConns: (c: SshConn[]) => void; status: Record<string, boolean | undefined>;
  configHosts: string[]; onConnect: (c: SshConn) => void; initialEdit?: boolean;
}) {
  const t = useT();
  const [quick, setQuick] = useState("");
  const [editing, setEditing] = useState<SshConn | null>(initialEdit ? { id: "", name: "", host: "" } : null);
  const [filter, setFilter] = useState("");

  const saveConn = (c: SshConn) => {
    const clean = { ...c, name: c.name.trim() || c.host, port: c.port || undefined, user: c.user?.trim() || undefined,
      identity: c.identity?.trim() || undefined, group: c.group?.trim() || undefined, extra: c.extra?.trim() || undefined };
    if (!clean.host.trim()) return;
    setConns(c.id ? conns.map((x) => (x.id === c.id ? clean : x)) : [...conns, { ...clean, id: crypto.randomUUID() }]);
    setEditing(null);
  };

  const visible = conns.filter((c) => (c.name + c.host + (c.user ?? "") + (c.group ?? "")).toLowerCase().includes(filter.toLowerCase()));
  const groups = [...new Set(visible.map((c) => c.group || ""))].sort((a, b) => (a === "" ? 1 : b === "" ? -1 : a.localeCompare(b)));
  const unsaved = configHosts.filter((h) => !conns.some((c) => c.host === h));

  return (
    <ViewShell title="SSH" subtitle={t("views.sshSubtitle")}
      actions={<button className="btn primary" onClick={() => setEditing({ id: "", name: "", host: "" })}><Plus size={14} /> {t("views.newConn")}</button>}>
      <form className="quick-connect" onSubmit={(e) => {
        e.preventDefault();
        const c = parseQuick(quick);
        if (c) { onConnect(c); setQuick(""); }
      }}>
        <input placeholder={t("views.quickPlaceholder")} value={quick} onChange={(e) => setQuick(e.target.value)} />
        <button className="btn" type="button" title={t("views.saveAsConn")} onClick={() => { const c = parseQuick(quick); if (c) setEditing({ ...c, id: "" }); }}>{t("common.save")}</button>
        <button className="btn primary" type="submit">{t("views.connect")}</button>
      </form>

      {editing && (
        <form className="form-grid" onSubmit={(e) => { e.preventDefault(); saveConn(editing); }}>
          <label className="span2">{t("common.name")}<input autoFocus value={editing.name} placeholder="Proxmox" onChange={(e) => setEditing({ ...editing, name: e.target.value })} /></label>
          <label className="span2">Host<input value={editing.host} placeholder="192.168.1.10" required onChange={(e) => setEditing({ ...editing, host: e.target.value })} /></label>
          <label>{t("views.user")}<input value={editing.user ?? ""} placeholder="root" onChange={(e) => setEditing({ ...editing, user: e.target.value })} /></label>
          <label>Port<input type="number" value={editing.port ?? ""} placeholder="22" onChange={(e) => setEditing({ ...editing, port: Number(e.target.value) || undefined })} /></label>
          <label className="span3">{t("views.identity")}<input value={editing.identity ?? ""} placeholder="~/.ssh/id_ed25519" onChange={(e) => setEditing({ ...editing, identity: e.target.value })} /></label>
          <label className="span2">{t("views.group")}<input value={editing.group ?? ""} placeholder="Homelab" onChange={(e) => setEditing({ ...editing, group: e.target.value })} /></label>
          <label>{t("views.favorite")}<select value={editing.favorite ? "1" : "0"} onChange={(e) => setEditing({ ...editing, favorite: e.target.value === "1" })}><option value="1">{t("common.yes")}</option><option value="0">{t("common.no")}</option></select></label>
          <label className="span6">{t("views.extraArgs")}<input className="mono" value={editing.extra ?? ""} placeholder="-L 8006:localhost:8006" onChange={(e) => setEditing({ ...editing, extra: e.target.value })} /></label>
          <div className="form-actions">
            <span className="setting-hint grow">{t("views.noPasswords")}</span>
            <button className="btn" type="button" onClick={() => setEditing(null)}>{t("common.cancel")}</button>
            <button className="btn primary" type="submit">{editing.id ? t("views.saveChanges") : t("common.add")}</button>
          </div>
        </form>
      )}

      {conns.length > 4 && (
        <div className="quick-connect"><input placeholder={t("views.filterConns")} value={filter} onChange={(e) => setFilter(e.target.value)} /></div>
      )}

      {conns.length === 0 && !editing && <div className="empty big">{t("views.noConns")}</div>}

      {groups.map((g) => (
        <div key={g || "_"}>
          {(groups.length > 1 || g) && <div className="section-title">{g || t("views.noGroup")}</div>}
          <div className="ssh-grid">
            {visible.filter((c) => (c.group || "") === g).map((c) => (
              <div key={c.id} className="ssh-card" onDoubleClick={() => onConnect(c)}>
                <div className="ssh-card-top">
                  <span className={`dot ${status[c.id] === undefined ? "neutral" : status[c.id] ? "on" : "err"}`}
                    title={status[c.id] === undefined ? t("views.checking") : status[c.id] ? t("views.reachable") : t("views.unreachable")} />
                  <span className="grow">{c.name}</span>
                  <button className={`icon-btn sm ghost star ${c.favorite ? "on" : ""}`} title={t("views.showInQuick")}
                    onClick={() => setConns(conns.map((x) => (x.id === c.id ? { ...x, favorite: !x.favorite } : x)))}>
                    <Star size={14} fill={c.favorite ? "currentColor" : "none"} />
                  </button>
                </div>
                <div className="ssh-card-addr">{sshAddress(c)}</div>
                <div className="ssh-card-foot">
                  <span className="grow">{c.identity ? t("views.keyName", { name: c.identity.split("/").pop() ?? "" }) : ""}</span>
                  <button className="icon-btn sm ghost" title={t("views.copyCommand")} onClick={() => navigator.clipboard.writeText(sshCommand(c))}><Copy size={13} /></button>
                  <button className="icon-btn sm ghost" title={t("common.edit")} onClick={() => setEditing(c)}><Pencil size={13} /></button>
                  <button className="icon-btn sm ghost" title={t("common.delete")} onClick={() => setConns(conns.filter((x) => x.id !== c.id))}><Trash2 size={13} /></button>
                  <button className="btn sm primary" onClick={() => onConnect(c)}>{t("views.connect")}</button>
                </div>
              </div>
            ))}
          </div>
        </div>
      ))}

      {unsaved.length > 0 && (
        <>
          <div className="section-title">{t("views.fromConfig")}</div>
          <ul className="list">
            {unsaved.map((h) => (
              <li key={h} className="list-item" onClick={() => onConnect({ id: "cfg-" + h, name: h, host: h })}>
                <Server size={16} /><span className="grow">{h}</span>
                <button className="btn sm" onClick={(e) => { e.stopPropagation(); setConns([...conns, { id: crypto.randomUUID(), name: h, host: h, group: "ssh config" }]); }}>
                  <Plus size={12} /> {t("common.save")}
                </button>
              </li>
            ))}
          </ul>
        </>
      )}
    </ViewShell>
  );
}

export function ContainersView({ containers, onRefresh, onLogs }: { containers: Container[] | null; onRefresh: () => void; onLogs: (c: Container) => void }) {
  const t = useT();
  const act = async (c: Container, a: "start" | "stop" | "restart") => {
    await api.dockerAction(c.id, a).catch(() => {});
    onRefresh();
  };
  return (
    <ViewShell title={t("views.containers")} subtitle="Docker" actions={<button className="btn" onClick={onRefresh}><RotateCw size={14} /> {t("common.refresh")}</button>}>
      {containers === null ? <div className="empty big">{t("views.dockerDown")}</div> :
        containers.length === 0 ? <div className="empty big">{t("views.noContainers")}</div> : (
          <table className="table">
            <thead><tr><th></th><th>{t("common.name")}</th><th>{t("views.image")}</th><th>{t("views.status")}</th><th>{t("views.ports")}</th><th></th></tr></thead>
            <tbody>
              {containers.map((c) => (
                <tr key={c.id}>
                  <td><span className={`dot ${c.state === "running" ? "on" : "off"}`} /></td>
                  <td>{c.name}</td>
                  <td className="dim mono">{c.image}</td>
                  <td className="dim">{shortStatus(c.status)}</td>
                  <td className="dim mono small">{c.ports}</td>
                  <td className="actions">
                    <button className="icon-btn sm ghost" title={t("views.logs")} onClick={() => onLogs(c)}><ScrollText size={14} /></button>
                    <button className="icon-btn sm ghost" title="Restart" onClick={() => act(c, "restart")}><RotateCw size={14} /></button>
                    {c.state === "running"
                      ? <button className="icon-btn sm ghost" title="Stop" onClick={() => act(c, "stop")}><Square size={12} /></button>
                      : <button className="icon-btn sm ghost" title="Start" onClick={() => act(c, "start")}><Play size={13} /></button>}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
    </ViewShell>
  );
}

export function PortsView({ ports }: { ports: Port[] }) {
  const t = useT();
  return (
    <ViewShell title={t("views.portsTitle")} subtitle={t("views.portsSubtitle")}>
      <table className="table">
        <thead><tr><th>{t("views.port")}</th><th>{t("views.service")}</th><th>{t("views.process")}</th><th>PID</th><th></th></tr></thead>
        <tbody>
          {ports.map((p) => (
            <tr key={p.port}>
              <td className="mono">{p.port}</td>
              <td>{PORT_NAMES[p.port] ?? "—"}</td>
              <td className="dim">{p.process}</td>
              <td className="dim mono">{p.pid}</td>
              <td className="actions"><button className="btn sm" onClick={() => openUrl(`http://localhost:${p.port}`)}>{t("common.open")}</button></td>
            </tr>
          ))}
        </tbody>
      </table>
    </ViewShell>
  );
}

export function LogsView({ containers, onOpen }: { containers: Container[] | null; onOpen: (c: Container) => void }) {
  const t = useT();
  const running = containers?.filter((c) => c.state === "running") ?? [];
  return (
    <ViewShell title={t("views.logs")} subtitle={t("views.logsSubtitle")}>
      {running.length === 0 ? <div className="empty big">{t("views.noRunning")}</div> : (
        <ul className="list">
          {running.map((c) => (
            <li key={c.id} className="list-item" onClick={() => onOpen(c)}>
              <Boxes size={16} /><span className="grow">{c.name}</span><span className="dim mono">docker logs -f {c.name}</span>
            </li>
          ))}
        </ul>
      )}
    </ViewShell>
  );
}

export function PlaceholderView({ title }: { title: string }) {
  const t = useT();
  return (
    <ViewShell title={title}>
      <div className="empty big">{t("views.comingSoon")}</div>
    </ViewShell>
  );
}

export interface Settings {
  fontSize: number;
  showRightPanel: boolean;
  themeId: string;
  opacity: number;
  blur: boolean;
  cursorStyle: "bar" | "block" | "underline";
  /** Sidebar views the user switched off (chosen in the first-run wizard or in the Appearance tab). */
  hiddenNav: string[];
  /** Sidebar views pinned to the top, in pin order. */
  pinnedNav: string[];
}

export const DEFAULT_SETTINGS: Settings = { fontSize: 14, showRightPanel: true, themeId: "charcoal", opacity: 1, blur: true, cursorStyle: "bar", hiddenNav: [], pinnedNav: [] };

/** iOS-style on/off switch (native checkbox underneath for keyboard + a11y). */
export function Switch({ checked, onChange, label }: { checked: boolean; onChange: (v: boolean) => void; label?: string }) {
  return (
    <label className="switch" title={label}>
      <input type="checkbox" checked={checked} aria-label={label} onChange={(e) => onChange(e.target.checked)} />
      <span />
    </label>
  );
}

function AgentsHomeSettings() {
  const t = useT();
  const [dir, setDir] = useState("");
  const [msg, setMsg] = useState("");
  useEffect(() => { invoke<string>("agents_home_get").then(setDir, (e) => setMsg(String(e))); }, []);
  const apply = async (path: string) => {
    try {
      setDir(await invoke<string>("agents_home_set", { path }));
      setMsg("");
      const { resetWorkspaces, loadSkills } = await import("./agentChat");
      resetWorkspaces(); void loadSkills();
    } catch (e) { setMsg(String(e)); }
  };
  const pick = async () => {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const d = await open({ directory: true, multiple: false, defaultPath: dir || undefined });
    if (typeof d === "string") await apply(d);
  };
  return (
    <section className="set-group">
      <h2>{t("settings.agentsHome")}</h2>
      <div className="set-card">
        <SettingRow title={t("settings.agentsFolder")} hint={t("settings.agentsFolderHint")}>
          <button className="btn sm" onClick={pick}>{t("settings.change")}</button>
          <button className="btn sm ghost" onClick={() => apply("")}>{t("settings.useDefault")}</button>
        </SettingRow>
        <div className="set-row"><code className="mono grow">{dir}</code></div>
        {msg && <div className="set-row"><div className="mcp-error">{msg}</div></div>}
      </div>
    </section>
  );
}

export function SettingRow({ title, hint, children }: { title: string; hint?: React.ReactNode; children?: React.ReactNode }) {
  return (
    <div className="set-row">
      <div className="set-text"><div>{title}</div>{hint && <div className="setting-hint">{hint}</div>}</div>
      <div className="set-control">{children}</div>
    </div>
  );
}

const SETTINGS_TABS = [
  { id: "look", label: "settings.tabLook", icon: Palette },
  { id: "term", label: "settings.tabTerm", icon: SquareTerminal },
  { id: "ai", label: "settings.tabAi", icon: Sparkles },
  { id: "providers", label: "providers.tab", icon: Boxes },
  { id: "browser", label: "settings.tabBrowser", icon: Globe },
  { id: "mcp", label: "settings.tabMcp", icon: Plug },
  { id: "about", label: "settings.tabAbout", icon: Info },
] as const;

interface AppInfo { os: string; os_version: string; kernel: string; arch: string; host: string; profile: string }

/** About tab: app/runtime versions and host system, with one-click copy for bug reports. */
function AboutSettings({ shell, onGuide }: { shell: string; onGuide?: () => void }) {
  const t = useT();
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [tauri, setTauri] = useState("—");
  const [copied, setCopied] = useState(false);
  const [upd, setUpd] = useState<UpdateResult | { status: "checking" } | null>(null);
  useEffect(() => {
    const onResult = (e: Event) => setUpd((e as CustomEvent<UpdateResult>).detail);
    window.addEventListener(UPDATE_RESULT, onResult);
    return () => window.removeEventListener(UPDATE_RESULT, onResult);
  }, []);
  const checkUpdate = () => { setUpd({ status: "checking" }); window.dispatchEvent(new Event(UPDATE_CHECK)); };
  const updText = !upd ? null : upd.status === "checking" ? t("update.checking") : upd.status === "latest" ? t("update.latest")
    : upd.status === "found" ? t("update.foundIn", { version: upd.version }) : t("update.checkFailed");
  useEffect(() => {
    invoke<AppInfo>("app_info").then(setInfo, () => {});
    getTauriVersion().then((v) => v && setTauri(v), () => {});
  }, []);
  const rows: [string, string][] = [
    [t("settings.aboutVersion"), `${appPkg.version}${info?.profile === "debug" ? " (dev)" : ""}`],
    ["Tauri", tauri],
    ["xterm.js", xtermPkg.version],
    ["React", reactVersion],
    [t("settings.shell"), shell || "—"],
    [t("settings.aboutSystem"), info ? `${info.os}${info.os_version && !info.os.includes(info.os_version) ? ` ${info.os_version}` : ""}` : "—"],
    [t("settings.aboutKernel"), info?.kernel || "—"],
    [t("settings.aboutArch"), info?.arch || "—"],
    [t("settings.aboutComputer"), info?.host || "—"],
  ];
  const copy = () => {
    navigator.clipboard.writeText(rows.map(([k, v]) => `${k}: ${v}`).join("\n"));
    setCopied(true); setTimeout(() => setCopied(false), 1500);
  };
  return (
    <>
      <div className="about-head">
        <OpenTermLogo size={56} />
        <div className="grow">
          <div className="about-name">OpenTerm</div>
          <div className="setting-hint">{t("settings.aboutTagline", { version: appPkg.version })}</div>
          {updText && <div className="setting-hint about-upd" role="status">{updText}</div>}
        </div>
        <button className="btn sm" disabled={upd?.status === "checking"} onClick={checkUpdate}>{t("update.check")}</button>
        {onGuide && <button className="btn sm" onClick={onGuide}>{t("settings.guide")}</button>}
        <button className="btn sm" onClick={copy}>{copied ? t("common.copied") : t("settings.copyInfo")}</button>
      </div>
      <div className="set-card">
        {rows.map(([k, v]) => (
          <div className="set-row about-row" key={k}><div className="set-text">{k}</div><span className="mono about-val">{v}</span></div>
        ))}
      </div>
    </>
  );
}

export function SettingsView({ settings, setSettings, shell, onClose, initialTab = "look", onGuide, onCommand, nav = [] }: { settings: Settings; setSettings: (s: Settings) => void; shell: string; onClose: () => void; initialTab?: (typeof SETTINGS_TABS)[number]["id"]; onGuide?: () => void; onCommand?: (command: string, title: string) => void; nav?: { id: string; label: string; icon: React.ComponentType<{ size?: number }> }[] }) {
  const t = useT();
  const [langSel, setLangSel] = useState<LangSetting>(getLangSetting());
  const set = (p: Partial<Settings>) => setSettings({ ...settings, ...p });
  const [tab, setTab] = useState<(typeof SETTINGS_TABS)[number]["id"]>(initialTab);
  useEffect(() => {
    const k = (e: KeyboardEvent) => { if (e.key === "Escape") { e.stopPropagation(); onClose(); } };
    window.addEventListener("keydown", k, true);
    return () => window.removeEventListener("keydown", k, true);
  }, [onClose]);
  const current = SETTINGS_TABS.find((x) => x.id === tab)!;
  return (
    <div className="overlay set-overlay" onMouseDown={onClose}>
      <div className="set-dialog" role="dialog" tabIndex={-1} aria-label={t("common.settings")} onMouseDown={(e) => e.stopPropagation()}>
        <aside className="set-side">
          <div className="set-side-title">{t("common.settings")}</div>
          {SETTINGS_TABS.map((x) => (
            <button key={x.id} className={tab === x.id ? "on" : ""} onClick={() => setTab(x.id)}><x.icon size={15} /> {t(x.label)}</button>
          ))}
        </aside>
        <div className="set-main">
          <header className="set-main-head">
            <h2>{t(current.label)}</h2>
            <button className="icon-btn" title={t("settings.closeEsc")} onClick={onClose}><X size={16} /></button>
          </header>
          <div className="set-body settings">
            {tab === "look" && (
          <>
          {nav.length > 0 && (
            <div className="set-card">
              <div className="set-row col">
                <div className="set-text"><div>{t("settings.sidebar")}</div><div className="setting-hint">{t("settings.sidebarHint")}</div></div>
                <div className="nav-pick">
                  {nav.filter((n) => n.id !== "terminal" && n.id !== "settings").map((n) => {
                    const on = !settings.hiddenNav.includes(n.id);
                    return (
                      <button key={n.id} className={on ? "on" : ""} onClick={() => set({ hiddenNav: on ? [...settings.hiddenNav, n.id] : settings.hiddenNav.filter((x) => x !== n.id) })}>
                        <n.icon size={14} /> {n.label}
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>
          )}
          <div className="set-card">
            <div className="set-row col">
              <div className="set-text"><div>{t("settings.colors")}</div></div>
              <div className="theme-grid">
                {THEMES.map((th) => (
                  <button key={th.id} className={`theme-card ${settings.themeId === th.id ? "selected" : ""}`} onClick={() => set({ themeId: th.id })}>
                    <div className="theme-preview" style={{ background: th.bg }}>
                      <div className="tp-side" style={{ background: th.sidebar }} />
                      <div className="tp-main">
                        <div className="tp-line" style={{ background: th.accent, width: "55%" }} />
                        <div className="tp-line" style={{ background: th.term.green, width: "80%" }} />
                        <div className="tp-line" style={{ background: th.textDim, width: "40%" }} />
                      </div>
                    </div>
                    <span>{th.name}</span>
                  </button>
                ))}
              </div>
            </div>
            <SettingRow title={t("settings.opacity")} hint={t("settings.opacityHint")}>
              <input type="range" min={30} max={100} value={Math.round(settings.opacity * 100)} onChange={(e) => set({ opacity: Number(e.target.value) / 100 })} />
              <span className="set-value">{Math.round(settings.opacity * 100)}%</span>
            </SettingRow>
            <SettingRow title={t("settings.blur")} hint={t("settings.blurHint")}>
              <Switch checked={settings.blur} onChange={(v) => set({ blur: v })} label={t("settings.blur")} />
            </SettingRow>
            <SettingRow title={t("settings.sidePanel")} hint={t("settings.sidePanelHint")}>
              <Switch checked={settings.showRightPanel} onChange={(v) => set({ showRightPanel: v })} label={t("settings.sidePanel")} />
            </SettingRow>
            <SettingRow title={t("settings.language")} hint={t("settings.languageHint")}>
              <div className="seg compact">
                {([["auto", t("settings.langAuto")], ...LANGS.map((l) => [l.id, l.label] as const)] as const).map(([v, l]) => (
                  <button key={v} className={langSel === v ? "on" : ""} onClick={() => { setLangSel(v); setLang(v); }}>{l}</button>
                ))}
              </div>
            </SettingRow>
          </div>
          </>
            )}
            {tab === "term" && (
          <div className="set-card">
            <SettingRow title={t("settings.fontSize")}>
              <input type="range" min={10} max={22} value={settings.fontSize} onChange={(e) => set({ fontSize: Number(e.target.value) })} />
              <span className="set-value">{settings.fontSize} px</span>
            </SettingRow>
            <SettingRow title={t("settings.cursor")}>
              <div className="seg compact">
                {([["bar", t("settings.cursorBar")], ["block", t("settings.cursorBlock")], ["underline", t("settings.cursorUnderline")]] as const).map(([v, l]) => (
                  <button key={v} className={settings.cursorStyle === v ? "on" : ""} onClick={() => set({ cursorStyle: v })}>{l}</button>
                ))}
              </div>
            </SettingRow>
            <SettingRow title={t("settings.shell")} hint={t("settings.shellHint")}>
              <span className="set-value">{shell}</span>
            </SettingRow>
          </div>
            )}
            {tab === "ai" && <AiSettings />}
            {tab === "providers" && <><ProvidersSettings onCommand={(c, title) => { onClose(); onCommand?.(c, title); }} /><AgentsHomeSettings /><AskAlwaysSettings /></>}
            {tab === "browser" && <BrowserSettings />}
            {tab === "mcp" && <McpSettings />}
            {tab === "about" && <AboutSettings shell={shell} onGuide={onGuide} />}
          </div>
        </div>
      </div>
    </div>
  );
}

/** Applies OS blur behind the transparent window. */
export async function applyWindowEffects(blur: boolean, opacity: number) {
  const w = getCurrentWindow();
  try {
    if (blur && opacity < 1) {
      await w.setEffects({ effects: [navigator.userAgent.includes("Mac") ? Effect.HudWindow : Effect.Acrylic] });
    } else {
      await w.clearEffects();
    }
  } catch {
    /* effects unsupported on this platform */
  }
}

interface McpStatus { enabled: boolean; running: boolean; port: number; token: string; url: string; error: string | null }

/** Built-in MCP server: on/off, port, token and ready-to-paste client setup. */
function McpSettings() {
  const t = useT();
  const [st, setSt] = useState<McpStatus | null>(null);
  const [port, setPort] = useState(47200);
  const [show, setShow] = useState(false);
  const [copied, setCopied] = useState("");

  useEffect(() => { invoke<McpStatus>("mcp_status").then((s) => { setSt(s); setPort(s.port); }); }, []);
  if (!st) return null;

  const configure = (enabled: boolean, regenerate = false) =>
    invoke<McpStatus>("mcp_configure", { enabled, port, regenerateToken: regenerate }).then(setSt);
  const copy = (key: string, text: string) => { navigator.clipboard.writeText(text); setCopied(key); setTimeout(() => setCopied(""), 1500); };

  const cli = `claude mcp add --transport http openterm ${st.url} --header "Authorization: Bearer ${st.token}"`;
  const json = JSON.stringify({ mcpServers: { openterm: { type: "http", url: st.url, headers: { Authorization: `Bearer ${st.token}` } } } }, null, 2);

  return (
    <section className="set-group">
      <h2>{t("settings.mcpTitle")}</h2>
      <div className="set-card">
        <SettingRow title={t("settings.mcpTitle")} hint={t("settings.mcpHint")}>
          <span className={`badge ${st.running ? "ok" : ""}`}>{st.running ? t("settings.running") : t("settings.off")}</span>
          <Switch checked={st.enabled} onChange={(v) => configure(v)} label={t("settings.mcpTitle")} />
        </SettingRow>
        {st.error && <div className="set-row"><div className="mcp-error">{st.error}</div></div>}
        <SettingRow title={t("settings.address")} hint={<span className="mono">{st.url}</span>}>
          <input className="mono field" type="number" value={port} onChange={(e) => setPort(Number(e.target.value) || 47200)} style={{ width: 90 }} aria-label="Port" />
          {port !== st.port && <button className="btn sm primary" onClick={() => configure(st.enabled)}>{t("settings.apply")}</button>}
          <button className="btn sm" onClick={() => copy("url", st.url)}>{copied === "url" ? t("common.copied") : t("settings.copyUrl")}</button>
        </SettingRow>
        <SettingRow title={t("settings.token")} hint={<span className="mono">{show ? st.token : "•".repeat(24)}</span>}>
          <button className="btn sm" onClick={() => setShow(!show)}>{show ? t("settings.hide") : t("settings.show")}</button>
          <button className="btn sm" onClick={() => copy("token", st.token)}>{copied === "token" ? t("common.copied") : t("common.copy")}</button>
          <button className="btn sm" onClick={() => configure(st.enabled, true)}>{t("settings.newToken")}</button>
        </SettingRow>
        <div className="set-row col">
          <div className="row-flex"><div className="set-text grow"><div>Claude Code</div><div className="setting-hint">{t("settings.claudeCodeHint")}</div></div>
            <button className="btn sm" onClick={() => copy("cli", cli)}>{copied === "cli" ? t("common.copied") : t("settings.copyCommand")}</button></div>
          <code className="set-code">{show ? cli : cli.replace(st.token, "•••")}</code>
        </div>
        <SettingRow title={t("settings.otherClients")} hint={t("settings.otherClientsHint")}>
          <button className="btn sm" onClick={() => copy("json", json)}>{copied === "json" ? t("common.copied") : t("settings.copyJson")}</button>
        </SettingRow>
      </div>
    </section>
  );
}
