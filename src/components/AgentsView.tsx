import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { ConnectorsTab, useConnectors } from "./AgentConnectors";
import { AgentPermissions } from "./AgentPermissions";
import { Archive, ArchiveRestore, Dices, Globe, Plug, Download, FolderInput, Pencil, Puzzle, ArrowLeft, Brain, CalendarClock, Inbox, Lock, Repeat, CircleCheck, CircleDashed, CircleX, Folder, ListTodo, Loader2, MessageSquare, Play, Plus,
  Settings2, ShieldCheck, SquareTerminal, Trash2, User, Cpu, X, ShieldQuestion } from "lucide-react";
import { locale, useT } from "../i18n";
import { basename } from "../api";
import { KINDS, useProviders } from "./Providers";
import { AgentAvatar, ago, MODELS, MODES, Pill, ThreadView } from "./AgentsChat";
import { autoNoticeShown, dismissAutoNotice, setPane, setScreenChat, setViewingChat, subscribeAutoNotice, useBrowserUi } from "./agentChat";
import { BrowserSplit } from "./BrowserSplit";
import { waitingChats } from "./approvalState";
import {
  addMemory, agentMood, archiveChat, loadSkills, type Skill, blankAgent, COLORS, importQueueTasks, mainThread, MEMORY_TEXT, nextRun, patchAgent, removeAgent, removeChat,
  removeMemory, runRoutine, saveAgent, saveGroup, startTask, stopChat, TASK_LIMIT,
  threadStatus, useAgents, type Agent, type Chat, type Frequency, type Routine,
} from "./agentChat";
import { GroupFace, TeamView, useKindOf } from "./TeamView";
import "./AgentsView.css";

const TAB_LABEL = { tasks: "agents.tabTasks", routines: "agents.tabRoutines", memory: "agents.tabMemory", skills: "agents.tabSkills", connectors: "agents.tabConnectors", permissions: "agents.tabPermissions", profile: "agents.tabProfile" } as const;

type Tab = "tasks" | "routines" | "memory" | "skills" | "connectors" | "permissions" | "profile";
type Props = { projects: string[]; onOpenTerminal: (cwd: string) => void; onOpenProviders: () => void; onOpenBrowser: (chatId: string) => void };

const STATUS_ICON = { waiting: ShieldQuestion, running: Loader2, queued: CircleDashed, done: CircleCheck, failed: CircleX, idle: CircleDashed };

function accountLabel(pick: string, accounts: ReturnType<typeof useProviders>["list"], t: ReturnType<typeof useT>) {
  if (!pick) return t("agents.anyDefault");
  if (pick.startsWith("kind:")) return t("agents.anyKind", { name: KINDS.find((k) => k.id === pick.slice(5))?.label ?? pick.slice(5) });
  return (accounts ?? []).find((a) => a.id === pick.slice(3))?.name ?? t("agents.anyDefault");
}

/** Time of day for today, a short date before that. */
function clock(ms: number) {
  const d = new Date(ms);
  return d.toDateString() === new Date().toDateString()
    ? d.toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit" })
    : d.toLocaleDateString(locale(), { day: "numeric", month: "short" });
}

export default function AgentsView({ projects, onOpenTerminal, onOpenProviders, onOpenBrowser }: Props) {
  const t = useT();
  const { agents, chats, groups, library, isRunning } = useAgents();
  const kindOf = useKindOf();
  const ui = useBrowserUi();
  // a group is selected as "g:<id>"; its editor opens at once for a new group
  const [editGroup, setEditGroup] = useState(false);
  const servers = useConnectors();
  const { list: accounts } = useProviders();
  const [sel, setSel] = useState(() => localStorage.getItem("openterm.agents.sel") ?? "");
  // the panel that slides in from the right; `shown` keeps its content while it slides out
  const [tab, setTab] = useState<Tab | null>(null);
  const [shown, setShown] = useState<Tab>("tasks");
  const open = (next: Tab | null) => { if (next) setShown(next); setTab(next); };
  useEffect(() => {
    if (!tab) return;
    const key = (e: KeyboardEvent) => { if (e.key === "Escape") setTab(null); };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [tab]);
  const group = sel.startsWith("g:") ? groups.find((g) => `g:${g.id}` === sel) : undefined;
  const agent = agents.find((a) => a.id === sel) ?? agents[0];
  // the browser sits beside the agent's own thread, for Claude agents only (board_mcp.rs `browser_offered`)
  const mainChat = !group && agent && kindOf(agent) === "claude" ? chats.find((c) => c.agentId === agent.id && !c.task && !c.groupId) : undefined;
  const mainId = mainChat?.id ?? null;
  useEffect(() => { setScreenChat(mainId); return () => setScreenChat(null); }, [mainId]);
  // only one panel beside the thread: the side panel hides the browser while it is open
  const paneShown = !!mainId && ui.open.has(mainId) && !tab;
  const toggleBrowser = () => { if (!mainId) return; if (paneShown) setPane(mainId, false); else { setTab(null); setPane(mainId, true); } };

  // the old background queue becomes task threads of the first agent, once
  useEffect(() => { invoke<Parameters<typeof importQueueTasks>[0]>("agent_tasks_list").then(importQueueTasks, () => {}); }, []);

  const pick = (id: string, next?: Tab) => { setSel(id); setEditGroup(false); if (next) open(next); localStorage.setItem("openterm.agents.sel", id); };
  const createGroup = () => {
    const lead = agents.find((a) => kindOf(a) === "claude");
    const g = { id: crypto.randomUUID(), name: t("agents.newGroupName", { n: groups.length + 1 }), orchestratorId: lead?.id ?? "", members: [], maxRounds: 3, allow: [], cwd: projects[0] ?? "" };
    saveGroup(g);
    pick(`g:${g.id}`);
    setEditGroup(true);
  };
  const create = () => {
    const a = blankAgent(t("agents.newAgentName", { n: agents.length + 1 }), projects[0] ?? "", COLORS[agents.length % COLORS.length]);
    saveAgent(a);
    pick(a.id, "profile");
  };
  const signed = (accounts ?? []).filter((a) => a.auth.logged_in);

  const [autoNotice, setAutoNotice] = useState(autoNoticeShown);
  useEffect(() => subscribeAutoNotice(() => setAutoNotice(autoNoticeShown())), []);
  return (
    <div className="view ag-view chat">
      <div className="view-head">
        <div><h1>{t("app.nav_agents")}</h1><p>{t("agents.subtitle")}</p></div>
      </div>
      {autoNotice && (
        <div className="ag-notice"><span>{t("agents.autoNotice")}</span>
          <button className="icon-btn sm ghost" aria-label={t("agents.autoNoticeClose")} title={t("agents.autoNoticeClose")} onClick={() => { dismissAutoNotice(); setAutoNotice(false); }}><X size={13} /></button></div>
      )}
      {accounts && signed.length === 0 && (
        <div className="ag-notice"><span>{t("agents.noAccounts")}</span><button className="btn sm" onClick={onOpenProviders}>{t("agents.openProviders")}</button></div>
      )}
      <div className="ac agv">
        <aside className="ac-list">
          <button className="ac-new" title={t("agents.newAgent")} onClick={create}><Plus size={15} /> <span className="ac-new-label">{t("agents.newAgent")}</span></button>
          <div className="agv-lists">
          <ul>
            {agents.map((a) => {
              const mine = chats.filter((c) => c.agentId === a.id);
              const working = mine.filter((c) => isRunning(c.id)).length;
              const open = mine.filter((c) => c.task && !c.archived && (isRunning(c.id) || c.pending !== undefined)).length;
              const latest = mine.reduce<Chat | undefined>((p, c) => (c.items.length && (!p || c.updated > p.updated) ? c : p), undefined);
              // the agent's own last words, from whichever of its threads answered most recently
              const last = [...mine].sort((p, q) => q.updated - p.updated)
                .map((c) => [...c.items].reverse().find((i) => i.role === "agent" || i.role === "error")).find(Boolean);
              const role = a.instructions.trim().split("\n")[0];
              return (
                <li key={a.id} className={!group && a.id === agent?.id ? "on" : ""}>
                  <button className="ac-item agv-item" title={a.name} onClick={() => pick(a.id)}>
                    <span className="agv-item-face">
                      <AgentAvatar agent={a} size={46} mood={agentMood(a.id, chats)} />
                      {open > 0 && <span className="agv-item-badge" title={t("agents.openTasks", { count: open })}>{open > 99 ? "99+" : open}</span>}
                    </span>
                    <span className="agv-item-text">
                      <span className="agv-item-top">
                        <span className="agv-item-name">{a.name}</span>
                        {a.mode === "plan" && <Lock className="agv-item-lock" size={12} aria-label={t("agents.readOnly")} />}
                        {mine.some((c) => ui.attention.has(c.id)) && <Globe className="agv-item-lock attn" size={12} aria-label={t("browser.inUse")} />}
                        {role && <span className="agv-item-role">{role}</span>}
                        {latest && <span className="agv-item-when">{clock(latest.updated)}</span>}
                      </span>
                      <span className="agv-item-last">
                        {working > 0 && <i className="ac-live" />}
                        <span>{last && "text" in last ? last.text.replace(/\s+/g, " ") : basename(a.cwd) || t("agents.noMessages")}</span>
                      </span>
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
          <section className="tm-section" aria-label={t("agents.groups")}>
            <div className="tm-section-head">
              <span>{t("agents.groups")}</span>
              <button className="icon-btn sm ghost" title={t("agents.newGroup")} aria-label={t("agents.newGroup")} onClick={createGroup}><Plus size={14} /></button>
            </div>
            {groups.length === 0 ? <p className="tm-section-empty">{t("agents.groupsEmpty")}</p> : (
              <ul>
                {groups.map((g) => {
                  const mine = chats.filter((c) => c.groupId === g.id).sort((p, q) => q.updated - p.updated);
                  const working = mine.some((c) => isRunning(c.id));
                  const last = mine.map((c) => [...c.items].reverse().find((i) => i.role === "agent" || i.role === "error")).find(Boolean);
                  const names = [g.orchestratorId, ...g.members.map((m) => m.agentId)].flatMap((id) => agents.filter((a) => a.id === id).map((a) => a.name));
                  return (
                    <li key={g.id} className={group?.id === g.id ? "on" : ""}>
                      <button className="ac-item agv-item" title={g.name} onClick={() => pick(`g:${g.id}`)}>
                        <span className="agv-item-face"><GroupFace group={g} agents={agents} working={working} /></span>
                        <span className="agv-item-text">
                          <span className="agv-item-top">
                            <span className="agv-item-name">{g.name}</span>
                            {mine[0]?.items.length ? <span className="agv-item-when">{clock(mine[0].updated)}</span> : null}
                          </span>
                          <span className="agv-item-last">
                            {working && <i className="ac-live" />}
                            <span>{last && "text" in last ? last.text.replace(/\s+/g, " ") : names.join(", ") || t("agents.teamNoMembers")}</span>
                          </span>
                        </span>
                      </button>
                    </li>
                  );
                })}
              </ul>
            )}
          </section>
          </div>
        </aside>

        {group ? (
          <TeamView key={group.id} group={group} agents={agents} chats={chats} isRunning={isRunning} projects={projects}
            editing={editGroup} onEditing={setEditGroup} onDeleted={() => pick(agents[0]?.id ?? "")} />
        ) : agent ? (
          <section className="ac-main">
            <header className="ac-head agv-head">
              <AgentAvatar agent={agent} size={38} mood={agentMood(agent.id, chats)} />
              <div className="ac-head-text">
                <span className="ac-head-title">{agent.name}</span>
                <span className="ac-head-sub">
                  {basename(agent.cwd) || t("agents.noProject")} · {accountLabel(agent.pick, accounts, t)}{agent.model && ` · ${agent.model}`} · {t(MODES.find((m) => m.id === agent.mode)?.label ?? "agents.edit")}
                </span>
              </div>
              <div className="agv-tools" role="toolbar" aria-label={t("app.nav_agents")}>
                {mainId && <><button className={`icon-btn ghost agv-tool${paneShown ? " on" : ""}`} title={t("browser.title")} aria-label={ui.blocked.has(mainId) && !paneShown ? t("browser.usedAside") : t("browser.title")} aria-pressed={paneShown}
                    onClick={toggleBrowser}><Globe size={16} />{!paneShown && ui.blocked.has(mainId) && <span className="agv-tool-dot" aria-hidden="true" />}</button><span className="agv-tools-sep" /></>}
                {([
                  ["tasks", ListTodo, t("agents.tabTasks"), chats.filter((c) => c.agentId === agent.id && c.task && (isRunning(c.id) || c.pending !== undefined)).length],
                  ["routines", CalendarClock, t("agents.tabRoutines"), agent.routines.filter((r) => r.enabled).length],
                  ["memory", Brain, t("agents.tabMemory"), 0],
                  ["skills", Puzzle, t("agents.tabSkills"), library.filter((s) => agent.skills?.includes(s.slug)).length],
                  ["connectors", Plug, t("agents.tabConnectors"), servers.filter((s) => agent.mcp?.includes(s.id)).length],
                  ["permissions", ShieldCheck, t("agents.tabPermissions"), (agent.allow ?? []).length],
                  ["profile", Settings2, t("agents.tabProfile"), 0],
                ] as const).map(([id, Icon, label, n]) => (
                  <button key={id} className={`icon-btn ghost agv-tool${tab === id ? " on" : ""}`} title={label} aria-label={label} aria-pressed={tab === id}
                    onClick={() => open(tab === id ? null : id)}>
                    <Icon size={16} />{n > 0 && <span className="agv-tool-n">{n}</span>}
                  </button>
                ))}
                {agent.cwd && <><span className="agv-tools-sep" />
                  <button className="icon-btn ghost agv-tool" title={t("agents.openTerminal")} aria-label={t("agents.openTerminal")} onClick={() => onOpenTerminal(agent.cwd)}><SquareTerminal size={16} /></button></>}
              </div>
            </header>
            <BrowserSplit chatId={mainId ?? ""} shown={paneShown} waiting={!!mainChat && (waitingChats([mainChat]).has(mainChat.id) || ui.handoffs.some((h) => h.chatId === mainChat.id))} onClose={() => mainId && setPane(mainId, false)}>
              <ChatTab agent={agent} chats={chats} isRunning={isRunning} onOpenBrowser={mainId ? toggleBrowser : undefined} />
            </BrowserSplit>
            <div className={`agv-scrim${tab ? " on" : ""}`} onClick={() => setTab(null)} />
            <aside className={`agv-drawer${tab ? " on" : ""}`} inert={!tab} aria-hidden={!tab} aria-label={t(TAB_LABEL[shown])}>
              <header className="agv-drawer-head">
                <span>{t(TAB_LABEL[shown])}</span>
                <button className="icon-btn sm ghost" title={t("agents.close")} aria-label={t("agents.close")} onClick={() => setTab(null)}><X size={15} /></button>
              </header>
              <div className="agv-drawer-body">
                {shown === "tasks" && <TasksTab agent={agent} chats={chats} isRunning={isRunning} onOpenBrowser={onOpenBrowser} drawerOpen={!!tab} />}
                {shown === "routines" && <RoutinesTab agent={agent} />}
                {shown === "memory" && <MemoryTab key={agent.id} agent={agent} />}
                {shown === "connectors" && <ConnectorsTab agent={agent} agents={agents} />}
                {shown === "permissions" && <AgentPermissions agent={agent} />}
                {shown === "skills" && <SkillsTab agent={agent} library={library} agents={agents} />}
                {shown === "profile" && <ProfileTab key={agent.id} agent={agent} projects={projects} onDeleted={() => { setTab(null); pick(agents.find((a) => a.id !== agent.id)?.id ?? ""); }} />}
              </div>
            </aside>
          </section>
        ) : (
          <section className="ac-main">
            <div className="ac-scroll"><div className="ac-empty">
              <span className="ac-empty-icon"><User size={20} /></span>
              <h3>{t("agents.noAgentsTitle")}</h3><p>{t("agents.noAgents")}</p>
              <button className="btn primary sm" onClick={create}><Plus size={14} /> {t("agents.newAgent")}</button>
            </div></div>
          </section>
        )}
      </div>
    </div>
  );
}

type ThreadProps = { agent: Agent; chats: Chat[]; isRunning: (id: string) => boolean };

function ChatTab({ agent, chats, isRunning, onOpenBrowser }: ThreadProps & { onOpenBrowser?: () => void }) {
  const t = useT();
  const chat = chats.find((c) => c.agentId === agent.id && !c.task);
  useEffect(() => { if (!chat) mainThread(agent.id); }, [chat, agent.id]);
  if (!chat) return null;
  return <ThreadView chat={chat} agent={agent} busy={isRunning(chat.id)} onOpenBrowser={onOpenBrowser} empty={
    <div className="ac-empty">
      <AgentAvatar agent={agent} size={44} mood="idle" />
      <h3>{t("agents.chatEmptyTitle", { name: agent.name })}</h3>
      <p>{agent.instructions.trim() ? agent.instructions.trim().split("\n")[0] : t("agents.chatEmpty")}</p>
    </div>
  } />;
}

function TasksTab({ agent, chats, isRunning, onOpenBrowser, drawerOpen }: ThreadProps & { onOpenBrowser: (chatId: string) => void; drawerOpen: boolean }) {
  const t = useT();
  const [text, setText] = useState("");
  const [open, setOpen] = useState<string | null>(null);
  const [showArchived, setShowArchived] = useState(false);
  const [, tick] = useState(0);
  useEffect(() => { const i = window.setInterval(() => tick((n) => n + 1), 30000); return () => window.clearInterval(i); }, []);
  const all = chats.filter((c) => c.agentId === agent.id && c.task);
  const archivedCount = all.filter((c) => c.archived).length;
  const tasks = all.filter((c) => !!c.archived === showArchived);
  const thread = all.find((c) => c.id === open);
  const active = all.filter((c) => isRunning(c.id)).length;

  // a task thread shown here gets no browser mark: shown means the drawer is open (a closed one keeps its content mounted)
  useEffect(() => { setViewingChat(drawerOpen ? thread?.id ?? null : null); return () => setViewingChat(null); }, [thread?.id, drawerOpen]);

  if (thread) return (
    <>
      <div className="agv-sub">
        <button className="prov-back" onClick={() => setOpen(null)}><ArrowLeft size={14} /> {t("agents.allTasks")}</button>
        <span className="agv-sub-title">{thread.title}</span>
        {thread.pending !== undefined && <button className="btn sm" onClick={() => stopChat(thread.id)}>{t("agents.cancel")}</button>}
        <button className="icon-btn sm ghost" title={t(thread.archived ? "agents.unarchive" : "agents.archive")} aria-label={t(thread.archived ? "agents.unarchive" : "agents.archive")}
          onClick={() => { archiveChat(thread.id, !thread.archived); setOpen(null); }}>{thread.archived ? <ArchiveRestore size={13} /> : <Archive size={13} />}</button>
        <button className="icon-btn sm ghost" title={t("agents.remove")} aria-label={t("agents.remove")} onClick={() => { removeChat(thread.id); setOpen(null); }}><Trash2 size={13} /></button>
      </div>
      <ThreadView chat={thread} agent={agent} busy={isRunning(thread.id)} onOpenBrowser={() => onOpenBrowser(thread.id)} />
    </>
  );

  const start = () => { if (!text.trim()) return; setOpen(startTask(agent.id, text)); setText(""); };
  return (
    <div className="agv-pane">
      <div className="ac-compose agv-task-compose">
        <textarea rows={2} value={text} spellCheck={false} placeholder={t("agents.taskPlaceholder", { name: agent.name })}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => { if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) { e.preventDefault(); start(); } }} />
        <div className="ac-compose-bar">
          <span className="ac-hint">{t("agents.taskHint")} · {t("agents.slots", { busy: active, max: TASK_LIMIT })}</span>
          <span className="spacer" />
          <button className="btn primary sm ag-add" disabled={!text.trim()} onClick={start}><Play size={13} /> {t("agents.startTask")}</button>
        </div>
      </div>
      {archivedCount > 0 && (
        <div className="agv-filter">
          <button className={!showArchived ? "on" : ""} onClick={() => setShowArchived(false)}><Inbox size={13} /> {t("agents.activeTasks")}</button>
          <button className={showArchived ? "on" : ""} onClick={() => setShowArchived(true)}><Archive size={13} /> {t("agents.archived")} <span className="ag-count">{archivedCount}</span></button>
        </div>
      )}
      {tasks.length === 0
        ? <div className="ac-empty ag-empty"><span className="ac-empty-icon"><ListTodo size={20} /></span><h3>{t("agents.tasksEmptyTitle")}</h3><p>{t("agents.tasksEmpty", { max: TASK_LIMIT })}</p></div>
        : <ul className="ag-list">
            {tasks.map((c) => {
              const st = threadStatus(c);
              const Icon = STATUS_ICON[st];
              const last = [...c.items].reverse().find((i) => i.role === "agent" || i.role === "error");
              return (
                <li key={c.id} className={`ag-task ${st}`}>
                  <div className="ag-row" role="button" tabIndex={0} onClick={() => setOpen(c.id)}
                    onKeyDown={(e) => { if (e.key === "Enter") setOpen(c.id); }}>
                    <span className={`ag-state ${st === "idle" ? "queued" : st}`}><Icon size={15} /></span>
                    <span className="ag-main">
                      <span className="ag-title">{c.title || t("agents.untitled")}</span>
                      <span className="ag-sub">{last && "text" in last ? last.text.split("\n")[0] : t(`agents.st_${st}`)}</span>
                    </span>
                    <span className="ag-meta">
                      {c.routine && <span className="ag-chip"><CalendarClock size={11} />{t("agents.fromRoutine")}</span>}
                      {c.accountName && <span className="ag-chip"><User size={11} />{c.accountName}</span>}
                      <span className="ag-when">{ago(c.updated, t)}</span>
                    </span>
                    {st !== "running" && st !== "queued" && (
                      <span className="ag-quick">
                        <button className="icon-btn sm ghost" title={t(c.archived ? "agents.unarchive" : "agents.archive")} aria-label={t(c.archived ? "agents.unarchive" : "agents.archive")}
                          onClick={(e) => { e.stopPropagation(); archiveChat(c.id, !c.archived); }}>{c.archived ? <ArchiveRestore size={13} /> : <Archive size={13} />}</button>
                      </span>
                    )}
                  </div>
                </li>
              );
            })}
          </ul>}
    </div>
  );
}

const FREQS: Frequency[] = ["hour", "day", "weekday", "week"];

function RoutinesTab({ agent }: { agent: Agent }) {
  const t = useT();
  const [prompt, setPrompt] = useState("");
  const [every, setEvery] = useState<Frequency>("day");
  const [at, setAt] = useState("09:00");
  const [day, setDay] = useState(1);
  const [runIn, setRunIn] = useState<"thread" | "chat">("thread");
  const [missed, setMissed] = useState<"once" | "skip">("once");
  const days = useMemo(() => Array.from({ length: 7 }, (_, i) =>
    new Date(2024, 0, 7 + i).toLocaleDateString(locale(), { weekday: "long" })), []);
  const fmt = (ms: number) => new Date(ms).toLocaleString(locale(), { weekday: "short", hour: "2-digit", minute: "2-digit" });
  const set = (routines: Routine[]) => patchAgent(agent.id, { routines });
  const add = () => {
    if (!prompt.trim()) return;
    set([...agent.routines, { id: crypto.randomUUID(), prompt: prompt.trim(), every, at, day, enabled: true, created: Date.now(), lastRun: null, runIn, missed }]);
    setPrompt("");
  };
  const when = (r: Routine) => r.every === "hour" ? t("agents.everyHourAt", { m: r.at.split(":")[1] ?? "00" })
    : r.every === "week" ? t("agents.everyWeekAt", { day: days[r.day], at: r.at }) : t(`agents.every_${r.every}At`, { at: r.at });

  return (
    <div className="agv-pane">
      <div className="ac-compose agv-task-compose">
        <textarea rows={2} value={prompt} spellCheck={false} placeholder={t("agents.routinePlaceholder")} onChange={(e) => setPrompt(e.target.value)} />
        <div className="ac-compose-bar">
          <Pill icon={CalendarClock} label={t("agents.every")} value={every} onChange={(v) => setEvery(v as Frequency)}>
            {FREQS.map((f) => <option key={f} value={f}>{t(`agents.freq_${f}`)}</option>)}
          </Pill>
          {every === "week" && (
            <Pill icon={CalendarClock} label={t("agents.day")} value={String(day)} onChange={(v) => setDay(Number(v))}>
              {days.map((d, i) => <option key={i} value={i}>{d}</option>)}
            </Pill>
          )}
          <label className="ac-pill agv-time" title={t("agents.at")}>
            <input type="time" value={every === "hour" ? `00:${at.split(":")[1]}` : at} onChange={(e) => setAt(e.target.value || "09:00")} aria-label={t("agents.at")} />
          </label>
          <Pill icon={MessageSquare} label={t("agents.runIn")} value={runIn} onChange={(v) => setRunIn(v as "thread" | "chat")}>
            <option value="thread">{t("agents.runIn_thread")}</option>
            <option value="chat">{t("agents.runIn_chat")}</option>
          </Pill>
          <Pill icon={Repeat} label={t("agents.missed")} value={missed} onChange={(v) => setMissed(v as "once" | "skip")}>
            <option value="once">{t("agents.missed_once")}</option>
            <option value="skip">{t("agents.missed_skip")}</option>
          </Pill>
          <span className="spacer" />
          <button className="btn primary sm ag-add" disabled={!prompt.trim()} onClick={add}><Plus size={14} /> {t("agents.addRoutine")}</button>
        </div>
      </div>
      {agent.routines.length === 0
        ? <div className="ac-empty ag-empty"><span className="ac-empty-icon"><CalendarClock size={20} /></span><h3>{t("agents.routinesEmptyTitle")}</h3><p>{t("agents.routinesEmpty")}</p></div>
        : <ul className="ag-list">
            {agent.routines.map((r) => (
              <li key={r.id} className="ag-task">
                <div className="ag-row agv-routine">
                  <label className="switch" title={t("agents.enabled")}>
                    <input type="checkbox" checked={r.enabled} onChange={(e) => set(agent.routines.map((x) => (x.id === r.id ? { ...x, enabled: e.target.checked } : x)))} />
                    <span />
                  </label>
                  <span className="ag-main">
                    <span className="ag-title">{r.prompt.split("\n")[0]}</span>
                    <span className="ag-sub">{when(r)} · {r.enabled ? t("agents.nextRun", { when: fmt(nextRun(r, Math.max(Date.now(), r.lastRun ?? 0))) }) : t("agents.paused")}
                      {r.lastRun && ` · ${t("agents.lastRun", { when: fmt(r.lastRun) })}`}
                      {` · ${t(`agents.runIn_${r.runIn ?? "thread"}`)}`}{r.missed === "skip" && ` · ${t("agents.missed_skip")}`}</span>
                  </span>
                  <button className="btn sm" onClick={() => runRoutine(agent.id, r.id)}><Play size={12} /> {t("agents.runNow")}</button>
                  <button className="icon-btn sm ghost" title={t("agents.remove")} aria-label={t("agents.remove")} onClick={() => set(agent.routines.filter((x) => x.id !== r.id))}><Trash2 size={13} /></button>
                </div>
              </li>
            ))}
          </ul>}
    </div>
  );
}

function MemoryTab({ agent }: { agent: Agent }) {
  const t = useT();
  const [text, setText] = useState("");
  const add = () => { addMemory(agent.id, text); setText(""); };
  const list = [...agent.memories].sort((p, q) => q.created - p.created);
  return (
    <div className="agv-pane agv-form">
      <label className="agv-check">
        <span className="switch"><input type="checkbox" checked={agent.memoryOn} onChange={(e) => patchAgent(agent.id, { memoryOn: e.target.checked })} /><span /></span>
        <span><strong>{t("agents.memoryOn")}</strong><small>{t("agents.memoryHint")}</small></span>
      </label>
      <div className="ac-compose agv-task-compose agv-mem-add">
        <input className="agv-mem-input" value={text} maxLength={MEMORY_TEXT} placeholder={t("agents.memoryAdd")} spellCheck={false}
          onChange={(e) => setText(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") add(); }} />
        <button className="btn primary sm ag-add" disabled={!text.trim()} onClick={add}><Plus size={14} /> {t("agents.memorySave")}</button>
      </div>
      {list.length === 0
        ? <div className="ac-empty ag-empty"><span className="ac-empty-icon"><Brain size={20} /></span><h3>{t("agents.memoryEmptyTitle")}</h3><p>{t("agents.memoryEmpty")}</p></div>
        : <>
            <ul className="agv-mems">
              {list.map((m) => (
                <li key={m.id}>
                  <span className="agv-mem-text">{m.text}</span>
                  <span className="agv-mem-meta">{t(m.by === "agent" ? "agents.memByAgent" : "agents.memByYou")} · {ago(m.created, t)}</span>
                  <button className="icon-btn sm ghost" title={t("agents.forget")} aria-label={t("agents.forget")} onClick={() => removeMemory(agent.id, m.id)}><Trash2 size={13} /></button>
                </li>
              ))}
            </ul>
            <div className="ag-actions">
              <span className="ac-hint">{t("agents.memoryCount", { count: list.length })}</span>
              <span className="spacer" />
              <button className="btn sm ghost-danger" onClick={() => patchAgent(agent.id, { memories: [] })}><Trash2 size={13} /> {t("agents.clearMemory")}</button>
            </div>
          </>}
    </div>
  );
}

type Draft = { slug?: string; name: string; description: string; body: string };
type Found = { path: string; name: string; description: string; source: string };

function SkillsTab({ agent, library, agents }: { agent: Agent; library: Skill[]; agents: Agent[] }) {
  const t = useT();
  const [draft, setDraft] = useState<Draft | null>(null);
  const [found, setFound] = useState<Found[] | null>(null);
  const [error, setError] = useState("");
  const [confirm, setConfirm] = useState<string | null>(null);
  useEffect(() => { void loadSkills(); }, []);
  const on = new Set(agent.skills ?? []);
  const toggle = (slug: string) => patchAgent(agent.id, { skills: on.has(slug) ? [...on].filter((s) => s !== slug) : [...on, slug] });
  const fail = (e: unknown) => setError(String(e));
  const attach = (s: Skill) => { patchAgent(agent.id, { skills: [...new Set([...(agent.skills ?? []), s.slug])] }); void loadSkills(); };

  const edit = async (slug: string) => {
    try { setDraft({ slug, ...(await invoke<Draft>("skill_read", { slug })) }); setFound(null); setError(""); } catch (e) { fail(e); }
  };
  const save = async () => {
    if (!draft) return;
    try {
      const s = await invoke<Skill>("skill_save", { slug: draft.slug ?? null, name: draft.name, description: draft.description, body: draft.body });
      if (!draft.slug) attach(s); else void loadSkills();
      setDraft(null); setError("");
    } catch (e) { fail(e); }
  };
  const importFrom = async (path: string) => {
    try { attach(await invoke<Skill>("skill_import", { path })); setError(""); } catch (e) { fail(e); }
  };
  const pickFolder = async () => {
    const dir = await openDialog({ directory: true, multiple: false });
    if (typeof dir === "string") await importFrom(dir);
  };
  const remove = async (slug: string) => {
    try {
      await invoke("skill_delete", { slug });
      agents.filter((a) => a.skills?.includes(slug)).forEach((a) => patchAgent(a.id, { skills: a.skills!.filter((x) => x !== slug) }));
      setConfirm(null); void loadSkills();
    } catch (e) { fail(e); }
  };
  const users = (slug: string) => agents.filter((a) => a.skills?.includes(slug)).length;

  if (draft) return (
    <div className="agv-pane agv-form">
      <div className="agv-row">
        <label className="agv-field grow"><span>{t("agents.skillName")}</span>
          <input className="agv-input" value={draft.name} maxLength={64} onChange={(e) => setDraft({ ...draft, name: e.target.value })} /></label>
      </div>
      <label className="agv-field"><span>{t("agents.skillDescription")}</span>
        <input className="agv-input" value={draft.description} maxLength={1024} placeholder={t("agents.skillDescriptionHint")}
          onChange={(e) => setDraft({ ...draft, description: e.target.value })} /></label>
      <label className="agv-field"><span>{t("agents.skillBody")}</span>
        <textarea className="agv-area agv-mono" rows={10} value={draft.body} spellCheck={false} placeholder={t("agents.skillBodyHint")}
          onChange={(e) => setDraft({ ...draft, body: e.target.value })} /></label>
      {error && <p className="ag-error">{error}</p>}
      <div className="ag-actions">
        <span className="ac-hint">{t("agents.skillSaveHint")}</span>
        <span className="spacer" />
        <button className="btn sm ghost" onClick={() => { setDraft(null); setError(""); }}>{t("agents.cancel")}</button>
        <button className="btn primary sm" disabled={!draft.name.trim()} onClick={save}>{t("agents.save")}</button>
      </div>
    </div>
  );

  return (
    <div className="agv-pane">
      <div className="agv-skill-bar">
        <p className="ac-hint">{t("agents.skillsHint", { name: agent.name })}</p>
        <span className="spacer" />
        <button className="btn sm" onClick={() => { setFound(null); setDraft({ name: "", description: "", body: "" }); }}><Plus size={13} /> {t("agents.newSkill")}</button>
        <button className={`btn sm${found ? " on" : ""}`} onClick={() => found ? setFound(null) : invoke<Found[]>("skills_discover").then(setFound, fail)}><Download size={13} /> {t("agents.importSkill")}</button>
      </div>
      {error && <p className="ag-error">{error}</p>}

      {found && (
        <div className="agv-found">
          <div className="agv-found-head">
            <strong>{t("agents.foundTitle")}</strong>
            <span className="spacer" />
            <button className="btn sm ghost" onClick={pickFolder}><FolderInput size={13} /> {t("agents.fromFolder")}</button>
          </div>
          {found.length === 0
            ? <p className="ag-none">{t("agents.foundNone")}</p>
            : <ul className="agv-mems">
                {found.map((f) => {
                  const have = library.some((s) => s.name.toLowerCase() === f.name.toLowerCase());
                  return (
                    <li key={f.path}>
                      <span className="agv-mem-text"><strong>{f.name}</strong>{f.description && ` — ${f.description}`}</span>
                      <span className="agv-mem-meta">{f.source} · {f.path}</span>
                      <button className="btn sm agv-mem-act" disabled={have} onClick={() => importFrom(f.path)}>{have ? t("agents.inLibrary") : t("agents.import")}</button>
                    </li>
                  );
                })}
              </ul>}
        </div>
      )}

      {library.length === 0
        ? <div className="ac-empty ag-empty"><span className="ac-empty-icon"><Puzzle size={20} /></span><h3>{t("agents.skillsEmptyTitle")}</h3><p>{t("agents.skillsEmpty")}</p></div>
        : <ul className="ag-list">
            {library.map((s) => (
              <li key={s.slug} className="ag-task">
                <div className="ag-row agv-routine">
                  <label className="switch" title={t("agents.skillAttach")}>
                    <input type="checkbox" checked={on.has(s.slug)} onChange={() => toggle(s.slug)} /><span />
                  </label>
                  <span className="ag-main">
                    <span className="ag-title">{s.name}</span>
                    <span className="ag-sub">{s.description || t("agents.noDescription")} · {t("agents.files", { count: s.files })}
                      {users(s.slug) > 0 && ` · ${t("agents.usedBy", { count: users(s.slug) })}`}</span>
                  </span>
                  {confirm === s.slug
                    ? <><button className="btn sm agv-danger" onClick={() => remove(s.slug)}>{t("agents.remove")}</button>
                        <button className="btn sm ghost" onClick={() => setConfirm(null)}>{t("agents.cancel")}</button></>
                    : <>
                        <button className="icon-btn sm ghost" title={t("agents.edit_skill")} aria-label={t("agents.edit_skill")} onClick={() => edit(s.slug)}><Pencil size={13} /></button>
                        <button className="icon-btn sm ghost" title={t("agents.remove")} aria-label={t("agents.remove")} onClick={() => setConfirm(s.slug)}><Trash2 size={13} /></button>
                      </>}
                </div>
              </li>
            ))}
          </ul>}
    </div>
  );
}

function ProfileTab({ agent, projects, onDeleted }: { agent: Agent; projects: string[]; onDeleted: () => void }) {
  const t = useT();
  const { list: accounts } = useProviders();
  const [d, setD] = useState(agent);
  const [confirm, setConfirm] = useState(false);
  const [saved, setSaved] = useState(false);
  const signed = (accounts ?? []).filter((a) => a.auth.logged_in);
  const kindsUsed = KINDS.filter((k) => (accounts ?? []).some((a) => a.kind === k.id));
  const kind = d.pick.startsWith("kind:") ? d.pick.slice(5) : (accounts ?? []).find((a) => a.id === d.pick.slice(3))?.kind ?? "claude";
  const EDITABLE = ["name", "color", "avatarSeed", "instructions", "cwd", "pick", "model", "mode", "loop"] as const;
  // automations the agent can take as its loop rules; null until read
  const [autos, setAutos] = useState<{ id: string; name: string }[] | null>(null);
  useEffect(() => { invoke<{ id: string; name: string }[]>("automations_get").then(setAutos).catch(() => setAutos([])); }, []);
  const loopGone = !!d.loop && !!autos && !autos.some((x) => x.id === d.loop);
  const dirty = EDITABLE.some((k) => d[k] !== agent[k]);
  const save = () => { saveAgent({ ...agent, ...d, routines: agent.routines, memories: agent.memories, memoryOn: agent.memoryOn, boardAuto: agent.boardAuto, name: d.name.trim() || agent.name }); setSaved(true); window.setTimeout(() => setSaved(false), 1600); };
  const allProjects = d.cwd && !projects.includes(d.cwd) ? [d.cwd, ...projects] : projects;

  return (
    <div className="agv-pane agv-form">
      <div className="agv-row">
        <label className="agv-field grow"><span>{t("agents.name")}</span>
          <input className="agv-input" value={d.name} onChange={(e) => setD({ ...d, name: e.target.value })} /></label>
        <div className="agv-field"><span>{t("agents.mascot")}</span>
          <button className="agv-reroll" title={t("agents.reroll")} aria-label={t("agents.reroll")} onClick={() => setD({ ...d, avatarSeed: crypto.randomUUID() })}>
            <AgentAvatar agent={d} size={34} /><Dices size={14} /></button></div>
        <div className="agv-field"><span>{t("agents.color")}</span>
          <div className="agv-colors">{COLORS.map((c) => (
            <button key={c} className={`agv-color${d.color === c ? " on" : ""}`} style={{ background: c }} aria-label={c} onClick={() => setD({ ...d, color: c })} />
          ))}</div></div>
      </div>
      <label className="agv-field"><span>{t("agents.instructions")}</span>
        <textarea className="agv-area" rows={7} value={d.instructions} spellCheck={false} placeholder={t("agents.instructionsHint")}
          onChange={(e) => setD({ ...d, instructions: e.target.value })} /></label>
      <div className="ac-compose-bar agv-pills">
        <Pill icon={Folder} label={t("agents.project")} value={d.cwd} onChange={(v) => setD({ ...d, cwd: v })} disabled={!allProjects.length}>
          {allProjects.length ? allProjects.map((p) => <option key={p} value={p}>{basename(p)}</option>) : <option value="">{t("agents.noProjects")}</option>}
        </Pill>
        <Pill icon={User} label={t("agents.account")} value={d.pick} onChange={(v) => setD({ ...d, pick: v })}>
          <option value="">{t("agents.anyDefault")}</option>
          {kindsUsed.map((k) => <option key={k.id} value={`kind:${k.id}`}>{t("agents.anyKind", { name: k.label })}</option>)}
          {signed.map((a) => <option key={a.id} value={`id:${a.id}`}>{a.name}</option>)}
        </Pill>
        <Pill icon={Cpu} label={t("agents.model")} value={d.model} onChange={(v) => setD({ ...d, model: v })}>
          <option value="">{t("agents.modelDefault")}</option>
          {(MODELS[kind] ?? []).map((m) => <option key={m} value={m}>{m}</option>)}
        </Pill>
        <Pill icon={ShieldCheck} label={t("agents.access")} value={d.mode} onChange={(v) => setD({ ...d, mode: v as Agent["mode"] })}>
          {MODES.map((m) => <option key={m.id} value={m.id}>{t(m.label)}</option>)}
        </Pill>
      </div>
      {d.mode === "bypassPermissions" && <p className="ag-warn">{t("agents.fullWarn")}</p>}
      {d.mode === "auto" && <p className="ag-hint">{t("agents.autoHint")}</p>}
      <div className="agv-field agv-loop"><span>{t("agents.loopRules")}</span>
        <div className="ac-compose-bar agv-pills">
          <Pill icon={Repeat} label={t("agents.loopRules")} value={d.loop ?? ""} onChange={(v) => setD({ ...d, loop: v || undefined })}>
            <option value="">{t("agents.loopNone")}</option>
            {(autos ?? []).map((x) => <option key={x.id} value={x.id}>{x.name}</option>)}
            {d.loop && !autos?.some((x) => x.id === d.loop) && <option value={d.loop}>{autos ? t("agents.loopGone") : "…"}</option>}
          </Pill>
        </div>
        {loopGone ? <p className="ag-warn">{t("agents.loopMissing")}</p> : <small>{t("agents.loopHint")}</small>}
      </div>
      <label className="agv-check">
        <span className="switch"><input type="checkbox" checked={!!agent.boardAuto} onChange={(e) => patchAgent(agent.id, { boardAuto: e.target.checked })} /><span /></span>
        <span><strong>{t("board.autoTake")}</strong><small>{t("board.autoTakeHint")}</small></span>
      </label>
      <p className="ac-hint">{t("agents.profileHint")}</p>
      <div className="ag-actions">
        {confirm
          ? <><span className="ag-warn">{t("agents.deleteConfirm", { name: agent.name })}</span>
              <button className="btn sm agv-danger" onClick={() => { removeAgent(agent.id); onDeleted(); }}>{t("agents.deleteAgent")}</button>
              <button className="btn sm ghost" onClick={() => setConfirm(false)}>{t("agents.cancel")}</button></>
          : <button className="btn sm ghost-danger" onClick={() => setConfirm(true)}><Trash2 size={13} /> {t("agents.deleteAgent")}</button>}
        <span className="spacer" />
        {saved && <span className="ac-hint">{t("agents.saved")}</span>}
        <button className="btn primary sm" disabled={!dirty} onClick={save}>{t("agents.save")}</button>
      </div>
    </div>
  );
}
