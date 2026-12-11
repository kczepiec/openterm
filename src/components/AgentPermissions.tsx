import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Trash2 } from "lucide-react";
import { useT } from "../i18n";
import { removeAllow, type Agent } from "./agentChat";
import { useProviders } from "./Providers";
import "./ApprovalBox.css";

type Entry = { at: number; chat_id: string; tool: string; input: Record<string, unknown>; risk: "low" | "medium" | "high"; decision: string; reason?: string | null };

const MODE_KEY: Record<string, string> = { auto: "agents.apmModeAuto", acceptEdits: "agents.apmModeEdit", default: "agents.apmModeEdit", plan: "agents.apmModePlan", bypassPermissions: "agents.apmModeFull" };

/** The agent's permissions: what its mode means, the patterns it may run freely, and its decisions. */
export function AgentPermissions({ agent }: { agent: Agent }) {
  const t = useT();
  const { list: accounts } = useProviders();
  const [log, setLog] = useState<Entry[]>([]);
  const [filter, setFilter] = useState<"all" | "allowed" | "denied">("all");
  useEffect(() => {
    let alive = true;
    invoke<Entry[]>("agent_audit_read", { agentId: agent.id, limit: 200 }).then((l) => alive && setLog(l)).catch(() => {});
    return () => { alive = false; };
  }, [agent.id, agent.allow]);

  const kind = agent.pick.startsWith("kind:") ? agent.pick.slice(5) : (accounts ?? []).find((a) => `id:${a.id}` === agent.pick)?.kind;
  const shown = log.filter((e) => filter === "all" || (filter === "allowed" ? e.decision === "allowed" || e.decision === "always" : e.decision === "denied" || e.decision === "stopped"));
  const time = (s: number) => new Date(s * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  const what = (e: Entry) => String(e.input.command ?? e.input.file_path ?? e.input.text ?? e.tool).split("\n")[0];

  return (
    <div className="apm">
      <section>
        <h4>{t("agents.apmMode")}</h4>
        <div className="apm-mode">{kind === "codex" ? t("agents.apmCodex") : t(MODE_KEY[agent.mode] ?? "agents.apmModeEdit")}</div>
      </section>
      <section>
        <h4>{t("agents.apmAllowed")}</h4>
        {(agent.allow ?? []).length === 0 ? <div className="apm-empty">{t("agents.apmNoAllowed")}</div> : (
          <ul className="apm-pats">
            {agent.allow!.map((p) => (
              <li key={p}><code>{p}</code>
                <button className="icon-btn sm ghost" title={t("agents.apmRemove")} aria-label={t("agents.apmRemove")} onClick={() => removeAllow({ agentId: agent.id }, p)}><Trash2 size={13} /></button>
              </li>
            ))}
          </ul>
        )}
      </section>
      <section>
        <h4>{t("agents.apmLog")}</h4>
        <div className="apm-filter" role="tablist">
          {(["all", "allowed", "denied"] as const).map((f) => (
            <button key={f} role="tab" aria-selected={filter === f} className={filter === f ? "on" : ""} onClick={() => setFilter(f)}>{t(`agents.apmF_${f}`)}</button>
          ))}
        </div>
        {shown.length === 0 ? <div className="apm-empty">{t("agents.apmNoLog")}</div> : (
          <ul className="apm-log">
            {shown.map((e, i) => (
              <li key={i} title={e.reason ?? undefined}>
                <time>{time(e.at)}</time><i className={e.risk} /><code>{what(e)}</code><span className={`dec ${e.decision}`}>{t(`agents.apmD_${e.decision}`)}</span>
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
