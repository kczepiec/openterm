import { useCallback, useEffect, useState } from "react";
import { invoke, Channel } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { Asterisk, LogIn, Plus, RefreshCw, Trash2 } from "lucide-react";
import { useT } from "../i18n";
import "./Providers.css";

export interface UsageWindow { utilization: number; resets_at: number }
export interface Usage { five_hour: UsageWindow | null; seven_day: UsageWindow | null; updated: number }
export interface Provider {
  id: string;
  name: string;
  usage: Usage | null;
  auth: { logged_in: boolean; email: string | null; subscription: string | null; method: string | null; org: string | null };
}

export type AgentEvent =
  | { type: "text"; text: string }
  | { type: "tool"; name: string }
  | { type: "usage"; usage: Usage }
  | { type: "done"; result: string; is_error: boolean; cost_usd: number; duration_ms: number }
  | { type: "error"; message: string };

const USAGE_EVENT = "openterm:provider-usage";

export type PermissionMode = "default" | "acceptEdits" | "plan" | "bypassPermissions";

/**
 * Runs one Claude Code turn on a provider's account. Events stream to `onEvent`;
 * the promise settles when the CLI exits. `cancel()` stops it.
 */
export function runAgent(
  opts: { providerId: string; prompt: string; model?: string; cwd?: string; permissionMode?: PermissionMode },
  onEvent: (e: AgentEvent) => void,
) {
  const runId = crypto.randomUUID();
  const channel = new Channel<AgentEvent>();
  channel.onmessage = (e) => {
    if (e.type === "usage") window.dispatchEvent(new Event(USAGE_EVENT));
    onEvent(e);
  };
  const done = invoke<void>("agent_run", {
    runId, providerId: opts.providerId, prompt: opts.prompt, model: opts.model ?? null,
    cwd: opts.cwd ?? null, permissionMode: opts.permissionMode ?? null, onEvent: channel,
  });
  return { runId, done, cancel: () => invoke("agent_cancel", { runId }) };
}

/** Provider list with sign-in status; refreshes when the window regains focus (after signing in). */
export function useProviders() {
  const [list, setList] = useState<Provider[] | null>(null);
  const [error, setError] = useState("");
  const load = useCallback(() => {
    invoke<Provider[]>("providers_list").then((l) => { setList(l); setError(""); }, (e) => setError(String(e)));
  }, []);
  useEffect(() => {
    load();
    window.addEventListener("focus", load);
    window.addEventListener(USAGE_EVENT, load);
    return () => { window.removeEventListener("focus", load); window.removeEventListener(USAGE_EVENT, load); };
  }, [load]);
  return { list, error, reload: load };
}

const level = (u: number) => (u >= 0.9 ? "hot" : u >= 0.7 ? "warm" : "ok");

/** Two rings: 5-hour window outside, 7-day window inside. */
export function UsageRings({ usage, size = 44 }: { usage: Usage | null; size?: number }) {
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
  return (
    <span className="usage-rings" style={{ width: size, height: size }}>
      <svg className="ur-svg" viewBox="0 0 44 44" width={size} height={size} aria-hidden>
        {ring(usage?.five_hour, 19, "outer")}
        {ring(usage?.seven_day, 14, "inner")}
      </svg>
      <Asterisk className="ur-mark" size={Math.round(size * 0.36)} />
    </span>
  );
}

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

const pct = (w: UsageWindow | null | undefined) => (w ? `${Math.round(w.utilization * 100)}%` : "—");

function resetIn(ts: number, t: ReturnType<typeof useT>) {
  const m = Math.max(0, Math.round((ts * 1000 - Date.now()) / 60000));
  if (m < 60) return t("providers.inMinutes", { count: m });
  const h = Math.round(m / 60);
  return h < 48 ? t("providers.inHours", { count: h }) : t("providers.inDays", { count: Math.round(h / 24) });
}

const PLAN: Record<string, string> = { max: "Max", pro: "Pro", team: "Team", enterprise: "Enterprise", free: "Free" };

/** Settings → AI: one Claude Code CLI account per provider. */
export function ProvidersSettings({ onCommand }: { onCommand: (command: string, title: string) => void }) {
  const t = useT();
  const { list, error, reload } = useProviders();
  const [cli, setCli] = useState<string | null | undefined>(undefined);
  const [confirmDel, setConfirmDel] = useState("");
  const [msg, setMsg] = useState("");
  const [names, setNames] = useState<Record<string, string>>({});

  useEffect(() => { invoke<string | null>("claude_cli_path").then(setCli); }, []);

  const act = async (f: () => Promise<unknown>) => {
    try { await f(); setMsg(""); } catch (e) { setMsg(String(e)); }
    reload();
  };
  const login = (p: Provider) => act(async () => onCommand(await invoke<string>("provider_login_command", { id: p.id }), t("providers.loginTab", { name: p.name })));
  const add = () => act(async () => {
    const id = await invoke<string>("provider_add", { name: "" });
    const cmd = await invoke<string>("provider_login_command", { id });
    onCommand(cmd, t("providers.loginTab", { name: "Claude" }));
  });
  const del = (id: string) => {
    if (confirmDel !== id) return setConfirmDel(id);
    setConfirmDel("");
    act(() => invoke("provider_remove", { id }));
  };
  const rename = (p: Provider) => {
    const n = names[p.id];
    if (n === undefined || n.trim() === p.name) return;
    act(() => invoke("provider_rename", { id: p.id, name: n }));
  };

  return (
    <section className="set-group">
      <div className="set-card">
        <div className="set-row">
          <div className="set-text prov-head">
            <div>{t("providers.title")}</div>
            <div className="setting-hint">{t("providers.hint")}</div>
          </div>
          <button className="icon-btn sm" title={t("common.refresh")} onClick={reload}><RefreshCw size={13} /></button>
          <button className="btn sm primary" disabled={!cli} onClick={add}><Plus size={13} /> {t("providers.add")}</button>
        </div>
        {cli === null && (
          <div className="set-row">
            <div className="setting-hint">
              {t("providers.noCli")}{" "}
              <a href="https://claude.com/claude-code" onClick={(e) => { e.preventDefault(); openUrl("https://claude.com/claude-code").catch(() => {}); }}>claude.com/claude-code</a>
            </div>
          </div>
        )}
        {list?.map((p) => (
          <div className={`set-row prov-row${p.auth.logged_in ? "" : " off"}`} key={p.id}>
            <UsageRings usage={p.usage} size={46} />
            <div className="prov-main">
              <div className="prov-title">
                <input className="prov-name" value={names[p.id] ?? p.name} spellCheck={false} size={Math.max(4, (names[p.id] ?? p.name).length)}
                  onChange={(e) => setNames({ ...names, [p.id]: e.target.value })}
                  onBlur={() => rename(p)} onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()} />
                {p.auth.subscription && <span className="prov-plan">{PLAN[p.auth.subscription] ?? p.auth.subscription}</span>}
              </div>
              <div className="prov-meta">{p.auth.logged_in ? (p.auth.email ?? t("providers.signedIn")) : t("providers.signedOut")}</div>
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
            <button className={`icon-btn sm ghost prov-del${confirmDel === p.id ? " danger" : ""}`}
              title={confirmDel === p.id ? t("providers.confirmRemove") : t("providers.remove")}
              onBlur={() => setConfirmDel("")} onClick={() => del(p.id)}><Trash2 size={13} /></button>
          </div>
        ))}
        {list?.length === 0 && cli && <div className="set-row"><div className="setting-hint">{t("providers.empty")}</div></div>}
        {(msg || error) && <div className="set-row"><div className="mcp-error">{msg || error}</div></div>}
      </div>
    </section>
  );
}

/** Sidebar: compact usage per signed-in account; click opens Settings → AI. */
export function SidebarAccounts({ onOpen }: { onOpen: () => void }) {
  const t = useT();
  const { list } = useProviders();
  if (!list?.length) return null;
  return (
    <div className="side-section">
      <div className="side-label">{t("providers.sideTitle")}</div>
      <ul className="side-list side-accounts">
        {list.map((p) => (
          <li key={p.id} className={p.auth.logged_in ? "" : "off"} onClick={onOpen} title={p.auth.email ?? p.name}>
            <UsageRings usage={p.usage} size={28} />
            <span className="sa-text">
              <span className="sa-name">{p.name}</span>
              <span className="sa-usage">
                {!p.auth.logged_in ? t("providers.signedOut")
                  : p.usage ? <><i>{t("providers.fiveHour")}</i> {pct(p.usage.five_hour)}<i className="sa-sep">{t("providers.sevenDay")}</i> {pct(p.usage.seven_day)}</>
                  : t("providers.noUsageShort")}
              </span>
            </span>
          </li>
        ))}
      </ul>
    </div>
  );
}
