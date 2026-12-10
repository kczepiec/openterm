import { useEffect, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { WebglAddon } from "@xterm/addon-webgl";
import { SearchAddon } from "@xterm/addon-search";
import type { IDecoration, IMarker, ITheme } from "@xterm/xterm";
import { isMac } from "../api";
import { tr, useT } from "../i18n";
import "./TerminalPane.css";

export interface PaneHandle {
  ptyId: number;
  term: Terminal;
  search: SearchAddon;
  /** Plain-text output of the most recent command block ("" when shell integration is off). */
  lastOutput?: () => string;
}

/** Live terminals by pane key, so other parts of the UI can send input (snippets, palette). */
export const panes = new Map<string, PaneHandle>();

/** A finished command, as emitted by the backend (`command-finished`) and stored in history. */
export interface CommandRecord {
  id: number;
  session: number;
  command: string;
  cwd: string | null;
  started_ms: number;
  duration_ms: number;
  exit_code: number | null;
  output_tail: string;
}

/** Broadcast input: keystrokes typed in one target pane are mirrored to all other targets. */
export const broadcast = { enabled: false, targets: new Set<string>() };
const bcastListeners = new Set<() => void>();
export const subscribeBroadcast = (fn: () => void) => {
  bcastListeners.add(fn);
  return () => void bcastListeners.delete(fn);
};
export const notifyBroadcast = () => bcastListeners.forEach((f) => f());

/** Output of the last command in a pane (or the last `maxLines` buffer lines), as plain text. */
export function getPaneOutput(paneKey: string, maxLines = 120): string {
  const h = panes.get(paneKey);
  if (!h) return "";
  let lines = (h.lastOutput?.() ?? "").split("\n");
  if (lines.length === 1 && lines[0] === "") {
    const buf = h.term.buffer.active;
    lines = [];
    for (let i = 0; i < buf.length; i++) {
      const l = buf.getLine(i);
      if (!l) continue;
      if (l.isWrapped && lines.length) lines[lines.length - 1] += l.translateToString(true);
      else lines.push(l.translateToString(true));
    }
    while (lines.length && !lines[lines.length - 1].trim()) lines.pop();
  }
  return lines.slice(-maxLines).join("\n");
}

/** One shell command as seen in the buffer (OSC 133 marks). */
interface Block {
  prompt: IMarker;
  start?: IMarker;
  end?: IMarker;
  /** cursor column when the command ended; > 0 means the last output line has no trailing newline */
  endX: number;
  command: string;
  startedAt?: number;
  durationMs?: number;
  exit?: number;
  deco?: IDecoration;
}

interface MenuState {
  x: number;
  y: number;
  command: string;
  output: () => string;
  rerun: () => void;
}

/** Reverses the shell hook's escaping of 633;E (`\\`, `\xNN`). */
function unescapeCommand(s: string): string {
  const bytes: number[] = [];
  const enc = new TextEncoder().encode(s);
  for (let i = 0; i < enc.length; i++) {
    if (enc[i] === 0x5c && enc[i + 1] === 0x5c) {
      bytes.push(0x5c);
      i++;
    } else if (enc[i] === 0x5c && enc[i + 1] === 0x78 && /^[0-9a-fA-F]{2}$/.test(String.fromCharCode(enc[i + 2], enc[i + 3]))) {
      bytes.push(parseInt(String.fromCharCode(enc[i + 2], enc[i + 3]), 16));
      i += 3;
    } else bytes.push(enc[i]);
  }
  return new TextDecoder().decode(new Uint8Array(bytes));
}

const fmtDuration = (ms: number) => (ms < 1000 ? `${ms} ms` : ms < 60000 ? `${(ms / 1000).toFixed(1)} s` : `${Math.floor(ms / 60000)} min ${Math.round((ms % 60000) / 1000)} s`);

const LONG_COMMAND_MS = 10_000;

/** Shortcuts the app handles; xterm must let them through. */
const isAppShortcut = (e: KeyboardEvent) => {
  const mod = isMac ? e.metaKey : e.ctrlKey && e.shiftKey;
  return mod && /^[ktwdbf1-9\[\]=+\-0]$/i.test(e.key);
};

interface Props {
  paneKey: string;
  cwd?: string;
  command?: string;
  title?: string;
  mcpRequest?: string;
  visible: boolean;
  focused: boolean;
  fontSize: number;
  theme: ITheme;
  cursorStyle: "bar" | "block" | "underline";
  /** false disables shell integration (command blocks, history) for this shell */
  integration?: boolean;
  onFocus: () => void;
  onExit: () => void;
  /** "Wyjaśnij z AI" in the command menu */
  onExplain?: (command: string, output: string) => void;
  /** a command lasting >= 10 s finished while the pane/window was not in view */
  onLongCommand?: (record: CommandRecord) => void;
}

export default function TerminalPane({ paneKey, cwd, command, title, mcpRequest, visible, focused, fontSize, theme, cursorStyle, integration, onFocus, onExit, onExplain, onLongCommand }: Props) {
  const t = useT();
  const host = useRef<HTMLDivElement>(null);
  const fit = useRef<FitAddon | null>(null);
  const termRef = useRef<Terminal | null>(null);
  const exitRef = useRef(onExit);
  exitRef.current = onExit;
  const explainRef = useRef(onExplain);
  explainRef.current = onExplain;
  const longRef = useRef(onLongCommand);
  longRef.current = onLongCommand;
  const visibleRef = useRef(visible);
  visibleRef.current = visible;
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [bcast, setBcast] = useState(false);

  useEffect(() => {
    const sync = () => setBcast(broadcast.enabled && broadcast.targets.has(paneKey));
    sync();
    return subscribeBroadcast(sync);
  }, [paneKey]);

  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    const onDown = (e: MouseEvent) => !(e.target as HTMLElement).closest(".blk-menu") && close();
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && close();
    window.addEventListener("mousedown", onDown, true);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("blur", close);
    return () => {
      window.removeEventListener("mousedown", onDown, true);
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("blur", close);
    };
  }, [menu]);

  useEffect(() => {
    const term = new Terminal({
      fontFamily: '"JetBrains Mono", "SF Mono", Menlo, Consolas, monospace',
      fontSize,
      lineHeight: 1.25,
      cursorBlink: true,
      cursorStyle,
      allowProposedApi: true,
      allowTransparency: true,
      macOptionIsMeta: true,
      scrollback: 10000,
      theme,
    });
    const fitAddon = new FitAddon();
    term.loadAddon(fitAddon);
    const search = new SearchAddon();
    term.loadAddon(search);
    term.loadAddon(new WebLinksAddon((_e, uri) => openUrl(uri)));
    term.open(host.current!);
    try {
      const webgl = new WebglAddon();
      webgl.onContextLoss(() => webgl.dispose());
      term.loadAddon(webgl);
    } catch {
      /* canvas fallback */
    }
    fitAddon.fit();
    fit.current = fitAddon;
    termRef.current = term;

    // ---- command blocks (OSC 133 / 633 from the shell integration) ----
    let ptyId: number | null = null;
    let disposed = false;
    const blocks: Block[] = [];
    let cur: Block | null = null;
    let pendingCmd = "";

    const blockOutput = (b: Block) => {
      if (!b.start || b.start.line < 0) return "";
      const buf = term.buffer.normal;
      const last = b.end && b.end.line >= 0 ? (b.endX > 0 ? b.end.line : b.end.line - 1) : buf.length - 1;
      const lines: string[] = [];
      for (let i = b.start.line; i <= Math.min(last, buf.length - 1); i++) {
        const l = buf.getLine(i);
        if (!l) continue;
        if (l.isWrapped && lines.length) lines[lines.length - 1] += l.translateToString(true);
        else lines.push(l.translateToString(true));
      }
      while (lines.length && !lines[lines.length - 1].trim()) lines.pop();
      return lines.join("\n");
    };

    const paint = (el: HTMLElement, b: Block) => {
      el.classList.add("blk-mark");
      el.classList.toggle("running", b.exit === undefined);
      el.classList.toggle("ok", b.exit === 0);
      el.classList.toggle("fail", b.exit !== undefined && b.exit !== 0);
      el.title = b.exit === undefined ? tr("terminal.running") : tr("terminal.exitInfo", { duration: fmtDuration(b.durationMs ?? 0), code: b.exit });
      if (el.dataset.bound) return;
      el.dataset.bound = "1";
      el.addEventListener("mousedown", (e) => e.stopPropagation());
      el.addEventListener("click", (e) => {
        e.stopPropagation();
        setMenu({
          x: e.clientX,
          y: e.clientY,
          command: b.command,
          output: () => blockOutput(b),
          rerun: () => ptyId !== null && invoke("pty_write", { id: ptyId, data: b.command + "\r" }),
        });
      });
    };

    const forget = (b: Block) => {
      const i = blocks.indexOf(b);
      if (i >= 0) blocks.splice(i, 1);
      b.deco?.dispose();
      b.start?.dispose();
      b.end?.dispose();
    };

    const promptLines = () => [...blocks, ...(cur && !cur.start ? [cur] : [])].map((b) => b.prompt.line).filter((l) => l >= 0).sort((a, b) => a - b);
    const jump = (dir: -1 | 1) => {
      const lines = promptLines();
      const top = term.buffer.active.viewportY;
      if (dir < 0) {
        const t = [...lines].reverse().find((l) => l < top);
        if (t !== undefined) term.scrollToLine(t);
      } else {
        const t = lines.find((l) => l > top);
        if (t !== undefined) term.scrollToLine(t);
        else term.scrollToBottom();
      }
    };

    const oscMarks = term.parser.registerOscHandler(133, (data) => {
      if (term.buffer.active.type === "alternate") return true;
      const [kind, arg] = data.split(";");
      if (kind === "A") {
        if (cur && !cur.start) cur.prompt.dispose();
        const m = term.registerMarker(0);
        cur = m ? { prompt: m, endX: 0, command: "" } : null;
      } else if (kind === "C" && cur) {
        const b = cur;
        b.start = term.registerMarker(0);
        b.command = pendingCmd;
        pendingCmd = "";
        b.startedAt = Date.now();
        blocks.push(b);
        b.prompt.onDispose(() => forget(b));
        const height = Math.max(1, (b.start?.line ?? 0) - b.prompt.line);
        const deco = term.registerDecoration({ marker: b.prompt, x: 0, width: 1, height });
        if (deco) {
          b.deco = deco;
          deco.onRender((el) => paint(el, b));
        }
      } else if (kind === "D" && cur?.start) {
        const b = cur;
        cur = null;
        b.end = term.registerMarker(0);
        b.endX = term.buffer.active.cursorX;
        b.exit = arg === undefined || arg === "" ? 0 : parseInt(arg, 10) || 0;
        b.durationMs = Date.now() - (b.startedAt ?? Date.now());
        if (b.deco?.element) paint(b.deco.element, b);
      }
      return true;
    });
    const oscCmd = term.parser.registerOscHandler(633, (data) => {
      if (data.startsWith("E;")) pendingCmd = unescapeCommand(data.slice(2));
      return true;
    });

    term.attachCustomKeyEventHandler((e) => {
      if (e.type !== "keydown") return true;
      if (isAppShortcut(e)) return false;
      const navMod = isMac ? e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey : e.ctrlKey && e.shiftKey && !e.altKey;
      if (navMod && (e.key === "ArrowUp" || e.key === "ArrowDown")) {
        e.preventDefault();
        jump(e.key === "ArrowUp" ? -1 : 1);
        return false;
      }
      const copy = isMac ? e.metaKey && e.key === "c" : e.ctrlKey && e.shiftKey && e.key === "C";
      if (copy && term.hasSelection()) {
        navigator.clipboard.writeText(term.getSelection());
        return false;
      }
      return true;
    });

    const onData = new Channel<ArrayBuffer>();
    onData.onmessage = (buf) => term.write(new Uint8Array(buf));
    const onExitCh = new Channel<number>();
    onExitCh.onmessage = () => !disposed && exitRef.current();

    invoke<number>("pty_spawn", {
      cwd: cwd ?? null,
      command: command ?? null,
      title: title ?? null,
      mcpRequest: mcpRequest ?? null,
      integration: integration ?? null,
      cols: term.cols,
      rows: term.rows,
      onData,
      onExit: onExitCh,
    })
      .then((id) => {
        if (disposed) {
          invoke("pty_kill", { id });
          return;
        }
        ptyId = id;
        panes.set(paneKey, {
          ptyId: id,
          term,
          search,
          lastOutput: () => {
            const b = blocks[blocks.length - 1];
            return b ? blockOutput(b) : "";
          },
        });
      })
      .catch((err) => term.write(`\r\n\x1b[31m${tr("terminal.shellFail", { err: String(err) })}\x1b[0m\r\n`));

    const enc = term.onData((d) => {
      if (ptyId === null) return;
      invoke("pty_write", { id: ptyId, data: d });
      if (broadcast.enabled && broadcast.targets.has(paneKey)) {
        for (const k of broadcast.targets) {
          const h = k !== paneKey ? panes.get(k) : undefined;
          if (h) invoke("pty_write", { id: h.ptyId, data: d });
        }
      }
    });

    let unlisten: (() => void) | null = null;
    listen<CommandRecord>("command-finished", (ev) => {
      const r = ev.payload;
      if (r.session !== ptyId || r.duration_ms < LONG_COMMAND_MS) return;
      if (document.hidden || !document.hasFocus() || !visibleRef.current) longRef.current?.(r);
    })
      .then((u) => (disposed ? u() : (unlisten = u)))
      .catch(() => {});
    const res = term.onResize(({ cols, rows }) => ptyId !== null && invoke("pty_resize", { id: ptyId, cols, rows }));

    const ro = new ResizeObserver(() => {
      if (host.current && host.current.offsetWidth > 0) fitAddon.fit();
    });
    ro.observe(host.current!);

    return () => {
      disposed = true;
      ro.disconnect();
      enc.dispose();
      res.dispose();
      oscMarks.dispose();
      oscCmd.dispose();
      unlisten?.();
      panes.delete(paneKey);
      if (ptyId !== null) invoke("pty_kill", { id: ptyId });
      term.dispose();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (!termRef.current) return;
    termRef.current.options.fontSize = fontSize;
    fit.current?.fit();
  }, [fontSize]);

  useEffect(() => {
    if (!termRef.current) return;
    termRef.current.options.theme = theme;
    termRef.current.options.cursorStyle = cursorStyle;
  }, [theme, cursorStyle]);

  useEffect(() => {
    if (visible) {
      requestAnimationFrame(() => {
        fit.current?.fit();
        if (focused) termRef.current?.focus();
      });
    }
  }, [visible, focused]);

  const mx = menu ? Math.min(menu.x, window.innerWidth - 200) : 0;
  const my = menu ? Math.min(menu.y, window.innerHeight - 170) : 0;
  const act = (fn: () => void) => () => {
    setMenu(null);
    fn();
  };

  return (
    <>
      <div className={`term-host${bcast ? " bcast" : ""}`} ref={host} onMouseDown={onFocus} />
      {menu && (
        <div className="blk-menu" style={{ left: mx, top: my }}>
          <button onClick={act(() => navigator.clipboard.writeText(menu.command))}>{t("terminal.copyCommand")}</button>
          <button onClick={act(() => navigator.clipboard.writeText(menu.output()))}>{t("terminal.copyOutput")}</button>
          <button onClick={act(menu.rerun)}>{t("terminal.rerun")}</button>
          {onExplain && <button onClick={act(() => onExplain(menu.command, menu.output()))}>{t("terminal.explain")}</button>}
        </div>
      )}
    </>
  );
}
