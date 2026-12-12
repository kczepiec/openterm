import { useEffect, useRef, useState } from "react";
import { ChevronDown, Plus, Sparkles, Wrench, Shuffle, type LucideIcon } from "lucide-react";
import OpenTermLogo from "./Logo";
import { beam } from "../beam";
import changelog from "../changelog.json";
import { useLang, useT, type Lang } from "../i18n";
import "./WhatsNew.css";

export type ChangeType = "added" | "improved" | "fixed" | "changed";
type Change = { type: ChangeType } & Record<Lang, string>;
export type Entry = { version: string; changes: Change[] };

/** Section order in the dialog and in GitHub release notes. */
const TYPES: { type: ChangeType; icon: LucideIcon }[] = [
  { type: "added", icon: Plus },
  { type: "improved", icon: Sparkles },
  { type: "fixed", icon: Wrench },
  { type: "changed", icon: Shuffle },
];

/** Changes of one release grouped by type, in TYPES order, empty groups left out. */
function groups(e: Entry) {
  return TYPES.map((g) => ({ ...g, items: e.changes.filter((c) => c.type === g.type) })).filter((g) => g.items.length);
}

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
      <div className="wn-sheet" role="dialog" tabIndex={-1} aria-labelledby="wn-title">
        <header className="wn-head">
          <div className="wn-logo" ref={logo}><OpenTermLogo size={40} /></div>
          <span className="wn-pill">{t("whatsNew.updated", { version: latest.version })}</span>
          <h2 id="wn-title">{t("whatsNew.heading")}</h2>
        </header>
        <div className="wn-groups">
          {groups(latest).map((g, gi) => (
            <section key={g.type} className="wn-group" style={{ animationDelay: `${120 + gi * 60}ms` }}>
              <h3><g.icon size={12} strokeWidth={2.4} />{t(`whatsNew.type_${g.type}`)}</h3>
              <ul className="wn-list">{g.items.map((c) => <li key={c.en}>{c[lang]}</li>)}</ul>
            </section>
          ))}
        </div>
        {older.length > 0 && (
          <div className="wn-older" data-open={showOlder}>
            <button className="wn-older-toggle" onClick={() => setShowOlder((v) => !v)}>
              {t("whatsNew.earlier", { count: older.length })}
              <ChevronDown size={13} />
            </button>
            {showOlder && older.map((e) => (
              <section key={e.version}>
                <h3>{e.version}</h3>
                {groups(e).map((g) => (
                  <div key={g.type} className="wn-older-group">
                    <span>{t(`whatsNew.type_${g.type}`)}</span>
                    <ul>{g.items.map((c) => <li key={c.en}>{c[lang]}</li>)}</ul>
                  </div>
                ))}
              </section>
            ))}
          </div>
        )}
        <button className="wn-cta" autoFocus onClick={onClose}>{t("whatsNew.close")}</button>
      </div>
    </div>
  );
}
