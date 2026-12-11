import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useT } from "../i18n";
import { Check, ChevronDown, Layers, Pencil, Plus, Trash2 } from "lucide-react";

export interface Workspace { id: string; name: string }

/** Sidebar dropdown: switch, create, rename and delete workspaces (groups of tabs with their own saved layout). */
export default function WorkspaceMenu({ workspaces, current, tabCounts, onSwitch, onCreate, onRename, onDelete, compact }: {
  compact?: boolean;
  workspaces: Workspace[];
  current: string;
  tabCounts: Record<string, number>;
  onSwitch(id: string): void;
  onCreate(name: string): void;
  onRename(id: string, name: string): void;
  onDelete(id: string): void;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState<string | null>(null); // workspace id, or "new"
  const [confirmDel, setConfirmDel] = useState<string | null>(null);
  const ref = useRef<HTMLDivElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  // the collapsed sidebar clips its overflow, so there the menu opens beside it, outside the sidebar
  const [at, setAt] = useState<{ top: number; left: number } | null>(null);
  useLayoutEffect(() => {
    if (!open || !compact) return setAt(null);
    const r = ref.current?.getBoundingClientRect();
    if (r) setAt({ top: r.top, left: r.right + 8 });
  }, [open, compact]);

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => { if (!ref.current?.contains(e.target as Node) && !menuRef.current?.contains(e.target as Node)) { setOpen(false); setEditing(null); setConfirmDel(null); } };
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
    <input className="ws-input" autoFocus defaultValue={initial} placeholder={t("workspace.namePlaceholder")}
      onBlur={(e) => commit(e.target.value)}
      onKeyDown={(e) => { if (e.key === "Enter") commit(e.currentTarget.value); if (e.key === "Escape") setEditing(null); }} />
  );

  const wrap = (menu: React.ReactNode) => (at ? createPortal(menu, document.body) : menu);
  return (
    <div className="ws-wrap" ref={ref}>
      <button className="workspace" onClick={() => setOpen(!open)} title={compact && !open ? cur?.name : undefined}>
        <Layers size={16} />
        <span>{cur?.name ?? "Workspace"}</span>
        <ChevronDown size={14} className="dim" />
      </button>
      {open && (!compact || at) && wrap(
        <div className="ws-menu" ref={menuRef} style={at ? { position: "fixed", top: at.top, left: at.left, right: "auto", width: 260 } : undefined}>
          {workspaces.map((w) => (
            <div key={w.id} className={`ws-item ${w.id === current ? "on" : ""}`}
              onClick={() => { if (editing !== w.id) { onSwitch(w.id); setOpen(false); } }}>
              <span className="ws-check">{w.id === current && <Check size={14} />}</span>
              {editing === w.id ? input(w.name) : <span className="grow">{w.name}</span>}
              <span className="dim small">{tabCounts[w.id] ? t("workspace.tabs", { count: tabCounts[w.id] }) : ""}</span>
              <button className="icon-btn sm ghost" title={t("workspace.rename")} onClick={(e) => { e.stopPropagation(); setEditing(w.id); }}><Pencil size={12} /></button>
              {workspaces.length > 1 && (confirmDel === w.id
                ? <button className="btn sm primary danger" onClick={(e) => { e.stopPropagation(); setConfirmDel(null); onDelete(w.id); }}>{t("common.delete")}</button>
                : <button className="icon-btn sm ghost" title={t("workspace.deleteTitle")} onClick={(e) => { e.stopPropagation(); setConfirmDel(w.id); }}><Trash2 size={12} /></button>)}
            </div>
          ))}
          <div className="ws-sep" />
          {editing === "new"
            ? <div className="ws-item"><span className="ws-check"><Plus size={14} /></span>{input("")}</div>
            : <div className="ws-item" onClick={() => setEditing("new")}><span className="ws-check"><Plus size={14} /></span><span>{t("workspace.new")}</span></div>}
          <div className="ws-hint">{t("workspace.hint")}</div>
        </div>,
      )}
    </div>
  );
}
