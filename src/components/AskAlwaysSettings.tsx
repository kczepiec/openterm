import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Plus, RotateCcw, X } from "lucide-react";
import { useT } from "../i18n";
import { askPattern, isAskPattern } from "./autoMode";
import { patternLabel } from "./approvalState";
import "./ApprovalBox.css";

/** Settings › Providers: commands Claude always asks about, in every mode (providers.rs `agent_ask_set`). */
export function AskAlwaysSettings() {
  const t = useT();
  const [list, setList] = useState<string[] | null>(null);
  const [text, setText] = useState("");
  const [msg, setMsg] = useState("");
  useEffect(() => { invoke<string[]>("agent_ask_get").then(setList, (e) => setMsg(String(e))); }, []);
  const save = async (next: string[] | null) => {
    try { setList(await invoke<string[]>("agent_ask_set", { list: next })); setMsg(""); } catch (e) { setMsg(String(e)); }
  };
  const p = askPattern(text);
  const ok = text.trim() !== "" && isAskPattern(p);
  const add = () => {
    if (!ok || !list) return;
    if (!list.includes(p)) void save([...list, p]);
    setText("");
  };
  return (
    <section className="set-group">
      <h2>{t("settings.askAlways")}</h2>
      <div className="set-card">
        <div className="set-row col">
          <div className="set-text"><div>{t("settings.askAlways")}</div><div className="setting-hint">{t("settings.askAlwaysHint")}</div></div>
          <ul className="ask-list">
            {(list ?? []).map((x) => (
              <li key={x} title={x}>
                <code>{patternLabel(x)}</code>
                <button className="icon-btn sm ghost" aria-label={t("settings.askRemove", { pattern: x })} onClick={() => list && void save(list.filter((y) => y !== x))}><X size={12} /></button>
              </li>
            ))}
          </ul>
          <div className="ask-add">
            <input className="apv-input mono" value={text} placeholder={t("settings.askPh")} spellCheck={false}
              onChange={(e) => setText(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") add(); }} />
            <button className="btn sm" disabled={!ok} onClick={add}><Plus size={13} />{t("settings.askAdd")}</button>
            <button className="btn sm ghost" onClick={() => void save(null)} title={t("settings.askReset")}><RotateCcw size={13} />{t("settings.askReset")}</button>
          </div>
          {text.trim() && !ok && <div className="mcp-error">{t("settings.askBad")}</div>}
          {msg && <div className="mcp-error">{msg}</div>}
        </div>
      </div>
    </section>
  );
}
