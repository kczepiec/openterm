import { useEffect, useMemo, useRef, useState } from "react";
import type { ClipboardEvent, CompositionEvent, KeyboardEvent, MouseEvent, PointerEvent } from "react";
import { listen } from "@tauri-apps/api/event";
import { ArrowLeft, ArrowRight, Bot, Hand, RotateCw, Undo2, User, X } from "lucide-react";
import { api, type BrowserControl } from "../api";
import { useT } from "../i18n";
import { approvalReset } from "./agentChat";
import { pageText } from "./approvalState";
import {
  InputQueue, PAGE, buttonName, clickCount, createWatchChain, isEscapeHatch, isNoBrowser, keyInput, keyUpOf, modifiers, onGone,
  pasteText, toPage, toPageClamped, urlShown, wheelPixels, type KeyInput, type MouseInput, type Point,
} from "./browserPane";
import "./BrowserPane.css";

type Frame = { chatId: string; seq: number; data: string };
type Held = { button: MouseInput["button"]; pt: Point; count: number; mods: number; sent: boolean; released: boolean };

/** The built-in browser's live picture, with the toolbar and the user's input. `chatId` "user" is the full-size view. */
export function BrowserPane({ chatId, userOnly = false, onClose }: { chatId: string; userOnly?: boolean; onClose?: () => void }) {
  const t = useT();
  const stageRef = useRef<HTMLDivElement>(null);
  const imgRef = useRef<HTMLImageElement>(null);
  const keysRef = useRef<HTMLTextAreaElement>(null);
  const barRef = useRef<HTMLDivElement>(null);
  const [control, setControl] = useState<BrowserControl>(userOnly ? "user" : "agent");
  const [page, setPage] = useState({ url: "", title: "" });
  const [draft, setDraft] = useState<string | null>(null);
  const [status, setStatus] = useState<"starting" | "live" | "gone" | "nobrowser" | "failed">("starting");
  const [hasFrame, setHasFrame] = useState(false);
  const [goError, setGoError] = useState("");
  const [pasteCut, setPasteCut] = useState(false);

  const controlRef = useRef<BrowserControl>(userOnly ? "user" : "agent");
  const canReopen = useRef(true);
  const held = useRef<Held | null>(null);
  const heldKeys = useRef(new Map<string, KeyInput>());
  const openRef = useRef<() => void>(() => {});
  // one id for the life of the pane, so a double mount ends with one watcher
  const watcher = useRef(crypto.randomUUID()).current;
  const chain = useRef<{ chatId: string; set: (on: boolean) => void } | null>(null);
  const queue = useMemo(() => new InputQueue((input) => api.browserInput(chatId, input)), [chatId]);
  const isUser = userOnly || control === "user";
  controlRef.current = userOnly ? "user" : control;

  /** Lets go of a held button and held keys (focus lost, pane closed). */
  const releaseHeld = () => {
    for (const d of heldKeys.current.values()) queue.push(keyUpOf(d));
    heldKeys.current.clear();
    const h = held.current;
    held.current = null;
    if (h?.sent) queue.push({ kind: "mouse", type: "mouseReleased", x: h.pt.x, y: h.pt.y, button: h.button, clickCount: h.count, modifiers: h.mods });
  };

  // the tab, the picture and the events of this chat
  useEffect(() => {
    let dead = false;
    const offs: Array<() => void> = [];
    const on = <T,>(name: string, handler: (p: T) => void) => {
      void listen<T>(name, (e) => handler(e.payload)).then((off) => (dead ? off() : offs.push(off)));
    };
    const open = () => {
      setStatus("starting");
      api.browserOpen(chatId).then((tab) => {
        if (dead) return;
        setControl(userOnly ? "user" : tab.control);
        setPage({ url: tab.url, title: tab.title });
        setStatus("live");
      }).catch((err) => { if (!dead) setStatus(isNoBrowser(err) ? "nobrowser" : "failed"); });
    };
    openRef.current = open;
    canReopen.current = true;
    setHasFrame(false);
    on<Frame>("browser-frame", (f) => {
      const img = imgRef.current;
      if (f.chatId !== chatId || !img) return;
      canReopen.current = true;
      // confirm after the picture is drawn, also when it failed to decode
      const done = () => { void api.browserFrameDone(chatId, f.seq).catch(() => {}); };
      img.onload = done;
      img.onerror = done;
      img.src = `data:image/jpeg;base64,${f.data}`;
      setHasFrame(true);
      setStatus((s) => (s === "gone" ? "live" : s));
    });
    on<{ chatId: string; url: string; title: string }>("browser-page", (p) => { if (p.chatId === chatId) setPage({ url: p.url, title: p.title }); });
    on<{ chatId: string; control: BrowserControl }>("browser-control", (p) => { if (p.chatId === chatId) setControl(userOnly ? "user" : p.control); });
    on<{ chatId: string }>("browser-gone", (p) => {
      if (p.chatId !== chatId) return;
      if (onGone(canReopen.current) === "reopen") { canReopen.current = false; open(); } else setStatus("gone");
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
  }, [chatId, userOnly]);

  // watch only while the pane is on screen and the window is visible
  useEffect(() => {
    if (chain.current?.chatId !== chatId) chain.current = { chatId, ...createWatchChain((on) => api.browserWatch(chatId, watcher, on), approvalReset) };
    const c = chain.current;
    const stage = stageRef.current;
    let inView = false;
    const apply = () => c.set(inView && document.visibilityState === "visible");
    const io = new IntersectionObserver((entries) => { inView = entries[entries.length - 1].isIntersecting; apply(); });
    if (stage) io.observe(stage);
    document.addEventListener("visibilitychange", apply);
    return () => { io.disconnect(); document.removeEventListener("visibilitychange", apply); c.set(false); };
  }, [chatId, watcher]);

  const rect = () => stageRef.current!.getBoundingClientRect();

  // the wheel needs a non-passive listener to keep the page from scrolling OpenTerm
  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const onWheel = (e: WheelEvent) => {
      if (controlRef.current !== "user") return;
      const pt = toPage(e.clientX, e.clientY, stage.getBoundingClientRect(), PAGE);
      if (!pt) return;
      e.preventDefault();
      queue.push({ kind: "wheel", x: pt.x, y: pt.y, ...wheelPixels(e) });
    };
    stage.addEventListener("wheel", onWheel, { passive: false });
    return () => stage.removeEventListener("wheel", onWheel);
  }, [queue]);

  const onMouseDown = async (e: MouseEvent) => {
    keysRef.current?.focus({ preventScroll: true });
    e.preventDefault();
    const button = buttonName(e.button);
    const pt = toPage(e.clientX, e.clientY, rect(), PAGE);
    if (!button || !pt) return;
    const down: MouseInput = { kind: "mouse", type: "mousePressed", x: pt.x, y: pt.y, button, clickCount: clickCount(e.detail), modifiers: modifiers(e) };
    const h: Held = { button, pt, count: down.clickCount, mods: down.modifiers, sent: false, released: false };
    held.current = h;
    if (controlRef.current === "agent") {
      // take over first, then press; a button let go meanwhile still makes a whole click
      try { await api.browserControl(chatId, "user"); } catch { if (held.current === h) held.current = null; return; }
      controlRef.current = "user";
      setControl("user");
    }
    h.sent = true;
    queue.push(down);
    if (h.released) {
      queue.push({ kind: "mouse", type: "mouseReleased", x: h.pt.x, y: h.pt.y, button, clickCount: h.count, modifiers: h.mods });
      if (held.current === h) held.current = null;
    }
  };
  const onMouseUp = (e: MouseEvent) => {
    const h = held.current;
    if (!h || buttonName(e.button) !== h.button) return;
    if (!h.sent) { h.released = true; return; }
    held.current = null;
    const pt = toPageClamped(e.clientX, e.clientY, rect(), PAGE) ?? h.pt;
    queue.push({ kind: "mouse", type: "mouseReleased", x: pt.x, y: pt.y, button: h.button, clickCount: h.count, modifiers: modifiers(e) });
  };
  const onMouseMove = (e: MouseEvent) => {
    if (controlRef.current !== "user") return;
    const h = held.current;
    if (h && !h.sent) return;
    const pt = h ? toPageClamped(e.clientX, e.clientY, rect(), PAGE) : toPage(e.clientX, e.clientY, rect(), PAGE);
    if (!pt) return;
    if (h) h.pt = pt;
    queue.push({ kind: "mouse", type: "mouseMoved", x: pt.x, y: pt.y, button: h ? h.button : "none", clickCount: 0, modifiers: modifiers(e) });
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    const ev = e.nativeEvent;
    if (isEscapeHatch(ev)) {
      e.preventDefault();
      releaseHeld();
      barRef.current?.querySelector<HTMLElement>("button:not(:disabled), input")?.focus();
      return;
    }
    if (controlRef.current !== "user") return;
    const k = keyInput("keyDown", ev);
    if (!k) return;
    e.preventDefault();
    queue.push(k);
    // with Cmd held WebKit sends no keyup for the letter, so the key is released at once
    if (k.modifiers & 4) queue.push(keyUpOf(k));
    else heldKeys.current.set(e.code, k);
  };
  const onKeyUp = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    const d = heldKeys.current.get(e.code);
    if (!d) return;
    e.preventDefault();
    heldKeys.current.delete(e.code);
    queue.push(keyUpOf(d));
  };
  const onCompositionEnd = (e: CompositionEvent<HTMLTextAreaElement>) => {
    const text = pasteText(e.data).text;
    e.currentTarget.value = "";
    if (text && controlRef.current === "user") queue.push({ kind: "text", text });
  };
  const onPaste = (e: ClipboardEvent<HTMLTextAreaElement>) => {
    e.preventDefault();
    if (controlRef.current !== "user") return;
    const { text, cut } = pasteText(e.clipboardData.getData("text/plain"));
    setPasteCut(cut);
    if (text) queue.push({ kind: "text", text });
  };

  const go = (action: "back" | "forward" | "reload" | "url", url?: string) => {
    setGoError("");
    api.browserGo(chatId, action, url).catch((err) => setGoError(pageText(String(err))));
  };
  const setControlTo = (c: BrowserControl) => { api.browserControl(chatId, c).catch((err) => setGoError(pageText(String(err)))); };

  const url = pageText(page.url);
  const title = pageText(page.title);
  const empty = status === "nobrowser" || status === "failed" || status === "gone";

  return (
    <div className="bp">
      <div className="bp-bar" role="toolbar" aria-label={t("browser.title")} ref={barRef}>
        <button className="bp-ib" onClick={() => go("back")} disabled={!isUser} aria-label={t("browser.back")} data-tip={t("browser.back")}><ArrowLeft size={15} /></button>
        <button className="bp-ib" onClick={() => go("forward")} disabled={!isUser} aria-label={t("browser.forward")} data-tip={t("browser.forward")}><ArrowRight size={15} /></button>
        <button className="bp-ib" onClick={() => go("reload")} disabled={!isUser} aria-label={t("browser.reload")} data-tip={t("browser.reload")}><RotateCw size={14} /></button>
        <input
          className="bp-url" aria-label={t("browser.urlLabel")} placeholder={t("browser.urlPlaceholder")} spellCheck={false} autoComplete="off"
          readOnly={!isUser} value={isUser ? urlShown(draft, url) : url}
          onFocus={() => { if (isUser) setDraft(url); }}
          onChange={(e) => setDraft(e.target.value)}
          onBlur={() => setDraft(null)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && isUser && draft !== null) { const d = draft; setDraft(null); e.currentTarget.blur(); go("url", d); }
            else if (e.key === "Escape") { setDraft(null); e.currentTarget.blur(); }
          }}
        />
        {!userOnly && (
          <>
            <span className={`bp-pill ${control === "user" ? "you" : "agent"}`} role="status" aria-label={t("browser.controlLabel")}>
              {control === "user" ? <User size={12} /> : <Bot size={12} />}{control === "user" ? t("browser.you") : t("browser.agent")}
            </span>
            {control === "agent"
              ? <button className="bp-act primary" onClick={() => setControlTo("user")}><Hand size={13} />{t("browser.takeOver")}</button>
              : <button className="bp-act" onClick={() => setControlTo("agent")}><Undo2 size={13} />{t("browser.giveBack")}</button>}
          </>
        )}
        {onClose && <button className="bp-ib" onClick={onClose} aria-label={t("browser.close")} data-tip={t("browser.close")}><X size={15} /></button>}
      </div>
      {title && <div className="bp-title" title={title}>{title}</div>}
      {goError && <div className="bp-note err" role="alert">{goError}</div>}
      {pasteCut && <div className="bp-note">{t("browser.pasteCut")}</div>}
      <div
        className={`bp-stage${isUser ? " user" : ""}${hasFrame && !empty ? " live" : ""}`} ref={stageRef}
        onPointerDown={(e: PointerEvent) => { try { e.currentTarget.setPointerCapture(e.pointerId); } catch { /* the pointer is gone */ } }}
        onMouseDown={onMouseDown} onMouseUp={onMouseUp} onMouseMove={onMouseMove} onContextMenu={(e) => e.preventDefault()}
      >
        <img ref={imgRef} className="bp-img" alt={t("browser.pageAlt")} draggable={false} />
        {(!hasFrame || empty) && (
          <div className="bp-empty">
            {status === "starting" && <p>{t("browser.starting")}</p>}
            {status === "nobrowser" && <p>{t("browser.noBrowser")}</p>}
            {status === "failed" && <p>{t("browser.openFailed")}</p>}
            {status === "gone" && <p>{t("browser.gone")}</p>}
            {(status === "failed" || status === "gone") && (
              <button className="bp-act" onClick={() => { canReopen.current = false; openRef.current(); }}><RotateCw size={13} />{t("browser.tryAgain")}</button>
            )}
          </div>
        )}
        <textarea
          ref={keysRef} className="bp-keys" rows={1} aria-label={t("browser.keyboard")} aria-description={t("browser.escapeHint")}
          autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false}
          onKeyDown={onKeyDown} onKeyUp={onKeyUp} onCompositionEnd={onCompositionEnd} onPaste={onPaste}
          onInput={(e) => { if (!(e.nativeEvent as InputEvent).isComposing) e.currentTarget.value = ""; }} onBlur={releaseHeld}
        />
      </div>
    </div>
  );
}
