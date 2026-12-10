import { SettingRow, Switch } from "./Views";
import { createContext, Fragment, useCallback, useContext, useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { invoke, Channel } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ArrowUp, Bug, Lock, Check, Clipboard, CornerDownLeft, HelpCircle, Play, Sparkles, Square, Terminal as TermIcon, X } from "lucide-react";
import "./AiPanel.css";

type RunMeta = { cmd: string; code: number | null; ms: number; skipped?: boolean };
type Msg = { role: "user" | "assistant"; content: string; run?: RunMeta };
type ExecOutput = { stdout: string; stderr: string; code: number | null; duration_ms: number; timed_out: boolean; cancelled: boolean; vault_used?: string[] };
/** Lets code windows run commands in the chat: `run` executes and reports back to the AI, `busy` while a reply streams. */
const RunCtx = createContext<{ run: (cmd: string, id: string) => Promise<ExecOutput>; cancel: (id: string) => void; skip: (cmd: string) => void; busy: boolean } | null>(null);
/** True for code windows in the newest assistant reply: the step the agent is waiting on. */
const LatestCtx = createContext(false);
const fmtMs = (ms: number) => (ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(1)} s`);
type AiEvent = { type: "delta"; text: string } | { type: "done" } | { type: "error"; message: string };
type Provider = "anthropic" | "openai";
type Status = { provider: Provider; has_key: boolean; model: string };
type ModelInfo = { id: string; label: string };
type Ctx = { cwd?: string; output?: string };

const PROVIDERS: Record<Provider, { label: string; key: string; placeholder: string; url: string; host: string; modelHint?: string }> = {
  anthropic: {
    label: "Anthropic", key: "anthropic_api_key", placeholder: "sk-ant-…", url: "https://console.anthropic.com/", host: "console.anthropic.com",
    modelHint: "Sonnet — najlepszy balans, Haiku — najszybszy, Opus — najmocniejszy.",
  },
  openai: { label: "OpenAI", key: "openai_api_key", placeholder: "sk-…", url: "https://platform.openai.com/api-keys", host: "platform.openai.com" },
};

/** Models of the active provider (OpenAI's list comes from the API, so it needs a saved key). */
function useModels(status: Status | null) {
  const [models, setModels] = useState<ModelInfo[]>([]);
  const [error, setError] = useState("");
  useEffect(() => {
    setModels([]);
    setError("");
    if (!status?.has_key) return;
    invoke<ModelInfo[]>("ai_models").then(setModels, (e) => setError(errText(e)));
  }, [status?.provider, status?.has_key]);
  // keep the saved model selectable even if it is missing from the fetched list
  const list = status?.model && !models.some((m) => m.id === status.model) && models.length ? [{ id: status.model, label: status.model }, ...models] : models;
  return { models: list, error };
}
const SHELL_LANGS = new Set(["", "sh", "bash", "zsh", "fish", "shell", "console", "powershell", "ps1", "pwsh", "cmd", "bat"]);
const DANGER =
  /rm\s+(-\w*\s+)*-\w*[rf]|mkfs|dd\s+.*of=|:\(\)\s*\{|chmod\s+-R\s+777\s+\/|git\s+push\s+.*(--force|-f\b)|git\s+reset\s+--hard|drop\s+table|\b(shutdown|reboot)\b|>\s*\/dev\/sd/i;

const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
const guessOs = () => (/mac/i.test(navigator.platform) ? "macOS" : /win/i.test(navigator.platform) ? "Windows" : "Linux");

// ---------- markdown ----------

type Seg = { kind: "text"; text: string } | { kind: "code"; lang: string; code: string };

function splitFences(src: string): Seg[] {
  const segs: Seg[] = [];
  const re = /```([\w+-]*)[^\n]*\n([\s\S]*?)(```|$)/g;
  let last = 0;
  let m: RegExpExecArray | null;
  while ((m = re.exec(src))) {
    if (m.index > last) segs.push({ kind: "text", text: src.slice(last, m.index) });
    segs.push({ kind: "code", lang: m[1].toLowerCase(), code: m[2].replace(/\n$/, "") });
    last = re.lastIndex;
    if (m[0] === "") re.lastIndex++;
  }
  if (last < src.length) segs.push({ kind: "text", text: src.slice(last) });
  return segs;
}

function inline(text: string): ReactNode[] {
  return text.split(/(`[^`]+`|\*\*[^*]+\*\*)/g).map((p, i) => {
    if (p.startsWith("`") && p.length > 2) return <code key={i}>{p.slice(1, -1)}</code>;
    if (p.startsWith("**") && p.length > 4) return <strong key={i}>{p.slice(2, -2)}</strong>;
    return <Fragment key={i}>{p}</Fragment>;
  });
}

function TextBlock({ text }: { text: string }) {
  const out: ReactNode[] = [];
  text.split(/\n{2,}/).forEach((para, i) => {
    const lines = para.split("\n").filter((l) => l.trim());
    if (!lines.length) return;
    const bullet = lines.every((l) => /^\s*[-*]\s+/.test(l));
    const numbered = lines.every((l) => /^\s*\d+[.)]\s+/.test(l));
    if (bullet || numbered) {
      const items = lines.map((l, j) => <li key={j}>{inline(l.replace(/^\s*([-*]|\d+[.)])\s+/, ""))}</li>);
      out.push(numbered ? <ol key={i}>{items}</ol> : <ul key={i}>{items}</ul>);
    } else {
      out.push(
        <p key={i}>
          {lines.map((l, j) => (
            <Fragment key={j}>
              {j > 0 && <br />}
              {inline(l)}
            </Fragment>
          ))}
        </p>,
      );
    }
  });
  return <>{out}</>;
}

// ---------- command actions (shared with the command bar) ----------

function CmdActions({ cmd, onSend, showCopy = true }: { cmd: string; onSend: (t: string, enter: boolean) => void; showCopy?: boolean }) {
  const [copied, setCopied] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const danger = DANGER.test(cmd);
  useEffect(() => {
    if (!confirm) return;
    const t = setTimeout(() => setConfirm(false), 4000);
    return () => clearTimeout(t);
  }, [confirm]);
  useEffect(() => setConfirm(false), [cmd]);

  const copy = () => {
    navigator.clipboard.writeText(cmd).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1200);
    }, () => {});
  };
  const run = () => {
    if (danger && !confirm) return setConfirm(true);
    setConfirm(false);
    onSend(cmd, true);
  };
  return (
    <div className="ai-cmd-actions">
      {showCopy && (
        <button className="btn sm" onClick={copy}>
          {copied ? <Check size={12} /> : <Clipboard size={12} />} {copied ? "Skopiowano" : "Kopiuj"}
        </button>
      )}
      <button className="btn sm" onClick={() => onSend(cmd, false)}>
        <CornerDownLeft size={12} /> Wstaw
      </button>
      <button className={`btn sm primary${confirm ? " danger" : ""}`} onClick={run} title={danger ? "Potencjalnie niebezpieczna komenda" : undefined}>
        <Play size={12} /> {confirm ? "Na pewno?" : "Uruchom"}
      </button>
    </div>
  );
}

/** Code window from an AI reply. Shell code runs right here in the chat; its output shows below and goes back to the AI. */
function CodeCard({ code, lang, onSend }: { code: string; lang: string; onSend: (t: string, enter: boolean) => void }) {
  const ctx = useContext(RunCtx);
  const latest = useContext(LatestCtx);
  const [skipped, setSkipped] = useState(false);
  const cmd = code.trim();
  const runnable = SHELL_LANGS.has(lang) && !!cmd;
  const danger = runnable && DANGER.test(cmd);
  const [copied, setCopied] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<ExecOutput | null>(null);
  const runId = useRef("");
  useEffect(() => {
    if (!confirm) return;
    const t = setTimeout(() => setConfirm(false), 4000);
    return () => clearTimeout(t);
  }, [confirm]);

  const copy = () => navigator.clipboard.writeText(cmd).then(() => { setCopied(true); setTimeout(() => setCopied(false), 1200); }, () => {});
  const run = async () => {
    if (!ctx || running) return;
    if (danger && !confirm) return setConfirm(true);
    setConfirm(false);
    setResult(null);
    setRunning(true);
    runId.current = crypto.randomUUID();
    try { setResult(await ctx.run(cmd, runId.current)); }
    catch (e) { setResult({ stdout: "", stderr: errText(e), code: null, duration_ms: 0, timed_out: false, cancelled: false }); }
    finally { setRunning(false); }
  };
  const label = runnable ? (lang && lang !== "console" && lang !== "shell" ? lang : "terminal") : lang || "kod";
  const out = result ? (result.stdout + (result.stderr ? (result.stdout ? "\n" : "") + result.stderr : "")).replace(/\s+$/, "") : "";
  const ok = result && !result.timed_out && !result.cancelled && result.code === 0;

  return (
    <div className={`ai-code${danger ? " danger" : ""}${runnable && latest && !result && !running && !skipped ? " pending" : ""}${skipped ? " skipped" : ""}`}>
      <div className="ai-code-bar">
        {runnable ? <TermIcon size={12} /> : null}
        <span className="ai-code-lang">{label}</span>
        {danger && <span className="ai-code-warn">może być destrukcyjna</span>}
        <span className="grow" />
        <button className="ai-code-btn" onClick={copy} title="Kopiuj">{copied ? <Check size={13} /> : <Clipboard size={13} />}</button>
        {runnable && <button className="ai-code-btn" onClick={() => onSend(cmd, false)} title="Wstaw do terminala (dla komend interaktywnych: sudo, ssh, vim…)"><CornerDownLeft size={13} /></button>}
        {runnable && latest && !result && !running && !skipped && (
          <button className="ai-code-skip" disabled={ctx?.busy} onClick={() => { setSkipped(true); ctx?.skip(cmd); }} title="Nie uruchamiaj; asystent zaproponuje coś innego">Pomiń</button>
        )}
        {runnable && !skipped && (running ? (
          <button className="ai-code-run stop" onClick={() => ctx?.cancel(runId.current)} title="Przerwij"><Square size={10} /> Stop</button>
        ) : (
          <button className={`ai-code-run${confirm ? " confirm" : ""}`} disabled={ctx?.busy} onClick={run}
            title={danger ? "Potencjalnie niebezpieczna komenda" : "Uruchom tutaj; wynik trafi do asystenta"}>
            <Play size={11} /> {confirm ? "Na pewno?" : result ? "Ponów" : "Uruchom"}
          </button>
        ))}
      </div>
      <pre><code>{runnable ? cmd.split("\n").map((l, i) => <span className="ai-code-line" key={i}>{l}{"\n"}</span>) : code}</code></pre>
      {(running || result) && (
        <div className="ai-code-out">
          {running && <div className="ai-code-status run"><span className="ai-spinner" /> Wykonywanie…</div>}
          {result && (
            <div className={`ai-code-status ${ok ? "ok" : "bad"}`}>
              {result.cancelled ? "Przerwano" : result.timed_out ? "Przekroczono limit czasu" : `exit ${result.code ?? "?"}`} · {fmtMs(result.duration_ms)}{result.vault_used?.length ? <span className="ai-code-vault"> · <Lock size={10} /> {result.vault_used.map((n) => "$" + n).join(", ")}</span> : null}
            </div>
          )}
          {result && out && <pre className="ai-code-result">{out}</pre>}
          {result && !out && !result.cancelled && <div className="ai-code-empty">Brak wyjścia</div>}
        </div>
      )}
    </div>
  );
}

function Markdown({ text, onSend }: { text: string; onSend: (t: string, enter: boolean) => void }) {
  return (
    <>
      {splitFences(text).map((s, i) =>
        s.kind === "code" ? <CodeCard key={i} code={s.code} lang={s.lang} onSend={onSend} /> : <TextBlock key={i} text={s.text} />,
      )}
    </>
  );
}

// ---------- panel ----------

type PanelProps = {
  open: boolean;
  onClose(): void;
  getContext(): Ctx;
  onSend(text: string, enter: boolean): void;
  onOpenSettings(): void;
  seed?: { prompt: string; nonce: number };
};

export default function AiPanel({ open, onClose, getContext, onSend, onOpenSettings, seed }: PanelProps) {
  const [status, setStatus] = useState<Status | null>(null);
  const [msgs, setMsgs] = useState<Msg[]>([]);
  const [input, setInput] = useState("");
  const [withOutput, setWithOutput] = useState(true);
  const [streaming, setStreaming] = useState(false);
  const [error, setError] = useState("");
  const msgsRef = useRef<Msg[]>([]);
  const reqId = useRef("");
  const streamingRef = useRef(false);
  const listRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const lastSeed = useRef<number | undefined>(undefined);

  const refreshStatus = useCallback(() => {
    invoke<Status>("ai_status").then(setStatus, (e) => setError(errText(e)));
  }, []);
  useEffect(() => {
    if (open) {
      refreshStatus();
      inputRef.current?.focus();
    }
  }, [open, refreshStatus]);

  useEffect(() => {
    const el = listRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [msgs, error]);

  const update = (next: Msg[]) => {
    msgsRef.current = next;
    setMsgs(next);
  };

  const send = useCallback(
    async (text: string, forceOutput = false, run?: RunMeta) => {
      const prompt = text.trim();
      if (!prompt || streamingRef.current) return;
      setError("");
      const ctx = getContext();
      const history: Msg[] = [...msgsRef.current, { role: "user", content: prompt, run }];
      update([...history, { role: "assistant", content: "" }]);
      streamingRef.current = true;
      setStreaming(true);
      reqId.current = crypto.randomUUID();

      const ch = new Channel<AiEvent>();
      ch.onmessage = (ev) => {
        if (ev.type === "delta") {
          const cur = msgsRef.current;
          const last = cur[cur.length - 1];
          if (last?.role === "assistant") update([...cur.slice(0, -1), { ...last, content: last.content + ev.text }]);
          else update([...cur, { role: "assistant", content: ev.text }]);
        } else if (ev.type === "error") {
          setError(ev.message);
        }
      };
      try {
        await invoke("ai_chat", {
          requestId: reqId.current,
          messages: history.map(({ role, content }) => ({ role, content })),
          context: {
            cwd: ctx.cwd,
            os: guessOs(),
            terminal_output: withOutput || forceOutput ? ctx.output : undefined,
          },
          onEvent: ch,
        });
      } catch (e) {
        setError(errText(e));
      } finally {
        // drop an empty assistant bubble (error / cancelled before any text)
        const cur = msgsRef.current;
        if (cur.length && cur[cur.length - 1].role === "assistant" && !cur[cur.length - 1].content) update(cur.slice(0, -1));
        streamingRef.current = false;
        setStreaming(false);
      }
    },
    [getContext, withOutput],
  );

  useEffect(() => {
    if (seed && seed.nonce !== lastSeed.current) {
      lastSeed.current = seed.nonce;
      void send(seed.prompt, true);
    }
  }, [seed, send]);

  const runCmd = useCallback(async (cmd: string, id: string) => {
    const res = await invoke<ExecOutput>("ai_exec", { requestId: id, command: cmd, cwd: getContext().cwd ?? null });
    if (!res.cancelled) {
      const body = (res.stdout + (res.stderr ? `\n[stderr]\n${res.stderr}` : "")).trim().slice(-12000) || "(brak wyjścia)";
      const status = res.timed_out ? "przekroczono limit czasu (120 s)" : `kod wyjścia ${res.code ?? "?"}`;
      void send(`Uruchomiłem komendę:\n\`\`\`sh\n${cmd}\n\`\`\`\nWynik (${status}, ${fmtMs(res.duration_ms)}):\n\`\`\`\n${body}\n\`\`\`\nPrzeanalizuj wynik krótko. Jeśli coś poszło nie tak, zaproponuj poprawkę.`, false, { cmd, code: res.timed_out ? null : res.code, ms: res.duration_ms });
    }
    return res;
  }, [getContext, send]);
  const skipCmd = useCallback((cmd: string) => {
    void send(`Pominąłem komendę \`${cmd.split("\n")[0]}\` — nie uruchamiaj jej. Zaproponuj inną drogę albo zapytaj, czego wolę.`, false, { cmd, code: null, ms: 0, skipped: true });
  }, [send]);
  const cancelRun = useCallback((id: string) => { invoke("ai_cancel", { requestId: id }).catch(() => {}); }, []);

  const stop = () => {
    if (reqId.current) invoke("ai_cancel", { requestId: reqId.current }).catch(() => {});
  };
  const reset = () => {
    stop();
    update([]);
    setError("");
  };
  const submit = () => {
    const t = input;
    setInput("");
    void send(t);
  };

  return (
    <aside className={`ai-panel${open ? " open" : ""}`} aria-hidden={!open}>
      <header className="ai-head">
        <Sparkles size={15} />
        <strong>Asystent AI</strong>
        <span className="grow" />
        {msgs.length > 0 && (
          <button className="btn sm" onClick={reset}>
            Nowa rozmowa
          </button>
        )}
        <button className="icon-btn sm ghost" onClick={onClose} title="Zamknij">
          <X size={14} />
        </button>
      </header>

      {status && !status.has_key ? (
        <div className="ai-nokey">
          <p>Asystent wymaga klucza API {PROVIDERS[status.provider].label}. Klucz jest przechowywany w Pęku kluczy systemu i nigdy nie opuszcza aplikacji poza zapytaniami do API.</p>
          <button className="btn primary" onClick={onOpenSettings}>
            Ustaw klucz API
          </button>
        </div>
      ) : (
        <>
          <RunCtx.Provider value={{ run: runCmd, cancel: cancelRun, skip: skipCmd, busy: streaming }}>
          <div className="ai-msgs" ref={listRef}>
            {msgs.length === 0 && (
              <div className="ai-empty">
                <div className="ai-empty-icon"><Sparkles size={20} /></div>
                <div className="ai-empty-title">W czym pomóc?</div>
                <div className="ai-empty-sub">Zapytaj o komendę, błąd albo o to, co robi polecenie. Widzę ostatni wynik terminala.</div>
                <div className="ai-suggest">
                  {([
                    [Bug, "Wyjaśnij ostatni błąd", "Wyjaśnij ostatni błąd w terminalu i zaproponuj poprawkę.", true],
                    [HelpCircle, "Co robi ostatnia komenda?", "Co robi ostatnia komenda i jej wynik?", true],
                    [TermIcon, "Znajdź duże pliki w tym katalogu", "Jak znaleźć 10 największych plików w bieżącym katalogu?", false],
                  ] as const).map(([Icon, label, prompt, out]) => (
                    <button key={label} disabled={streaming} onClick={() => void send(prompt, out)}><Icon size={14} /> {label}</button>
                  ))}
                </div>
              </div>
            )}
            {msgs.map((m, i) => (
              <div key={i} className={`ai-msg ${m.run ? "run" : m.role}`}>
                {m.run ? (
                  <span className="ai-run-note"><TermIcon size={12} /><code>{m.run.cmd.split("\n")[0]}</code><span className={`ai-run-meta ${m.run.code === 0 ? "ok" : "bad"}`}>{m.run.skipped ? "pominięto" : m.run.code === null ? "przerwano" : `exit ${m.run.code}`}</span>{!m.run.skipped && <span className="ai-run-meta">{fmtMs(m.run.ms)}</span>}</span>
                ) : m.role === "user" ? m.content : <LatestCtx.Provider value={i === msgs.length - 1 && !streaming}><Markdown text={m.content} onSend={onSend} /></LatestCtx.Provider>}
                {streaming && i === msgs.length - 1 && m.role === "assistant" && <span className="ai-caret" />}
              </div>
            ))}
            {error && <div className="mcp-error">{error}</div>}
          </div>

          </RunCtx.Provider>
          <div className="ai-compose">
            <div className="ai-composer">
              <textarea
                ref={inputRef}
                rows={2}
                value={input}
                placeholder="Napisz wiadomość…"
                onChange={(e) => setInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                    e.preventDefault();
                    submit();
                  }
                }}
              />
              <div className="ai-composer-bar">
                <label className="ai-ctx" title="Dołącz ostatni wynik terminala do pytania">
                  <Switch checked={withOutput} onChange={setWithOutput} label="Kontekst terminala" /> Kontekst terminala
                </label>
                {streaming ? (
                  <button className="ai-send stop" onClick={stop} title="Zatrzymaj"><Square size={12} /></button>
                ) : (
                  <button className="ai-send" onClick={submit} disabled={!input.trim()} title="Wyślij (Enter)"><ArrowUp size={15} /></button>
                )}
              </div>
            </div>
          </div>
        </>
      )}
    </aside>
  );
}

// ---------- settings ----------

export function AiSettings() {
  const [status, setStatus] = useState<Status | null>(null);
  const [key, setKey] = useState("");
  const [msg, setMsg] = useState("");

  const load = useCallback(() => { invoke<Status>("ai_status").then(setStatus, (e) => setMsg(errText(e))); }, []);
  useEffect(load, [load]);
  const { models, error: modelsError } = useModels(status);
  if (!status) return null;
  const prov = PROVIDERS[status.provider];

  const run = async (f: () => Promise<unknown>) => {
    try { await f(); setMsg(""); load(); } catch (e) { setMsg(errText(e)); }
  };
  const setProvider = (provider: Provider) => { setKey(""); run(() => invoke("ai_set_provider", { provider })); };
  const save = () => run(async () => { await invoke("secret_set", { key: prov.key, value: key.trim() }); setKey(""); });
  const remove = () => run(() => invoke("secret_delete", { key: prov.key }));
  const setModel = (model: string) => { setStatus({ ...status, model }); invoke("ai_set_model", { model }).catch((e) => setMsg(errText(e))); };

  return (
    <section className="set-group">
      <h2>Asystent AI</h2>
      <div className="set-card">
        <SettingRow title="Dostawca" hint="Każdy dostawca ma własny klucz i własną listę modeli.">
          <div className="seg compact">
            {(Object.keys(PROVIDERS) as Provider[]).map((p) => (
              <button key={p} className={status.provider === p ? "on" : ""} onClick={() => setProvider(p)}>{PROVIDERS[p].label}</button>
            ))}
          </div>
        </SettingRow>
        <SettingRow title={`Klucz API ${prov.label}`}
          hint={<>{status.has_key ? <span className="ai-key-ok">● Zapisany w Pęku kluczy</span> : "Brak klucza."} Klucz utworzysz na{" "}
            <a href={prov.url} onClick={(e) => { e.preventDefault(); openUrl(prov.url).catch(() => {}); }}>{prov.host}</a>.</>}>
          {status.has_key && <button className="btn sm" onClick={remove}>Usuń</button>}
        </SettingRow>
        <div className="set-row">
          <input className="field grow mono" type="password" autoComplete="off" value={key} onChange={(e) => setKey(e.target.value)}
            placeholder={status.has_key ? "Wklej nowy klucz, aby zastąpić obecny" : prov.placeholder} onKeyDown={(e) => e.key === "Enter" && key.trim() && save()} />
          <button className="btn primary sm" disabled={!key.trim()} onClick={save}>Zapisz</button>
        </div>
        {status.has_key && (
          <SettingRow title="Model" hint={modelsError || prov.modelHint || (models.length ? "Lista modeli dostępnych dla Twojego klucza." : "Pobieranie listy modeli…")}>
            {models.length > 0 && (
              <select className="select" value={status.model} onChange={(e) => setModel(e.target.value)}>
                {!status.model && <option value="">Wybierz model…</option>}
                {models.map((m) => <option key={m.id} value={m.id}>{m.label}</option>)}
              </select>
            )}
          </SettingRow>
        )}
        {msg && <div className="set-row"><div className="mcp-error">{msg}</div></div>}
      </div>
    </section>
  );
}

// ---------- command bar ----------

export function AiCommandBar({
  getContext,
  onSend,
  onClose,
}: {
  getContext(): Ctx;
  onSend(text: string, enter: boolean): void;
  onClose(): void;
}) {
  const [prompt, setPrompt] = useState("");
  const [cmd, setCmd] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const submit = async () => {
    if (!prompt.trim() || busy) return;
    setBusy(true);
    setError("");
    setCmd("");
    const c = getContext();
    try {
      setCmd(await invoke<string>("ai_suggest", { prompt: prompt.trim(), context: { cwd: c.cwd, os: guessOs() } }));
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="ai-cmdbar">
      <div className="ai-cmdbar-row">
        <Sparkles size={14} />
        <input
          autoFocus
          className="grow"
          value={prompt}
          placeholder="Opisz, co chcesz zrobić…"
          onChange={(e) => setPrompt(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") void submit();
            else if (e.key === "Escape") onClose();
          }}
        />
        <button className="btn sm primary" disabled={busy || !prompt.trim()} onClick={() => void submit()}>
          {busy ? "…" : "Podpowiedz"}
        </button>
        <button className="icon-btn sm ghost" onClick={onClose} title="Zamknij">
          <X size={14} />
        </button>
      </div>
      {error && <div className="mcp-error">{error}</div>}
      {cmd && (
        <div className="ai-cmdbar-result">
          <code className="mono grow">{cmd}</code>
          <CmdActions cmd={cmd} onSend={onSend} showCopy={false} />
        </div>
      )}
    </div>
  );
}
