import { useEffect, useRef, useState } from "react";
import { Check, ChevronDown } from "lucide-react";
import OpenTermLogo from "./Logo";
import { beam } from "../beam";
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
  const [showOlder, setShowOlder] = useState(false);
  const logo = useRef<HTMLDivElement>(null);
  // Same iridescent beam as the update tile, landing on the logo once the sheet has settled.
  useEffect(() => {
    const id = setTimeout(() => { if (logo.current) void beam(logo.current, "in", 900); }, 250);
    return () => clearTimeout(id);
  }, []);
  return (
    <div className="overlay wn-overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="wn-sheet" role="dialog" aria-labelledby="wn-title">
        <header className="wn-head">
          <div className="wn-logo" ref={logo}><OpenTermLogo size={40} /></div>
          <span className="wn-pill">{t("whatsNew.updated", { version: latest.version })}</span>
          <h2 id="wn-title">{t("whatsNew.heading")}</h2>
        </header>
        <ul className="wn-list">
          {latest[lang].map((line, i) => (
            <li key={line} style={{ animationDelay: `${120 + i * 50}ms` }}>
              <span className="wn-mark"><Check size={12} strokeWidth={2.6} /></span>
              <span>{line}</span>
            </li>
          ))}
        </ul>
        {older.length > 0 && (
          <div className="wn-older" data-open={showOlder}>
            <button className="wn-older-toggle" onClick={() => setShowOlder((v) => !v)}>
              {t("whatsNew.earlier", { count: older.length })}
              <ChevronDown size={13} />
            </button>
            {showOlder && older.map((e) => (
              <section key={e.version}>
                <h3>{e.version}</h3>
                <ul>{e[lang].map((line) => <li key={line}>{line}</li>)}</ul>
              </section>
            ))}
          </div>
        )}
        <button className="wn-cta" autoFocus onClick={onClose}>{t("whatsNew.close")}</button>
      </div>
    </div>
  );
}
