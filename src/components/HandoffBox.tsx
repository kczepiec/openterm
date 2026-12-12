import { useState } from "react";
import { Check, Globe, Hand } from "lucide-react";
import { useT } from "../i18n";
import { finishHandoff } from "./agentChat";
import { pageText } from "./approvalState";
import type { Handoff } from "./browserHandoff";
import "./ApprovalBox.css";
import "./BrowserPane.css";

/** The agent asks the user to take over the browser (to log in, solve a check). Like an approval it sits
 *  at the end of the thread. Done gives the browser back and sends the note, if any, to the agent. */
export function HandoffBox({ item, paneOpen, onOpenBrowser }: { item: Handoff; paneOpen: boolean; onOpenBrowser?: () => void }) {
  const t = useT();
  const [note, setNote] = useState("");
  return (
    <div className="apv hb" role="group" aria-label={t("browser.handoffTitle")}>
      <div className="apv-head"><Hand size={13} /><span>{t("browser.handoffTitle")}</span></div>
      {/* the agent's words, quoted, as plain text */}
      <p className="hb-reason">{t("browser.handoffReason", { reason: pageText(item.reason) })}</p>
      <textarea className="apv-input hb-note" rows={2} value={note} spellCheck={false} placeholder={t("browser.handoffNote")} aria-label={t("browser.handoffNote")}
        onChange={(e) => setNote(e.target.value)} />
      <div className="apv-note">{t("browser.handoffNoteHint")}</div>
      <div className="apv-row">
        {!paneOpen && onOpenBrowser && <button className="btn sm ghost" onClick={onOpenBrowser}><Globe size={13} />{t("browser.handoffOpen")}</button>}
        <span className="apv-acts"><button className="btn sm primary" onClick={() => finishHandoff(item.request, note)}><Check size={13} />{t("browser.done")}</button></span>
      </div>
    </div>
  );
}
