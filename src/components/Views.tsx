import { AiSettings } from "./AiPanel";
import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Boxes, Copy, Pencil, Play, Plus, RotateCw, Square, Star, Terminal as TermIcon, Trash2, X, Server, ScrollText, Palette, SquareTerminal, Sparkles, Plug, Info } from "lucide-react";
import { getTauriVersion } from "@tauri-apps/api/app";
import { version as reactVersion } from "react";
import xtermPkg from "@xterm/xterm/package.json";
import appPkg from "../../package.json";
import AuriLogo from "./Logo";
import { Effect, getCurrentWindow } from "@tauri-apps/api/window";
import { parseQuick, SshConn, sshAddress, sshCommand } from "../ssh";
import { THEMES } from "../themes";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, Container, Port, PORT_NAMES } from "../api";
import { shortStatus } from "./RightPanel";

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
  return (
    <ViewShell title="Sesje" subtitle={`${tabs.length} otwartych kart`}>
      <ul className="list">
        {tabs.map((t) => (
          <li key={t.id} className={`list-item ${t.id === activeId ? "current" : ""}`} onClick={() => onSelect(t.id)}>
            <TermIcon size={16} />
            <span className="grow mono">{t.title}</span>
            {t.id === activeId && <span className="badge">aktywna</span>}
            <button className="icon-btn sm ghost" onClick={(e) => { e.stopPropagation(); onClose(t.id); }}><X size={14} /></button>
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
    <ViewShell title="SSH" subtitle="Zapisane połączenia i szybkie łączenie"
      actions={<button className="btn primary" onClick={() => setEditing({ id: "", name: "", host: "" })}><Plus size={14} /> Nowe połączenie</button>}>
      <form className="quick-connect" onSubmit={(e) => {
        e.preventDefault();
        const c = parseQuick(quick);
        if (c) { onConnect(c); setQuick(""); }
      }}>
        <input placeholder="Szybkie połączenie: user@host:port" value={quick} onChange={(e) => setQuick(e.target.value)} />
        <button className="btn" type="button" title="Zapisz jako połączenie" onClick={() => { const c = parseQuick(quick); if (c) setEditing({ ...c, id: "" }); }}>Zapisz</button>
        <button className="btn primary" type="submit">Połącz</button>
      </form>

      {editing && (
        <form className="form-grid" onSubmit={(e) => { e.preventDefault(); saveConn(editing); }}>
          <label className="span2">Nazwa<input autoFocus value={editing.name} placeholder="Proxmox" onChange={(e) => setEditing({ ...editing, name: e.target.value })} /></label>
          <label className="span2">Host<input value={editing.host} placeholder="192.168.1.10" required onChange={(e) => setEditing({ ...editing, host: e.target.value })} /></label>
          <label>Użytkownik<input value={editing.user ?? ""} placeholder="root" onChange={(e) => setEditing({ ...editing, user: e.target.value })} /></label>
          <label>Port<input type="number" value={editing.port ?? ""} placeholder="22" onChange={(e) => setEditing({ ...editing, port: Number(e.target.value) || undefined })} /></label>
          <label className="span3">Klucz prywatny (opcjonalnie)<input value={editing.identity ?? ""} placeholder="~/.ssh/id_ed25519" onChange={(e) => setEditing({ ...editing, identity: e.target.value })} /></label>
          <label className="span2">Grupa<input value={editing.group ?? ""} placeholder="Homelab" onChange={(e) => setEditing({ ...editing, group: e.target.value })} /></label>
          <label>Ulubione<select value={editing.favorite ? "1" : "0"} onChange={(e) => setEditing({ ...editing, favorite: e.target.value === "1" })}><option value="1">Tak</option><option value="0">Nie</option></select></label>
          <label className="span6">Dodatkowe argumenty ssh<input className="mono" value={editing.extra ?? ""} placeholder="-L 8006:localhost:8006" onChange={(e) => setEditing({ ...editing, extra: e.target.value })} /></label>
          <div className="form-actions">
            <span className="setting-hint grow">Hasła nie są zapisywane — używaj kluczy SSH lub ssh-agent.</span>
            <button className="btn" type="button" onClick={() => setEditing(null)}>Anuluj</button>
            <button className="btn primary" type="submit">{editing.id ? "Zapisz zmiany" : "Dodaj"}</button>
          </div>
        </form>
      )}

      {conns.length > 4 && (
        <div className="quick-connect"><input placeholder="Filtruj połączenia…" value={filter} onChange={(e) => setFilter(e.target.value)} /></div>
      )}

      {conns.length === 0 && !editing && <div className="empty big">Brak zapisanych połączeń — dodaj pierwsze lub zaimportuj z ~/.ssh/config.</div>}

      {groups.map((g) => (
        <div key={g || "_"}>
          {(groups.length > 1 || g) && <div className="section-title">{g || "Bez grupy"}</div>}
          <div className="ssh-grid">
            {visible.filter((c) => (c.group || "") === g).map((c) => (
              <div key={c.id} className="ssh-card" onDoubleClick={() => onConnect(c)}>
                <div className="ssh-card-top">
                  <span className={`dot ${status[c.id] === undefined ? "neutral" : status[c.id] ? "on" : "err"}`}
                    title={status[c.id] === undefined ? "Sprawdzanie…" : status[c.id] ? "Host osiągalny" : "Host nieosiągalny"} />
                  <span className="grow">{c.name}</span>
                  <button className={`icon-btn sm ghost star ${c.favorite ? "on" : ""}`} title="Pokaż w szybkich połączeniach"
                    onClick={() => setConns(conns.map((x) => (x.id === c.id ? { ...x, favorite: !x.favorite } : x)))}>
                    <Star size={14} fill={c.favorite ? "currentColor" : "none"} />
                  </button>
                </div>
                <div className="ssh-card-addr">{sshAddress(c)}</div>
                <div className="ssh-card-foot">
                  <span className="grow">{c.identity ? "klucz: " + c.identity.split("/").pop() : ""}</span>
                  <button className="icon-btn sm ghost" title="Kopiuj komendę" onClick={() => navigator.clipboard.writeText(sshCommand(c))}><Copy size={13} /></button>
                  <button className="icon-btn sm ghost" title="Edytuj" onClick={() => setEditing(c)}><Pencil size={13} /></button>
                  <button className="icon-btn sm ghost" title="Usuń" onClick={() => setConns(conns.filter((x) => x.id !== c.id))}><Trash2 size={13} /></button>
                  <button className="btn sm primary" onClick={() => onConnect(c)}>Połącz</button>
                </div>
              </div>
            ))}
          </div>
        </div>
      ))}

      {unsaved.length > 0 && (
        <>
          <div className="section-title">Z ~/.ssh/config</div>
          <ul className="list">
            {unsaved.map((h) => (
              <li key={h} className="list-item" onClick={() => onConnect({ id: "cfg-" + h, name: h, host: h })}>
                <Server size={16} /><span className="grow">{h}</span>
                <button className="btn sm" onClick={(e) => { e.stopPropagation(); setConns([...conns, { id: crypto.randomUUID(), name: h, host: h, group: "ssh config" }]); }}>
                  <Plus size={12} /> Zapisz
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
  const act = async (c: Container, a: "start" | "stop" | "restart") => {
    await api.dockerAction(c.id, a).catch(() => {});
    onRefresh();
  };
  return (
    <ViewShell title="Kontenery" subtitle="Docker" actions={<button className="btn" onClick={onRefresh}><RotateCw size={14} /> Odśwież</button>}>
      {containers === null ? <div className="empty big">Docker niedostępny — uruchom Docker Desktop.</div> :
        containers.length === 0 ? <div className="empty big">Brak kontenerów</div> : (
          <table className="table">
            <thead><tr><th></th><th>Nazwa</th><th>Obraz</th><th>Status</th><th>Porty</th><th></th></tr></thead>
            <tbody>
              {containers.map((c) => (
                <tr key={c.id}>
                  <td><span className={`dot ${c.state === "running" ? "on" : "off"}`} /></td>
                  <td>{c.name}</td>
                  <td className="dim mono">{c.image}</td>
                  <td className="dim">{shortStatus(c.status)}</td>
                  <td className="dim mono small">{c.ports}</td>
                  <td className="actions">
                    <button className="icon-btn sm ghost" title="Logi" onClick={() => onLogs(c)}><ScrollText size={14} /></button>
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
  return (
    <ViewShell title="Porty" subtitle="Nasłuchujące gniazda TCP">
      <table className="table">
        <thead><tr><th>Port</th><th>Usługa</th><th>Proces</th><th>PID</th><th></th></tr></thead>
        <tbody>
          {ports.map((p) => (
            <tr key={p.port}>
              <td className="mono">{p.port}</td>
              <td>{PORT_NAMES[p.port] ?? "—"}</td>
              <td className="dim">{p.process}</td>
              <td className="dim mono">{p.pid}</td>
              <td className="actions"><button className="btn sm" onClick={() => openUrl(`http://localhost:${p.port}`)}>Otwórz</button></td>
            </tr>
          ))}
        </tbody>
      </table>
    </ViewShell>
  );
}

export function LogsView({ containers, onOpen }: { containers: Container[] | null; onOpen: (c: Container) => void }) {
  const running = containers?.filter((c) => c.state === "running") ?? [];
  return (
    <ViewShell title="Logi" subtitle="Śledź logi kontenerów w nowej karcie (docker logs -f)">
      {running.length === 0 ? <div className="empty big">Brak uruchomionych kontenerów</div> : (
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
  return (
    <ViewShell title={title}>
      <div className="empty big">Ta sekcja będzie dostępna w kolejnej wersji.</div>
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
  /** Sidebar views the user switched off (chosen in the first-run wizard or in Wygląd). */
  hiddenNav: string[];
}

export const DEFAULT_SETTINGS: Settings = { fontSize: 14, showRightPanel: true, themeId: "charcoal", opacity: 1, blur: true, cursorStyle: "bar", hiddenNav: [] };

/** iOS-style on/off switch (native checkbox underneath for keyboard + a11y). */
export function Switch({ checked, onChange, label }: { checked: boolean; onChange: (v: boolean) => void; label?: string }) {
  return (
    <label className="switch" title={label}>
      <input type="checkbox" checked={checked} aria-label={label} onChange={(e) => onChange(e.target.checked)} />
      <span />
    </label>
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
  { id: "look", label: "Wygląd", icon: Palette },
  { id: "term", label: "Terminal", icon: SquareTerminal },
  { id: "ai", label: "Asystent AI", icon: Sparkles },
  { id: "mcp", label: "Serwer MCP", icon: Plug },
  { id: "about", label: "O aplikacji", icon: Info },
] as const;

interface AppInfo { os: string; os_version: string; kernel: string; arch: string; host: string; profile: string }

/** About tab: app/runtime versions and host system, with one-click copy for bug reports. */
function AboutSettings({ shell, onGuide }: { shell: string; onGuide?: () => void }) {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [tauri, setTauri] = useState("—");
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    invoke<AppInfo>("app_info").then(setInfo, () => {});
    getTauriVersion().then((v) => v && setTauri(v), () => {});
  }, []);
  const rows: [string, string][] = [
    ["Wersja OpenTerm", `${appPkg.version}${info?.profile === "debug" ? " (dev)" : ""}`],
    ["Tauri", tauri],
    ["xterm.js", xtermPkg.version],
    ["React", reactVersion],
    ["Powłoka", shell || "—"],
    ["System", info ? `${info.os}${info.os_version && !info.os.includes(info.os_version) ? ` ${info.os_version}` : ""}` : "—"],
    ["Jądro", info?.kernel || "—"],
    ["Architektura", info?.arch || "—"],
    ["Komputer", info?.host || "—"],
  ];
  const copy = () => {
    navigator.clipboard.writeText(rows.map(([k, v]) => `${k}: ${v}`).join("\n"));
    setCopied(true); setTimeout(() => setCopied(false), 1500);
  };
  return (
    <>
      <div className="about-head">
        <AuriLogo size={56} />
        <div className="grow">
          <div className="about-name">OpenTerm</div>
          <div className="setting-hint">Terminal z SSH, Proxmoxem, monitoringiem i asystentem AI · wersja {appPkg.version}</div>
        </div>
        {onGuide && <button className="btn sm" onClick={onGuide}>Przewodnik</button>}
        <button className="btn sm" onClick={copy}>{copied ? "Skopiowano" : "Kopiuj informacje"}</button>
      </div>
      <div className="set-card">
        {rows.map(([k, v]) => (
          <div className="set-row about-row" key={k}><div className="set-text">{k}</div><span className="mono about-val">{v}</span></div>
        ))}
      </div>
    </>
  );
}

export function SettingsView({ settings, setSettings, shell, onClose, initialTab = "look", onGuide, nav = [] }: { settings: Settings; setSettings: (s: Settings) => void; shell: string; onClose: () => void; initialTab?: (typeof SETTINGS_TABS)[number]["id"]; onGuide?: () => void; nav?: { id: string; label: string; icon: React.ComponentType<{ size?: number }> }[] }) {
  const set = (p: Partial<Settings>) => setSettings({ ...settings, ...p });
  const [tab, setTab] = useState<(typeof SETTINGS_TABS)[number]["id"]>(initialTab);
  useEffect(() => {
    const k = (e: KeyboardEvent) => { if (e.key === "Escape") { e.stopPropagation(); onClose(); } };
    window.addEventListener("keydown", k, true);
    return () => window.removeEventListener("keydown", k, true);
  }, [onClose]);
  const current = SETTINGS_TABS.find((t) => t.id === tab)!;
  return (
    <div className="overlay set-overlay" onMouseDown={onClose}>
      <div className="set-dialog" role="dialog" aria-label="Ustawienia" onMouseDown={(e) => e.stopPropagation()}>
        <aside className="set-side">
          <div className="set-side-title">Ustawienia</div>
          {SETTINGS_TABS.map((t) => (
            <button key={t.id} className={tab === t.id ? "on" : ""} onClick={() => setTab(t.id)}><t.icon size={15} /> {t.label}</button>
          ))}
        </aside>
        <div className="set-main">
          <header className="set-main-head">
            <h2>{current.label}</h2>
            <button className="icon-btn" title="Zamknij (Esc)" onClick={onClose}><X size={16} /></button>
          </header>
          <div className="set-body settings">
            {tab === "look" && (
          <>
          {nav.length > 0 && (
            <div className="set-card">
              <div className="set-row col">
                <div className="set-text"><div>Pasek boczny</div><div className="setting-hint">Widoki widoczne po lewej. Terminal i Ustawienia są zawsze.</div></div>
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
              <div className="set-text"><div>Kolorystyka</div></div>
              <div className="theme-grid">
                {THEMES.map((t) => (
                  <button key={t.id} className={`theme-card ${settings.themeId === t.id ? "selected" : ""}`} onClick={() => set({ themeId: t.id })}>
                    <div className="theme-preview" style={{ background: t.bg }}>
                      <div className="tp-side" style={{ background: t.sidebar }} />
                      <div className="tp-main">
                        <div className="tp-line" style={{ background: t.accent, width: "55%" }} />
                        <div className="tp-line" style={{ background: t.term.green, width: "80%" }} />
                        <div className="tp-line" style={{ background: t.textDim, width: "40%" }} />
                      </div>
                    </div>
                    <span>{t.name}</span>
                  </button>
                ))}
              </div>
            </div>
            <SettingRow title="Krycie okna" hint="Poniżej 100% okno staje się przezroczyste.">
              <input type="range" min={30} max={100} value={Math.round(settings.opacity * 100)} onChange={(e) => set({ opacity: Number(e.target.value) / 100 })} />
              <span className="set-value">{Math.round(settings.opacity * 100)}%</span>
            </SettingRow>
            <SettingRow title="Rozmycie tła" hint="Efekt szkła (vibrancy / akryl) przy kryciu poniżej 100%.">
              <Switch checked={settings.blur} onChange={(v) => set({ blur: v })} label="Rozmycie tła" />
            </SettingRow>
            <SettingRow title="Panel boczny" hint="System, Docker, porty i Git po prawej stronie.">
              <Switch checked={settings.showRightPanel} onChange={(v) => set({ showRightPanel: v })} label="Panel boczny" />
            </SettingRow>
          </div>
          </>
            )}
            {tab === "term" && (
          <div className="set-card">
            <SettingRow title="Rozmiar czcionki">
              <input type="range" min={10} max={22} value={settings.fontSize} onChange={(e) => set({ fontSize: Number(e.target.value) })} />
              <span className="set-value">{settings.fontSize} px</span>
            </SettingRow>
            <SettingRow title="Kursor">
              <div className="seg compact">
                {([["bar", "Kreska"], ["block", "Blok"], ["underline", "Podkreślenie"]] as const).map(([v, l]) => (
                  <button key={v} className={settings.cursorStyle === v ? "on" : ""} onClick={() => set({ cursorStyle: v })}>{l}</button>
                ))}
              </div>
            </SettingRow>
            <SettingRow title="Powłoka" hint="Domyślna powłoka systemu, uruchamiana jako login shell.">
              <span className="set-value">{shell}</span>
            </SettingRow>
          </div>
            )}
            {tab === "ai" && <AiSettings />}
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
      <h2>Serwer MCP</h2>
      <div className="set-card">
        <SettingRow title="Serwer MCP" hint={<>Pozwala agentom AI (Claude Code, Claude Desktop) sterować OpenTerm: uruchamiać komendy, czytać wyjście, łączyć się po SSH. Działa tylko lokalnie (127.0.0.1) i wymaga tokenu.</>}>
          <span className={`badge ${st.running ? "ok" : ""}`}>{st.running ? "działa" : "wyłączony"}</span>
          <Switch checked={st.enabled} onChange={(v) => configure(v)} label="Serwer MCP" />
        </SettingRow>
        {st.error && <div className="set-row"><div className="mcp-error">{st.error}</div></div>}
        <SettingRow title="Adres" hint={<span className="mono">{st.url}</span>}>
          <input className="mono field" type="number" value={port} onChange={(e) => setPort(Number(e.target.value) || 47200)} style={{ width: 90 }} aria-label="Port" />
          {port !== st.port && <button className="btn sm primary" onClick={() => configure(st.enabled)}>Zastosuj</button>}
          <button className="btn sm" onClick={() => copy("url", st.url)}>{copied === "url" ? "Skopiowano" : "Kopiuj URL"}</button>
        </SettingRow>
        <SettingRow title="Token" hint={<span className="mono">{show ? st.token : "•".repeat(24)}</span>}>
          <button className="btn sm" onClick={() => setShow(!show)}>{show ? "Ukryj" : "Pokaż"}</button>
          <button className="btn sm" onClick={() => copy("token", st.token)}>{copied === "token" ? "Skopiowano" : "Kopiuj"}</button>
          <button className="btn sm" onClick={() => configure(st.enabled, true)}>Nowy token</button>
        </SettingRow>
        <div className="set-row col">
          <div className="row-flex"><div className="set-text grow"><div>Claude Code</div><div className="setting-hint">Wklej w terminalu, aby dodać OpenTerm jako serwer MCP.</div></div>
            <button className="btn sm" onClick={() => copy("cli", cli)}>{copied === "cli" ? "Skopiowano" : "Kopiuj komendę"}</button></div>
          <code className="set-code">{show ? cli : cli.replace(st.token, "•••")}</code>
        </div>
        <SettingRow title="Inne klienty MCP" hint="Konfiguracja JSON dla Claude Desktop, Cursor itp.">
          <button className="btn sm" onClick={() => copy("json", json)}>{copied === "json" ? "Skopiowano" : "Kopiuj JSON"}</button>
        </SettingRow>
      </div>
    </section>
  );
}
