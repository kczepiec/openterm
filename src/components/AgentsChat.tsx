import { useEffect, useRef, useState } from "react";
import { ArrowUp, Brain, ChevronDown, Cpu, Folder, Sparkles, Square, Wrench } from "lucide-react";
import { useT } from "../i18n";
import { useProviders, type PermissionMode } from "./Providers";
import { splitFences, TextBlock } from "./AiPanel";
import { sendChat, setChatModel, stopChat, type Agent, type Chat, type ChatItem } from "./agentChat";

export const MODES: { id: PermissionMode; label: string }[] = [
  { id: "acceptEdits", label: "agents.edit" },
  { id: "plan", label: "agents.readOnly" },
  { id: "bypassPermissions", label: "agents.full" },
];

/** Models offered per CLI; "" keeps the account's default. Claude takes aliases for the latest version. */
export const MODELS: Record<string, string[]> = {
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

export function Message({ text }: { text: string }) {
  return <>{splitFences(text).map((s, i) => s.kind === "code"
    ? <pre key={i} className="ac-code"><code>{s.code}</code></pre>
    : <TextBlock key={i} text={s.text} />)}</>;
}

type Shown = ChatItem | { role: "tools"; names: string[] };

/** Splits the thread into turns: a user message, then everything the agent did in reply. Consecutive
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

export function ago(ms: number, t: ReturnType<typeof useT>) {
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

/** The agent's avatar: its initial on its colour. */
export function AgentAvatar({ agent, size = 32 }: { agent: Pick<Agent, "name" | "color">; size?: number }) {
  return (
    <span className="agv-avatar" style={{ width: size, height: size, fontSize: size * 0.44, background: `color-mix(in srgb, ${agent.color} 22%, transparent)`, color: agent.color }}>
      {(agent.name.trim()[0] ?? "?").toUpperCase()}
    </span>
  );
}

/** One conversation of an agent: messages and a composer. */
export function ThreadView({ chat, agent, busy, empty }: { chat: Chat; agent: Agent; busy: boolean; empty?: React.ReactNode }) {
  const t = useT();
  const { list: accounts } = useProviders();
  const [text, setText] = useState("");
  const scroller = useRef<HTMLDivElement>(null);
  const area = useRef<HTMLTextAreaElement>(null);
  const kind = (accounts ?? []).find((a) => a.id === chat.account)?.kind
    ?? (chat.pick.startsWith("kind:") ? chat.pick.slice(5) : (accounts ?? []).find((a) => a.id === chat.pick.slice(3))?.kind) ?? "claude";

  const count = chat.items.length;
  useEffect(() => { scroller.current?.scrollTo({ top: scroller.current.scrollHeight }); }, [count, chat.id]);
  useEffect(() => { area.current?.focus(); }, [chat.id]);

  const send = () => {
    if (!text.trim() || busy) return;
    sendChat(chat.id, text);
    setText("");
  };

  return (
    <>
      <div className="ac-scroll" ref={scroller}>
        {chat.items.length === 0
          ? empty ?? <div className="ac-empty"><span className="ac-empty-icon"><Sparkles size={20} /></span><h3>{t("agents.chatEmptyTitle")}</h3></div>
          : turns(chat.items).map((turn, i, all) => (
              <div key={i} className="ac-turn">
                {turn.user !== undefined && <div className="ac-msg user"><Message text={turn.user} /></div>}
                {(turn.reply.length > 0 || (busy && i === all.length - 1)) && (
                  <div className="ac-reply">
                    <div className="ac-who"><AgentAvatar agent={agent} size={22} />{agent.name}
                      {chat.accountName && <span className="ac-who-acc">{chat.accountName}</span>}</div>
                    {turn.reply.map((it, j) =>
                      it.role === "agent" ? <div key={j} className="ac-msg agent"><Message text={it.text} /></div>
                      : it.role === "tools" ? <div key={j} className="ac-tools"><Wrench size={11} /> {toolLine(it.names)}</div>
                      : it.role === "memory" ? <div key={j} className="ac-memory"><Brain size={12} /> {t("agents.remembered")}: {it.text}</div>
                      : <div key={j} className="ac-msg error">{(it as { text: string }).text}</div>)}
                    {busy && i === all.length - 1 && <div className="ac-thinking"><span /><span /><span /></div>}
                  </div>
                )}
              </div>
            ))}
      </div>

      <div className="ac-compose">
        <textarea ref={area} rows={2} value={text} spellCheck={false}
          placeholder={chat.items.length ? t("agents.reply") : t("agents.askAgent", { name: agent.name })}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => { if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) { e.preventDefault(); send(); } }} />
        <div className="ac-compose-bar">
          <Pill icon={Cpu} label={t("agents.model")} value={chat.model ?? ""} onChange={(v) => setChatModel(chat.id, v)} disabled={busy}>
            <option value="">{t("agents.modelDefault")}</option>
            {(MODELS[kind] ?? []).map((m) => <option key={m} value={m}>{m}</option>)}
            {chat.model && !(MODELS[kind] ?? []).includes(chat.model) && <option value={chat.model}>{chat.model}</option>}
          </Pill>
          <span className="ac-hint">{t("agents.enterHint")}</span>
          <span className="spacer" />
          {busy
            ? <button className="ac-send stop" title={t("agents.stop")} aria-label={t("agents.stop")} onClick={() => stopChat(chat.id)}><Square size={12} /></button>
            : <button className="ac-send" title={t("agents.send")} aria-label={t("agents.send")} disabled={!text.trim()} onClick={send}><ArrowUp size={16} /></button>}
        </div>
      </div>
    </>
  );
}

