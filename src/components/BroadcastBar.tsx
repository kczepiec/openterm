import { useEffect, useRef, useState } from "react";
import { broadcast, notifyBroadcast, subscribeBroadcast } from "./TerminalPane";
import { useT } from "../i18n";
import "./BroadcastBar.css";

interface Props {
  panes: { key: string; label: string }[];
  onClose: () => void;
}

/** Mounting the bar turns broadcast on (all panes selected); unmounting turns it off. */
export default function BroadcastBar({ panes, onClose }: Props) {
  const t = useT();
  const [, tick] = useState(0);
  const keys = panes.map((p) => p.key).join("|");
  const known = useRef(new Set<string>());

  useEffect(() => {
    broadcast.enabled = true;
    notifyBroadcast();
    const un = subscribeBroadcast(() => tick((n) => n + 1));
    return () => {
      un();
      broadcast.enabled = false;
      broadcast.targets.clear();
      known.current.clear();
      notifyBroadcast();
    };
  }, []);

  // keep targets in sync with the open panes; new panes join by default
  useEffect(() => {
    const open = new Set(panes.map((p) => p.key));
    const seen = known.current;
    for (const k of open) if (!seen.has(k)) { seen.add(k); broadcast.targets.add(k); }
    for (const k of [...seen]) if (!open.has(k)) { seen.delete(k); broadcast.targets.delete(k); }
    notifyBroadcast();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [keys]);

  const toggle = (k: string) => {
    if (!broadcast.targets.delete(k)) broadcast.targets.add(k);
    notifyBroadcast();
  };
  const all = () => {
    panes.forEach((p) => broadcast.targets.add(p.key));
    notifyBroadcast();
  };

  return (
    <div className="bcast-bar">
      <span className="bcast-label"><span className="bcast-dot" /> {t("broadcast.label")}</span>
      <div className="bcast-chips">
        {panes.map((p) => (
          <button key={p.key} className={`bcast-chip ${broadcast.targets.has(p.key) ? "on" : ""}`} onClick={() => toggle(p.key)}>{p.label}</button>
        ))}
      </div>
      <button className="bcast-link" onClick={all}>{t("broadcast.all")}</button>
      <button className="bcast-link" onClick={onClose}>{t("broadcast.off")}</button>
    </div>
  );
}
