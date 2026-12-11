import { useT } from "../i18n";
import type { TFn } from "../i18n";

export interface Step { name?: string; command: string; continue_on_error: boolean; timeout_secs?: number }
export type Target = { kind: "local"; cwd?: string } | { kind: "ssh"; conns: string[] };
export type Schedule = { kind: "interval"; minutes: number } | { kind: "daily"; time: string };
export interface Automation {
  id: string; name: string; description?: string; steps: Step[]; target: Target;
  schedule?: Schedule; enabled: boolean; params?: string[];
}
export interface SshConn { id: string; name: string; host: string; user?: string; port?: number }

const PLACEHOLDER_RE = /\{\{([^{}\s]+)\}\}/g;

export function findParams(steps: Step[]): string[] {
  const set = new Set<string>();
  for (const s of steps) for (const m of s.command.matchAll(PLACEHOLDER_RE)) set.add(m[1]);
  return [...set];
}

export function fill(cmd: string, values: Record<string, string>) {
  return cmd.replace(PLACEHOLDER_RE, (_, k) => values[k] ?? "");
}

export function scheduleText(t: TFn, s?: Schedule) {
  if (!s) return "";
  return s.kind === "interval" ? t("automations.schedInterval", { minutes: s.minutes }) : t("automations.schedDaily", { time: s.time });
}

export function targetText(t: TFn, tg: Target, conns: SshConn[]) {
  if (tg.kind === "local") return t("automations.local");
  if (tg.conns.length === 1) return conns.find((c) => c.id === tg.conns[0])?.name ?? t("automations.servers", { count: 1 });
  return t("automations.servers", { count: tg.conns.length });
}

/** Local/SSH switch; shared by the form and the canvas inspector. */
export function TargetSwitch({ target, onChange }: { target: Target; onChange: (t: Target) => void }) {
  const t = useT();
  return (
    <div className="seg compact">
      <button className={target.kind === "local" ? "on" : ""} onClick={() => onChange({ kind: "local" })}>{t("automations.local")}</button>
      <button className={target.kind === "ssh" ? "on" : ""} onClick={() => onChange({ kind: "ssh", conns: [] })}>{t("automations.sshServers")}</button>
    </div>
  );
}

/** Fields of the chosen target: working directory or SSH servers. */
export function TargetFields({ target, conns, onChange }: { target: Target; conns: SshConn[]; onChange: (t: Target) => void }) {
  const t = useT();
  return (
    <>
      {target.kind === "local" ? (
        <label className="ae-field"><span>{t("automations.cwd")}</span>
          <input className="ae-input mono" placeholder="~/Projects/app" value={target.cwd ?? ""}
            onChange={(e) => onChange({ kind: "local", cwd: e.target.value || undefined })} />
        </label>
      ) : conns.length === 0 ? (
        <div className="ae-empty">{t("automations.noConns")}</div>
      ) : (
        <div className="ae-conns">
          {conns.map((c) => {
            const on = target.conns.includes(c.id);
            return (
              <label key={c.id} className="ae-conn" data-on={on}>
                <input type="checkbox" checked={on}
                  onChange={(e) => onChange({ kind: "ssh", conns: e.target.checked ? [...target.conns, c.id] : target.conns.filter((x) => x !== c.id) })} />
                <span className="ae-conn-text"><b>{c.name}</b><small className="mono">{c.user ? `${c.user}@` : ""}{c.host}</small></span>
              </label>
            );
          })}
        </div>
      )}
    </>
  );
}

/** Schedule kind select plus its value field; shared by the form and the canvas inspector. */
export function ScheduleFields({ schedule, onChange }: { schedule?: Schedule; onChange: (s?: Schedule) => void }) {
  const t = useT();
  return (
    <div className="ae-sched">
      <select className="ae-input ae-select" value={schedule?.kind ?? "none"} onChange={(e) => {
        const k = e.target.value;
        onChange(k === "interval" ? { kind: "interval", minutes: 60 } : k === "daily" ? { kind: "daily", time: "03:00" } : undefined);
      }}>
        <option value="none">{t("automations.schedNone")}</option>
        <option value="interval">{t("automations.schedEveryN")}</option>
        <option value="daily">{t("automations.schedDailyAt")}</option>
      </select>
      {schedule?.kind === "interval" && (
        <div className="ae-unit">
          <input type="number" min={1} className="ae-input" value={schedule.minutes}
            onChange={(e) => onChange({ kind: "interval", minutes: Math.max(0, Number(e.target.value) || 0) })} />
          <span>{t("automations.minutesUnit")}</span>
        </div>
      )}
      {schedule?.kind === "daily" && (
        <input type="time" className="ae-input ae-time" value={schedule.time} onChange={(e) => onChange({ kind: "daily", time: e.target.value })} />
      )}
    </div>
  );
}
