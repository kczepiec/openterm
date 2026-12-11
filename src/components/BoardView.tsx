import { useEffect, useRef, useState } from "react";
import { Bot, CircleCheck, CircleDashed, CircleX, ExternalLink, Folder, Loader2, MessageSquare, Play, Plus, RefreshCw, Send, Square, Trash2, User, X, ShieldQuestion } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useT } from "../i18n";
import { basename } from "../api";
import { AgentAvatar, ago, ThreadView } from "./AgentsChat";
import {
  addCard, CARD_TITLE, cardBusy, COLUMNS, patchCard, removeCard, stopChat, takeCard, threadStatus, useAgents,
  type Agent, type Card, type Chat, type Column,
} from "./agentChat";
import Select from "./Select";
import { forgetJiraCard, issueUrl, saveJiraLink, sendToJira, syncJira, useJira, type JiraLink } from "./jiraSync";
import "./AgentsView.css";
import "./BoardView.css";

const STATUS_ICON = { waiting: ShieldQuestion, running: Loader2, queued: CircleDashed, done: CircleCheck, failed: CircleX, idle: CircleDashed };
const FILTER_KEY = "openterm.board.project";

/** A card moved by hand: into "doing" with an agent it starts that agent's task. */
function moveTo(card: Card, column: Column) {
  if (card.column === column) return;
  if (column === "doing" && card.agentId && !cardBusy(card)) takeCard(card.id, card.agentId);
  else patchCard(card.id, { column });
}

export default function BoardView({ projects, ws, wsName }: { projects: string[]; ws: string; wsName: string }) {
  const t = useT();
  const { agents, chats, cards: all, isRunning } = useAgents();
  // this workspace's cards, and the ones from before workspaces, which every workspace shows
  const cards = all.filter((c) => !c.ws || c.ws === ws);
  const jira = useJira(ws);
  const [jiraOpen, setJiraOpen] = useState(false);
  const [adding, setAdding] = useState<Column | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [filter, setFilter] = useState(() => localStorage.getItem(FILTER_KEY) ?? "");
  const [drag, setDrag] = useState<{ id: string; dx: number; dy: number; over: Column | null } | null>(null);
  const start = useRef<{ id: string; x: number; y: number; moved: boolean } | null>(null);
  const cardsRef = useRef(cards);
  cardsRef.current = cards;
  const card = cards.find((c) => c.id === open);
  // projects from the sidebar plus any a card still points at
  const allProjects = [...new Set([...projects, ...cards.map((c) => c.project).filter((p): p is string => !!p)])];
  const shown = filter ? cards.filter((c) => c.project === filter) : cards;
  const pickFilter = (v: string) => { setFilter(v); localStorage.setItem(FILTER_KEY, v); };

  useEffect(() => {
    if (!open && !jiraOpen) return;
    const key = (e: KeyboardEvent) => { if (e.key === "Escape") { setOpen(null); setJiraOpen(false); } };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [open, jiraOpen]);

  // cards are dragged with pointer events (HTML drag and drop is taken by the window's file drop);
  // the dragged card ignores the pointer so the column under it can be found, so follow it on the window
  const columnAt = (x: number, y: number) => (document.elementFromPoint(x, y)?.closest("[data-col]") as HTMLElement | null)?.dataset.col as Column | undefined;
  const down = (e: React.PointerEvent, id: string) => {
    if (e.button !== 0 || (e.target as HTMLElement).closest("button")) return;
    start.current = { id, x: e.clientX, y: e.clientY, moved: false };
    const move = (ev: PointerEvent) => {
      const s = start.current;
      if (!s) return;
      const dx = ev.clientX - s.x, dy = ev.clientY - s.y;
      if (!s.moved && Math.hypot(dx, dy) < 5) return;
      s.moved = true;
      setDrag({ id: s.id, dx, dy, over: columnAt(ev.clientX, ev.clientY) ?? null });
    };
    const end = (ev: PointerEvent) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", end);
      window.removeEventListener("pointercancel", end);
      const s = start.current;
      start.current = null;
      setDrag(null);
      if (!s || ev.type === "pointercancel") return;
      if (!s.moved) { setOpen(s.id); return; }
      const to = columnAt(ev.clientX, ev.clientY);
      const c = cardsRef.current.find((x) => x.id === s.id);
      if (c && to) moveTo(c, to);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", end);
    window.addEventListener("pointercancel", end);
  };

  return (
    <div className="view bv">
      <header className="view-head">
        <div><h1>{t("app.nav_board")}</h1><p>{wsName ? t("board.subtitleWs", { ws: wsName }) : t("board.subtitle")}</p></div>
        <div className="view-actions bv-actions">
          <button className={`btn bv-jira${jira.status.error ? " err" : ""}`} onClick={() => setJiraOpen(true)}
            title={jira.status.error ?? (jira.link?.on ? t("board.jiraSynced", { project: jira.link.project }) : t("board.jiraConnect"))}>
            {jira.status.busy ? <Loader2 size={13} className="spin" /> : <JiraMark />}
            {jira.link?.on ? jira.link.project : "Jira"}
          </button>
          <ProjectPicker all projects={allProjects} value={filter} onChange={pickFilter} />
          <button className="btn primary" onClick={() => setAdding("todo")}><Plus size={14} /> {t("board.newCard")}</button>
        </div>
      </header>

      <div className="bv-wrap">
        <div className="bv-cols">
          {COLUMNS.map((col) => {
            const list = shown.filter((c) => c.column === col).sort((p, q) => q.updated - p.updated);
            return (
              <section key={col} className={`bv-col ${col}${drag?.over === col ? " over" : ""}`} data-col={col}>
                <header className="bv-col-head">
                  <i className="bv-dot" />
                  <span className="bv-col-name">{t(`board.col_${col}`)}</span>
                  <span className="bv-count">{list.length}</span>
                </header>
                <div className="bv-list">
                  {drag && drag.over === col && cards.find((c) => c.id === drag.id)?.column !== col && <div className="bv-slot" />}
                  {adding === col && <NewCard column={col} agents={agents} projects={allProjects} project={filter} onDone={() => setAdding(null)} />}
                  {list.map((c) => (
                    <CardTile key={c.id} card={c} agents={agents} chats={chats} showProject={!filter}
                      dragging={drag?.id === c.id ? drag : null} selected={open === c.id}
                      onPointerDown={(e) => down(e, c.id)}
                      onKeyDown={(e) => { if (e.key === "Enter") setOpen(c.id); }} />
                  ))}
                  {adding !== col && !drag && (
                    <button className="bv-add" onClick={() => setAdding(col)}><Plus size={13} /> {t("board.addCard")}</button>
                  )}
                </div>
              </section>
            );
          })}
        </div>

        <div className={`agv-scrim${card || jiraOpen ? " on" : ""}`} onClick={() => { setOpen(null); setJiraOpen(false); }} />
        <aside className={`agv-drawer bv-drawer${card ? " on" : ""}`} inert={!card} aria-hidden={!card}>
          {card && <CardPanel key={card.id} card={card} ws={ws} link={jira.link} agents={agents} chats={chats} projects={allProjects} isRunning={isRunning} onClose={() => setOpen(null)} />}
        </aside>
        <aside className={`agv-drawer bv-drawer${jiraOpen ? " on" : ""}`} inert={!jiraOpen} aria-hidden={!jiraOpen}>
          {jiraOpen && <JiraPanel key={ws} ws={ws} wsName={wsName} onClose={() => setJiraOpen(false)} />}
        </aside>
      </div>
    </div>
  );
}

type PickProps = { value: string; onChange: (v: string) => void; size?: "sm" | "md" };

function AgentPicker({ agents, ...p }: PickProps & { agents: Agent[] }) {
  const t = useT();
  return <Select {...p} label={t("board.forAgent")} icon={<User size={13} />} options={[
    { value: "", label: t("board.anybody"), icon: <User size={13} /> },
    ...agents.map((a) => ({ value: a.id, label: a.name, icon: <AgentAvatar agent={a} size={16} /> })),
  ]} />;
}

/** `all`: the board filter, where "" means every project; otherwise "" means the agent's own project. */
function ProjectPicker({ projects, all, ...p }: PickProps & { projects: string[]; all?: boolean }) {
  const t = useT();
  return <Select {...p} label={t("board.project")} icon={<Folder size={13} />} options={[
    { value: "", label: t(all ? "board.allProjects" : "board.agentProject"), icon: <Folder size={13} /> },
    ...projects.map((x) => ({
      value: x, label: basename(x), icon: <Folder size={13} />,
      // same folder name twice: show where each one is
      hint: projects.some((y) => y !== x && basename(y) === basename(x)) ? x.slice(0, x.lastIndexOf("/")) : undefined,
    })),
  ]} />;
}

function ColumnPicker({ value, onChange }: { value: Column; onChange: (c: Column) => void }) {
  const t = useT();
  return <Select value={value} onChange={(v) => onChange(v as Column)} label={t("board.column")}
    options={COLUMNS.map((c) => ({ value: c, label: t(`board.col_${c}`), icon: <i className={`bv-dot bv-tone ${c}`} /> }))} />;
}

function NewCard({ column, agents, projects, project, onDone }: { column: Column; agents: Agent[]; projects: string[]; project: string; onDone: () => void }) {
  const t = useT();
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [agentId, setAgentId] = useState("");
  const [proj, setProj] = useState(project);
  const add = () => { if (addCard({ title, body, column, agentId, project: proj })) onDone(); };
  return (
    <div className="bv-new">
      <input className="bv-new-title" autoFocus value={title} maxLength={CARD_TITLE} placeholder={t("board.titlePh")} spellCheck={false}
        onChange={(e) => setTitle(e.target.value)}
        onKeyDown={(e) => { if (e.key === "Enter") add(); if (e.key === "Escape") onDone(); }} />
      <textarea className="bv-new-body" rows={2} value={body} placeholder={t("board.bodyPh")} spellCheck={false} onChange={(e) => setBody(e.target.value)}
        onKeyDown={(e) => { if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) add(); if (e.key === "Escape") onDone(); }} />
      <div className="bv-new-pills">
        <AgentPicker size="sm" agents={agents} value={agentId} onChange={setAgentId} />
        <ProjectPicker size="sm" projects={projects} value={proj} onChange={setProj} />
      </div>
      <div className="bv-new-bar">
        <button className="btn sm ghost" onClick={onDone}>{t("board.cancel")}</button>
        <button className="btn sm primary" disabled={!title.trim()} onClick={add}>{t("board.add")}</button>
      </div>
    </div>
  );
}

type TileProps = {
  card: Card; agents: Agent[]; chats: Chat[]; showProject: boolean;
  dragging: { dx: number; dy: number } | null; selected: boolean;
  onPointerDown: (e: React.PointerEvent) => void; onKeyDown: (e: React.KeyboardEvent) => void;
};

function CardTile({ card, agents, chats, showProject, dragging, selected, ...handlers }: TileProps) {
  const t = useT();
  const agent = agents.find((a) => a.id === card.agentId);
  const by = card.by === "user" ? null : agents.find((a) => a.id === card.by);
  const thread = card.thread ? chats.find((c) => c.id === card.thread) : undefined;
  const st = thread ? threadStatus(thread) : null;
  const Icon = st ? STATUS_ICON[st] : null;
  return (
    <div className={`bv-card ${card.column}${dragging ? " dragging" : ""}${selected ? " on" : ""}${st === "running" ? " live" : ""}`} role="button" tabIndex={0}
      style={dragging ? { transform: `translate(${dragging.dx}px, ${dragging.dy}px) rotate(1.5deg)` } : undefined}
      {...handlers}>
      {(card.jira || (showProject && card.project)) && (
        <span className="bv-chips">
          {card.jira && <span className="bv-key" title={card.jira.status}><JiraMark size={10} />{card.jira.key}</span>}
          {showProject && card.project && <span className="bv-proj"><Folder size={11} />{basename(card.project)}</span>}
        </span>
      )}
      <span className="bv-card-title">{card.title}</span>
      {card.body && <span className="bv-card-body">{card.body}</span>}
      <span className="bv-card-foot">
        {agent && <span className="bv-who"><AgentAvatar agent={agent} size={18} mood={st === "running" ? "working" : undefined} />{agent.name}</span>}
        {st === "running" || st === "queued"
          ? <span className={`bv-st ${st}`}>{Icon && <Icon size={12} />}{t(`agents.st_${st}`)}</span>
          : Icon && st === "failed" ? <span className="bv-st failed" title={t("agents.st_failed")}><Icon size={12} /></span> : null}
        <span className="spacer" />
        {by && <span className="bv-by" title={t("board.byAgent", { name: by.name })}><Bot size={12} /></span>}
        <span className="bv-when">{ago(card.updated, t)}</span>
      </span>
    </div>
  );
}

function CardPanel({ card, ws, link, agents, chats, projects, isRunning, onClose }: {
  card: Card; ws: string; link?: JiraLink; agents: Agent[]; chats: Chat[]; projects: string[]; isRunning: (id: string) => boolean; onClose: () => void;
}) {
  const t = useT();
  const [sending, setSending] = useState(false);
  const [jiraError, setJiraError] = useState("");
  const send = async () => {
    setSending(true); setJiraError("");
    try { await sendToJira(card, ws); } catch (e) { setJiraError(String(e)); }
    setSending(false);
  };
  const [title, setTitle] = useState(card.title);
  const [body, setBody] = useState(card.body);
  const [showTask, setShowTask] = useState(false);
  const agent = agents.find((a) => a.id === card.agentId);
  const by = card.by === "user" ? null : agents.find((a) => a.id === card.by);
  const thread = card.thread ? chats.find((c) => c.id === card.thread) : undefined;
  const busy = cardBusy(card);
  const live = !!thread && isRunning(thread.id);
  const save = () => {
    if (title.trim() && (title.trim() !== card.title || body.trim() !== card.body)) patchCard(card.id, { title: title.trim().slice(0, CARD_TITLE), body: body.trim() });
  };

  return (
    <>
      <header className="agv-drawer-head">
        <span className="bv-drawer-id">#{card.id}</span>
        <button className="icon-btn sm ghost" title={t("board.close")} aria-label={t("board.close")} onClick={onClose}><X size={15} /></button>
      </header>
      <div className="agv-drawer-body">
        {showTask && thread && agent ? (
          <>
            <div className="agv-sub">
              <button className="prov-back" onClick={() => setShowTask(false)}><X size={13} /> {t("board.hideTask")}</button>
              <span className="agv-sub-title">{card.title}</span>
            </div>
            <ThreadView chat={thread} agent={agent} busy={live} pins={false} />
          </>
        ) : (
          <div className="agv-pane bv-form">
            <input className="bv-title" value={title} maxLength={CARD_TITLE} spellCheck={false} onChange={(e) => setTitle(e.target.value)} onBlur={save}
              onKeyDown={(e) => { if (e.key === "Enter") (e.target as HTMLInputElement).blur(); }} />
            <textarea className="agv-area bv-desc" rows={6} value={body} placeholder={t("board.bodyPh")} spellCheck={false}
              onChange={(e) => setBody(e.target.value)} onBlur={save} />

            <dl className="bv-props">
              <dt>{t("board.forAgent")}</dt>
              <dd><AgentPicker agents={agents} value={card.agentId ?? ""} onChange={(v) => patchCard(card.id, { agentId: v || undefined })} /></dd>
              <dt>{t("board.project")}</dt>
              <dd><ProjectPicker projects={projects} value={card.project ?? ""} onChange={(v) => patchCard(card.id, { project: v || undefined })} /></dd>
              <dt>{t("board.column")}</dt>
              <dd><ColumnPicker value={card.column} onChange={(c) => moveTo(card, c)} /></dd>
              <dt>{t("board.added")}</dt>
              <dd className="bv-prop-text">{by ? <><AgentAvatar agent={by} size={18} />{by.name}</> : card.by === "jira" ? <><JiraMark />Jira</> : t("board.you")}</dd>
              {(card.jira || link?.on) && <>
                <dt>Jira</dt>
                <dd className="bv-prop-text">
                  {card.jira ? (
                    <>
                      <span className="bv-key"><JiraMark size={10} />{card.jira.key}</span>
                      {card.jira.status && <span className="dim">{card.jira.status}</span>}
                      {link && <button className="icon-btn sm ghost" title={t("board.jiraOpen")} aria-label={t("board.jiraOpen")}
                        onClick={() => openUrl(issueUrl(link, card.jira!.key)).catch(() => {})}><ExternalLink size={13} /></button>}
                    </>
                  ) : (
                    <button className="btn sm" disabled={sending} onClick={send}>{sending ? <Loader2 size={13} className="spin" /> : <Send size={13} />} {t("board.jiraSend", { project: link!.project })}</button>
                  )}
                </dd>
              </>}
            </dl>
            {jiraError && <p className="ag-error">{jiraError}</p>}

            <div className="bv-run">
              {busy && agent ? (
                <>
                  <AgentAvatar agent={agent} size={26} mood={live ? "working" : "waiting"} />
                  <span className="bv-run-text">{live ? t("board.working", { name: agent.name }) : t("board.queued")}</span>
                  {thread && <button className="btn sm" onClick={() => stopChat(thread.id)}><Square size={12} /> {t("board.stop")}</button>}
                </>
              ) : agent ? (
                <>
                  <AgentAvatar agent={agent} size={26} />
                  <span className="bv-run-text">{card.column === "done" ? t("board.isDone") : t("board.readyFor", { name: agent.name })}</span>
                  <button className="btn sm primary" disabled={card.column === "done"} onClick={() => takeCard(card.id, agent.id)}><Play size={13} /> {t("board.start")}</button>
                </>
              ) : (
                <span className="bv-run-text dim">{agents.length ? t("board.pickAgent") : t("board.noAgents")}</span>
              )}
              {thread && agent && <button className="btn sm" onClick={() => setShowTask(true)}><MessageSquare size={13} /> {t("board.openTask")}</button>}
            </div>

            <div className="ag-actions">
              <button className="btn sm ghost-danger" onClick={() => { forgetJiraCard(card); removeCard(card.id); onClose(); }}><Trash2 size={13} /> {t("board.remove")}</button>
            </div>
          </div>
        )}
      </div>
    </>
  );
}

/** Jira's mark, drawn small in one colour like the other icons. */
function JiraMark({ size = 13 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="currentColor" aria-hidden="true" className="bv-jira-mark">
      <path d="M11.53 2 4 9.53a1.5 1.5 0 0 0 0 2.12l7.53 7.53 3.18-3.18-5.47-5.47 5.47-5.47L11.53 2Z" opacity=".55" />
      <path d="M12.47 4.82 9.3 8l5.47 5.47-5.47 5.47L12.47 22 20 14.47a1.5 1.5 0 0 0 0-2.12L12.47 4.82Z" />
    </svg>
  );
}

/** Links this workspace's board to one Jira project. The API token goes to the secret store. */
function JiraPanel({ ws, wsName, onClose }: { ws: string; wsName: string; onClose: () => void }) {
  const t = useT();
  const { link, status } = useJira(ws);
  const [site, setSite] = useState(link?.site ?? "");
  const [email, setEmail] = useState(link?.email ?? "");
  const [project, setProject] = useState(link?.project ?? "");
  const [token, setToken] = useState("");
  const [hasToken, setHasToken] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  useEffect(() => { invoke<boolean>("jira_token_has", { ws }).then(setHasToken).catch(() => {}); }, [ws]);

  const ready = site.trim() && email.trim() && project.trim() && (hasToken || token.trim());
  const connect = async () => {
    setBusy(true); setMsg(null);
    try {
      if (token.trim()) { await invoke("jira_token_set", { ws, token }); setHasToken(true); setToken(""); }
      const who = await invoke<string>("jira_test", { ws, site, email, project });
      saveJiraLink(ws, { site: site.trim(), email: email.trim(), project: project.trim().toUpperCase(), on: true, ignored: link?.ignored });
      setMsg({ ok: true, text: t("board.jiraOk", { who }) });
      await syncJira(ws);
    } catch (e) { setMsg({ ok: false, text: String(e) }); }
    setBusy(false);
  };
  const disconnect = async () => {
    await invoke("jira_token_set", { ws, token: "" }).catch(() => {});
    saveJiraLink(ws, null);
    setHasToken(false); setMsg(null);
  };

  return (
    <>
      <header className="agv-drawer-head">
        <span className="bv-drawer-title"><JiraMark size={15} /> {t("board.jiraTitle", { ws: wsName })}</span>
        <button className="icon-btn sm ghost" title={t("board.close")} aria-label={t("board.close")} onClick={onClose}><X size={15} /></button>
      </header>
      <div className="agv-drawer-body">
        <div className="agv-pane bv-form">
          <p className="bv-jira-about">{t("board.jiraAbout")}</p>
          <label className="agv-field"><span>{t("board.jiraSite")}</span>
            <input className="agv-input agv-mono" value={site} spellCheck={false} placeholder="https://your-company.atlassian.net" onChange={(e) => setSite(e.target.value)} /></label>
          <label className="agv-field"><span>{t("board.jiraEmail")}</span>
            <input className="agv-input" value={email} spellCheck={false} placeholder="you@company.com" onChange={(e) => setEmail(e.target.value)} /></label>
          <label className="agv-field"><span>{t("board.jiraToken")}</span>
            <input className="agv-input agv-mono" type="password" autoComplete="off" value={token} spellCheck={false}
              placeholder={hasToken ? t("agents.mcpKeep") : "id.atlassian.com → Security → API tokens"} onChange={(e) => setToken(e.target.value)} /></label>
          <label className="agv-field"><span>{t("board.jiraProject")}</span>
            <input className="agv-input agv-mono" value={project} spellCheck={false} placeholder="OPS" onChange={(e) => setProject(e.target.value.toUpperCase())} /></label>

          {msg && <p className={msg.ok ? "bv-jira-ok" : "ag-error"}>{msg.text}</p>}
          {!msg && status.error && <p className="ag-error">{status.error}</p>}
          {link?.on && status.at && !status.error && <p className="bv-jira-ok">{t("board.jiraLast", { when: ago(status.at, t) })}</p>}

          <div className="ag-actions">
            <button className="btn sm primary" disabled={!ready || busy} onClick={connect}>{busy ? <Loader2 size={13} className="spin" /> : <JiraMark />} {link?.on ? t("board.jiraSave") : t("board.jiraConnect")}</button>
            {link?.on && <button className="btn sm" disabled={status.busy} onClick={() => syncJira(ws)}><RefreshCw size={13} /> {t("board.jiraSyncNow")}</button>}
            <span className="spacer" />
            {(link || hasToken) && <button className="btn sm ghost-danger" onClick={disconnect}>{t("board.jiraDisconnect")}</button>}
          </div>
        </div>
      </div>
    </>
  );
}
