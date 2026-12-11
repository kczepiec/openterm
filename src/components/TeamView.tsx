import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ArrowRight, ArrowUp, Brain, Cpu, Crown, FilePen, Folder, Plus, Settings2, Square, SquareKanban, SquareTerminal, Trash2, Users, Wrench, X } from "lucide-react";
import { useT } from "../i18n";
import { basename } from "../api";
import { useProviders, type ProviderSettings } from "./Providers";
import { AgentAvatar, Pill } from "./AgentsChat";
import { deleteGroup, newGroupChat, saveGroup, sendGroup, stopGroup, teamTurns, type Agent, type Chat, type ChatItem } from "./agentChat";
import { mentionTarget, teamRole, validateGroup, type Group, type GroupMember } from "./teamState";
import { isRefused } from "./approvalState";
import { ApprovalBox } from "./ApprovalBox";
import { AgentProposalBox, CardBox } from "./BoardChat";
import { MentionChip, MentionText } from "./MentionText";
import "./TeamView.css";

let defaultKind: string | undefined;
let loadingKind: Promise<void> | null = null;

/** Resolves an agent's provider kind ("claude", "codex") from its account pick; "" uses the default kind. */
export function useKindOf(): (a: Agent) => string | undefined {
  const { list: accounts } = useProviders();
  const [, bump] = useState(0);
  useEffect(() => {
    if (defaultKind !== undefined) return;
    loadingKind ??= invoke<ProviderSettings>("providers_settings").then((s) => { defaultKind = s?.default_kind ?? "claude"; }, () => { defaultKind = "claude"; });
    void loadingKind.then(() => bump((n) => n + 1));
  }, []);
  return (a: Agent) => {
    if (a.pick.startsWith("kind:")) return a.pick.slice(5);
    if (a.pick.startsWith("id:")) return (accounts ?? []).find((x) => x.id === a.pick.slice(3))?.kind;
    return defaultKind;
  };
}

/** The group's agents, orchestrator first; agents that are gone are left out. */
function teamOf(g: Group, agents: Agent[]): Agent[] {
  const ids = [g.orchestratorId, ...g.members.map((m) => m.agentId)];
  return ids.flatMap((id) => agents.filter((a) => a.id === id));
}

/** The group's mascots, overlapped. */
export function GroupFace({ group, agents, size = 46, working }: { group: Group; agents: Agent[]; size?: number; working?: boolean }) {
  const team = teamOf(group, agents).slice(0, 3);
  const one = Math.round(size * (team.length > 1 ? 0.64 : 1));
  return (
    <span className={`tm-face n${team.length}`} style={{ width: size, height: size }}>
      {team.length === 0 ? <span className="tm-face-none"><Users size={Math.round(size * 0.4)} /></span>
        : team.map((a) => <span key={a.id} className="tm-slot"><AgentAvatar agent={a} size={one} mood={working ? "working" : undefined} /></span>)}
    </span>
  );
}

type Block =
  | { kind: "user"; text: string }
  | { kind: "agent"; agentId?: string; texts: string[] }
  | { kind: "handoff"; from: string; to: string; task: string }
  | { kind: "tools"; names: string[] }
  | { kind: "item"; item: ChatItem; at: number };

/** Groups the thread: an agent's consecutive messages share one author line, consecutive tool calls one line. */
function blocks(items: ChatItem[]): Block[] {
  const out: Block[] = [];
  for (const [at, it] of items.entries()) {
    const prev = out[out.length - 1];
    if (it.role === "user") out.push({ kind: "user", text: it.text });
    else if (it.role === "handoff") out.push({ kind: "handoff", from: it.from, to: it.to, task: it.task });
    else if (it.role === "agent") {
      if (prev?.kind === "agent" && prev.agentId === it.agentId) prev.texts.push(it.text);
      else out.push({ kind: "agent", agentId: it.agentId, texts: [it.text] });
    } else if (it.role === "tool") {
      if (prev?.kind === "tools") prev.names.push(it.name); else out.push({ kind: "tools", names: [it.name] });
    } else out.push({ kind: "item", item: it, at });
  }
  return out;
}

function toolLine(names: string[]) {
  const runs: { name: string; n: number }[] = [];
  for (const n of names) {
    const last = runs[runs.length - 1];
    if (last?.name === n) last.n++; else runs.push({ name: n, n: 1 });
  }
  return runs.map((r) => (r.n > 1 ? `${r.name} ×${r.n}` : r.name)).join(" · ");
}

type Props = { group: Group; agents: Agent[]; chats: Chat[]; isRunning: (id: string) => boolean; projects: string[]; editing: boolean;
  onEditing: (on: boolean) => void; onDeleted: () => void };

/** A group: its header, its thread with every agent's messages, and the editor in a drawer. */
export function TeamView({ group, agents, chats, isRunning, projects, editing, onEditing, onDeleted }: Props) {
  const t = useT();
  const kindOf = useKindOf();
  const chat = chats.filter((c) => c.groupId === group.id).sort((p, q) => q.updated - p.updated)[0];
  useEffect(() => { if (!chat) newGroupChat(group.id); }, [chat, group.id]);
  useEffect(() => {
    if (!editing) return;
    const key = (e: KeyboardEvent) => { if (e.key === "Escape") onEditing(false); };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [editing, onEditing]);

  const team = teamOf(group, agents);
  const busy = chat ? isRunning(chat.id) : false;
  const error = validateGroup(group, agents, kindOf);

  return (
    <section className="ac-main tm">
      <header className="ac-head agv-head tm-head">
        <span className="tm-stack">
          {team.map((a) => <span key={a.id} className="tm-slot"><AgentAvatar agent={a} size={32} mood={chat && teamTurns(chat.id).running.includes(a.id) ? "working" : undefined} /></span>)}
          {team.length === 0 && <GroupFace group={group} agents={agents} size={32} />}
        </span>
        <div className="ac-head-text">
          <span className="ac-head-title">{group.name}</span>
          <span className="tm-members">
            {team.length === 0 ? <span className="tm-member">{t("agents.teamNoMembers")}</span> : team.map((a) => {
              const role = teamRole(group, a.id);
              const m = group.members.find((x) => x.agentId === a.id);
              return (
                <span key={a.id} className="tm-member" style={{ ["--tm-c" as string]: a.color }}>
                  {role === "orchestrator" ? <Crown size={11} className="tm-lead" aria-label={t("agents.teamLead")} /> : <i className="tm-dot" />}
                  <span className="tm-name">{a.name}</span>
                  <span className="tm-role">{role === "orchestrator" ? t("agents.teamLead") : m?.role.trim() || t("agents.teamMember")}</span>
                  {a.model && <span className="tm-model">{a.model}</span>}
                  {m?.edits && <span className="tm-edits" title={t("agents.teamEdits")} aria-label={t("agents.teamEdits")}><FilePen size={11} /></span>}
                </span>
              );
            })}
          </span>
        </div>
        <div className="agv-tools">
          {busy && chat && <button className="btn sm tm-stop" onClick={() => stopGroup(chat.id)}><Square size={11} /> {t("agents.stop")}</button>}
          <button className={`icon-btn ghost agv-tool${editing ? " on" : ""}`} title={t("agents.teamEdit")} aria-label={t("agents.teamEdit")} aria-pressed={editing}
            onClick={() => onEditing(!editing)}><Settings2 size={16} /></button>
        </div>
      </header>
      {error && <div className="tm-invalid"><span>{t(error)}</span><button className="btn sm" onClick={() => onEditing(true)}>{t("agents.teamEdit")}</button></div>}
      {chat && <TeamThread chat={chat} group={group} agents={agents} busy={busy} blocked={!!error} />}
      <div className={`agv-scrim${editing ? " on" : ""}`} onClick={() => onEditing(false)} />
      <aside className={`agv-drawer${editing ? " on" : ""}`} inert={!editing} aria-hidden={!editing} aria-label={t("agents.teamEdit")}>
        <header className="agv-drawer-head">
          <span>{t("agents.teamEdit")}</span>
          <button className="icon-btn sm ghost" title={t("agents.close")} aria-label={t("agents.close")} onClick={() => onEditing(false)}><X size={15} /></button>
        </header>
        <div className="agv-drawer-body">
          <GroupEditor key={group.id} group={group} agents={agents} projects={projects} kindOf={kindOf} onDeleted={onDeleted} />
        </div>
      </aside>
    </section>
  );
}

function TeamThread({ chat, group, agents, busy, blocked }: { chat: Chat; group: Group; agents: Agent[]; busy: boolean; blocked: boolean }) {
  const t = useT();
  const [text, setText] = useState("");
  const [caret, setCaret] = useState(0);
  const [hidden, setHidden] = useState(false);
  const [pick, setPick] = useState(0);
  const scroller = useRef<HTMLDivElement>(null);
  const area = useRef<HTMLTextAreaElement>(null);
  const team = teamOf(group, agents);
  const byId = useMemo(() => new Map(agents.map((a) => [a.id, a])), [agents]);
  const names = Object.fromEntries(team.map((a) => [a.name, a.id]));
  const colorOf = (id: string) => byId.get(id)?.color ?? "var(--text-dim)";
  const nameOf = (id: string) => byId.get(id)?.name ?? "?";
  const turns = teamTurns(chat.id);
  const leadName = byId.get(group.orchestratorId)?.name ?? t("agents.teamLead");

  const count = chat.items.length;
  useEffect(() => { scroller.current?.scrollTo({ top: scroller.current.scrollHeight }); }, [count, chat.id, turns.running.length]);
  useEffect(() => { area.current?.focus(); }, [chat.id]);

  // "@co" before the caret opens the list of the group's agents
  const query = /(^|\s)@([^\s@]*)$/.exec(text.slice(0, caret));
  const options = query && !hidden ? team.filter((a) => a.name.toLowerCase().startsWith(query[2].toLowerCase())) : [];
  const choose = (a: Agent) => {
    if (!query) return;
    const start = caret - query[2].length - 1;
    const next = `${text.slice(0, start)}@${a.name} ${text.slice(caret)}`;
    const at = start + a.name.length + 2;
    setText(next); setCaret(at); setPick(0);
    requestAnimationFrame(() => { area.current?.focus(); area.current?.setSelectionRange(at, at); });
  };

  const target = mentionTarget(text, group, agents) ?? group.orchestratorId;
  const targetBusy = turns.running.includes(target) || turns.waiting.includes(target);
  const canSend = !!text.trim() && !blocked && !targetBusy;
  const send = () => {
    if (!canSend) return;
    sendGroup(chat.id, text);
    setText(""); setCaret(0);
  };

  // an open question belongs to the member that is running, when only one is (the orchestrator waits on it)
  const asker = (() => {
    const members = turns.running.filter((id) => id !== group.orchestratorId);
    if (members.length === 1) return members[0];
    if (members.length === 0 && turns.running.length === 1) return turns.running[0];
    return undefined;
  })();

  const author = (id?: string) => {
    const a = id ? byId.get(id) : undefined;
    return (
      <div className="tm-who" style={{ ["--tm-c" as string]: a?.color ?? "var(--text-dim)" }}>
        {a && <AgentAvatar agent={a} size={22} mood={turns.running.includes(a.id) ? "working" : undefined} />}
        <span>{a?.name ?? t("agents.teamGone")}</span>
        {a && teamRole(group, a.id) === "orchestrator" && <Crown size={11} className="tm-lead" />}
      </div>
    );
  };

  return (
    <>
      <div className="ac-scroll tm-scroll" ref={scroller}>
        {chat.items.length === 0
          ? <div className="ac-empty">
              <GroupFace group={group} agents={agents} size={56} />
              <h3>{t("agents.teamEmptyTitle", { name: group.name })}</h3>
              <p>{t("agents.teamEmpty", { lead: leadName })}</p>
            </div>
          : blocks(chat.items).map((b, i) =>
              b.kind === "user" ? <div key={i} className="ac-msg user tm-user"><MentionText text={b.text} names={names} colorOf={colorOf} /></div>
              : b.kind === "agent" ? (
                <div key={i} className="ac-reply tm-reply">
                  {author(b.agentId)}
                  {b.texts.map((text, j) => <div key={j} className="ac-msg agent"><MentionText text={text} names={names} colorOf={colorOf} /></div>)}
                </div>)
              : b.kind === "handoff" ? <Handoff key={i} from={b.from} to={b.to} task={b.task} nameOf={nameOf} colorOf={colorOf} />
              : b.kind === "tools" ? <div key={i} className="ac-tools tm-line"><Wrench size={11} /> {toolLine(b.names)}</div>
              : <Other key={b.item.role === "approval" ? b.item.request : i} item={b.item} at={b.at} chatId={chat.id} asker={asker} nameOf={nameOf} colorOf={colorOf} />)}
        {busy && turns.running.map((id) => (
          <div key={id} className="tm-working" style={{ ["--tm-c" as string]: colorOf(id) }}>
            {byId.get(id) && <AgentAvatar agent={byId.get(id)!} size={18} mood="working" />}
            <span>{t("agents.teamWorking", { name: nameOf(id) })}</span>
            <span className="ac-thinking"><span /><span /><span /></span>
          </div>
        ))}
        {turns.waiting.filter((id) => !turns.running.includes(id)).map((id) => (
          <div key={`w${id}`} className="tm-working waiting"><span>{t("agents.teamQueued", { name: nameOf(id) })}</span></div>
        ))}
      </div>

      <div className="ac-compose tm-compose">
        {options.length > 0 && (
          <ul className="tm-menu" role="listbox" aria-label={t("agents.teamMention")}>
            {options.map((a, i) => (
              <li key={a.id} role="option" aria-selected={i === pick % options.length}>
                <button className={i === pick % options.length ? "on" : ""} onMouseDown={(e) => { e.preventDefault(); choose(a); }} style={{ ["--tm-c" as string]: a.color }}>
                  <AgentAvatar agent={a} size={22} />
                  <span className="tm-name">{a.name}</span>
                  <span className="tm-role">{teamRole(group, a.id) === "orchestrator" ? t("agents.teamLead") : group.members.find((m) => m.agentId === a.id)?.role.trim() || t("agents.teamMember")}</span>
                </button>
              </li>
            ))}
          </ul>
        )}
        <textarea ref={area} rows={2} value={text} spellCheck={false} disabled={blocked}
          placeholder={t("agents.teamPlaceholder", { lead: leadName })}
          onChange={(e) => { setText(e.target.value); setCaret(e.target.selectionStart); setHidden(false); setPick(0); }}
          onSelect={(e) => setCaret(e.currentTarget.selectionStart)}
          onBlur={() => setHidden(true)} onFocus={() => setHidden(false)}
          onKeyDown={(e) => {
            if (options.length) {
              if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); setPick((p) => (p + (e.key === "ArrowDown" ? 1 : options.length - 1)) % options.length); return; }
              if (e.key === "Enter" || e.key === "Tab") { e.preventDefault(); choose(options[pick % options.length]); return; }
              if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); setHidden(true); return; }
            }
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) { e.preventDefault(); send(); }
          }} />
        <div className="ac-compose-bar">
          <span className="tm-to">{t("agents.teamTo")} <MentionChip text={nameOf(target)} color={colorOf(target)} /></span>
          <span className="ac-hint">{targetBusy ? t("agents.teamTargetBusy", { name: nameOf(target) }) : t("agents.teamHint")}</span>
          <span className="spacer" />
          <button className="ac-send" title={t("agents.send")} aria-label={t("agents.send")} disabled={!canSend} onClick={send}><ArrowUp size={16} /></button>
        </div>
      </div>
    </>
  );
}

/** "Lead → Coder: task…" on one quiet line; a click shows the whole task. */
function Handoff({ from, to, task, nameOf, colorOf }: { from: string; to: string; task: string; nameOf: (id: string) => string; colorOf: (id: string) => string }) {
  const [open, setOpen] = useState(false);
  return (
    <button className={`tm-handoff${open ? " open" : ""}`} aria-expanded={open} onClick={() => setOpen(!open)}>
      <span className="tm-hname" style={{ ["--tm-c" as string]: colorOf(from) }}>{nameOf(from)}</span>
      <ArrowRight size={12} className="tm-harrow" />
      <span className="tm-hname" style={{ ["--tm-c" as string]: colorOf(to) }}>{nameOf(to)}:</span>
      <span className="tm-htask">{task}</span>
    </button>
  );
}

function Other({ item, at, chatId, asker, nameOf, colorOf }: { item: ChatItem; at: number; chatId: string; asker?: string;
  nameOf: (id: string) => string; colorOf: (id: string) => string }) {
  const t = useT();
  if (item.role === "approval") return (
    <div className="tm-approval">
      {item.state === "pending" && asker && <div className="tm-asks" style={{ ["--tm-c" as string]: colorOf(asker) }}>{t("agents.teamAsks", { name: nameOf(asker) })}</div>}
      <ApprovalBox item={item} chatId={chatId} />
    </div>
  );
  if (item.role === "card") return <CardBox item={item} chatId={chatId} index={at} />;
  if (item.role === "agent-proposal") return <AgentProposalBox item={item} chatId={chatId} index={at} />;
  if (item.role === "memory") return <div className="ac-memory tm-line"><Brain size={12} /> {t("agents.remembered")}: {item.text}</div>;
  if (item.role === "board") return <div className="ac-memory tm-line"><SquareKanban size={12} /> {t("board.note")}: {item.text}</div>;
  return <div className="ac-msg error tm-line">{(item as { text: string }).text}</div>;
}

/** The group without agents that no longer exist: their members go, a missing lead is cleared. */
function withoutMissing(g: Group, agents: Agent[]): Group {
  const has = (id: string) => agents.some((a) => a.id === id);
  return { ...g, orchestratorId: has(g.orchestratorId) ? g.orchestratorId : "", members: g.members.filter((m) => has(m.agentId)) };
}

/** The group's settings: name, folder, orchestrator, members with roles, round limit and allowed commands. */
function GroupEditor({ group, agents, projects, kindOf, onDeleted }: { group: Group; agents: Agent[]; projects: string[];
  kindOf: (a: Agent) => string | undefined; onDeleted: () => void }) {
  const t = useT();
  // agents deleted since the group was saved are taken out, so saving cleans the group
  const [d, setD] = useState(() => withoutMissing(group, agents));
  const cleaned = JSON.stringify(withoutMissing(group, agents)) !== JSON.stringify(group);
  const [allow, setAllow] = useState("");
  const [badAllow, setBadAllow] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [saved, setSaved] = useState(false);
  const error = validateGroup(d, agents, kindOf);
  const dirty = JSON.stringify(d) !== JSON.stringify(group);
  const leads = agents.filter((a) => kindOf(a) === "claude" || a.id === d.orchestratorId);
  const allProjects = d.cwd && !projects.includes(d.cwd) ? [d.cwd, ...projects] : projects;
  const member = (id: string) => d.members.find((m) => m.agentId === id);
  const setMember = (id: string, patch: Partial<GroupMember>) =>
    setD({ ...d, members: d.members.map((m) => (m.agentId === id ? { ...m, ...patch } : patch.edits ? { ...m, edits: false } : m)) });
  const toggle = (id: string, on: boolean) =>
    setD({ ...d, members: on ? [...d.members, { agentId: id, role: "", edits: false }] : d.members.filter((m) => m.agentId !== id) });
  const addAllow = () => {
    const p = allow.trim();
    if (!p) return;
    if (isRefused(p)) { setBadAllow(true); return; }
    if (!d.allow.includes(p)) setD({ ...d, allow: [...d.allow, p] });
    setAllow(""); setBadAllow(false);
  };
  const save = () => {
    saveGroup({ ...d, name: d.name.trim() || group.name });
    setSaved(true); window.setTimeout(() => setSaved(false), 1600);
  };

  return (
    <div className="agv-pane agv-form tm-form">
      <label className="agv-field"><span>{t("agents.name")}</span>
        <input className="agv-input" value={d.name} onChange={(e) => setD({ ...d, name: e.target.value })} /></label>
      <div className="ac-compose-bar agv-pills">
        <Pill icon={Folder} label={t("agents.project")} value={d.cwd} onChange={(v) => setD({ ...d, cwd: v })} disabled={!allProjects.length}>
          {allProjects.length ? allProjects.map((p) => <option key={p} value={p}>{basename(p)}</option>) : <option value="">{t("agents.noProjects")}</option>}
        </Pill>
        <Pill icon={Crown} label={t("agents.teamLead")} value={d.orchestratorId} onChange={(v) => setD({ ...d, orchestratorId: v, members: d.members.filter((m) => m.agentId !== v) })}>
          {!leads.some((a) => a.id === d.orchestratorId) && <option value="">{t("agents.teamPickLead")}</option>}
          {leads.map((a) => <option key={a.id} value={a.id}>{a.name}</option>)}
        </Pill>
      </div>
      <p className="ac-hint tm-note">{t("agents.teamLeadHint")}</p>

      <div className="agv-field"><span>{t("agents.teamMembers")}</span>
        <ul className="tm-picks">
          {agents.filter((a) => a.id !== d.orchestratorId).map((a) => {
            const m = member(a.id);
            return (
              <li key={a.id} className={m ? "on" : ""}>
                <label className="tm-pick">
                  <span className="switch"><input type="checkbox" checked={!!m} aria-label={a.name} onChange={(e) => toggle(a.id, e.target.checked)} /><span /></span>
                  <AgentAvatar agent={a} size={26} />
                  <span className="tm-pick-name">{a.name}</span>
                  {a.model && <span className="tm-model"><Cpu size={10} /> {a.model}</span>}
                </label>
                {m && (
                  <div className="tm-pick-more">
                    <input className="agv-input" value={m.role} placeholder={t("agents.teamRolePh")} onChange={(e) => setMember(a.id, { role: e.target.value })} />
                    <label className="tm-edit-switch" title={t("agents.teamEditsHint")}>
                      <span className="switch"><input type="checkbox" checked={m.edits} onChange={(e) => setMember(a.id, { edits: e.target.checked })} /><span /></span>
                      <FilePen size={13} /> {t("agents.teamEdits")}
                    </label>
                  </div>
                )}
              </li>
            );
          })}
        </ul>
        <small className="tm-note">{t("agents.teamEditsHint")}</small>
      </div>

      <div className="agv-field"><span>{t("agents.teamRounds")}</span>
        <div className="tm-seg" role="radiogroup" aria-label={t("agents.teamRounds")}>
          {[1, 2, 3, 4, 5].map((n) => (
            <button key={n} role="radio" aria-checked={d.maxRounds === n} className={d.maxRounds === n ? "on" : ""} onClick={() => setD({ ...d, maxRounds: n })}>{n}</button>
          ))}
        </div>
        <small className="tm-note">{t("agents.teamRoundsHint")}</small>
      </div>

      <div className="agv-field"><span>{t("agents.teamAllow")}</span>
        {d.allow.length > 0 && (
          <ul className="tm-allow">
            {d.allow.map((p) => (
              <li key={p}><SquareTerminal size={12} /><code>{p}</code>
                <button className="icon-btn sm ghost" title={t("agents.remove")} aria-label={t("agents.remove")} onClick={() => setD({ ...d, allow: d.allow.filter((x) => x !== p) })}><X size={12} /></button></li>
            ))}
          </ul>
        )}
        <div className="tm-allow-add">
          <input className="agv-input agv-mono" value={allow} spellCheck={false} placeholder="Bash(npm test:*)"
            onChange={(e) => { setAllow(e.target.value); setBadAllow(false); }} onKeyDown={(e) => { if (e.key === "Enter") addAllow(); }} />
          <button className="btn sm" disabled={!allow.trim()} onClick={addAllow}><Plus size={13} /> {t("agents.teamAllowAdd")}</button>
        </div>
        {badAllow ? <p className="ag-error">{t("agents.teamBadAllow")}</p> : <small className="tm-note">{t("agents.teamAllowHint")}</small>}
      </div>

      {cleaned && <p className="ag-warn">{t("agents.teamCleaned")}</p>}
      {error && <p className="ag-error">{t(error)}</p>}
      <div className="ag-actions">
        {confirm
          ? <><span className="ag-warn">{t("agents.teamDeleteConfirm", { name: group.name })}</span>
              <button className="btn sm agv-danger" onClick={() => { deleteGroup(group.id); onDeleted(); }}>{t("agents.teamDelete")}</button>
              <button className="btn sm ghost" onClick={() => setConfirm(false)}>{t("agents.cancel")}</button></>
          : <button className="btn sm ghost-danger" onClick={() => setConfirm(true)}><Trash2 size={13} /> {t("agents.teamDelete")}</button>}
        <span className="spacer" />
        {saved && <span className="ac-hint">{t("agents.saved")}</span>}
        <button className="btn primary sm" disabled={!dirty || !!error} onClick={save}>{t("agents.save")}</button>
      </div>
    </div>
  );
}
