import { useEffect, useRef, useState } from "react";
import { ArrowUp, MessageSquarePlus, Square, SquareTerminal, Trash2, Wrench } from "lucide-react";
import { useT } from "../i18n";
import { basename } from "../api";
import { KINDS, useProviders, type PermissionMode } from "./Providers";
import { splitFences, TextBlock } from "./AiPanel";
import { newChat, removeChat, sendChat, stopChat, useChats, type Chat, type ChatItem } from "./agentChat";

const MODES: { id: PermissionMode; label: string }[] = [
  { id: "acceptEdits", label: "agents.edit" },
  { id: "plan", label: "agents.readOnly" },
  { id: "bypassPermissions", label: "agents.full" },
];

function Message({ text }: { text: string }) {
  return <>{splitFences(text).map((s, i) => s.kind === "code"
    ? <pre key={i} className="ac-code"><code>{s.code}</code></pre>
    : <TextBlock key={i} text={s.text} />)}</>;
}

/** Groups consecutive tool calls into one line. */
function groups(items: ChatItem[]) {
  const out: (ChatItem | { role: "tools"; names: string[] })[] = [];
  for (const it of items) {
    const prev = out[out.length - 1];
    if (it.role === "tool" && prev?.role === "tools") prev.names.push(it.name);
    else out.push(it.role === "tool" ? { role: "tools", names: [it.name] } : it);
  }
  return out;
}

export default function AgentsChat({ projects, onOpenTerminal }: { projects: string[]; onOpenTerminal: (cwd: string) => void }) {
  const t = useT();
  const { chats, isRunning } = useChats();
  const { list: accounts } = useProviders();
  const [selected, setSelected] = useState<string | null>(() => chats[0]?.id ?? null);
  const [text, setText] = useState("");
  const [cwd, setCwd] = useState(() => localStorage.getItem("openterm.agents.cwd") ?? "");
  const [pick, setPick] = useState(() => localStorage.getItem("openterm.agents.account") ?? "");
  const [mode, setMode] = useState<PermissionMode>("acceptEdits");
  const scroller = useRef<HTMLDivElement>(null);
  const area = useRef<HTMLTextAreaElement>(null);

  const chat: Chat | undefined = chats.find((c) => c.id === selected);
  const busy = chat ? isRunning(chat.id) : false;
  const project = projects.includes(cwd) ? cwd : projects[0] ?? "";
  const signed = (accounts ?? []).filter((a) => a.auth.logged_in);
  const kindsUsed = KINDS.filter((k) => (accounts ?? []).some((a) => a.kind === k.id));

  // follow the conversation as it grows
  const count = chat?.items.length ?? 0;
  useEffect(() => { scroller.current?.scrollTo({ top: scroller.current.scrollHeight }); }, [count, selected]);
  useEffect(() => { area.current?.focus(); }, [selected]);

  const send = () => {
    if (!text.trim() || busy) return;
    let id = chat?.id;
    if (!id) {
      if (!project) return;
      id = newChat(project, pick, mode);
      localStorage.setItem("openterm.agents.cwd", project);
      localStorage.setItem("openterm.agents.account", pick);
      setSelected(id);
    }
    sendChat(id, text);
    setText("");
  };

  return (
    <div className="ac">
      <aside className="ac-list">
        <button className={`ac-new${!chat ? " on" : ""}`} onClick={() => setSelected(null)}><MessageSquarePlus size={15} /> {t("agents.newChat")}</button>
        <ul>
          {chats.map((c) => (
            <li key={c.id} className={c.id === selected ? "on" : ""}>
              <button className="ac-item" onClick={() => setSelected(c.id)}>
                <span className="ac-item-title">{isRunning(c.id) && <i className="ac-live" />}{c.title || t("agents.untitled")}</span>
                <span className="ac-item-sub">{basename(c.cwd)}{c.accountName && ` · ${c.accountName}`}</span>
              </button>
              <button className="icon-btn sm ghost ac-del" title={t("agents.remove")} aria-label={t("agents.remove")}
                onClick={() => { removeChat(c.id); if (c.id === selected) setSelected(null); }}><Trash2 size={13} /></button>
            </li>
          ))}
        </ul>
      </aside>

      <section className="ac-main">
        {chat && (
          <header className="ac-head">
            <div className="ac-head-text">
              <span className="ac-head-title">{chat.title || t("agents.untitled")}</span>
              <span className="ac-head-sub">{basename(chat.cwd)}{chat.accountName && ` · ${chat.accountName}`} · {t(MODES.find((m) => m.id === chat.mode)?.label ?? "agents.edit")}</span>
            </div>
            <button className="btn sm" onClick={() => onOpenTerminal(chat.cwd)}><SquareTerminal size={13} /> {t("agents.openTerminal")}</button>
          </header>
        )}

        <div className="ac-scroll" ref={scroller}>
          {!chat || chat.items.length === 0
            ? <div className="ac-empty"><h3>{t("agents.chatEmptyTitle")}</h3><p>{t("agents.chatEmpty")}</p></div>
            : groups(chat.items).map((it, i) =>
                it.role === "user" ? <div key={i} className="ac-msg user"><Message text={it.text} /></div>
                : it.role === "agent" ? <div key={i} className="ac-msg agent"><Message text={it.text} /></div>
                : it.role === "tools" ? <div key={i} className="ac-tools"><Wrench size={12} /> {it.names.join(" · ")}</div>
                : <div key={i} className="ac-msg error">{(it as { text: string }).text}</div>)}
          {busy && <div className="ac-thinking"><span /><span /><span /></div>}
        </div>

        <div className="ac-compose">
          <textarea ref={area} rows={2} value={text} spellCheck={false}
            placeholder={chat ? t("agents.reply") : t("agents.placeholder")}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => { if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) { e.preventDefault(); send(); } }} />
          <div className="ac-compose-bar">
            {!chat && <>
              <select className="select sm" value={project} onChange={(e) => setCwd(e.target.value)} disabled={!projects.length} aria-label={t("agents.project")}>
                {projects.length ? projects.map((p) => <option key={p} value={p}>{basename(p)}</option>) : <option>{t("agents.noProjects")}</option>}
              </select>
              <select className="select sm" value={pick} onChange={(e) => setPick(e.target.value)} aria-label={t("agents.account")}>
                <option value="">{t("agents.anyDefault")}</option>
                {kindsUsed.map((k) => <option key={k.id} value={`kind:${k.id}`}>{t("agents.anyKind", { name: k.label })}</option>)}
                {signed.map((a) => <option key={a.id} value={`id:${a.id}`}>{a.name}</option>)}
              </select>
              <select className="select sm" value={mode} onChange={(e) => setMode(e.target.value as PermissionMode)} aria-label={t("agents.access")}>
                {MODES.map((m) => <option key={m.id} value={m.id}>{t(m.label)}</option>)}
              </select>
            </>}
            <span className="spacer" />
            {busy
              ? <button className="ac-send stop" title={t("agents.stop")} aria-label={t("agents.stop")} onClick={() => chat && stopChat(chat.id)}><Square size={12} /></button>
              : <button className="ac-send" title={t("agents.send")} aria-label={t("agents.send")} disabled={!text.trim() || (!chat && !project)} onClick={send}><ArrowUp size={16} /></button>}
          </div>
          {!chat && mode === "bypassPermissions" && <p className="ag-warn">{t("agents.fullWarn")}</p>}
        </div>
      </section>
    </div>
  );
}
