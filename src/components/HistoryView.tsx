import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ChevronDown, ChevronRight, ClipboardCopy, CornerDownLeft, Play, Search, Trash2 } from "lucide-react";
import { api, tildify } from "../api";
import { tr, useT } from "../i18n";
import type { CommandRecord } from "./TerminalPane";
import "./HistoryView.css";

interface Props {
  onSend: (text: string, enter: boolean) => void;
}

const ago = (ms: number) => {
  const s = Math.max(0, Math.round((Date.now() - ms) / 1000));
  if (s < 45) return tr("history.justNow");
  if (s < 3600) return tr("history.minAgo", { count: Math.round(s / 60) });
  if (s < 86400) return tr("history.hrAgo", { count: Math.round(s / 3600) });
  return tr("history.dayAgo", { count: Math.round(s / 86400) });
};

const dur = (ms: number) => (ms < 1000 ? `${ms} ms` : ms < 60000 ? `${(ms / 1000).toFixed(1)} s` : `${Math.floor(ms / 60000)} min ${Math.round((ms % 60000) / 1000)} s`);

export default function HistoryView({ onSend }: Props) {
  const t = useT();
  const [items, setItems] = useState<CommandRecord[]>([]);
  const [query, setQuery] = useState("");
  const [dir, setDir] = useState("");
  const [failedOnly, setFailedOnly] = useState(false);
  const [open, setOpen] = useState<number | null>(null);
  const [confirmClear, setConfirmClear] = useState(false);
  const [home, setHome] = useState("");
  const [error, setError] = useState("");
  const filters = useRef({ query, dir, failedOnly });
  filters.current = { query, dir, failedOnly };

  const load = useCallback(() => {
    const f = filters.current;
    invoke<CommandRecord[]>("history_search", { query: f.query || null, failedOnly: f.failedOnly, cwd: f.dir || null, limit: 300 })
      .then((r) => {
        setItems(r);
        setError("");
      })
      .catch((e) => setError(String(e)));
  }, []);

  useEffect(() => {
    api.homeDir().then(setHome).catch(() => {});
  }, []);

  useEffect(() => {
    const tm = setTimeout(load, 150);
    return () => clearTimeout(tm);
  }, [query, dir, failedOnly, load]);

  useEffect(() => {
    let un: (() => void) | null = null;
    let gone = false;
    listen("command-finished", load)
      .then((u) => (gone ? u() : (un = u)))
      .catch(() => {});
    return () => {
      gone = true;
      un?.();
    };
  }, [load]);

  const clear = () => {
    if (!confirmClear) {
      setConfirmClear(true);
      setTimeout(() => setConfirmClear(false), 4000);
      return;
    }
    setConfirmClear(false);
    invoke("history_clear").then(load).catch((e) => setError(String(e)));
  };

  return (
    <div className="view">
      <header className="view-head">
        <div>
          <h1>{t("history.title")}</h1>
          <p>{t("history.subtitle")}</p>
        </div>
        <div className="view-actions">
          <button className={`btn ${confirmClear ? "primary danger" : ""}`} onClick={clear} disabled={!items.length && !confirmClear}>
            <Trash2 size={14} /> {confirmClear ? t("history.confirmClear") : t("history.clear")}
          </button>
        </div>
      </header>

      <div className="hist-filters">
        <div className="search-field">
          <Search size={15} className="dim" />
          <input autoFocus placeholder={t("history.search")} value={query} onChange={(e) => setQuery(e.target.value)} />
        </div>
        <div className="search-field hist-dir">
          <input placeholder={t("history.dir")} value={dir} onChange={(e) => setDir(e.target.value)} />
        </div>
        <button className={`btn ${failedOnly ? "primary" : ""}`} onClick={() => setFailedOnly(!failedOnly)}>{t("history.failedOnly")}</button>
      </div>

      {error && <div className="mcp-error">{error}</div>}
      {!error && items.length === 0 && (
        <div className="empty big">{query || dir || failedOnly ? t("history.noMatch") : t("history.empty")}</div>
      )}

      <div className="hist-list">
        {items.map((r) => {
          const bad = r.exit_code !== null && r.exit_code !== 0;
          const expanded = open === r.id;
          return (
            <div key={r.id} className={`hist-row ${expanded ? "open" : ""}`}>
              <div className="hist-main" onClick={() => setOpen(expanded ? null : r.id)}>
                {expanded ? <ChevronDown size={14} className="dim" /> : <ChevronRight size={14} className="dim" />}
                <span className={`hist-dot ${bad ? "fail" : "ok"}`} title={r.exit_code === null ? t("history.noExit") : t("history.exitCode", { code: r.exit_code })} />
                <div className="hist-text">
                  <span className="hist-cmd mono">{r.command}</span>
                  <span className="hist-meta dim small">
                    {r.cwd ? tildify(r.cwd, home) : "—"} · {ago(r.started_ms)} · {dur(r.duration_ms)}
                    {bad && <span className="hist-code"> · exit {r.exit_code}</span>}
                  </span>
                </div>
                <div className="hist-actions" onClick={(e) => e.stopPropagation()}>
                  <button className="icon-btn sm ghost" title={t("history.rerun")} onClick={() => onSend(r.command, true)}><Play size={13} /></button>
                  <button className="icon-btn sm ghost" title={t("history.insert")} onClick={() => onSend(r.command, false)}><CornerDownLeft size={13} /></button>
                  <button className="icon-btn sm ghost" title={t("history.copy")} onClick={() => navigator.clipboard.writeText(r.command)}><ClipboardCopy size={13} /></button>
                </div>
              </div>
              {expanded && <pre className="run-preview hist-out">{r.output_tail || t("history.noOutput")}</pre>}
            </div>
          );
        })}
      </div>
    </div>
  );
}
