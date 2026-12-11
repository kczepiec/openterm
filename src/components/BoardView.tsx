import { useEffect, useRef, useState } from "react";
import { Bot, CircleCheck, CircleDashed, CircleX, Folder, Loader2, MessageSquare, Play, Plus, Square, Trash2, User, X } from "lucide-react";
import { useT } from "../i18n";
import { basename } from "../api";
import { AgentAvatar, ago, ThreadView } from "./AgentsChat";
import {
  addCard, CARD_TITLE, cardBusy, COLUMNS, patchCard, removeCard, stopChat, takeCard, threadStatus, useAgents,
  type Agent, type Card, type Chat, type Column,
} from "./agentChat";
import "./AgentsView.css";
import "./BoardView.css";

const STATUS_ICON = { running: Loader2, queued: CircleDashed, done: CircleCheck, failed: CircleX, idle: CircleDashed };
const FILTER_KEY = "openterm.board.project";

/** A card moved by hand: into "doing" with an agent it starts that agent's task. */
function moveTo(card: Card, column: Column) {
  if (card.column === column) return;
  if (column === "doing" && card.agentId && !cardBusy(card)) takeCard(card.id, card.agentId);
  else patchCard(card.id, { column });
}

export default function BoardView({ projects }: { projects: string[] }) {
  const t = useT();
  const { agents, chats, cards, isRunning } = useAgents();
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
    if (!open) return;
    const key = (e: KeyboardEvent) => { if (e.key === "Escape") setOpen(null); };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [open]);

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
        <div><h1>{t("app.nav_board")}</h1><p>{t("board.subtitle")}</p></div>
        <div className="view-actions bv-actions">
          <Picker icon={Folder} label={t("board.project")} value={filter} onChange={pickFilter}>
            <option value="">{t("board.allProjects")}</option>
            {allProjects.map((p) => <option key={p} value={p}>{basename(p)}</option>)}
          </Picker>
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

        <div className={`agv-scrim${card ? " on" : ""}`} onClick={() => setOpen(null)} />
        <aside className={`agv-drawer bv-drawer${card ? " on" : ""}`} inert={!card} aria-hidden={!card}>
          {card && <CardPanel key={card.id} card={card} agents={agents} chats={chats} projects={allProjects} isRunning={isRunning} onClose={() => setOpen(null)} />}
        </aside>
      </div>
    </div>
  );
}

/** A compact select with an icon, in the look of the agents' pills. */
function Picker({ icon: Icon, label, value, onChange, children }: { icon: typeof Folder; label: string; value: string; onChange: (v: string) => void; children: React.ReactNode }) {
  return (
    <label className="bv-select" title={label}>
      <Icon size={13} />
      <select value={value} aria-label={label} onChange={(e) => onChange(e.target.value)}>{children}</select>
    </label>
  );
}

function AgentOptions({ agents }: { agents: Agent[] }) {
  const t = useT();
  return <><option value="">{t("board.anybody")}</option>{agents.map((a) => <option key={a.id} value={a.id}>{a.name}</option>)}</>;
}

function ProjectOptions({ projects }: { projects: string[] }) {
  const t = useT();
  return <><option value="">{t("board.agentProject")}</option>{projects.map((p) => <option key={p} value={p}>{basename(p)}</option>)}</>;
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
        <Picker icon={User} label={t("board.forAgent")} value={agentId} onChange={setAgentId}><AgentOptions agents={agents} /></Picker>
        <Picker icon={Folder} label={t("board.project")} value={proj} onChange={setProj}><ProjectOptions projects={projects} /></Picker>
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
      {showProject && card.project && <span className="bv-proj"><Folder size={11} />{basename(card.project)}</span>}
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

function CardPanel({ card, agents, chats, projects, isRunning, onClose }: {
  card: Card; agents: Agent[]; chats: Chat[]; projects: string[]; isRunning: (id: string) => boolean; onClose: () => void;
}) {
  const t = useT();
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
            <ThreadView chat={thread} agent={agent} busy={live} />
          </>
        ) : (
          <div className="agv-pane bv-form">
            <input className="bv-title" value={title} maxLength={CARD_TITLE} spellCheck={false} onChange={(e) => setTitle(e.target.value)} onBlur={save}
              onKeyDown={(e) => { if (e.key === "Enter") (e.target as HTMLInputElement).blur(); }} />
            <textarea className="agv-area bv-desc" rows={6} value={body} placeholder={t("board.bodyPh")} spellCheck={false}
              onChange={(e) => setBody(e.target.value)} onBlur={save} />

            <dl className="bv-props">
              <dt>{t("board.forAgent")}</dt>
              <dd><Picker icon={User} label={t("board.forAgent")} value={card.agentId ?? ""} onChange={(v) => patchCard(card.id, { agentId: v || undefined })}><AgentOptions agents={agents} /></Picker></dd>
              <dt>{t("board.project")}</dt>
              <dd><Picker icon={Folder} label={t("board.project")} value={card.project ?? ""} onChange={(v) => patchCard(card.id, { project: v || undefined })}><ProjectOptions projects={projects} /></Picker></dd>
              <dt>{t("board.column")}</dt>
              <dd><label className={`bv-select bv-colsel ${card.column}`}><i className="bv-dot" />
                <select value={card.column} aria-label={t("board.column")} onChange={(e) => moveTo(card, e.target.value as Column)}>
                  {COLUMNS.map((c) => <option key={c} value={c}>{t(`board.col_${c}`)}</option>)}
                </select></label></dd>
              <dt>{t("board.added")}</dt>
              <dd className="bv-prop-text">{by ? <><AgentAvatar agent={by} size={18} />{by.name}</> : t("board.you")}</dd>
            </dl>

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
              <button className="btn sm ghost-danger" onClick={() => { removeCard(card.id); onClose(); }}><Trash2 size={13} /> {t("board.remove")}</button>
            </div>
          </div>
        )}
      </div>
    </>
  );
}
