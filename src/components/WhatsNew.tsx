import { Sparkles } from "lucide-react";
import changelog from "../changelog.json";
import { useLang, useT } from "../i18n";
import "./WhatsNew.css";

type Entry = { version: string; en: string[]; pl: string[] };

const parts = (v: string) => v.split(".").map(Number);
/** a > b for plain X.Y.Z versions. */
export function newer(a: string, b: string) {
  const [x, y] = [parts(a), parts(b)];
  for (let i = 0; i < 3; i++) if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) > (y[i] ?? 0);
  return false;
}

/** Release notes for everything after `since` up to `current` (just `current` when `since` is unknown). */
export function entriesBetween(since: string | null, current: string): Entry[] {
  return (changelog as Entry[]).filter((e) => !newer(e.version, current) && (since ? newer(e.version, since) : e.version === current));
}

export default function WhatsNew({ entries, onClose }: { entries: Entry[]; onClose: () => void }) {
  const t = useT();
  const lang = useLang();
  const [latest, ...older] = entries;
  return (
    <div className="overlay wn-overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="wn-sheet" role="dialog" aria-label={t("whatsNew.title", { version: latest.version })}>
        <div className="wn-icon"><Sparkles size={20} /></div>
        <h2>{t("whatsNew.title", { version: latest.version })}</h2>
        <ul className="wn-list">
          {latest[lang].map((line) => <li key={line}>{line}</li>)}
        </ul>
        {older.map((e) => (
          <div key={e.version} className="wn-older">
            <div className="wn-older-title">{t("whatsNew.earlier", { version: e.version })}</div>
            <ul className="wn-list">{e[lang].map((line) => <li key={line}>{line}</li>)}</ul>
          </div>
        ))}
        <div className="wn-foot">
          <button className="btn primary" autoFocus onClick={onClose}>{t("whatsNew.close")}</button>
        </div>
      </div>
    </div>
  );
}
