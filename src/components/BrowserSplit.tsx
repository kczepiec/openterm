import { useEffect, useRef, useState } from "react";
import { ArrowLeft } from "lucide-react";
import type { KeyboardEvent, PointerEvent, ReactNode } from "react";
import { useT } from "../i18n";
import { setPaneCovers } from "./agentChat";
import { BrowserPane } from "./BrowserPane";
import { PANE_MIN, THREAD_MIN, paneLayout, paneWidthAfterKey } from "./browserHandoff";

const WIDTH_KEY = "openterm.browser.width";
const DEFAULT_WIDTH = 480;
/** The separator's own width in the row (12 px less its 1 px margins). */
const SEP = 10;

const storedWidth = () => {
  const n = Number(localStorage.getItem(WIDTH_KEY));
  return Number.isFinite(n) && n >= PANE_MIN ? n : DEFAULT_WIDTH;
};

/** The thread, and the chat's browser beside it when `shown`. The pane is at least 360 px wide and the
 *  thread keeps at least 420 px; in a row too narrow for both the pane covers the thread, and its close
 *  button is the way back. The width is dragged or set with the arrow keys, and remembered. */
export function BrowserSplit({ chatId, shown, waiting, onClose, children }: {
  chatId: string; shown: boolean;
  /** An approval, question or handoff of this chat is open: the pane covering the thread says so. */
  waiting: boolean; onClose: () => void; children: ReactNode;
}) {
  const t = useT();
  const row = useRef<HTMLDivElement>(null);
  const [total, setTotal] = useState(0);
  const [wanted, setWanted] = useState(storedWidth);
  const dragging = useRef(false);
  /** Where on the separator the pointer took hold, so a plain click moves nothing. */
  const grab = useRef(0);
  const thread = useRef<HTMLDivElement>(null);
  const pane = useRef<HTMLElement>(null);

  useEffect(() => {
    const el = row.current;
    if (!el) return;
    const measure = () => setTotal(el.getBoundingClientRect().width);
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const { width, covers } = paneLayout(total - SEP, wanted);
  const widthNow = useRef(width);
  widthNow.current = width;
  useEffect(() => { setPaneCovers(covers); }, [covers]);
  // the pane covers the thread: the way in is the pane
  useEffect(() => { if (shown && covers) pane.current?.focus({ preventScroll: true }); }, [shown, covers, chatId]);
  const close = () => {
    onClose();
    // back to the thread: the message box has the focus again
    window.setTimeout(() => thread.current?.querySelector<HTMLTextAreaElement>(".ac-compose textarea")?.focus({ preventScroll: true }), 0);
  };
  const remember = (w: number) => { setWanted(w); try { localStorage.setItem(WIDTH_KEY, String(Math.round(w))); } catch { /* full: keep for now */ } };
  const onPointerDown = (e: PointerEvent) => {
    if (!row.current) return;
    grab.current = row.current.getBoundingClientRect().right - e.clientX - widthNow.current;
    dragging.current = true;
    e.currentTarget.setPointerCapture(e.pointerId);
    e.preventDefault();
  };
  /** The width the pointer asks for: the pane runs from the pointer to the right edge of the row, less where it was grabbed. */
  const dragged = (e: PointerEvent) => paneLayout(total - SEP, row.current!.getBoundingClientRect().right - e.clientX - grab.current).width;
  const onPointerMove = (e: PointerEvent) => { if (dragging.current && row.current) setWanted(dragged(e)); };
  const onPointerUp = (e: PointerEvent) => {
    if (!dragging.current || !row.current) return;
    dragging.current = false;
    try { e.currentTarget.releasePointerCapture(e.pointerId); } catch { /* already released */ }
    remember(dragged(e));
  };
  // the pointer was taken away (a system gesture): the width it had reached stays
  const onPointerCancel = () => { if (!dragging.current) return; dragging.current = false; remember(widthNow.current); };
  const onKeyDown = (e: KeyboardEvent) => {
    const next = paneWidthAfterKey(e.key, width, total - SEP);
    if (next === null) return;
    e.preventDefault();
    remember(next);
  };

  return (
    <div className="agv-split" ref={row}>
      <div className="agv-thread" ref={thread} inert={shown && covers} style={{ minWidth: shown && !covers ? THREAD_MIN : 0 }}>{children}</div>
      {shown && (
        <>
          {!covers && (
            <div className="agv-sep" role="separator" aria-orientation="vertical" aria-label={t("browser.resize")} tabIndex={0}
              aria-valuemin={PANE_MIN} aria-valuemax={Math.max(PANE_MIN, total - SEP - THREAD_MIN)} aria-valuenow={Math.round(width)}
              onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={onPointerUp} onPointerCancel={onPointerCancel} onKeyDown={onKeyDown} />
          )}
          <aside ref={pane} tabIndex={-1} className={`agv-browser${covers ? " covers" : ""}${covers && waiting ? " waits" : ""}`} style={covers ? undefined : { width }} aria-label={t("browser.title")}>
            {covers && waiting && <button className="bs-wait" onClick={close}><ArrowLeft size={13} />{t("browser.waitingForYou")}</button>}
            <BrowserPane chatId={chatId} onClose={close} />
          </aside>
        </>
      )}
    </div>
  );
}
