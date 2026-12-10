import { useState } from "react";
import { TriangleAlert } from "lucide-react";
import { fillPlaceholders, placeholders, placeholderLabel } from "../snippetLibrary";
import { useT } from "../i18n";
import type { RunnableSnippet } from "./SnippetsView";

/** Asks for `{{placeholder}}` values and/or confirms a destructive command before it is sent. */
export default function SnippetRunDialog({ snippet, enter, onRun, onClose }: {
  snippet: RunnableSnippet;
  enter: boolean;
  onRun: (command: string, enter: boolean) => void;
  onClose: () => void;
}) {
  const t = useT();
  const names = placeholders(snippet.command);
  const [values, setValues] = useState<Record<string, string>>({});
  const command = fillPlaceholders(snippet.command, values);
  const missing = names.some((n) => !values[n]?.trim());

  return (
    <div className="overlay" onMouseDown={onClose}>
      <form className="palette run-dialog" onMouseDown={(e) => e.stopPropagation()}
        onSubmit={(e) => { e.preventDefault(); if (!missing) { onClose(); onRun(command, enter); } }}
        onKeyDown={(e) => e.key === "Escape" && onClose()}>
        <div className="run-head">{snippet.name}</div>
        {snippet.danger && (
          <div className="run-warn"><TriangleAlert size={15} /> {t("snippets.dangerWarn")}</div>
        )}
        {names.map((n, i) => (
          <label key={n} className="run-field">
            <span>{placeholderLabel(n)}</span>
            <input autoFocus={i === 0} className="mono" value={values[n] ?? ""} onChange={(e) => setValues({ ...values, [n]: e.target.value })} />
          </label>
        ))}
        <code className="run-preview">{command}</code>
        <div className="form-actions">
          <button className="btn" type="button" onClick={onClose}>{t("common.cancel")}</button>
          <button className={`btn primary ${snippet.danger ? "danger" : ""}`} type="submit" disabled={missing} autoFocus={names.length === 0}>
            {enter ? t("common.run") : t("snippets.insert")}
          </button>
        </div>
      </form>
    </div>
  );
}
