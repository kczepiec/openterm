import { useEffect, useMemo, useRef, useState } from "react";
import { Search } from "lucide-react";
import { useT } from "../i18n";

export interface Command {
  id: string;
  label: string;
  hint?: string;
  group: string;
  run: () => void;
}

export default function CommandPalette({ commands, dynamic, onClose }: { commands: Command[]; dynamic?: (q: string) => Command[]; onClose: () => void }) {
  const t = useT();
  const [q, setQ] = useState("");
  const [sel, setSel] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLUListElement>(null);

  useEffect(() => input.current?.focus(), []);

  const filtered = useMemo(() => {
    const s = q.toLowerCase().trim();
    const base = s ? commands.filter((c) => (c.label + " " + c.group).toLowerCase().includes(s)) : commands;
    return [...(dynamic?.(q) ?? []), ...base];
  }, [q, commands, dynamic]);

  useEffect(() => setSel(0), [q]);
  useEffect(() => {
    list.current?.querySelector(".active")?.scrollIntoView({ block: "nearest" });
  }, [sel]);

  const exec = (c?: Command) => {
    if (!c) return;
    onClose();
    c.run();
  };

  return (
    <div className="overlay" onMouseDown={onClose}>
      <div className="palette" onMouseDown={(e) => e.stopPropagation()}>
        <div className="palette-input">
          <Search size={16} />
          <input
            ref={input}
            value={q}
            placeholder={t("palette.placeholder")}
            onChange={(e) => setQ(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") onClose();
              else if (e.key === "ArrowDown") { e.preventDefault(); setSel((s) => Math.min(s + 1, filtered.length - 1)); }
              else if (e.key === "ArrowUp") { e.preventDefault(); setSel((s) => Math.max(s - 1, 0)); }
              else if (e.key === "Enter") exec(filtered[sel]);
            }}
          />
        </div>
        <ul className="palette-list" ref={list}>
          {filtered.length === 0 && <li className="palette-empty">{t("palette.empty")}</li>}
          {filtered.map((c, i) => (
            <li key={c.id} className={i === sel ? "active" : ""} onMouseEnter={() => setSel(i)} onClick={() => exec(c)}>
              <span className="palette-group">{c.group}</span>
              <span className="palette-label">{c.label}</span>
              {c.hint && <kbd>{c.hint}</kbd>}
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}
