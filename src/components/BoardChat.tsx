import { useState } from "react";
import { Bot, Check, ChevronDown, CircleCheck, CircleDashed, CircleX, Folder, Loader2, MoveRight, Pin, Plus, ShieldCheck, SquareKanban, Wand2, X, ShieldQuestion } from "lucide-react";
import { useT } from "../i18n";
import { AgentAvatar, MODES } from "./AgentsChat";
import { answerAgentProposal, answerProposal, threadStatus, useAgents, type Agent, type AgentProposalItem, type Card, type CardItem, type Chat } from "./agentChat";
import "./BoardChat.css";

const STATUS_ICON = { waiting: ShieldQuestion, running: Loader2, queued: CircleDashed, done: CircleCheck, failed: CircleX, idle: CircleDashed };
const basename = (p: string) => p.split("/").filter(Boolean).pop() ?? p;

/** The card's live state: column, who it is for, its task. Shared by the chat box and the pinned strip. */
function Facts({ card, agents, chats, brief }: { card: Card; agents: Agent[]; chats: Chat[]; brief?: boolean }) {
  const t = useT();
  const who = agents.find((a) => a.id === card.agentId);
  const thread = card.thread ? chats.find((c) => c.id === card.thread) : undefined;
  const st = thread ? threadStatus(thread) : null;
  const Icon = st && (st === "waiting" || st === "running" || st === "queued" || st === "failed") ? STATUS_ICON[st] : null;
  return (
    <span className="bc-facts">
      {!brief && <span className={`bc-col bv-tone ${card.column}`}><i className="bv-dot" />{t(`board.col_${card.column}`)}</span>}
      {who && !brief && <span className="bc-fact"><AgentAvatar agent={who} size={15} />{who.name}</span>}
      {card.project && <span className="bc-fact"><Folder size={11} />{basename(card.project)}</span>}
      {Icon && <span className={`bc-st ${st}`}><Icon size={11} />{t(`agents.st_${st}`)}</span>}
    </span>
  );
}

/** A board card in an agent's reply: a proposal to answer, or a card the agent took or moved. */
export function CardBox({ item, chatId, index }: { item: CardItem; chatId: string; index: number }) {
  const t = useT();
  const { agents, chats, cards } = useAgents();
  const card = item.cardId ? cards.find((c) => c.id === item.cardId) : undefined;
  const pending = item.act === "propose" && !item.state;
  const skipped = item.state === "skipped";
  const head = item.act === "take" ? { icon: <SquareKanban size={12} />, text: t("board.chatTook") }
    : item.act === "move" ? { icon: <MoveRight size={12} />, text: t("board.chatMoved", { to: t(`board.col_${item.to ?? "todo"}`) }) }
    : item.state === "added" ? { icon: <Check size={12} />, text: t("board.chatAdded") }
    : skipped ? { icon: <X size={12} />, text: t("board.chatSkipped") }
    : { icon: <Plus size={12} />, text: t("board.chatProposes") };
  // a proposal shows what it would be; a card on the board shows what it is now
  const shown: Card | undefined = card ?? (pending || skipped
    ? { id: "", title: item.title, body: item.body ?? "", column: "todo", agentId: item.agentId, project: item.project, by: "", created: 0, updated: 0 }
    : undefined);
  return (
    <div className={`bc-box${pending ? " ask" : ""}${skipped ? " off" : ""}`}>
      <div className="bc-head">{head.icon}<span>{head.text}</span>{card && <span className="bc-id">#{card.id}</span>}</div>
      <div className="bc-title">{shown?.title ?? item.title}</div>
      {shown?.body && <div className="bc-body">{shown.body}</div>}
      {shown && !skipped && <Facts card={shown} agents={agents} chats={chats} />}
      {!shown && <span className="bc-gone">{t("board.chatGone")}</span>}
      {pending && (
        <div className="bc-ask">
          <span className="bc-q">{t("board.chatAsk")}</span>
          <button className="btn sm ghost" onClick={() => answerProposal(chatId, index, false)}>{t("board.chatSkip")}</button>
          <button className="btn sm primary" onClick={() => answerProposal(chatId, index, true)}><Plus size={13} />{t("board.chatAdd")}</button>
        </div>
      )}
    </div>
  );
}

/** Lines of a proposed agent's instructions shown before "Show all". */
const FOLDED_LINES = 3;

/** An agent an agent proposes (agent_propose): nothing exists until the user adds it. Same box as a card proposal. */
export function AgentProposalBox({ item, chatId, index }: { item: AgentProposalItem; chatId: string; index: number }) {
  const t = useT();
  const { agents, library } = useAgents();
  const [open, setOpen] = useState(false);
  const pending = !item.state;
  const skipped = item.state === "skipped";
  const made = item.agentId ? agents.find((a) => a.id === item.agentId) : undefined;
  const head = item.state === "added" ? { icon: <Check size={12} />, text: t("board.agentAdded") }
    : skipped ? { icon: <X size={12} />, text: t("board.chatSkipped") }
    : { icon: <Bot size={12} />, text: t("board.agentProposes") };
  const lines = item.instructions.split("\n");
  const long = lines.length > FOLDED_LINES || item.instructions.length > 280;
  const mode = MODES.find((m) => m.id === item.mode);
  const skills = (item.skills ?? []).map((s) => library.find((x) => x.slug === s)?.name ?? s);
  return (
    <div className={`bc-box${pending ? " ask" : ""}${skipped ? " off" : ""}`}>
      <div className="bc-head">{head.icon}<span>{head.text}</span></div>
      <div className="bc-title bc-agent-name">{made && <AgentAvatar agent={made} size={18} />}{item.name}</div>
      {item.description && <div className="bc-body">{item.description}</div>}
      {!skipped && (
        <span className="bc-facts">
          <span className="bc-fact"><ShieldCheck size={11} />{mode ? t(mode.label) : item.mode}</span>
          {skills.map((s) => <span key={s} className="bc-fact"><Wand2 size={11} />{s}</span>)}
        </span>
      )}
      {!skipped && (item.instructions
        ? <div className="bc-instr">
            <div className={`bc-instr-text${open ? "" : " folded"}`}>{item.instructions}</div>
            {long && (
              <button className="bc-instr-toggle" aria-expanded={open} onClick={() => setOpen(!open)}>
                <ChevronDown size={12} className={open ? "up" : ""} />{t(open ? "board.agentLess" : "board.agentMore")}
              </button>
            )}
          </div>
        : <span className="bc-gone">{t("board.agentNoInstructions")}</span>)}
      {pending && (
        <div className="bc-ask">
          <span className="bc-q">{t("board.agentAsk")}</span>
          <button className="btn sm ghost" onClick={() => answerAgentProposal(chatId, index, false)}>{t("board.chatSkip")}</button>
          <button className="btn sm primary" onClick={() => answerAgentProposal(chatId, index, true)}><Plus size={13} />{t("board.chatAdd")}</button>
        </div>
      )}
    </div>
  );
}

/** Cards pinned above a thread: the card a task thread works on, otherwise the agent's cards in progress. */
export function PinnedCards({ chat, agent }: { chat: Chat; agent: Agent }) {
  const t = useT();
  const { agents, chats, cards } = useAgents();
  const own = cards.find((c) => c.thread === chat.id);
  const list = own ? [own] : cards.filter((c) => c.agentId === agent.id && c.column === "doing").sort((p, q) => q.updated - p.updated);
  if (!list.length) return null;
  return (
    <div className="bc-pins">
      {list.slice(0, 3).map((c) => (
        <div key={c.id} className="bc-pin">
          <Pin size={12} className="bc-pin-icon" />
          <span className="bc-pin-title" title={c.title}>{c.title}</span>
          <Facts brief card={c} agents={agents} chats={chats} />
        </div>
      ))}
      {list.length > 3 && <span className="bc-more">{t("board.chatMore", { n: list.length - 3 })}</span>}
    </div>
  );
}
