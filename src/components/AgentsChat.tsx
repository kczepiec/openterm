import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { ArrowUp, Brain, Check, SquareKanban, ChevronDown, ChevronRight, FileText, Folder, ImageIcon, Loader2, Paperclip, Sparkles, Square, Workflow, Wrench, X } from "lucide-react";
import { useT } from "../i18n";
import type { PermissionMode } from "./Providers";
import { splitFences, TextBlock } from "./AiPanel";
import { sendChat, stopChat, useBrowserUi, type Agent, type Chat, type ChatItem, type FlowItem, type Mood } from "./agentChat";
import { stageLine } from "./flowState";
import { AgentProposalBox, CardBox, PinnedCards } from "./BoardChat";
import { ApprovalBox } from "./ApprovalBox";
import { DialogNotice } from "./DialogBox";
import { HandoffBox } from "./HandoffBox";
import { toolLine } from "./toolLine";

export const MODES: { id: PermissionMode; label: string }[] = [
  { id: "auto", label: "agents.auto" },
  { id: "acceptEdits", label: "agents.edit" },
  { id: "default", label: "agents.askFirst" },
  { id: "plan", label: "agents.readOnly" },
  { id: "bypassPermissions", label: "agents.full" },
];

/** Models offered per CLI; "" keeps the account's default. Claude takes aliases for the latest version. */
export const MODELS: Record<string, string[]> = {
  claude: ["fable", "opus", "sonnet", "haiku"],
  codex: ["gpt-6.2-sol", "gpt-6.2-astra", "gpt-6.1-terra"],
};

/** A flow run's stages in one quiet line, "Plan → Do (2/3) → Check", the running one marked. */
function FlowLine({ item }: { item: FlowItem }) {
  const t = useT();
  const ended = item.status === "cancelled" || item.status === "stopped";
  return (
    <div className={`ac-flow ${item.status}`} title={stageLine(item)}>
      <Workflow size={12} className="ac-flow-icon" />
      {item.stages.map((s, i) => (
        <span key={s.nodeId} className="ac-stage-wrap">
          {i > 0 && <span className="ac-stage-sep" aria-hidden="true">→</span>}
          <span className={`ac-stage ${s.status}`}>
            {s.status === "running" && <Loader2 size={11} className="ac-spin" />}
            {s.name}{s.runNo > 1 && <span className="ac-stage-n"> ({s.runNo}/{s.limit})</span>}
          </span>
        </span>
      ))}
      {ended && <span className="ac-stage-end">· {t("agents.flowStopped")}</span>}
    </div>
  );
}

/** A Command or Condition node's result: folded to its name, opened on click. */
function StepItem({ name, text, ok }: { name: string; text: string; ok: boolean }) {
  const [open, setOpen] = useState(false);
  const Icon = ok ? Check : X;
  const first = text.trim().split("\n")[0];
  return (
    <div className={`ac-step${ok ? "" : " failed"}${open ? " open" : ""}`}>
      <button className="ac-step-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Icon size={12} className="ac-step-icon" />
        <span className="ac-step-name">{name}</span>
        {!open && first && <span className="ac-step-first">{first}</span>}
        <ChevronRight size={12} className="ac-step-chev" />
      </button>
      {open && <pre className="ac-step-out">{text.trim() || "—"}</pre>}
    </div>
  );
}

export function Message({ text }: { text: string }) {
  return <>{splitFences(text).map((s, i) => s.kind === "code"
    ? <pre key={i} className="ac-code"><code>{s.code}</code></pre>
    : <TextBlock key={i} text={s.text} />)}</>;
}

/** `at`: the item's index in the thread, for items that act on it later. */
type Shown = (ChatItem & { at?: number }) | { role: "tools"; names: string[] };

/** Splits the thread into turns: a user message, then everything the agent did in reply. Consecutive
 *  tool calls become one line. */
function turns(items: ChatItem[]) {
  const out: { user?: string; files?: string[]; reply: Shown[] }[] = [];
  for (const [at, it] of items.entries()) {
    if (it.role === "user") { out.push({ user: it.text, files: it.files, reply: [] }); continue; }
    if (!out.length) out.push({ reply: [] });
    const reply = out[out.length - 1].reply;
    const prev = reply[reply.length - 1];
    if (it.role === "tool" && prev?.role === "tools") prev.names.push(it.name);
    else reply.push(it.role === "tool" ? { role: "tools", names: [it.name] } : { ...it, at });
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
/** Small stable hash, so the same seed always draws the same mascot. */
function hash(s: string): number {
  let h = 2166136261;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 16777619);
  return h >>> 0;
}

const INK = "#15161b";

/** The agent's mascot: a little creature drawn from its seed, in its colour. */
export function AgentAvatar({ agent, size = 32, mood }: { agent: Pick<Agent, "id" | "name" | "color" | "avatarSeed">; size?: number; mood?: Mood }) {
  const seed = hash(agent.avatarSeed ?? agent.id);
  let h = seed;
  const pick = (n: number) => { const v = h % n; h = (Math.floor(h / n) ^ (h << 7)) >>> 0; return v; };
  const body = pick(4), top = pick(4), eyes = pick(4), mouth = pick(4), cheeks = pick(2);
  const c = agent.color;
  const shapes = [
    <circle key="b" cx="20" cy="23" r="12" fill={c} />,
    <rect key="b" x="8" y="11.5" width="24" height="23" rx="9" fill={c} />,
    <ellipse key="b" cx="20" cy="23.5" rx="10.5" ry="12.5" fill={c} />,
    <path key="b" d="M8 23a12 12 0 0 1 24 0v11l-4-2.6-4 2.6-4-2.6-4 2.6-4-2.6-4 2.6z" fill={c} />,
  ];
  const tops = [
    <g key="t"><path d="M20 12V5.5" stroke={c} strokeWidth="1.8" strokeLinecap="round" /><circle cx="20" cy="5" r="2.4" fill={c} /></g>,
    <g key="t" fill={c}><circle cx="11.5" cy="12.5" r="3.6" /><circle cx="28.5" cy="12.5" r="3.6" /></g>,
    <g key="t" fill={c}><path d="M20 12c-1-3.5-4-5-7-4.5 1 3.2 3.8 5 7 4.5z" /><path d="M20 12c1-3.5 4-5 7-4.5-1 3.2-3.8 5-7 4.5z" /></g>,
    <g key="t" fill={c}><path d="M12 14l-1.5-6 5.5 3.5z" /><path d="M28 14l1.5-6-5.5 3.5z" /></g>,
  ];
  const eyeSets = [
    <g key="e" fill={INK}><circle cx="15.5" cy="22" r="1.9" /><circle cx="24.5" cy="22" r="1.9" /></g>,
    <g key="e" fill={INK}><ellipse cx="15.5" cy="21.5" rx="1.6" ry="2.5" /><ellipse cx="24.5" cy="21.5" rx="1.6" ry="2.5" /></g>,
    <g key="e" stroke={INK} strokeWidth="1.6" strokeLinecap="round" fill="none"><path d="M13.5 22.5q2-2.4 4 0" /><path d="M22.5 22.5q2-2.4 4 0" /></g>,
    <g key="e"><circle cx="20" cy="21.5" r="4.4" fill="#fff" /><circle cx="20.6" cy="21.8" r="2.2" fill={INK} /></g>,
  ];
  const frown = <path key="m" d="M17.5 28.6q2.5-2 5 0" stroke={INK} strokeWidth="1.5" strokeLinecap="round" fill="none" />;
  const mouths = [
    <path key="m" d="M17.5 27.2q2.5 2.2 5 0" stroke={INK} strokeWidth="1.5" strokeLinecap="round" fill="none" />,
    <ellipse key="m" cx="20" cy="28" rx="1.4" ry="1.6" fill={INK} />,
    <path key="m" d="M18 27.8h4" stroke={INK} strokeWidth="1.5" strokeLinecap="round" />,
    null,
  ];
  return (
    // a delay from the seed keeps a list of mascots from moving in step
    <span className={`agv-avatar mascot${mood ? ` m-${mood}` : ""}`} style={{ width: size, height: size, background: `color-mix(in srgb, ${c} 18%, transparent)`, ["--m-delay" as string]: `-${(seed % 4000) / 1000}s` }}>
      <svg viewBox="0 0 40 40" width={size} height={size} aria-hidden="true">
        <g className="m-bob">
          <g className="m-top">{tops[top]}</g>
          {shapes[body]}
          {cheeks === 1 && <g fill="#fff" opacity=".28"><circle cx="12.5" cy="26" r="2" /><circle cx="27.5" cy="26" r="2" /></g>}
          <g className="m-eyes">{eyeSets[eyes]}</g>
          {mood === "error" ? frown : mouths[mouth]}
        </g>
      </svg>
    </span>
  );
}

const IMAGE = /\.(png|jpe?g|gif|webp|heic|tiff?|bmp)$/i;
const fileName = (p: string) => p.split("/").pop() ?? p;

function FileChip({ path, onRemove }: { path: string; onRemove?: () => void }) {
  const Icon = IMAGE.test(path) ? ImageIcon : FileText;
  // pasted files carry an 8-character prefix that keeps them apart on disk
  const name = fileName(path).replace(/^[0-9a-f]{8}-/, "");
  return (
    <span className="ac-file" title={path}>
      <Icon size={13} /><span>{name}</span>
      {onRemove && <button aria-label={`× ${name}`} onClick={onRemove}><X size={11} /></button>}
    </span>
  );
}

/** Pasted images get a name, as the clipboard often has none. */
const pastedName = (f: File, i: number) => f.name || `pasted-${i + 1}.${(f.type.split("/")[1] || "bin").replace("jpeg", "jpg")}`;

/** One conversation of an agent: messages and a composer. */
export function ThreadView({ chat, agent, busy, empty, pins = true, onOpenBrowser }: {
  chat: Chat; agent: Agent; busy: boolean; empty?: React.ReactNode; pins?: boolean;
  /** Shows the chat's browser; the handoff card offers it while the browser is not on screen. */
  onOpenBrowser?: () => void;
}) {
  const t = useT();
  const ui = useBrowserUi();
  const handoffs = ui.handoffs.filter((h) => h.chatId === chat.id);
  // a page's dialog is answered in the pane: while that is closed, the thread says so
  const dialog = ui.open.has(chat.id) ? undefined : ui.dialogs.find((d) => d.chatId === chat.id);
  const [text, setText] = useState("");
  const [files, setFiles] = useState<string[]>([]);
  const [fileError, setFileError] = useState("");
  const [dropping, setDropping] = useState(false);
  const scroller = useRef<HTMLDivElement>(null);
  const area = useRef<HTMLTextAreaElement>(null);
  const box = useRef<HTMLDivElement>(null);
  const add = (paths: string[]) => setFiles((f) => [...f, ...paths.filter((p) => !f.includes(p))]);

  const savePasted = async (list: File[]) => {
    try {
      const paths = await Promise.all(list.map(async (f, i) =>
        invoke<string>("agent_attach_save", { name: pastedName(f, i), data: Array.from(new Uint8Array(await f.arrayBuffer())) })));
      add(paths); setFileError("");
    } catch (e) { setFileError(String(e)); }
  };
  const browse = async () => {
    const picked = await openDialog({ multiple: true, directory: false });
    if (Array.isArray(picked)) add(picked); else if (typeof picked === "string") add([picked]);
  };

  // files dropped from Finder arrive as paths; only the thread under the pointer takes them
  useEffect(() => {
    let off: (() => void) | undefined;
    let dead = false;
    const inside = (x: number, y: number) => {
      const r = box.current?.getBoundingClientRect();
      const s = window.devicePixelRatio || 1;
      return !!r && r.width > 0 && x / s >= r.left && x / s <= r.right && y / s >= r.top && y / s <= r.bottom;
    };
    getCurrentWebview().onDragDropEvent((ev) => {
      const p = ev.payload;
      if (p.type === "leave") setDropping(false);
      else if (p.type === "enter" || p.type === "over") setDropping(inside(p.position.x, p.position.y));
      else if (p.type === "drop") { setDropping(false); if (inside(p.position.x, p.position.y)) add(p.paths); }
    }).then((u) => (dead ? u() : (off = u))).catch(() => {});
    return () => { dead = true; off?.(); };
  }, []);

  const count = chat.items.length + handoffs.length + (dialog ? 1 : 0);
  useEffect(() => { scroller.current?.scrollTo({ top: scroller.current.scrollHeight }); }, [count, chat.id]);
  useEffect(() => { area.current?.focus(); }, [chat.id]);

  const send = () => {
    if ((!text.trim() && !files.length) || busy) return;
    sendChat(chat.id, text, files);
    setText(""); setFiles([]); setFileError("");
  };

  return (
    <>
      {pins && <PinnedCards chat={chat} agent={agent} />}
      <div className="ac-scroll" ref={scroller}>
        {chat.items.length === 0
          ? empty ?? <div className="ac-empty"><span className="ac-empty-icon"><Sparkles size={20} /></span><h3>{t("agents.chatEmptyTitle")}</h3></div>
          : turns(chat.items).map((turn, i, all) => (
              <div key={i} className="ac-turn">
                {turn.files && turn.files.length > 0 && <div className="ac-files sent">{turn.files.map((f) => <FileChip key={f} path={f} />)}</div>}
                {turn.user && <div className="ac-msg user"><Message text={turn.user} /></div>}
                {(turn.reply.length > 0 || (busy && i === all.length - 1)) && (
                  <div className="ac-reply">
                    <div className="ac-who"><AgentAvatar agent={agent} size={22} mood={busy && i === all.length - 1 ? "working" : undefined} />{agent.name}
                      {chat.accountName && <span className="ac-who-acc">{chat.accountName}</span>}</div>
                    {turn.reply.map((it, j) =>
                      it.role === "agent" ? (it.node
                        ? <div key={j} className="ac-node-answer"><span className="ac-node">{it.node}</span><div className="ac-msg agent"><Message text={it.text} /></div></div>
                        : <div key={j} className="ac-msg agent"><Message text={it.text} /></div>)
                      : it.role === "flow" ? <FlowLine key={j} item={it} />
                      : it.role === "step" ? <StepItem key={j} name={it.name} text={it.text} ok={it.ok} />
                      : it.role === "tools" ? <div key={j} className="ac-tools"><Wrench size={12} /><span>{toolLine(it.names)}</span></div>
                      : it.role === "memory" ? <div key={j} className="ac-memory"><Brain size={12} /> {t("agents.remembered")}: {it.text}</div>
                      : it.role === "board" ? <div key={j} className="ac-memory"><SquareKanban size={12} /> {t("board.note")}: {it.text}</div>
                      : it.role === "card" ? <CardBox key={j} item={it} chatId={chat.id} index={it.at ?? -1} />
                      : it.role === "agent-proposal" ? <AgentProposalBox key={it.id} item={it} chatId={chat.id} />
                      : it.role === "approval" ? <ApprovalBox key={it.request} item={it} chatId={chat.id} />
                      : <div key={j} className="ac-msg error">{(it as { text: string }).text}</div>)}
                    {busy && i === all.length - 1 && <div className="ac-thinking"><span /><span /><span /></div>}
                  </div>
                )}
              </div>
            ))}
        {handoffs.map((h) => <HandoffBox key={h.request} item={h} paneOpen={ui.open.has(chat.id)} onOpenBrowser={onOpenBrowser} />)}
        {dialog && <DialogNotice item={dialog} onOpenBrowser={onOpenBrowser} />}
      </div>

      <div className={`ac-compose${dropping ? " drop" : ""}`} ref={box}>
        {files.length > 0 && <div className="ac-files">{files.map((f) => <FileChip key={f} path={f} onRemove={() => setFiles(files.filter((x) => x !== f))} />)}</div>}
        <textarea ref={area} rows={2} value={text} spellCheck={false}
          placeholder={chat.items.length ? t("agents.reply") : t("agents.askAgent", { name: agent.name })}
          onChange={(e) => setText(e.target.value)}
          onPaste={(e) => { const list = Array.from(e.clipboardData.files); if (list.length) { e.preventDefault(); void savePasted(list); } }}
          onKeyDown={(e) => { if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) { e.preventDefault(); send(); } }} />
        {fileError && <p className="ag-error ac-file-error">{fileError}</p>}
        <div className="ac-compose-bar">
          <button className="icon-btn sm ghost" title={t("agents.attach")} aria-label={t("agents.attach")} onClick={browse}><Paperclip size={14} /></button>
          <span className="ac-hint">{t("agents.enterHint")}</span>
          <span className="spacer" />
          {busy
            ? <button className="ac-send stop" title={t("agents.stop")} aria-label={t("agents.stop")} onClick={() => stopChat(chat.id)}><Square size={12} /></button>
            : <button className="ac-send" title={t("agents.send")} aria-label={t("agents.send")} disabled={!text.trim() && !files.length} onClick={send}><ArrowUp size={16} /></button>}
        </div>
      </div>
    </>
  );
}

