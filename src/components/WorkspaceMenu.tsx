import { useEffect, useRef, useState } from "react";
import { Check, ChevronDown, Layers, Pencil, Plus, Trash2 } from "lucide-react";

const plural = (n: number) => `${n} ${n === 1 ? "karta" : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? "karty" : "kart"}`;

export interface Workspace { id: string; name: string }

/** Sidebar dropdown: switch, create, rename and delete workspaces (groups of tabs with their own saved layout). */
export default function WorkspaceMenu({ workspaces, current, tabCounts, onSwitch, onCreate, onRename, onDelete }: {
  workspaces: Workspace[];
  current: string;
  tabCounts: Record<string, number>;
  onSwitch(id: string): void;
  onCreate(name: string): void;
  onRename(id: string, name: string): void;
  onDelete(id: string): void;
}) {
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState<string | null>(null); // workspace id, or "new"
  const [confirmDel, setConfirmDel] = useState<string | null>(null);
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => { if (!ref.current?.contains(e.target as Node)) { setOpen(false); setEditing(null); setConfirmDel(null); } };
    document.addEventListener("mousedown", close);
    return () => document.removeEventListener("mousedown", close);
  }, [open]);

  const cur = workspaces.find((w) => w.id === current);
  const commit = (value: string) => {
    const name = value.trim();
    if (name) editing === "new" ? onCreate(name) : editing && onRename(editing, name);
    setEditing(null);
  };
  const input = (initial: string) => (
    <input className="ws-input" autoFocus defaultValue={initial} placeholder="Nazwa workspace'u"
      onBlur={(e) => commit(e.target.value)}
      onKeyDown={(e) => { if (e.key === "Enter") commit(e.currentTarget.value); if (e.key === "Escape") setEditing(null); }} />
  );

  return (
    <div className="ws-wrap" ref={ref}>
      <button className="workspace" onClick={() => setOpen(!open)}>
        <Layers size={16} />
        <span>{cur?.name ?? "Workspace"}</span>
        <ChevronDown size={14} className="dim" />
      </button>
      {open && (
        <div className="ws-menu">
          {workspaces.map((w) => (
            <div key={w.id} className={`ws-item ${w.id === current ? "on" : ""}`}
              onClick={() => { if (editing !== w.id) { onSwitch(w.id); setOpen(false); } }}>
              <span className="ws-check">{w.id === current && <Check size={14} />}</span>
              {editing === w.id ? input(w.name) : <span className="grow">{w.name}</span>}
              <span className="dim small">{tabCounts[w.id] ? plural(tabCounts[w.id]) : ""}</span>
              <button className="icon-btn sm ghost" title="Zmień nazwę" onClick={(e) => { e.stopPropagation(); setEditing(w.id); }}><Pencil size={12} /></button>
              {workspaces.length > 1 && (confirmDel === w.id
                ? <button className="btn sm primary danger" onClick={(e) => { e.stopPropagation(); setConfirmDel(null); onDelete(w.id); }}>Usuń</button>
                : <button className="icon-btn sm ghost" title="Usuń workspace (zamyka jego karty)" onClick={(e) => { e.stopPropagation(); setConfirmDel(w.id); }}><Trash2 size={12} /></button>)}
            </div>
          ))}
          <div className="ws-sep" />
          {editing === "new"
            ? <div className="ws-item"><span className="ws-check"><Plus size={14} /></span>{input("")}</div>
            : <div className="ws-item" onClick={() => setEditing("new")}><span className="ws-check"><Plus size={14} /></span><span>Nowy workspace</span></div>}
          <div className="ws-hint">Każdy workspace ma własne karty i podziały. Układ zapisuje się sam i wraca po ponownym uruchomieniu.</div>
        </div>
      )}
    </div>
  );
}
