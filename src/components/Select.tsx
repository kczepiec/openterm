import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, ChevronsUpDown } from "lucide-react";
import "./Select.css";

export type SelectOption = { value: string; label: string; icon?: React.ReactNode; /** Dim text after the label, e.g. to tell same-named items apart. */ hint?: string };

type Props = {
  value: string;
  onChange: (value: string) => void;
  options: SelectOption[];
  /** Accessible name, also the tooltip. */
  label: string;
  /** Shown in the button when the chosen option has no icon of its own. */
  icon?: React.ReactNode;
  size?: "sm" | "md";
  className?: string;
  disabled?: boolean;
};

/**
 * A select drawn by OpenTerm instead of the native popup. The list opens in a portal with fixed
 * position, so drawers and scrolling columns don't cut it off; it flips up when there is no room
 * below. Keys: arrows/Home/End move, Enter or Space picks, Escape and Tab close.
 */
export default function Select({ value, onChange, options, label, icon, size = "md", className = "", disabled }: Props) {
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const [pos, setPos] = useState<{ left: number; top?: number; bottom?: number; width: number; maxHeight: number } | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const id = useId();
  const current = options.find((o) => o.value === value) ?? options[0];

  const place = () => {
    const r = button.current?.getBoundingClientRect();
    if (!r) return;
    const below = window.innerHeight - r.bottom - 12, above = r.top - 12;
    const up = below < 220 && above > below;
    const width = Math.max(r.width, 200);
    const left = Math.min(r.left, window.innerWidth - width - 8);
    setPos(up ? { left, bottom: window.innerHeight - r.top + 6, width, maxHeight: Math.min(320, above) }
      : { left, top: r.bottom + 6, width, maxHeight: Math.min(320, below) });
  };

  const show = () => {
    if (disabled) return;
    place();
    setActive(Math.max(0, options.findIndex((o) => o.value === value)));
    setOpen(true);
  };
  const close = (focus = true) => { setOpen(false); if (focus) button.current?.focus(); };
  const pick = (i: number) => { const o = options[i]; if (o) { if (o.value !== value) onChange(o.value); close(); } };

  useLayoutEffect(() => { if (open) list.current?.focus(); }, [open]);
  useEffect(() => { if (open) list.current?.children[active]?.scrollIntoView({ block: "nearest" }); }, [open, active]);
  useEffect(() => {
    if (!open) return;
    const away = (e: PointerEvent) => {
      const t = e.target as Node;
      if (!list.current?.contains(t) && !button.current?.contains(t)) close(false);
    };
    // the list is fixed to the button: scrolling or resizing anything else would leave it behind
    const moved = (e: Event) => { if (!list.current?.contains(e.target as Node)) close(false); };
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("scroll", moved, true);
    window.addEventListener("resize", moved);
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("scroll", moved, true);
      window.removeEventListener("resize", moved);
    };
  }, [open]);

  const onListKey = (e: React.KeyboardEvent) => {
    const last = options.length - 1;
    const keys: Record<string, () => void> = {
      ArrowDown: () => setActive((i) => Math.min(last, i + 1)),
      ArrowUp: () => setActive((i) => Math.max(0, i - 1)),
      Home: () => setActive(0),
      End: () => setActive(last),
      Enter: () => pick(active),
      " ": () => pick(active),
      Escape: () => close(),
      Tab: () => close(),
    };
    const run = keys[e.key];
    if (!run) return;
    if (e.key !== "Tab") e.preventDefault();
    // Escape closes only the list, not the drawer around it
    e.stopPropagation();
    run();
  };

  return (
    <>
      <button ref={button} type="button" className={`sel sel-${size}${open ? " open" : ""} ${className}`} title={label} aria-label={label}
        aria-haspopup="listbox" aria-expanded={open} aria-controls={open ? id : undefined} disabled={disabled}
        onClick={() => (open ? close() : show())}
        onKeyDown={(e) => { if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); show(); } }}>
        <span className="sel-icon">{current?.icon ?? icon}</span>
        <span className="sel-label">{current?.label}</span>
        <ChevronsUpDown className="sel-caret" size={12} />
      </button>
      {open && pos && createPortal(
        <ul ref={list} id={id} className={`sel-list${pos.bottom !== undefined ? " up" : ""}`} role="listbox" aria-label={label} tabIndex={-1}
          aria-activedescendant={`${id}-${active}`} onKeyDown={onListKey}
          style={{ left: pos.left, top: pos.top, bottom: pos.bottom, minWidth: pos.width, maxHeight: pos.maxHeight }}>
          {options.map((o, i) => (
            <li key={o.value} id={`${id}-${i}`} role="option" aria-selected={o.value === value}
              className={`sel-opt${i === active ? " active" : ""}${o.value === value ? " on" : ""}`}
              onPointerMove={() => setActive(i)} onClick={() => pick(i)}>
              {o.icon && <span className="sel-icon">{o.icon}</span>}
              <span className="sel-label">{o.label}{o.hint && <span className="sel-hint">{o.hint}</span>}</span>
              {o.value === value && <Check className="sel-check" size={13} />}
            </li>
          ))}
        </ul>,
        document.body,
      )}
    </>
  );
}
