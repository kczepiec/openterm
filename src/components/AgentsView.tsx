import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ChevronRight, CircleCheck, CircleDashed, CircleSlash, CircleX, Folder, ListTodo, Loader2, Plus, RotateCcw, ShieldCheck, Square, SquareTerminal, Trash2, User, Wrench, X } from "lucide-react";
import { useT } from "../i18n";
import { basename } from "../api";
import { KINDS, useProviders, type Kind } from "./Providers";
import AgentsChat, { Message, Pill } from "./AgentsChat";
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
  const markFor = (x: AgentTask) => {
    const kind = (accounts ?? []).find((a) => a.name === x.account)?.kind ?? x.kind ?? "claude";
    return { kind, Mark: KINDS.find((k) => k.id === kind)!.icon };
  };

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
      : x.status === "done" && x.result ? x.result.split("\n")[0]
      : t(`agents.st_${x.status}`);
    const { kind, Mark } = markFor(x);
    const finished = !["queued", "running"].includes(x.status);
    // consecutive tool calls read as one line
    const log: { kind: "text" | "tools"; text: string }[] = [];
    for (const l of x.log) {
      const prev = log[log.length - 1];
      if (l.kind === "tool" && prev?.kind === "tools") prev.text += ` · ${l.text}`;
      else log.push({ kind: l.kind === "tool" ? "tools" : "text", text: l.text });
    }
    return (
      <li key={x.id} className={`ag-task ${x.status}${expanded ? " open" : ""}`}>
        <div className="ag-row" role="button" tabIndex={0} aria-expanded={expanded}
          onClick={() => setOpen(expanded ? null : x.id)}
          onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); setOpen(expanded ? null : x.id); } }}>
          <span className={`ag-state ${x.status}`} title={t(`agents.st_${x.status}`)}><Icon size={15} /></span>
          <span className="ag-main">
            <span className="ag-title">{x.prompt.split("\n")[0]}</span>
            <span className="ag-sub">{sub}</span>
          </span>
          <span className="ag-meta">
            <span className="ag-chip"><Folder size={11} />{basename(x.cwd)}</span>
            {x.account && <span className="ag-chip"><Mark size={11} className={`pk-mark ${kind}`} />{x.account}</span>}
            <span className="ag-when">{ago(when, t)}</span>
          </span>
          <span className="ag-quick">
            {x.status === "running" && <button className="icon-btn sm ghost" title={t("agents.stop")} aria-label={t("agents.stop")} onClick={(e) => { e.stopPropagation(); invoke("agent_task_cancel", { id: x.id }); }}><Square size={12} /></button>}
            {x.status === "queued" && <button className="icon-btn sm ghost" title={t("agents.cancel")} aria-label={t("agents.cancel")} onClick={(e) => { e.stopPropagation(); invoke("agent_task_cancel", { id: x.id }); }}><X size={14} /></button>}
            {finished && <button className="icon-btn sm ghost" title={t("agents.retry")} aria-label={t("agents.retry")} onClick={(e) => { e.stopPropagation(); invoke("agent_task_retry", { id: x.id }).catch((er) => setError(String(er))); }}><RotateCcw size={13} /></button>}
          </span>
          <ChevronRight size={15} className="ag-chev" />
        </div>
        {expanded && (
          <div className="ag-detail">
            {x.prompt.trim().includes("\n") && <div className="ag-prompt"><Message text={x.prompt} /></div>}
            {(x.result || x.error) && (
              <div className={`ag-result${x.status === "failed" ? " err" : ""}`}>
                <div className="ag-result-head"><span className={`ac-avatar pk-mark ${kind}`}><Mark size={12} /></span>{x.account ?? t("agents.result")}
                  {x.duration_ms > 0 && <span className="ag-dim">{x.duration_ms < 60000 ? `${Math.max(1, Math.round(x.duration_ms / 1000))} s` : `${Math.round(x.duration_ms / 60000)} min`}</span>}</div>
                <div className="ac-msg agent"><Message text={x.result || x.error} /></div>
              </div>
            )}
            <div className="ag-log-wrap">
              <h4>{t("agents.activity")}</h4>
              {log.length
                ? <div className="ag-log">{log.map((l, i) => l.kind === "tools"
                    ? <div key={i} className="ac-tools"><Wrench size={11} /> {l.text}</div>
                    : <div key={i} className="ag-log-text">{l.text}</div>)}</div>
                : <p className="ag-none">{t("agents.noActivity")}</p>}
            </div>
            <div className="ag-actions">
              <button className="btn sm" onClick={() => onOpenTerminal(x.cwd)}><SquareTerminal size={13} /> {t("agents.openTerminal")}</button>
              <span className="spacer" />
              {finished && <button className="btn sm ghost-danger" onClick={() => invoke("agent_tasks_remove", { id: x.id })}><Trash2 size={13} /> {t("agents.remove")}</button>}
            </div>
          </div>
        )}
      </li>
    );
  };

  const section = (title: string, items: AgentTask[], extra?: React.ReactNode) => items.length > 0 && (
    <section className="ag-group">
      <header><h3>{title}<span className="ag-count">{items.length}</span></h3>{extra}</header>
      <ul className="ag-list">{items.map(row)}</ul>
    </section>
  );

  return (
    <div className="ag-tasks">
      <div className="ac-compose ag-compose">
        <textarea ref={area} value={prompt} rows={2} placeholder={t("agents.placeholder")} spellCheck={false}
          onChange={(e) => setPrompt(e.target.value)}
          onKeyDown={(e) => { if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) { e.preventDefault(); add(); } }} />
        <div className="ac-compose-bar">
          <Pill icon={Folder} label={t("agents.project")} value={project} onChange={setCwd} disabled={!projects.length}>
            {projects.length ? projects.map((p) => <option key={p} value={p}>{basename(p)}</option>) : <option>{t("agents.noProjects")}</option>}
          </Pill>
          <Pill icon={User} label={t("agents.account")} value={account} onChange={setAccount}>
            <option value="">{t("agents.anyDefault")}</option>
            {kindsUsed.map((k) => <option key={k.id} value={`kind:${k.id}`}>{t("agents.anyKind", { name: k.label })}</option>)}
            {signed.map((a) => <option key={a.id} value={`id:${a.id}`}>{a.name}</option>)}
          </Pill>
          <Pill icon={ShieldCheck} label={t("agents.access")} value={mode} onChange={setMode}>
            {MODES.map((m) => <option key={m.id} value={m.id}>{t(m.label)}</option>)}
          </Pill>
          <span className="spacer" />
          <span className="ac-hint">{t("agents.shortcut")}</span>
          <button className="btn primary sm ag-add" disabled={!prompt.trim() || !project} onClick={add}><Plus size={14} /> {t("agents.add")}</button>
        </div>
        {mode === "bypassPermissions" && <p className="ag-warn">{t("agents.fullWarn")}</p>}
        {error && <p className="ag-error">{error}</p>}
      </div>

      {accounts && signed.length === 0 && (
        <div className="ag-notice"><span>{t("agents.noAccounts")}</span><button className="btn sm" onClick={onOpenProviders}>{t("agents.openProviders")}</button></div>
      )}

      {tasks.length === 0
        ? <div className="ac-empty ag-empty">
            <span className="ac-empty-icon"><ListTodo size={20} /></span>
            <h3>{t("agents.tasksEmptyTitle")}</h3>
            <p>{t("agents.empty")}</p>
          </div>
        : <div className="ag-groups">
            {section(t("agents.running"), groups.running)}
            {section(t("agents.queued"), groups.queued)}
            {section(t("agents.finished"), groups.finished,
              <button className="btn sm ghost" onClick={() => invoke("agent_tasks_remove", { id: null })}>{t("agents.clear")}</button>)}
          </div>}
    </div>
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
