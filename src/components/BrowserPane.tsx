import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { ClipboardEvent, CompositionEvent, FormEvent, KeyboardEvent, MouseEvent, PointerEvent } from "react";
import { listen } from "@tauri-apps/api/event";
import { ArrowLeft, ArrowRight, Bot, Hand, RotateCw, Undo2, User, X } from "lucide-react";
import { api, isMac, type BrowserControl } from "../api";
import { useT } from "../i18n";
import { approvalReset, useBrowserUi } from "./agentChat";
import { pageText } from "./approvalState";
import {
  InputQueue, PAGE, Presses, buttonName, clickCount, copyKey, createWatchChain, initialTab, inputText, isEscapeHatch, isNoBrowser, keyInput, keyUpOf,
  modifiers, pasteText, tabReduce, toPage, toPageClamped, urlShown, urlSubmit, wheelPixels, type CopyInput, type KeyInput, type Tab, type TabEvent,
} from "./browserPaneState";
import { strayPress } from "./browserDialog";
import { DialogBox } from "./DialogBox";
import "./BrowserPane.css";

type Frame = { chatId: string; seq: number; data: string };

/** The built-in browser's live picture, with the toolbar and the user's input. `chatId` "user" is the
 *  full-size view. A new chat gets a new pane (own state, watcher id and chain). */
export function BrowserPane(props: { chatId: string; userOnly?: boolean; onClose?: () => void }) {
  return <Pane key={props.chatId} {...props} />;
}

function Pane({ chatId, userOnly = false, onClose }: { chatId: string; userOnly?: boolean; onClose?: () => void }) {
  const t = useT();
  const surfaceRef = useRef<HTMLDivElement>(null);
  const imgRef = useRef<HTMLImageElement>(null);
  const keysRef = useRef<HTMLTextAreaElement>(null);
  const barRef = useRef<HTMLDivElement>(null);
  const tabRef = useRef<Tab>(initialTab(userOnly ? "user" : "agent"));
  const [tab, setTab] = useState<Tab>(tabRef.current);
  const [focused, setFocused] = useState(false);
  const [draft, setDraft] = useState<string | null>(null);
  const [goError, setGoError] = useState("");
  // a word about the last copy or paste, when it did not take everything
  const [note, setNote] = useState<"" | "pasteCut" | "copyCut" | "copyPassword" | "copyNothing">("");
  // the page's own dialog that waits for the user: the page takes no input until it is answered
  const dialog = useBrowserUi().dialogs.find((d) => d.chatId === chatId);

  const presses = useRef(new Presses()).current;
  const heldKeys = useRef(new Map<string, KeyInput>());
  const openRef = useRef<() => void>(() => {});
  // one id and one chain for the life of this pane, so a double mount ends with one watcher
  const watcher = useRef(crypto.randomUUID()).current;
  const chain = useRef(createWatchChain((on) => api.browserWatch(chatId, watcher, on), approvalReset)).current;
  const queue = useMemo(() => {
    const copy = async (i: CopyInput) => {
      const done = await api.browserCopy(chatId, i.cut);
      setNote(done === "part" ? "copyCut" : done === "password" ? "copyPassword" : done === "nothing" ? "copyNothing" : "");
    };
    return new InputQueue((input) => (input.kind === "copy" ? copy(input) : api.browserInput(chatId, input)));
  }, [chatId]);

  const control: BrowserControl = userOnly ? "user" : tab.control;
  const isUser = control === "user";
  const live = tab.phase === "live" && tab.hasFrame;
  const controlRef = useRef(control);
  const takes = live && !dialog;
  const takesRef = useRef(takes);
  controlRef.current = control;
  takesRef.current = takes;

  const dispatch = (e: TabEvent): Tab => { tabRef.current = tabReduce(tabRef.current, e); setTab(tabRef.current); return tabRef.current; };

  /** Lets go of held buttons and keys (focus lost, picture gone, pane closed); waiting presses are cancelled. */
  const releaseHeld = () => {
    for (const d of heldKeys.current.values()) queue.push(keyUpOf(d));
    heldKeys.current.clear();
    for (const r of presses.cancelAll()) queue.push(r);
  };

  // the tab, the picture and the events of this chat
  useEffect(() => {
    let dead = false;
    const offs: Array<() => void> = [];
    const on = <T,>(name: string, handler: (p: T) => void) => {
      void listen<T>(name, (e) => handler(e.payload)).then((off) => (dead ? off() : offs.push(off)));
    };
    const open = () => {
      const attempt = dispatch({ type: "start" }).attempt;
      api.browserOpen(chatId).then((info) => {
        if (!dead) dispatch({ type: "opened", attempt, control: info.control, url: info.url, title: info.title });
      }).catch((err) => { if (!dead) dispatch({ type: "failed", attempt, noBrowser: isNoBrowser(err) }); });
    };
    openRef.current = open;
    on<Frame>("browser-frame", (f) => {
      const img = imgRef.current;
      if (f.chatId !== chatId || !img) return;
      // confirm after the picture is drawn, also when it failed to decode
      const done = () => { void api.browserFrameDone(chatId, f.seq).catch(() => {}); };
      img.onload = done;
      img.onerror = done;
      img.src = `data:image/jpeg;base64,${f.data}`;
      dispatch({ type: "frame" });
    });
    on<{ chatId: string; url: string; title: string }>("browser-page", (p) => { if (p.chatId === chatId) dispatch({ type: "page", url: p.url, title: p.title }); });
    on<{ chatId: string; control: BrowserControl }>("browser-control", (p) => { if (p.chatId === chatId) dispatch({ type: "control", control: p.control }); });
    on<{ chatId: string }>("browser-gone", (p) => {
      if (p.chatId !== chatId) return;
      releaseHeld();
      const img = imgRef.current;
      if (img) { img.onload = null; img.onerror = null; img.removeAttribute("src"); }
      if (dispatch({ type: "gone" }).phase === "starting") open();
    });
    open();
    return () => {
      dead = true;
      offs.forEach((f) => f());
      releaseHeld();
      const img = imgRef.current;
      if (img) { img.onload = null; img.onerror = null; img.removeAttribute("src"); }
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [chatId]);

  // watch only while the pane is on screen and the window is visible
  useEffect(() => {
    const el = surfaceRef.current;
    let inView = false;
    const apply = () => chain.set(inView && document.visibilityState === "visible");
    const io = new IntersectionObserver((entries) => { inView = entries[entries.length - 1].isIntersecting; apply(); });
    if (el) io.observe(el);
    document.addEventListener("visibilitychange", apply);
    return () => { io.disconnect(); document.removeEventListener("visibilitychange", apply); chain.set(false); };
  }, [chain]);

  // the picture went away, or the page stands still at a dialog: nothing stays held
  useEffect(() => { if (!takes) releaseHeld(); /* eslint-disable-next-line react-hooks/exhaustive-deps */ }, [takes]);

  const closedAt = useRef<number | null>(null);
  const pressedAt = useRef<number | null>(null);
  const dialogNo = dialog?.dialog;
  useLayoutEffect(() => {
    if (dialogNo === undefined) return;
    return () => { closedAt.current = Date.now(); };
  }, [dialogNo]);

  // the note goes away after a few seconds
  useEffect(() => {
    if (!note) return;
    const id = window.setTimeout(() => setNote(""), 6000);
    return () => window.clearTimeout(id);
  }, [note]);

  const rect = () => surfaceRef.current!.getBoundingClientRect();

  // the wheel needs a non-passive listener to keep the page from scrolling OpenTerm
  useEffect(() => {
    const el = surfaceRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (!takesRef.current || controlRef.current !== "user") return;
      const pt = toPage(e.clientX, e.clientY, el.getBoundingClientRect(), PAGE);
      if (!pt) return;
      e.preventDefault();
      queue.push({ kind: "wheel", x: pt.x, y: pt.y, ...wheelPixels(e) });
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [queue]);

  const onMouseDown = async (e: MouseEvent) => {
    keysRef.current?.focus({ preventScroll: true });
    e.preventDefault();
    const button = buttonName(e.button);
    const pt = toPage(e.clientX, e.clientY, rect(), PAGE);
    if (!button || !pt || strayPress(e.detail, closedAt.current, pressedAt.current, Date.now())) return;
    pressedAt.current = Date.now();
    const h = presses.down(button, pt, clickCount(e.detail), modifiers(e));
    if (controlRef.current === "agent") {
      // take over first, then press; the pill follows the `browser-control` event
      try { await api.browserControl(chatId, "user"); } catch (err) { for (const i of presses.fail(h)) queue.push(i); setGoError(pageText(String(err))); return; }
    }
    for (const i of presses.ready(h)) queue.push(i);
  };
  const onMouseUp = (e: MouseEvent) => {
    const button = buttonName(e.button);
    if (!button) return;
    const pt = toPageClamped(e.clientX, e.clientY, rect(), PAGE);
    const r = pt && presses.up(button, pt, modifiers(e));
    if (r) queue.push(r);
  };
  const onMouseMove = (e: MouseEvent) => {
    if (controlRef.current !== "user") return;
    const button = presses.moveButton();
    if (button === null) return;
    const pt = button === "none" ? toPage(e.clientX, e.clientY, rect(), PAGE) : toPageClamped(e.clientX, e.clientY, rect(), PAGE);
    if (!pt) return;
    presses.track(pt);
    queue.push({ kind: "mouse", type: "mouseMoved", x: pt.x, y: pt.y, button, clickCount: 0, modifiers: modifiers(e) });
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    const ev = e.nativeEvent;
    if (isEscapeHatch(ev)) {
      e.preventDefault();
      e.stopPropagation();
      releaseHeld();
      barRef.current?.querySelector<HTMLElement>("button:not(:disabled), input")?.focus();
      return;
    }
    // Escape that ends a composition belongs to the IME: OpenTerm must not close a panel on it
    if (ev.key === "Escape" && (ev.isComposing || ev.keyCode === 229)) e.stopPropagation();
    if (controlRef.current !== "user") return;
    const k = copyKey(ev, isMac) ?? keyInput("keyDown", ev, isMac);
    if (!k) return;
    // the page's keys are not OpenTerm's: window listeners (a side panel closing on Escape) must not see them
    e.preventDefault();
    e.stopPropagation();
    setNote("");
    queue.push(k);
    if (k.kind === "copy") return;
    // with Cmd held WebKit sends no keyup for the letter, so the key is released at once
    if (k.modifiers & 4) queue.push(keyUpOf(k));
    else heldKeys.current.set(e.code, k);
  };
  const onKeyUp = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    const d = heldKeys.current.get(e.code);
    if (!d) return;
    e.preventDefault();
    e.stopPropagation();
    heldKeys.current.delete(e.code);
    queue.push(keyUpOf(d));
  };
  const onCompositionEnd = (e: CompositionEvent<HTMLTextAreaElement>) => {
    const text = pasteText(e.data).text;
    e.currentTarget.value = "";
    if (text && controlRef.current === "user") queue.push({ kind: "text", text });
  };
  // text no key event sent (emoji picker, dictation, accent popup, IME punctuation); composition is sent once, at its end.
  // An accent popup replaces the letter already sent, but the event says nothing about it: the accented letter is typed after it.
  const onInput = (e: FormEvent<HTMLTextAreaElement>) => {
    const ne = e.nativeEvent as InputEvent;
    const el = e.currentTarget;
    const text = controlRef.current === "user" ? inputText(ne.inputType, ne.isComposing, el.value) : null;
    if (!ne.isComposing) el.value = "";
    if (text) { setNote(""); queue.push({ kind: "text", text }); }
  };
  const onPaste = (e: ClipboardEvent<HTMLTextAreaElement>) => {
    e.preventDefault();
    if (controlRef.current !== "user") return;
    const { text, cut } = pasteText(e.clipboardData.getData("text/plain"));
    setNote(cut ? "pasteCut" : "");
    if (text) queue.push({ kind: "text", text });
  };

  const go = (action: "back" | "forward" | "reload" | "url", url?: string) => {
    setGoError("");
    api.browserGo(chatId, action, url).catch((err) => setGoError(pageText(String(err))));
  };
  const setControlTo = (c: BrowserControl) => { setGoError(""); api.browserControl(chatId, c).catch((err) => setGoError(pageText(String(err)))); };

  const shown = pageText(tab.page.url);
  const title = pageText(tab.page.title);
  const empty = tab.phase === "nobrowser" || tab.phase === "failed" || tab.phase === "gone" || !tab.hasFrame;
  const who = control === "user" ? t("browser.you") : t("browser.agent");
  // pointer, wheel and keys only while a live picture is shown and the page takes them; the empty state is outside them
  const handlers = takes ? {
    onPointerDown: (e: PointerEvent) => { try { e.currentTarget.setPointerCapture(e.pointerId); } catch { /* the pointer is gone */ } },
    onPointerCancel: () => releaseHeld(),
    onMouseDown, onMouseUp, onMouseMove, onContextMenu: (e: MouseEvent) => e.preventDefault(),
  } : {};

  return (
    <div className="bp">
      <div className="bp-bar" role="toolbar" aria-label={t("browser.title")} ref={barRef}>
        <button className="bp-ib" onClick={() => go("back")} disabled={!isUser} aria-label={t("browser.back")} data-tip={t("browser.back")}><ArrowLeft size={15} /></button>
        <button className="bp-ib" onClick={() => go("forward")} disabled={!isUser} aria-label={t("browser.forward")} data-tip={t("browser.forward")}><ArrowRight size={15} /></button>
        <button className="bp-ib" onClick={() => go("reload")} disabled={!isUser} aria-label={t("browser.reload")} data-tip={t("browser.reload")}><RotateCw size={14} /></button>
        <input
          className="bp-url" aria-label={t("browser.urlLabel")} placeholder={t("browser.urlPlaceholder")} spellCheck={false} autoComplete="off"
          readOnly={!isUser} value={urlShown(draft, focused, isUser, tab.page.url, shown)}
          onFocus={() => setFocused(true)}
          onChange={(e) => setDraft(e.target.value)}
          onBlur={() => { setFocused(false); setDraft(null); }}
          onKeyDown={(e) => {
            if (e.key === "Enter" && isUser) {
              const u = urlSubmit(draft);
              setDraft(null);
              e.currentTarget.blur();
              if (u) go("url", u);
            } else if (e.key === "Escape") { e.stopPropagation(); setDraft(null); e.currentTarget.blur(); }
          }}
        />
        {onClose && <button className="bp-ib" onClick={onClose} aria-label={t("browser.close")} data-tip={t("browser.close")}><X size={15} /></button>}
        {!userOnly && (
          <div className="bp-ctl">
            <span className={`bp-pill ${control === "user" ? "you" : "agent"}`} role="status" aria-label={t("browser.controlIs", { who })}>
              {control === "user" ? <User size={12} /> : <Bot size={12} />}{who}
            </span>
            {control === "agent"
              ? <button className="bp-act primary" onClick={() => setControlTo("user")}><Hand size={13} />{t("browser.takeOver")}</button>
              : <button className="bp-act" onClick={() => setControlTo("agent")}><Undo2 size={13} />{t("browser.giveBack")}</button>}
          </div>
        )}
      </div>
      {goError && <div className="bp-note err" role="alert">{goError}</div>}
      {note && <div className="bp-note" role="status">{t(`browser.${note}`)}</div>}
      {dialog && <DialogBox key={dialog.dialog} item={dialog} />}
      <div className={`bp-stage${live ? " live" : ""}${dialog ? " asks" : ""}`}>
        <div className="bp-surface" ref={surfaceRef} {...handlers}>
          <img ref={imgRef} className="bp-img" alt={t("browser.pageAlt")} draggable={false} />
          <textarea
            ref={keysRef} className="bp-keys" rows={1} disabled={!takes} aria-label={t("browser.keyboard")} aria-description={t("browser.escapeHint")}
            autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false}
            onKeyDown={onKeyDown} onKeyUp={onKeyUp} onCompositionEnd={onCompositionEnd} onPaste={onPaste} onInput={onInput} onBlur={releaseHeld}
          />
        </div>
        {empty && (
          <div className="bp-empty">
            {tab.phase === "starting" || (tab.phase === "live" && !tab.hasFrame) ? <p>{t("browser.starting")}</p> : null}
            {tab.phase === "nobrowser" && <p>{t(isMac ? "browser.noBrowser" : "browser.notHere")}</p>}
            {tab.phase === "failed" && <p>{t("browser.openFailed")}</p>}
            {tab.phase === "gone" && <p>{t("browser.gone")}</p>}
            {(tab.phase === "failed" || tab.phase === "gone") && (
              <button className="bp-act" onClick={() => { dispatch({ type: "retry" }); openRef.current(); }}><RotateCw size={13} />{t("browser.tryAgain")}</button>
            )}
          </div>
        )}
      </div>
      {title && <div className="bp-title" title={title}>{t("browser.pageTitle", { title })}</div>}
    </div>
  );
}
