import { useCallback, useEffect, useState } from "react";
import { invoke, Channel } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { Aperture, Asterisk, ChevronLeft, ChevronRight, LogIn, MoreHorizontal, Pencil, Trash2, UserPlus } from "lucide-react";
import { useT } from "../i18n";
import { Switch } from "./Views";
import "./Providers.css";

export type Kind = "claude" | "codex";
export interface UsageWindow { utilization: number; resets_at: number }
export interface Usage { five_hour: UsageWindow | null; seven_day: UsageWindow | null; updated: number }
export interface Provider {
  id: string;
  name: string;
  kind: Kind;
  usage: Usage | null;
  running: number;
  auth: { logged_in: boolean; email: string | null; subscription: string | null; method: string | null; org: string | null };
}
export interface ProviderSettings { default_kind: Kind; pooled: Kind[] }
interface Runtime { kind: Kind; path: string | null; version: string | null }

export type AgentEvent =
  | { type: "account"; id: string; name: string }
  | { type: "text"; text: string }
  | { type: "tool"; name: string }
  | { type: "usage"; usage: Usage }
  | { type: "done"; result: string; is_error: boolean; cost_usd: number; duration_ms: number }
  | { type: "error"; message: string };

export type PermissionMode = "default" | "acceptEdits" | "plan" | "bypassPermissions";

const CHANGED = "openterm:providers-changed";
const changed = () => window.dispatchEvent(new Event(CHANGED));

export const KINDS: { id: Kind; label: string; icon: typeof Asterisk; install: string }[] = [
  { id: "claude", label: "Claude", icon: Asterisk, install: "https://claude.com/claude-code" },
  { id: "codex", label: "ChatGPT", icon: Aperture, install: "https://github.com/openai/codex" },
];
const kindInfo = (k: Kind) => KINDS.find((x) => x.id === k) ?? KINDS[0];

/**
 * Runs one agent turn. Give `providerId` for a fixed account, or `kind` (default: the
 * default provider) to let the pool pick one. Events stream to `onEvent`; the promise
 * settles when the CLI exits. `cancel()` stops it.
 */
export function runAgent(
  opts: { providerId?: string; kind?: Kind; prompt: string; model?: string; cwd?: string; permissionMode?: PermissionMode },
  onEvent: (e: AgentEvent) => void,
) {
  const runId = crypto.randomUUID();
  const channel = new Channel<AgentEvent>();
  channel.onmessage = (e) => {
    if (e.type === "usage" || e.type === "account") changed();
    onEvent(e);
  };
  const done = invoke<void>("agent_run", {
    runId, providerId: opts.providerId ?? null, kind: opts.kind ?? null, prompt: opts.prompt, model: opts.model ?? null,
    cwd: opts.cwd ?? null, permissionMode: opts.permissionMode ?? null, onEvent: channel,
  }).finally(changed);
  return { runId, done, cancel: () => invoke("agent_cancel", { runId }) };
}

/** Accounts with sign-in status; refreshes on window focus (after signing in) and after runs. */
export function useProviders() {
  const [list, setList] = useState<Provider[] | null>(null);
  const [error, setError] = useState("");
  const load = useCallback(() => {
    invoke<Provider[]>("providers_list").then((l) => { setList(l); setError(""); }, (e) => setError(String(e)));
  }, []);
  useEffect(() => {
    load();
    window.addEventListener("focus", load);
    window.addEventListener(CHANGED, load);
    return () => { window.removeEventListener("focus", load); window.removeEventListener(CHANGED, load); };
  }, [load]);
  return { list, error, reload: load };
}

const level = (u: number) => (u >= 0.9 ? "hot" : u >= 0.7 ? "warm" : "ok");

/** Two rings: 5-hour window outside, 7-day window inside, provider mark in the middle. */
export function UsageRings({ usage, kind = "claude", size = 44 }: { usage: Usage | null; kind?: Kind; size?: number }) {
  const ring = (w: UsageWindow | null | undefined, r: number, cls: string) => {
    const c = 2 * Math.PI * r;
    const u = Math.min(1, Math.max(0, w?.utilization ?? 0));
    return (
      <g className={`ur-ring ${cls} ${w ? level(u) : "none"}`}>
        <circle className="ur-track" cx="22" cy="22" r={r} />
        {w && <circle className="ur-fill" cx="22" cy="22" r={r} strokeDasharray={`${Math.max(u * c, 0.01)} ${c}`} transform="rotate(-90 22 22)" />}
      </g>
    );
  };
  const Mark = kindInfo(kind).icon;
  return (
    <span className="usage-rings" style={{ width: size, height: size }}>
      <svg className="ur-svg" viewBox="0 0 44 44" width={size} height={size} aria-hidden>
        {ring(usage?.five_hour, 19, "outer")}
        {ring(usage?.seven_day, 14, "inner")}
      </svg>
      <Mark className="ur-mark" size={Math.round(size * 0.34)} />
    </span>
  );
}

const pct = (w: UsageWindow | null | undefined) => (w ? `${Math.round(w.utilization * 100)}%` : "—");

function Meter({ label, w }: { label: string; w: UsageWindow | null | undefined }) {
  const u = Math.min(1, Math.max(0, w?.utilization ?? 0));
  return (
    <div className={`prov-meter ${w ? level(u) : "none"}`}>
      <span className="pm-label">{label}</span>
      <span className="pm-track"><span className="pm-fill" style={{ width: `${u * 100}%` }} /></span>
      <span className="pm-val">{pct(w)}</span>
    </div>
  );
}

function resetIn(ts: number, t: ReturnType<typeof useT>) {
  const m = Math.max(0, Math.round((ts * 1000 - Date.now()) / 60000));
  if (m < 60) return t("providers.inMinutes", { count: m });
  const h = Math.round(m / 60);
  return h < 48 ? t("providers.inHours", { count: h }) : t("providers.inDays", { count: Math.round(h / 24) });
}

const PLAN: Record<string, string> = { max: "Max", pro: "Pro", plus: "Plus", team: "Team", enterprise: "Enterprise", free: "Free" };

function useSettings() {
  const [settings, setSettings] = useState<ProviderSettings | null>(null);
  useEffect(() => { invoke<ProviderSettings>("providers_settings").then(setSettings); }, []);
  const update = (s: ProviderSettings) => { setSettings(s); invoke("providers_set_settings", { settings: s }).then(changed); };
  return { settings, update };
}

/** Settings → Providers: default provider, connected providers, and per-provider accounts. */
export function ProvidersSettings({ onCommand }: { onCommand: (command: string, title: string) => void }) {
  const t = useT();
  const { list, error, reload } = useProviders();
  const { settings, update } = useSettings();
  const [runtimes, setRuntimes] = useState<Runtime[]>([]);
  const [open, setOpen] = useState<Kind | null>(null);

  useEffect(() => { invoke<Runtime[]>("provider_runtimes").then(setRuntimes); }, []);
  if (!settings) return null;

  if (open) {
    const setPooled = (on: boolean) => {
      const rest = settings.pooled.filter((k) => k !== open);
      update({ ...settings, pooled: on ? [...rest, open] : rest });
    };
    return <ProviderDetail kind={open} list={(list ?? []).filter((p) => p.kind === open)} runtime={runtimes.find((r) => r.kind === open)}
      pooled={settings.pooled.includes(open)} setPooled={setPooled}
      onBack={() => setOpen(null)} onCommand={onCommand} reload={reload} error={error} />;
  }

  const def = kindInfo(settings.default_kind);
  return (
    <>
      <div className="set-card">
        <div className="set-row">
          <div className="set-text"><div>{t("providers.default")}</div><div className="setting-hint">{t("providers.defaultHint")}</div></div>
          <div className="prov-select">
            <def.icon size={14} />
            <select className="select" value={settings.default_kind} onChange={(e) => update({ ...settings, default_kind: e.target.value as Kind })}>
              {KINDS.map((k) => <option key={k.id} value={k.id}>{k.label}</option>)}
            </select>
          </div>
        </div>
      </div>
      <section className="prov-block">
      <header className="prov-block-head"><h3>{t("providers.connected")}</h3></header>
      <div className="set-card">
        {KINDS.map((k) => {
          const accounts = (list ?? []).filter((p) => p.kind === k.id);
          const rt = runtimes.find((r) => r.kind === k.id);
          const signed = accounts.filter((a) => a.auth.logged_in);
          const sub = accounts.length === 1 && signed[0]?.auth.email ? signed[0].auth.email
            : accounts.length ? t("providers.accounts", { count: accounts.length })
            : rt && !rt.path ? t("providers.notInstalled") : t("providers.availableHere");
          return (
            <button className="set-row prov-kind" key={k.id} onClick={() => setOpen(k.id)}>
              <span className="prov-kind-icon"><k.icon size={18} /></span>
              <span className="set-text"><span className="prov-kind-name">{k.label}</span><span className="setting-hint">{sub}</span></span>
              <ChevronRight size={16} className="prov-chev" />
            </button>
          );
        })}
      </div>
      </section>
      {error && <div className="mcp-error">{error}</div>}
    </>
  );
}

function ProviderDetail({ kind, list, runtime, pooled, setPooled, onBack, onCommand, reload, error }: {
  kind: Kind; list: Provider[]; runtime?: Runtime; pooled: boolean; setPooled: (on: boolean) => void;
  onBack: () => void; onCommand: (command: string, title: string) => void; reload: () => void; error: string;
}) {
  const t = useT();
  const info = kindInfo(kind);
  const [menu, setMenu] = useState("");
  const [renaming, setRenaming] = useState("");
  const [name, setName] = useState("");
  const [confirmDel, setConfirmDel] = useState("");
  const [msg, setMsg] = useState("");
  const cli = runtime?.path ?? null;

  useEffect(() => {
    if (!menu) return;
    const close = (e: PointerEvent) => { if (!(e.target as HTMLElement).closest(".prov-menu, .prov-more")) { setMenu(""); setConfirmDel(""); } };
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [menu]);

  const act = async (f: () => Promise<unknown>) => {
    try { await f(); setMsg(""); } catch (e) { setMsg(String(e)); }
    reload();
  };
  const login = (p: Provider) => act(async () => onCommand(await invoke<string>("provider_login_command", { id: p.id }), t("providers.loginTab", { name: p.name })));
  const add = () => act(async () => {
    const id = await invoke<string>("provider_add", { kind, name: "" });
    onCommand(await invoke<string>("provider_login_command", { id }), t("providers.loginTab", { name: info.label }));
  });
  const del = (id: string) => {
    if (confirmDel !== id) return setConfirmDel(id);
    setConfirmDel(""); setMenu("");
    act(() => invoke("provider_remove", { id }));
  };
  const saveName = (p: Provider) => {
    setRenaming("");
    if (name.trim() && name.trim() !== p.name) act(() => invoke("provider_rename", { id: p.id, name }));
  };
  const openInstall = (e: React.MouseEvent) => { e.preventDefault(); openUrl(info.install).catch(() => {}); };

  return (
    <>
      <div className="prov-detail-head">
        <button className="icon-btn prov-back" title={t("providers.back")} onClick={onBack}><ChevronLeft size={16} /></button>
        <span className="prov-kind-icon lg"><info.icon size={20} /></span>
        <div className="prov-detail-text">
          <span className="prov-detail-name">{info.label}</span>
          <span className="setting-hint">{cli ? t("providers.accounts", { count: list.length }) : t("providers.notInstalled")}</span>
        </div>
      </div>

      <div className="set-card">
        <div className="set-row">
          <div className="set-text prov-wrap"><div>{t("providers.pool")}</div><div className="setting-hint">{t("providers.poolHint")}</div></div>
          <Switch checked={pooled} onChange={setPooled} label={t("providers.pool")} />
        </div>
      </div>

      <section className="prov-block">
      <header className="prov-block-head">
        <div>
          <h3>{t("providers.accountsTitle")}</h3>
          <p>{t("providers.accountsHint", { count: list.length })}</p>
        </div>
        <button className="btn sm" disabled={!cli} onClick={add}><UserPlus size={14} /> {t("providers.add")}</button>
      </header>
      <div className="set-card prov-accounts">
        {list.map((p) => (
          <div className={`set-row prov-row${p.auth.logged_in ? "" : " off"}${menu === p.id ? " menu-open" : ""}`} key={p.id}>
            <UsageRings usage={p.usage} kind={kind} size={46} />
            <div className="prov-main">
              <div className="prov-title">
                {renaming === p.id
                  ? <input className="prov-name" autoFocus value={name} spellCheck={false} onChange={(e) => setName(e.target.value)}
                      onBlur={() => saveName(p)} onKeyDown={(e) => { if (e.key === "Enter") saveName(p); if (e.key === "Escape") setRenaming(""); }} />
                  : <span className="prov-name-text">{p.name}</span>}
                {p.auth.subscription && <span className="prov-plan">{PLAN[p.auth.subscription] ?? p.auth.subscription}</span>}
                {p.running > 0 && <span className="prov-busy">{t("providers.inUse")}</span>}
              </div>
              <div className="prov-meta">
                {p.auth.logged_in ? (p.auth.email ?? (p.auth.method === "chatgpt" ? t("providers.viaChatgpt") : t("providers.signedIn"))) : t("providers.signedOut")}
              </div>
            </div>
            {p.auth.logged_in
              ? <div className="prov-meters">
                  {p.usage
                    ? <>
                        <Meter label={t("providers.fiveHour")} w={p.usage.five_hour} />
                        <Meter label={t("providers.sevenDay")} w={p.usage.seven_day} />
                        {p.usage.five_hour && <div className="prov-reset">{t("providers.resets", { when: resetIn(p.usage.five_hour.resets_at, t) })}</div>}
                      </>
                    : <div className="prov-reset">{t("providers.noUsage")}</div>}
                </div>
              : <button className="btn sm" disabled={!cli} onClick={() => login(p)}><LogIn size={13} /> {t("providers.signIn")}</button>}
            <span className="prov-menu-wrap">
              <button className="icon-btn sm ghost prov-more" title={t("providers.more")} onClick={() => { setMenu(menu === p.id ? "" : p.id); setConfirmDel(""); }}><MoreHorizontal size={15} /></button>
              {menu === p.id && (
                <div className="prov-menu">
                  <button disabled={!cli} onClick={() => { setMenu(""); login(p); }}><LogIn size={13} /> {p.auth.logged_in ? t("providers.signInAgain") : t("providers.signIn")}</button>
                  <button onClick={() => { setMenu(""); setName(p.name); setRenaming(p.id); }}><Pencil size={13} /> {t("providers.rename")}</button>
                  <button className="danger" onClick={() => del(p.id)}><Trash2 size={13} /> {confirmDel === p.id ? t("providers.confirmRemove") : t("providers.remove")}</button>
                </div>
              )}
            </span>
          </div>
        ))}
        {list.length === 0 && <div className="set-row"><div className="setting-hint">{cli ? t("providers.empty") : t("providers.needCli", { name: info.label })}</div></div>}
        {(msg || error) && <div className="set-row"><div className="mcp-error">{msg || error}</div></div>}
      </div>
      </section>

      <section className="prov-block">
      <header className="prov-block-head"><h3>{t("providers.runtime")}</h3></header>
      <div className="set-card">
        <div className="set-row">
          <div className="set-text prov-wrap">
            <div>{t("providers.version")}</div>
            <div className="setting-hint">
              {cli
                ? <>{runtime?.version ?? "—"} · <span className="mono">{cli}</span></>
                : <>{t("providers.notInstalledLong", { name: info.label })} <a href={info.install} onClick={openInstall}>{info.install.replace("https://", "")}</a></>}
            </div>
          </div>
        </div>
      </div>
      </section>
    </>
  );
}

/** Sidebar: one usage ring per account; hover for name and usage, click opens Settings → Providers. */
export function SidebarAccounts({ onOpen }: { onOpen: () => void }) {
  const t = useT();
  const { list } = useProviders();
  if (!list?.length) return null;
  const tip = (p: Provider) => [
    `${p.name} · ${kindInfo(p.kind).label}`,
    !p.auth.logged_in ? t("providers.signedOut")
      : p.usage ? `${t("providers.fiveHour")} ${pct(p.usage.five_hour)} · ${t("providers.sevenDay")} ${pct(p.usage.seven_day)}`
      : t("providers.noUsageShort"),
    p.running > 0 ? t("providers.inUse") : "",
  ].filter(Boolean).join("\n");
  return (
    <div className="side-section">
      <div className="side-label">{t("providers.sideTitle")}</div>
      <div className="side-rings">
        {list.map((p) => (
          <button key={p.id} className={`side-ring${p.auth.logged_in ? "" : " off"}${p.running > 0 ? " busy" : ""}`} title={tip(p)} aria-label={tip(p)} onClick={onOpen}>
            <UsageRings usage={p.usage} kind={p.kind} size={40} />
          </button>
        ))}
      </div>
    </div>
  );
}
