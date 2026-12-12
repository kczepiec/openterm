import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { listen } from "@tauri-apps/api/event";
import { invoke, Channel } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ChevronsUpDown, ChevronLeft, ChevronRight, LogIn, MoreHorizontal, Pencil, RefreshCw, Trash2, UserPlus } from "lucide-react";
import { useT } from "../i18n";
import { notify } from "../notify";
import { Switch } from "./Views";
import { codexRow, useCodexInstall, type CodexInstall } from "./codexInstall";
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
interface Runtime { kind: Kind; path: string | null; version: string | null; managed: boolean }

export type AgentEvent =
  | { type: "account"; id: string; name: string }
  | { type: "session"; id: string }
  | { type: "text"; text: string }
  | { type: "tool"; name: string }
  | { type: "usage"; usage: Usage }
  | { type: "done"; result: string; is_error: boolean; cost_usd: number; duration_ms: number }
  | { type: "error"; message: string };

export type PermissionMode = "default" | "acceptEdits" | "auto" | "plan" | "bypassPermissions";

const CHANGED = "openterm:providers-changed";
const changed = () => window.dispatchEvent(new Event(CHANGED));

type Mark = (p: { size?: number; className?: string }) => React.JSX.Element;

/** Claude: a twelve-ray spark with tapered rays. */
const ClaudeMark: Mark = ({ size = 16, className }) => (
  <svg className={className} width={size} height={size} viewBox="0 0 24 24" aria-hidden>
    {Array.from({ length: 12 }, (_, i) => (
      <path key={i} d={i % 2 ? "M12 12 L11.1 4.2 Q12 3.2 12.9 4.2 Z" : "M12 12 L10.9 2.4 Q12 1.2 13.1 2.4 Z"}
        fill="currentColor" transform={`rotate(${i * 30 + (i % 3) * 4} 12 12)`} />
    ))}
    <circle cx="12" cy="12" r="2.1" fill="currentColor" />
  </svg>
);

/** ChatGPT: six interlocking rounded links. */
const ChatGptMark: Mark = ({ size = 16, className }) => (
  <svg className={className} width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden>
    {Array.from({ length: 6 }, (_, i) => (
      <rect key={i} x="9.2" y="2.6" width="5.6" height="11" rx="2.8" transform={`rotate(${i * 60} 12 12)`} />
    ))}
  </svg>
);

export const KINDS: { id: Kind; label: string; icon: Mark; install: string }[] = [
  { id: "claude", label: "Claude", icon: ClaudeMark, install: "https://claude.com/claude-code" },
  { id: "codex", label: "ChatGPT", icon: ChatGptMark, install: "https://github.com/openai/codex" },
];
const kindInfo = (k: Kind) => KINDS.find((x) => x.id === k) ?? KINDS[0];

/**
 * Runs one agent turn. Give `providerId` for a fixed account, or `kind` (default: the
 * default provider) to let the pool pick one. Events stream to `onEvent`; the promise
 * settles when the CLI exits. `cancel()` stops it.
 */
export function runAgent(
  opts: {
    providerId?: string; kind?: Kind; prompt: string; model?: string; cwd?: string; permissionMode?: PermissionMode;
    /** Conversation id; `resume` continues it instead of starting it. */
    sessionId?: string; resume?: boolean; system?: string; skills?: boolean; mcp?: string[]; files?: string[];
    /** An agent's chat turn: gives it the board tools, acting for this agent and chat. */
    board?: { agentId: string; chatId: string; agentName?: string; cwd?: string; team?: { members: { agentId: string; name: string }[]; maxRounds: number } };
    /** The agent's role in a team (group) thread. */
    teamRole?: "orchestrator" | "reader" | "editor";
    /** "Always allow" patterns of the agent and chat. */
    allow?: string[];
  },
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
    cwd: opts.cwd ?? null, permissionMode: opts.permissionMode ?? null,
    sessionId: opts.sessionId ?? null, resume: opts.resume ?? false, system: opts.system ?? null, skills: opts.skills ?? false, mcp: opts.mcp ?? [], files: opts.files ?? [], board: opts.board ?? null, allow: opts.allow ?? [], teamRole: opts.teamRole ?? null, onEvent: channel,
  }).finally(changed);
  return { runId, done, cancel: () => invoke("agent_cancel", { runId }) };
}

/** Accounts with sign-in status. One shared list: any reload (window focus after signing in, a run,
 *  a backend usage update) refreshes every user. */
let shared: Provider[] | null = null;
let sharedError = "";
const subs = new Set<() => void>();
let loading: Promise<void> | null = null;
function loadShared() {
  loading ??= invoke<Provider[]>("providers_list")
    .then((l) => { shared = l; sharedError = ""; }, (e) => { sharedError = String(e); })
    .finally(() => { loading = null; subs.forEach((f) => f()); });
  return loading;
}
let wired = false;
function wire() {
  if (wired) return;
  wired = true;
  window.addEventListener("focus", loadShared);
  window.addEventListener(CHANGED, loadShared);
  // the backend saves usage after every agent run, automations included
  listen("providers-changed", () => loadShared()).catch(() => {});
}

export function useProviders() {
  const [, bump] = useState(0);
  useEffect(() => {
    wire();
    const f = () => bump((n) => n + 1);
    subs.add(f);
    loadShared();
    return () => { subs.delete(f); };
  }, []);
  return { list: shared, error: sharedError, reload: loadShared };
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
      <Mark className={`ur-mark pk-mark ${kind}`} size={Math.round(size * 0.4)} />
    </span>
  );
}

const pct = (w: UsageWindow | null | undefined) => (w ? `${Math.round(w.utilization * 100)}%` : "—");

/** One usage window: label and percent, a bar, then when it resets. */
function Meter({ label, w, reset = true }: { label: string; w: UsageWindow | null | undefined; reset?: boolean }) {
  const t = useT();
  const u = Math.min(1, Math.max(0, w?.utilization ?? 0));
  const when = w?.resets_at ? t("providers.resets", { when: resetIn(w.resets_at, t) }) : "";
  return (
    <div className={`prov-meter ${w ? level(u) : "none"}`} title={reset ? undefined : when || undefined}>
      <div className="pm-top"><span className="pm-label">{label}</span><span className="pm-val">{pct(w)}</span></div>
      <span className="pm-track"><span className="pm-fill" style={{ width: `${u * 100}%` }} /></span>
      {reset && <span className="pm-reset">{when || "\u00a0"}</span>}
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

  const loadRuntimes = () => invoke<Runtime[]>("provider_runtimes").then(setRuntimes);
  useEffect(() => { loadRuntimes(); }, []);
  // a new Codex: its path, and the accounts' sign-in state that only it can tell
  const codex = useCodexInstall(() => { loadRuntimes(); reload(); });
  if (!settings) return null;

  if (open) {
    const setPooled = (on: boolean) => {
      const rest = settings.pooled.filter((k) => k !== open);
      update({ ...settings, pooled: on ? [...rest, open] : rest });
    };
    return <ProviderDetail kind={open} list={(list ?? []).filter((p) => p.kind === open)} runtime={runtimes.find((r) => r.kind === open)}
      install={open === "codex" && codex.status?.supported ? codex.status : undefined} onInstallRemoved={() => { loadRuntimes(); codex.reload(); }}
      pooled={settings.pooled.includes(open)} setPooled={setPooled}
      onBack={() => setOpen(null)} onCommand={onCommand} reload={reload} error={error} />;
  }

  const def = kindInfo(settings.default_kind);
  return (
    <div className="prov-page">
      <div className="set-card">
        <div className="set-row">
          <div className="set-text"><div>{t("providers.default")}</div><div className="setting-hint">{t("providers.defaultHint")}</div></div>
          <div className="prov-select">
            <def.icon size={16} className={`pk-mark ${def.id}`} />
            <select className="select" value={settings.default_kind} onChange={(e) => update({ ...settings, default_kind: e.target.value as Kind })}>
              {KINDS.map((k) => <option key={k.id} value={k.id}>{k.label}</option>)}
            </select>
            <ChevronsUpDown size={14} className="prov-select-caret" />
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
              <k.icon size={24} className={`pk-mark ${k.id}`} />
              <span className="set-text"><span className="prov-kind-name">{k.label}</span><span className="setting-hint">{sub}</span></span>
              <ChevronRight size={16} className="prov-chev" />
            </button>
          );
        })}
      </div>
      </section>
      {error && <div className="mcp-error">{error}</div>}
    </div>
  );
}

/** Accounts whose sign-in waits for the Codex download; outside the component, so that leaving the page
 *  and coming back doesn't start a second one. */
const waiting = new Set<string>();
/** Accounts whose Codex came while the user was elsewhere: no tab opens over what they do now, the page
 *  says that the sign-in is ready instead. */
const ready = new Set<string>();

function ProviderDetail({ kind, list, runtime, install, onInstallRemoved, pooled, setPooled, onBack, onCommand, reload, error }: {
  kind: Kind; list: Provider[]; runtime?: Runtime;
  /** OpenTerm's own copy of this CLI, where it can install one. */
  install?: CodexInstall; onInstallRemoved: () => void;
  pooled: boolean; setPooled: (on: boolean) => void;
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
  const row = install && codexRow(install, list.length);
  const here = useRef(false);
  useEffect(() => { here.current = true; return () => { here.current = false; }; }, []);
  /** Accounts can be added and signed in: the CLI is here, or OpenTerm fetches it first. */
  const usable = !!cli || (!!install && !install.own);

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
  /** Opens the sign-in tab, after the CLI is here. A failed download shows in the Runtime row. */
  const signIn = async (id: string, name: string) => {
    ready.delete(id);
    // the backend returns at once when some Codex is already there
    if (!cli) {
      if (waiting.has(id)) return;
      waiting.add(id);
      reload();
      try { await invoke("codex_install_run", { signIn: true }); } catch { return; } finally { waiting.delete(id); }
      // removed while it waited
      if (!shared?.some((p) => p.id === id)) return;
      if (!here.current) {
        ready.add(id);
        notify(t("providers.codexReady"), t("providers.codexReadyNote", { name }));
        return;
      }
    }
    onCommand(await invoke<string>("provider_login_command", { id }), t("providers.loginTab", { name }));
  };
  const login = (p: Provider) => act(() => signIn(p.id, p.name));
  const add = () => act(async () => signIn(await invoke<string>("provider_add", { kind, name: "" }), info.label));
  const installAction = () => {
    if (row?.action !== "remove") return void invoke("codex_install_run").catch(() => {});
    if (confirmDel !== "codex") return setConfirmDel("codex");
    setConfirmDel("");
    act(() => invoke("codex_install_remove").then(onInstallRemoved));
  };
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
    <div className="prov-page">
      <div className="prov-detail-head">
        <button className="prov-back" onClick={onBack}><ChevronLeft size={15} /> {t("providers.back")}</button>
        <div className="prov-detail-title">
          <info.icon size={28} className={`pk-mark ${kind}`} />
          <span className="prov-detail-name">{info.label}</span>
        </div>
      </div>

      <section className="prov-block">
      <header className="prov-block-head">
        <div>
          <h3>{t("providers.accountsTitle")}</h3>
          <p>{t("providers.accountsHint", { count: list.length })}</p>
        </div>
        <button className="btn sm" disabled={!usable} onClick={add}><UserPlus size={14} /> {t("providers.add")}</button>
      </header>
      <div className="set-card prov-accounts">
        <div className="set-row">
          <div className="set-text prov-wrap"><div>{t("providers.pool")}</div><div className="setting-hint">{t("providers.poolHint")}</div></div>
          <Switch checked={pooled} onChange={setPooled} label={t("providers.pool")} />
        </div>
        {list.map((p) => (
          <div className={`set-row prov-row${p.auth.logged_in ? "" : " off"}${menu === p.id ? " menu-open" : ""}`} key={p.id}>
            <div className="prov-main">
              <div className="prov-title">
                {renaming === p.id
                  ? <input className="prov-name" autoFocus value={name} spellCheck={false} onChange={(e) => setName(e.target.value)}
                      onBlur={() => saveName(p)} onKeyDown={(e) => { if (e.key === "Enter") saveName(p); if (e.key === "Escape") setRenaming(""); }} />
                  : <span className="prov-name-text">{p.name}</span>}
                {p.running > 0 && <span className="prov-busy" title={t("providers.inUse")} aria-label={t("providers.inUse")} />}
              </div>
              <div className="prov-meta">
                {p.auth.logged_in ? (p.auth.email ?? (p.auth.method === "chatgpt" ? t("providers.viaChatgpt") : t("providers.signedIn"))) : t(ready.has(p.id) ? "providers.codexReady" : "providers.signedOut")}
                {p.auth.subscription && <> · {PLAN[p.auth.subscription] ?? p.auth.subscription}</>}
              </div>
            </div>
            {p.auth.logged_in
              ? <div className="prov-meters">
                  {p.usage
                    ? <>
                        <Meter label={t("providers.fiveHour")} w={p.usage.five_hour} reset={false} />
                        <Meter label={t("providers.sevenDay")} w={p.usage.seven_day} reset={false} />
                      </>
                    : <div className="prov-reset">{t("providers.noUsage")}</div>}
                </div>
              : waiting.has(p.id)
                ? <span className="prov-reset">{t("providers.codexWaiting")}</span>
                : <button className="btn sm" disabled={!usable} onClick={() => login(p)}><LogIn size={13} /> {t("providers.signIn")}</button>}
            <span className="prov-menu-wrap">
              <button className="icon-btn sm ghost prov-more" title={t("providers.more")} onClick={() => { setMenu(menu === p.id ? "" : p.id); setConfirmDel(""); }}><MoreHorizontal size={15} /></button>
              {menu === p.id && (
                <div className="prov-menu">
                  <button disabled={!usable || waiting.has(p.id)} onClick={() => { setMenu(""); login(p); }}><LogIn size={13} /> {p.auth.logged_in ? t("providers.signInAgain") : t("providers.signIn")}</button>
                  <button onClick={() => { setMenu(""); setName(p.name); setRenaming(p.id); }}><Pencil size={13} /> {t("providers.rename")}</button>
                  <button className="danger" onClick={() => del(p.id)}><Trash2 size={13} /> {confirmDel === p.id ? t("providers.confirmRemove") : t("providers.remove")}</button>
                </div>
              )}
            </span>
          </div>
        ))}
        {list.length === 0 && <div className="set-row"><div className="setting-hint">{cli ? t("providers.empty") : usable ? t("providers.codexIntro") : t("providers.needCli", { name: info.label })}</div></div>}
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
                ? runtime?.managed
                  ? <>{runtime.version} · {t("providers.codexManaged")}</>
                  : <>{runtime?.version ?? "—"} · <span className="mono">{cli}</span></>
                : usable ? t("providers.codexMissing")
                : <>{t("providers.notInstalledLong", { name: info.label })} <a href={info.install} onClick={openInstall}>{info.install.replace("https://", "")}</a></>}
            </div>
            {row?.note && <div className="setting-hint prov-install" role="status">{t(`providers.${row.note.key}`, row.note.vars)}</div>}
            {row?.error && <div className="setting-hint prov-install mcp-error" role="status">{row.error}</div>}
          </div>
          {row?.action && (
            <button className="btn sm" onClick={installAction}>
              {row.action === "remove"
                ? <><Trash2 size={13} /> {t(confirmDel === "codex" ? "providers.confirmRemove" : "providers.codexRemove")}</>
                : <><RefreshCw size={13} /> {t(row.action === "retry" ? "providers.codexRetry" : "providers.codexCheck")}</>}
            </button>
          )}
        </div>
      </div>
      </section>
    </div>
  );
}

/** Hover card for a sidebar ring: account, plan, both limits with reset times, status. */
function AccountPeek({ p, anchor }: { p: Provider; anchor: DOMRect }) {
  const t = useT();
  const info = kindInfo(p.kind);
  const top = Math.min(Math.max(8, anchor.top + anchor.height / 2 - 90), window.innerHeight - 200);
  const status = !p.auth.logged_in ? "off" : p.running > 0 ? "busy" : "on";
  return createPortal(
    <div className="acc-peek" role="tooltip" style={{ left: anchor.right + 12, top }}>
      <div className="ap-head">
        <info.icon size={18} className={`pk-mark ${p.kind}`} />
        <div className="ap-id">
          <div className="ap-name">{p.name}</div>
          <div className="ap-sub">{p.auth.email ?? info.label}{p.auth.subscription && <> · {PLAN[p.auth.subscription] ?? p.auth.subscription}</>}</div>
        </div>
      </div>
      {p.auth.logged_in && (p.usage
        ? <div className="ap-meters">
            <Meter label={t("providers.fiveHourLong")} w={p.usage.five_hour} />
            <Meter label={t("providers.sevenDayLong")} w={p.usage.seven_day} />
          </div>
        : <div className="ap-note">{t("providers.noUsage")}</div>)}
      <div className="ap-foot">
        <span className={`ap-status ${status}`}><i />{status === "off" ? t("providers.signedOut") : status === "busy" ? t("providers.inUse") : t("providers.ready")}</span>
        <span className="ap-hint">{t("providers.clickToManage")}</span>
      </div>
    </div>,
    document.body,
  );
}

/** Sidebar: one usage ring per account; hover shows limits, click opens Settings → Providers. */
export function SidebarAccounts({ onOpen }: { onOpen: () => void }) {
  const t = useT();
  const { list } = useProviders();
  const [peek, setPeek] = useState<{ id: string; rect: DOMRect } | null>(null);
  const timer = useRef<number>(0);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  if (!list?.length) return null;
  const show = (id: string, el: HTMLElement) => {
    window.clearTimeout(timer.current);
    const r = el.getBoundingClientRect();
    // open beside the sidebar, not over the other rings
    const edge = el.closest(".sidebar")?.getBoundingClientRect().right ?? r.right;
    const rect = new DOMRect(r.x, r.y, Math.max(edge, r.right) - r.x, r.height);
    timer.current = window.setTimeout(() => setPeek({ id, rect }), peek ? 0 : 140);
  };
  const hide = () => { window.clearTimeout(timer.current); timer.current = window.setTimeout(() => setPeek(null), 80); };
  const current = peek && list.find((p) => p.id === peek.id);
  const signed = list.filter((p) => p.auth.logged_in).length;
  return (
    <div className="side-section">
      <div className="side-label row-between"><span>{t("providers.sideTitle")}</span><span className="side-count">{signed}/{list.length}</span></div>
      <div className="side-rings">
        {list.map((p) => (
          <button key={p.id} className={`side-ring${p.auth.logged_in ? "" : " off"}${p.running > 0 ? " busy" : ""}${peek?.id === p.id ? " hover" : ""}`}
            aria-label={p.name} onClick={() => { setPeek(null); onOpen(); }}
            onMouseEnter={(e) => show(p.id, e.currentTarget)} onMouseLeave={hide}
            onFocus={(e) => show(p.id, e.currentTarget)} onBlur={hide}>
            <UsageRings usage={p.usage} kind={p.kind} size={44} />
          </button>
        ))}
      </div>
      {current && peek && <AccountPeek p={current} anchor={peek.rect} />}
    </div>
  );
}
