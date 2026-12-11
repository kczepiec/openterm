import { Check, CircleCheck, CircleDashed, CircleX, Folder, Loader2, MoveRight, Pin, Plus, SquareKanban, X, ShieldQuestion } from "lucide-react";
import { useT } from "../i18n";
import { AgentAvatar } from "./AgentsChat";
import { answerProposal, threadStatus, useAgents, type Agent, type Card, type CardItem, type Chat } from "./agentChat";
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
