import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ChevronRight, CircleCheck, CircleDashed, CircleSlash, CircleX, Loader2, RotateCcw, Square, SquareTerminal, Trash2, Wrench, X } from "lucide-react";
import { useT } from "../i18n";
import { basename } from "../api";
import { KINDS, useProviders, type Kind } from "./Providers";
import AgentsChat from "./AgentsChat";
import "./AgentsView.css";

type Status = "queued" | "running" | "done" | "failed" | "cancelled" | "interrupted";
type LogItem = { kind: "text" | "tool"; text: string };
export type AgentTask = {
  id: string; prompt: string; cwd: string; kind: Kind | null; provider_id: string | null; model: string | null;
  permission_mode: string; status: Status; created: number; started: number | null; finished: number | null;
  account: string | null; result: string; error: string; log: LogItem[]; cost_usd: number; duration_ms: number;
};

const MODES = [
  { id: "acceptEdits", label: "agents.edit" },
  { id: "plan", label: "agents.readOnly" },
  { id: "bypassPermissions", label: "agents.full" },
];

const ICON: Record<Status, typeof CircleCheck> = {
  queued: CircleDashed, running: Loader2, done: CircleCheck, failed: CircleX, cancelled: CircleSlash, interrupted: CircleSlash,
};

/** Live list of background tasks, kept current by the backend's `agent-task` events. */
export function useAgentTasks() {
  const [tasks, setTasks] = useState<AgentTask[]>([]);
  useEffect(() => {
    const load = () => invoke<AgentTask[]>("agent_tasks_list").then(setTasks, () => {});
    load();
    const offs = [
      listen<AgentTask>("agent-task", (e) => setTasks((l) => {
        const i = l.findIndex((t) => t.id === e.payload.id);
        if (i < 0) return [...l, e.payload];
        const n = l.slice(); n[i] = e.payload; return n;
      })),
      listen("agent-tasks-reload", load),
    ];
    return () => { offs.forEach((p) => p.then((off) => off()).catch(() => {})); };
  }, []);
  return tasks;
}

function ago(ts: number | null, t: ReturnType<typeof useT>) {
  if (!ts) return "";
  const s = Math.max(0, Date.now() / 1000 - ts);
  if (s < 60) return t("agents.ago_now");
  if (s < 3600) return t("agents.agoMinutes", { count: Math.floor(s / 60) });
  if (s < 86400) return t("agents.agoHours", { count: Math.floor(s / 3600) });
  return t("agents.agoDays", { count: Math.floor(s / 86400) });
}

function TasksPane({ projects, onOpenTerminal, onOpenProviders }: {
  projects: string[]; onOpenTerminal: (cwd: string) => void; onOpenProviders: () => void;
}) {
  const t = useT();
  const tasks = useAgentTasks();
  const { list: accounts } = useProviders();
  const [prompt, setPrompt] = useState("");
  const [cwd, setCwd] = useState(() => localStorage.getItem("openterm.agents.cwd") ?? "");
  const [account, setAccount] = useState(() => localStorage.getItem("openterm.agents.account") ?? "");
  const [mode, setMode] = useState("acceptEdits");
  const [error, setError] = useState("");
  const [open, setOpen] = useState<string | null>(null);
  const [, tick] = useState(0);
  const area = useRef<HTMLTextAreaElement>(null);

  // relative times stay fresh
  useEffect(() => { const i = window.setInterval(() => tick((n) => n + 1), 30000); return () => window.clearInterval(i); }, []);

  const project = projects.includes(cwd) ? cwd : projects[0] ?? "";
  const signed = (accounts ?? []).filter((a) => a.auth.logged_in);
  const kindsUsed = KINDS.filter((k) => (accounts ?? []).some((a) => a.kind === k.id));

  const add = async () => {
    if (!prompt.trim() || !project) return;
    const [type, val] = account.split(":");
    try {
      await invoke("agent_task_add", {
        prompt, cwd: project, permissionMode: mode,
        kind: type === "kind" ? val : null, providerId: type === "id" ? val : null, model: null,
      });
      setPrompt(""); setError("");
      localStorage.setItem("openterm.agents.cwd", project);
      localStorage.setItem("openterm.agents.account", account);
      area.current?.focus();
    } catch (e) { setError(String(e)); }
  };

  const groups = useMemo(() => {
    const by = (s: Status[]) => tasks.filter((x) => s.includes(x.status));
    return {
      running: by(["running"]),
      queued: by(["queued"]),
      finished: by(["done", "failed", "cancelled", "interrupted"]).sort((a, b) => (b.finished ?? 0) - (a.finished ?? 0)),
    };
  }, [tasks]);

  const row = (x: AgentTask) => {
    const Icon = ICON[x.status];
    const expanded = open === x.id;
    const when = x.status === "queued" ? x.created : x.status === "running" ? x.started : x.finished;
    const lastText = [...x.log].reverse().find((l) => l.kind === "text")?.text;
    const sub = x.status === "running" && lastText ? lastText.split("\n")[0]
      : x.status === "failed" && x.error ? x.error.split("\n")[0]
      : t(`agents.st_${x.status}`);
    return (
      <li key={x.id} className={`ag-task ${x.status}${expanded ? " open" : ""}`}>
        <button className="ag-row" onClick={() => setOpen(expanded ? null : x.id)} aria-expanded={expanded}>
          <Icon size={16} className={`ag-icon ${x.status}`} />
          <span className="ag-main">
            <span className="ag-title">{x.prompt.split("\n")[0]}</span>
            <span className="ag-sub">{sub}</span>
          </span>
          <span className="ag-meta">
            <span>{basename(x.cwd)}</span>
            {x.account && <span>{x.account}</span>}
            <span>{ago(when, t)}</span>
          </span>
          <ChevronRight size={15} className="ag-chev" />
        </button>
        {expanded && (
          <div className="ag-detail">
            <pre className="ag-prompt">{x.prompt}</pre>
            {(x.result || x.error) && (
              <section>
                <h4>{t("agents.result")}</h4>
                <pre className={`ag-result${x.status === "failed" ? " err" : ""}`}>{x.result || x.error}</pre>
              </section>
            )}
            <section>
              <h4>{t("agents.activity")}</h4>
              {x.log.length
                ? <ul className="ag-log">{x.log.map((l, i) => (
                    <li key={i} className={l.kind}>{l.kind === "tool" ? <><Wrench size={12} /> {l.text}</> : l.text}</li>
                  ))}</ul>
                : <p className="ag-none">{t("agents.noActivity")}</p>}
            </section>
            <div className="ag-actions">
              <button className="btn sm" onClick={() => onOpenTerminal(x.cwd)}><SquareTerminal size={13} /> {t("agents.openTerminal")}</button>
              <span className="spacer" />
              {x.status === "running" && <button className="btn sm" onClick={() => invoke("agent_task_cancel", { id: x.id })}><Square size={12} /> {t("agents.stop")}</button>}
              {x.status === "queued" && <button className="btn sm" onClick={() => invoke("agent_task_cancel", { id: x.id })}><X size={13} /> {t("agents.cancel")}</button>}
              {groups.finished.includes(x) && <>
                <button className="btn sm" onClick={() => invoke("agent_task_retry", { id: x.id }).catch((e) => setError(String(e)))}><RotateCcw size={13} /> {t("agents.retry")}</button>
                <button className="btn sm ghost-danger" onClick={() => invoke("agent_tasks_remove", { id: x.id })}><Trash2 size={13} /> {t("agents.remove")}</button>
              </>}
            </div>
          </div>
        )}
      </li>
    );
  };

  const section = (title: string, items: AgentTask[], extra?: React.ReactNode) => items.length > 0 && (
    <section className="ag-group">
      <header><h3>{title} <span className="ag-count">{items.length}</span></h3>{extra}</header>
      <ul className="ag-list">{items.map(row)}</ul>
    </section>
  );

  return (
    <>
      <div className="ag-compose">
        <textarea ref={area} value={prompt} rows={3} placeholder={t("agents.placeholder")} spellCheck={false}
          onChange={(e) => setPrompt(e.target.value)}
          onKeyDown={(e) => { if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) { e.preventDefault(); add(); } }} />
        <div className="ag-controls">
          <label><span>{t("agents.project")}</span>
            <select className="select" value={project} onChange={(e) => setCwd(e.target.value)} disabled={!projects.length}>
              {projects.length ? projects.map((p) => <option key={p} value={p}>{basename(p)}</option>) : <option>{t("agents.noProjects")}</option>}
            </select>
          </label>
          <label><span>{t("agents.account")}</span>
            <select className="select" value={account} onChange={(e) => setAccount(e.target.value)}>
              <option value="">{t("agents.anyDefault")}</option>
              {kindsUsed.map((k) => <option key={k.id} value={`kind:${k.id}`}>{t("agents.anyKind", { name: k.label })}</option>)}
              {signed.map((a) => <option key={a.id} value={`id:${a.id}`}>{a.name}</option>)}
            </select>
          </label>
          <label><span>{t("agents.access")}</span>
            <select className="select" value={mode} onChange={(e) => setMode(e.target.value)}>
              {MODES.map((m) => <option key={m.id} value={m.id}>{t(m.label)}</option>)}
            </select>
          </label>
          <span className="spacer" />
          <button className="btn primary" disabled={!prompt.trim() || !project} onClick={add}>
            {t("agents.add")} <kbd>{t("agents.shortcut")}</kbd>
          </button>
        </div>
        {mode === "bypassPermissions" && <p className="ag-warn">{t("agents.fullWarn")}</p>}
        {error && <p className="ag-error">{error}</p>}
      </div>

      {accounts && signed.length === 0 && (
        <div className="ag-notice">{t("agents.noAccounts")} <button className="btn sm" onClick={onOpenProviders}>{t("agents.openProviders")}</button></div>
      )}

      {tasks.length === 0
        ? <p className="ag-empty">{t("agents.empty")}</p>
        : <>
            {section(t("agents.running"), groups.running)}
            {section(t("agents.queued"), groups.queued)}
            {section(t("agents.finished"), groups.finished,
              <button className="btn sm" onClick={() => invoke("agent_tasks_remove", { id: null })}>{t("agents.clear")}</button>)}
          </>}
    </>
  );
}

export default function AgentsView(props: { projects: string[]; onOpenTerminal: (cwd: string) => void; onOpenProviders: () => void }) {
  const t = useT();
  const tasks = useAgentTasks();
  const [tab, setTab] = useState<"chat" | "tasks">(() => (localStorage.getItem("openterm.agents.tab") === "tasks" ? "tasks" : "chat"));
  const pick = (v: "chat" | "tasks") => { setTab(v); localStorage.setItem("openterm.agents.tab", v); };
  const active = tasks.filter((x) => x.status === "running" || x.status === "queued").length;
  return (
    <div className={`view ag-view ${tab}`}>
      <div className="view-head">
        <div><h1>{t("app.nav_agents")}</h1><p>{tab === "chat" ? t("agents.chatSubtitle") : t("agents.subtitle")}</p></div>
        <div className="seg ag-tabs" role="tablist">
          <button role="tab" aria-selected={tab === "chat"} className={tab === "chat" ? "on" : ""} onClick={() => pick("chat")}>{t("agents.tabChat")}</button>
          <button role="tab" aria-selected={tab === "tasks"} className={tab === "tasks" ? "on" : ""} onClick={() => pick("tasks")}>
            {t("agents.tabTasks")}{active > 0 && <span className="ag-tab-count">{active}</span>}
          </button>
        </div>
      </div>
      {tab === "chat" ? <AgentsChat projects={props.projects} onOpenTerminal={props.onOpenTerminal} /> : <TasksPane {...props} />}
    </div>
  );
}
