import { useEffect, useRef, useState } from "react";
import { ArrowUp, ChevronDown, Cpu, Folder, MessageSquarePlus, ShieldCheck, Sparkles, Square, SquareTerminal, Trash2, User, Wrench } from "lucide-react";
import { useT } from "../i18n";
import { basename } from "../api";
import { KINDS, useProviders, type PermissionMode } from "./Providers";
import { splitFences, TextBlock } from "./AiPanel";
import { newChat, removeChat, sendChat, setChatModel, stopChat, useChats, type Chat, type ChatItem } from "./agentChat";

const MODES: { id: PermissionMode; label: string }[] = [
  { id: "acceptEdits", label: "agents.edit" },
  { id: "plan", label: "agents.readOnly" },
  { id: "bypassPermissions", label: "agents.full" },
];

export function Message({ text }: { text: string }) {
  return <>{splitFences(text).map((s, i) => s.kind === "code"
    ? <pre key={i} className="ac-code"><code>{s.code}</code></pre>
    : <TextBlock key={i} text={s.text} />)}</>;
}

/** Models offered per CLI; "" keeps the account's default. Claude takes aliases for the latest version. */
const MODELS: Record<string, string[]> = {
  claude: ["fable", "opus", "sonnet", "haiku"],
  codex: ["gpt-6.2-sol", "gpt-6.2-astra", "gpt-6.1-terra"],
};

/** "Bash, Bash, Read" reads as "Bash ×2 · Read". */
function toolLine(names: string[]) {
  const runs: { name: string; n: number }[] = [];
  for (const n of names) {
    const last = runs[runs.length - 1];
    if (last?.name === n) last.n++; else runs.push({ name: n, n: 1 });
  }
  return runs.map((r) => (r.n > 1 ? `${r.name} ×${r.n}` : r.name)).join(" · ");
}

type Shown = ChatItem | { role: "tools"; names: string[] };

/** Splits the chat into turns: a user message, then everything the agent did in reply. Consecutive
 *  tool calls become one line. */
function turns(items: ChatItem[]) {
  const out: { user?: string; reply: Shown[] }[] = [];
  for (const it of items) {
    if (it.role === "user") { out.push({ user: it.text, reply: [] }); continue; }
    if (!out.length) out.push({ reply: [] });
    const reply = out[out.length - 1].reply;
    const prev = reply[reply.length - 1];
    if (it.role === "tool" && prev?.role === "tools") prev.names.push(it.name);
    else reply.push(it.role === "tool" ? { role: "tools", names: [it.name] } : it);
  }
  return out;
}

function ago(ms: number, t: ReturnType<typeof useT>) {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 60) return t("agents.ago_now");
  if (s < 3600) return t("agents.agoMinutes", { count: Math.floor(s / 60) });
  if (s < 86400) return t("agents.agoHours", { count: Math.floor(s / 3600) });
  return t("agents.agoDays", { count: Math.floor(s / 86400) });
}

/** A select drawn as a compact pill with a leading icon. */
export function Pill({ icon: Icon, label, value, onChange, disabled, children }: {
  icon: typeof Folder; label: string; value: string; onChange: (v: string) => void; disabled?: boolean; children: React.ReactNode;
}) {
  return (
    <label className={`ac-pill${disabled ? " disabled" : ""}`} title={label}>
      <Icon size={13} />
      <select value={value} onChange={(e) => onChange(e.target.value)} disabled={disabled} aria-label={label}>{children}</select>
      <ChevronDown size={12} className="ac-pill-chev" />
    </label>
  );
}

const SUGGESTIONS = ["agents.sugExplain", "agents.sugTests", "agents.sugReview"];

export default function AgentsChat({ projects, onOpenTerminal }: { projects: string[]; onOpenTerminal: (cwd: string) => void }) {
  const t = useT();
  const { chats, isRunning } = useChats();
  const { list: accounts } = useProviders();
  const [selected, setSelected] = useState<string | null>(() => chats[0]?.id ?? null);
  const [text, setText] = useState("");
  const [cwd, setCwd] = useState(() => localStorage.getItem("openterm.agents.cwd") ?? "");
  const [pick, setPick] = useState(() => localStorage.getItem("openterm.agents.account") ?? "");
  const [mode, setMode] = useState<PermissionMode>("acceptEdits");
  const [model, setModel] = useState("");
  const scroller = useRef<HTMLDivElement>(null);
  const area = useRef<HTMLTextAreaElement>(null);

  const chat: Chat | undefined = chats.find((c) => c.id === selected);
  const busy = chat ? isRunning(chat.id) : false;
  const project = projects.includes(cwd) ? cwd : projects[0] ?? "";
  const signed = (accounts ?? []).filter((a) => a.auth.logged_in);
  const kindsUsed = KINDS.filter((k) => (accounts ?? []).some((a) => a.kind === k.id));
  const pickKind = (p: string) => p.startsWith("kind:") ? p.slice(5) : (accounts ?? []).find((a) => a.id === p.slice(3))?.kind;
  const chatKind = (accounts ?? []).find((a) => a.id === chat?.account)?.kind ?? (chat ? pickKind(chat.pick) : pickKind(pick)) ?? "claude";
  const Mark = KINDS.find((k) => k.id === chatKind)!.icon;

  // follow the conversation as it grows
  const count = chat?.items.length ?? 0;
  useEffect(() => { scroller.current?.scrollTo({ top: scroller.current.scrollHeight }); }, [count, selected]);
  useEffect(() => { area.current?.focus(); }, [selected]);

  const send = () => {
    if (!text.trim() || busy) return;
    let id = chat?.id;
    if (!id) {
      if (!project) return;
      id = newChat(project, pick, mode, model);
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
                <span className="ac-item-sub"><span>{basename(c.cwd)}</span><span>{ago(c.updated, t)}</span></span>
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
              <span className="ac-head-sub">{basename(chat.cwd)}{chat.accountName && ` · ${chat.accountName}`}{chat.model && ` · ${chat.model}`} · {t(MODES.find((m) => m.id === chat.mode)?.label ?? "agents.edit")}</span>
            </div>
            <button className="icon-btn ghost" title={t("agents.openTerminal")} aria-label={t("agents.openTerminal")} onClick={() => onOpenTerminal(chat.cwd)}><SquareTerminal size={16} /></button>
          </header>
        )}

        <div className="ac-scroll" ref={scroller}>
          {!chat || chat.items.length === 0
            ? <div className="ac-empty">
                <span className="ac-empty-icon"><Sparkles size={20} /></span>
                <h3>{t("agents.chatEmptyTitle")}</h3>
                <p>{t("agents.chatEmpty")}</p>
                {!chat && <div className="ac-sugs">{SUGGESTIONS.map((k) => (
                  <button key={k} className="ac-sug" onClick={() => { setText(t(k)); area.current?.focus(); }}>{t(k)}</button>
                ))}</div>}
              </div>
            : turns(chat.items).map((turn, i, all) => (
                <div key={i} className="ac-turn">
                  {turn.user !== undefined && <div className="ac-msg user"><Message text={turn.user} /></div>}
                  {(turn.reply.length > 0 || (busy && i === all.length - 1)) && (
                    <div className="ac-reply">
                      <div className="ac-who"><span className={`ac-avatar pk-mark ${chatKind}`}><Mark size={13} /></span>{chat.accountName ?? KINDS.find((k) => k.id === chatKind)!.label}</div>
                      {turn.reply.map((it, j) =>
                        it.role === "agent" ? <div key={j} className="ac-msg agent"><Message text={it.text} /></div>
                        : it.role === "tools" ? <div key={j} className="ac-tools"><Wrench size={11} /> {toolLine(it.names)}</div>
                        : <div key={j} className="ac-msg error">{(it as { text: string }).text}</div>)}
                      {busy && i === all.length - 1 && <div className="ac-thinking"><span /><span /><span /></div>}
                    </div>
                  )}
                </div>
              ))}
        </div>

        <div className="ac-compose">
          <textarea ref={area} rows={2} value={text} spellCheck={false}
            placeholder={chat ? t("agents.reply") : t("agents.placeholder")}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => { if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) { e.preventDefault(); send(); } }} />
          <div className="ac-compose-bar">
            {!chat && <>
              <Pill icon={Folder} label={t("agents.project")} value={project} onChange={setCwd} disabled={!projects.length}>
                {projects.length ? projects.map((p) => <option key={p} value={p}>{basename(p)}</option>) : <option>{t("agents.noProjects")}</option>}
              </Pill>
              <Pill icon={User} label={t("agents.account")} value={pick} onChange={setPick}>
                <option value="">{t("agents.anyDefault")}</option>
                {kindsUsed.map((k) => <option key={k.id} value={`kind:${k.id}`}>{t("agents.anyKind", { name: k.label })}</option>)}
                {signed.map((a) => <option key={a.id} value={`id:${a.id}`}>{a.name}</option>)}
              </Pill>
              <Pill icon={ShieldCheck} label={t("agents.access")} value={mode} onChange={(v) => setMode(v as PermissionMode)}>
                {MODES.map((m) => <option key={m.id} value={m.id}>{t(m.label)}</option>)}
              </Pill>
            </>}
            <Pill icon={Cpu} label={t("agents.model")} value={chat ? chat.model ?? "" : model}
              onChange={(v) => (chat ? setChatModel(chat.id, v) : setModel(v))} disabled={busy}>
              <option value="">{t("agents.modelDefault")}</option>
              {(MODELS[chatKind] ?? []).map((m) => <option key={m} value={m}>{m}</option>)}
              {chat?.model && !(MODELS[chatKind] ?? []).includes(chat.model) && <option value={chat.model}>{chat.model}</option>}
            </Pill>
            {chat && <span className="ac-hint">{t("agents.enterHint")}</span>}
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
