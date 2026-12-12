import { useEffect, useRef, useState } from "react";
import type { KeyboardEvent, PointerEvent, ReactNode } from "react";
import { useT } from "../i18n";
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
export function BrowserSplit({ chatId, shown, onClose, children }: { chatId: string; shown: boolean; onClose: () => void; children: ReactNode }) {
  const t = useT();
  const row = useRef<HTMLDivElement>(null);
  const [total, setTotal] = useState(0);
  const [wanted, setWanted] = useState(storedWidth);
  const dragging = useRef(false);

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
  const remember = (w: number) => { setWanted(w); try { localStorage.setItem(WIDTH_KEY, String(Math.round(w))); } catch { /* full: keep for now */ } };
  const onPointerDown = (e: PointerEvent) => { dragging.current = true; e.currentTarget.setPointerCapture(e.pointerId); e.preventDefault(); };
  /** The width the pointer asks for: the pane runs from the pointer to the right edge of the row. */
  const dragged = (e: PointerEvent) => paneLayout(total - SEP, row.current!.getBoundingClientRect().right - e.clientX).width;
  const onPointerMove = (e: PointerEvent) => { if (dragging.current && row.current) setWanted(dragged(e)); };
  const onPointerUp = (e: PointerEvent) => {
    if (!dragging.current || !row.current) return;
    dragging.current = false;
    try { e.currentTarget.releasePointerCapture(e.pointerId); } catch { /* already released */ }
    remember(dragged(e));
  };
  const onKeyDown = (e: KeyboardEvent) => {
    const next = paneWidthAfterKey(e.key, width, total - SEP);
    if (next === null) return;
    e.preventDefault();
    remember(next);
  };

  return (
    <div className="agv-split" ref={row}>
      <div className="agv-thread" style={{ minWidth: shown && !covers ? THREAD_MIN : 0 }}>{children}</div>
      {shown && (
        <>
          {!covers && (
            <div className="agv-sep" role="separator" aria-orientation="vertical" aria-label={t("browser.resize")} tabIndex={0}
              aria-valuemin={PANE_MIN} aria-valuemax={Math.max(PANE_MIN, total - SEP - THREAD_MIN)} aria-valuenow={Math.round(width)}
              onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={onPointerUp} onPointerCancel={onPointerUp} onKeyDown={onKeyDown} />
          )}
          <aside className={`agv-browser${covers ? " covers" : ""}`} style={covers ? undefined : { width }} aria-label={t("browser.title")}>
            <BrowserPane chatId={chatId} onClose={onClose} />
          </aside>
        </>
      )}
    </div>
  );
}
