import { useEffect, useRef, useState, type MouseEvent } from "react";
import { AppWindow, Globe } from "lucide-react";
import { api } from "../api";
import { useT } from "../i18n";
import { keysAnswer, pageText } from "./approvalState";
import { bringIntoView, readNow, readOn, seenNow } from "./boxVisible";
import { ANSWER_MAX, CLOSE_FROM, dialogKey, dialogText, mouseAnswer, type PageDialog } from "./browserDialog";
import "./ApprovalBox.css";
import "./BrowserPane.css";

/** A page's alert, confirm or prompt, above its picture: the page stands still until the user answers.
 *  Only the user can; keys count by the rule of the approval box (the whole card in view for a second,
 *  and for OK its text read to the end). What is typed for a prompt lives in this card only and goes to
 *  the page alone. Give it the dialog's number as key: each dialog is a new card. */
export function DialogBox({ item }: { item: PageDialog }) {
  const t = useT();
  const box = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const [text, setText] = useState(item.preset);
  const [sending, setSending] = useState(false);
  const [error, setError] = useState("");
  const isPrompt = item.kind === "prompt";

  // since when: the card is seen at all, seen whole, and its text was read to the end
  const shownSince = useRef<number | null>(null);
  const seenSince = useRef<number | null>(null);
  const readSince = useRef<number | null>(null);
  const read = useRef<string | null>(null);
  const [visible, setVisible] = useState(false);
  const look = () => {
    const seen = box.current ? seenNow(box.current) : "no";
    const now = Date.now();
    shownSince.current = seen === "no" ? null : shownSince.current ?? now;
    seenSince.current = seen === "whole" ? seenSince.current ?? now : null;
    if (seen === "whole" && box.current) read.current = readNow(box.current, read.current, false);
    readSince.current = seen === "whole" && read.current ? readSince.current ?? now : null;
    setVisible(seen !== "no");
    return seen;
  };
  useEffect(() => {
    look();
    const i = window.setInterval(look, 200);
    window.addEventListener("focus", look);
    window.addEventListener("blur", look);
    document.addEventListener("visibilitychange", look);
    return () => {
      window.clearInterval(i);
      window.removeEventListener("focus", look);
      window.removeEventListener("blur", look);
      document.removeEventListener("visibilitychange", look);
    };
  }, []);
  // it takes the focus when it is seen, never out of a field the user is typing in (the page's own field is disabled now)
  useEffect(() => {
    if (!visible) return;
    const at = document.activeElement;
    if (!at || !at.matches("input:enabled, textarea:enabled, [contenteditable=true]")) (field.current ?? box.current)?.focus({ preventScroll: true });
  }, [visible]);

  const answer = (how: "ok" | "cancel" | "close") => {
    if (sending) return;
    setSending(true);
    setError("");
    // the card goes with `browser-dialog-closed`
    api.browserDialogAnswer(item.chatId, item.dialog, how, how === "ok" && isPrompt ? text : undefined)
      .catch((err) => { setSending(false); setError(pageText(String(err))); });
  };
  const byKey = (how: "ok" | "cancel" | "close") => {
    const seen = look();
    if (seen === "part" && box.current) { bringIntoView(box.current); look(); return; }
    if (how === "ok" && seen === "whole" && box.current && !read.current) { readOn(box.current); look(); return; }
    if (keysAnswer((how === "ok" ? readSince : seenSince).current, Date.now())) answer(how);
  };
  // Enter or Space on a button is a click with detail 0
  const onClick = (how: "ok" | "cancel" | "close") => (e: MouseEvent) => {
    if (e.detail === 0) byKey(how);
    else if (mouseAnswer(shownSince.current, Date.now())) answer(how);
    // too early: the half second starts again, so steady clicking never answers
    else shownSince.current = Date.now();
  };

  const title = t(`browser.dialog_${item.kind}`);
  return (
    <div ref={box} className="apv dlg" tabIndex={-1} role="alertdialog" aria-label={title}
      onKeyDown={(e) => {
        const at = e.target === e.currentTarget ? "box" : e.target instanceof HTMLInputElement ? "field" : "button";
        const act = dialogKey({ key: e.key, shiftKey: e.shiftKey, repeat: e.repeat, composing: e.nativeEvent.isComposing || e.keyCode === 229, at });
        if (!act) return;
        e.stopPropagation();
        if (act === "ime") return;
        e.preventDefault();
        if (act === "ok" || act === "cancel") byKey(act);
      }}>
      <div className="apv-head"><AppWindow size={13} /><span>{title}</span></div>
      <div className="apv-where apv-page"><span className="apv-pagehost">{pageText(item.host) || t("browser.dialogNoHost")}</span></div>
      {/* the page's words: plain text, whole, with its own scroll bar */}
      <pre className="apv-code" tabIndex={0} aria-label={t("browser.dialogText")}>{dialogText(item.text)}</pre>
      {item.cut && <div className="apv-note">{t("browser.dialogCut")}</div>}
      {isPrompt && <>
        <input ref={field} className="apv-input dlg-field" value={text} maxLength={ANSWER_MAX} spellCheck={false} autoComplete="off" autoCorrect="off" autoCapitalize="off"
          aria-label={t("browser.dialogField")} placeholder={t("browser.dialogField")} onChange={(e) => setText(e.target.value)} />
        <div className="apv-note">{t("browser.dialogFieldHint")}</div>
      </>}
      {error && <div className="hb-error" role="alert">{error}</div>}
      <div className="apv-row">
        {item.row >= CLOSE_FROM && <button className="btn sm ghost" disabled={sending} onClick={onClick("close")}>{t("browser.dialogClosePage")}</button>}
        <span className="apv-acts">
          {item.kind !== "alert" && <button className="btn sm ghost" disabled={sending} onClick={onClick("cancel")} title="Esc">{t("browser.cancel")}</button>}
          <button className="btn sm primary" disabled={sending} onClick={onClick("ok")} title="Enter">{t("browser.dialogOk")}</button>
        </span>
      </div>
    </div>
  );
}

/** In the thread while the chat's browser is not on screen: where the answer is given. */
export function DialogNotice({ item, onOpenBrowser }: { item: PageDialog; onOpenBrowser?: () => void }) {
  const t = useT();
  return (
    <div className="apv" role="group" aria-label={t("browser.dialogWaits")}>
      <div className="apv-head"><AppWindow size={13} /><span>{t("browser.dialogWaits")}</span></div>
      <div className="apv-where"><span className="apv-pagehost">{pageText(item.host) || t("browser.dialogNoHost")}</span></div>
      {onOpenBrowser && <div className="apv-row"><span className="apv-acts"><button className="btn sm primary" onClick={onOpenBrowser}><Globe size={13} />{t("browser.handoffOpen")}</button></span></div>}
    </div>
  );
}
