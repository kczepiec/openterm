import { useState } from "react";
import { Check, CircleHelp, MessageSquareText, SkipForward, X } from "lucide-react";
import { useT } from "../i18n";
import { answerApproval, isHeld, type ApprovalItem } from "./agentChat";
import { askAnswers, askQuestions, emptyPick, SKIPPED, type AskPick, type AskQuestion } from "./approvalState";
import "./ApprovalBox.css";

/** One question: an option button each, the user's own words, or Skip. `instant`: a click answers at once. */
function Block({ q, pick, set, instant, onSend }: { q: AskQuestion; pick: AskPick; set: (p: AskPick) => void; instant: boolean; onSend: (p: AskPick) => void }) {
  const t = useT();
  const [other, setOther] = useState(false);
  const choose = (label: string) => {
    if (q.multiSelect) {
      const picked = pick.picked.includes(label) ? pick.picked.filter((l) => l !== label) : [...pick.picked, label];
      set({ ...pick, picked, skipped: false });
    } else {
      const next = { picked: [label], other: "", skipped: false };
      set(next);
      setOther(false);
      if (instant) onSend(next);
    }
  };
  return (
    <div className="ask-q">
      <div className="ask-qhead">
        {q.header && <span className="ask-tag">{q.header}</span>}
        <span className="ask-text">{q.question}</span>
      </div>
      {q.multiSelect && <div className="ask-hint">{t("agents.askPickHint")}</div>}
      <div className="ask-opts" role={q.multiSelect ? "group" : "radiogroup"} aria-label={q.question}>
        {q.options.map((o) => {
          const on = pick.picked.includes(o.label) && !pick.skipped;
          return (
            <button key={o.label} className={`ask-opt${on ? " on" : ""}`} role={q.multiSelect ? "checkbox" : "radio"} aria-checked={on} onClick={() => choose(o.label)}>
              <span className="ask-mark">{on && <Check size={11} />}</span>
              <span className="ask-label">{o.label}{o.description && <span className="ask-desc">{o.description}</span>}</span>
            </button>
          );
        })}
      </div>
      <div className="ask-row">
        {other ? (
          <input className="apv-input" autoFocus value={pick.other} placeholder={t("agents.askOtherPh")} maxLength={2000}
            onChange={(e) => set({ ...pick, other: e.target.value, picked: q.multiSelect ? pick.picked : [], skipped: false })}
            onKeyDown={(e) => {
              if (e.key === "Escape") { e.stopPropagation(); setOther(false); set({ ...pick, other: "" }); }
              if (e.key === "Enter" && instant && pick.other.trim()) { e.preventDefault(); onSend(pick); }
            }} />
        ) : (
          <button className="btn sm ghost" onClick={() => setOther(true)}><MessageSquareText size={13} />{t("agents.askOther")}</button>
        )}
        <span className="grow" />
        <button className={`btn sm ghost${pick.skipped ? " on" : ""}`} aria-pressed={pick.skipped}
          onClick={() => { const next = { ...emptyPick(), skipped: !pick.skipped }; set(next); setOther(false); if (instant && next.skipped) onSend(next); }}>
          <SkipForward size={13} />{t("agents.askSkip")}
        </button>
      </div>
    </div>
  );
}

/** An agent's AskUserQuestion in its thread: buttons for its options, one Send for several questions. */
export function QuestionBox({ item, chatId }: { item: ApprovalItem; chatId: string }) {
  const t = useT();
  const qs = askQuestions(item.input);
  const [picks, setPicks] = useState<AskPick[]>(() => qs.map(emptyPick));
  const send = (ps: AskPick[]) => {
    const answers = askAnswers(qs, ps);
    if (answers) answerApproval(chatId, item.request, "answered", { answers });
  };

  if (item.state !== "pending") {
    const stopped = item.state !== "answered";
    return (
      <div className={`ask done${stopped ? " stopped" : ""}`}>
        <div className="apv-head">
          {stopped ? <X size={13} /> : <Check size={13} />}<span>{stopped ? t("agents.apvStopped") : t("agents.askAnswered")}</span>
        </div>
        {qs.map((q) => {
          const a = item.answers?.[q.question];
          return (
            <div key={q.question} className="ask-done-row">
              <span className="ask-text">{q.question}</span>
              {a !== undefined && <span className={`ask-answer${a === SKIPPED ? " skipped" : ""}`}>{a === SKIPPED ? t("agents.askSkipped") : a}</span>}
            </div>
          );
        })}
      </div>
    );
  }

  // nothing to answer (a malformed question): the agent is told there is no answer
  if (!qs.length) return (
    <div className="ask"><div className="apv-row"><span className="grow" />
      <button className="btn sm ghost" onClick={() => answerApproval(chatId, item.request, "denied")}><SkipForward size={13} />{t("agents.askSkip")}</button></div></div>
  );
  if (isHeld(item.request)) return <div className="ask"><div className="apv-note">{t("agents.apvSlot")}</div></div>;
  // one plain question answers with one click; several, or picking more than one, need Send
  const instant = qs.length === 1 && !qs[0].multiSelect;
  const ready = askAnswers(qs, picks) !== null;
  return (
    <div className="ask" role="group" aria-label={t("agents.askTitle")}>
      <div className="apv-head"><CircleHelp size={13} /><span>{t("agents.askTitle")}</span></div>
      {qs.map((q, i) => (
        <Block key={q.question} q={q} pick={picks[i]} instant={instant}
          set={(p) => setPicks(picks.map((x, j) => (j === i ? p : x)))}
          onSend={(p) => send(picks.map((x, j) => (j === i ? p : x)))} />
      ))}
      {!instant && (
        <div className="apv-row">
          <span className="grow" />
          <button className="btn sm primary" disabled={!ready} onClick={() => send(picks)}>{t("agents.askSend")}</button>
        </div>
      )}
    </div>
  );
}
