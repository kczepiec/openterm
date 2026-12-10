import { Fragment, useMemo, useState } from "react";
import { Copy, CornerDownLeft, Plus, Star, Trash2, TriangleAlert, TextCursorInput, Search } from "lucide-react";
import { CATEGORIES, LIBRARY } from "../snippetLibrary";
import { isMac } from "../api";

export interface Snippet {
  id: string;
  name: string;
  command: string;
  category?: string;
}

export interface RunnableSnippet {
  name: string;
  command: string;
  danger?: boolean;
}

type Filter = "all" | "fav" | "own" | string;

interface Row extends RunnableSnippet {
  id: string;
  category: string;
  os?: "mac" | "linux";
  own?: boolean;
}

export default function SnippetsView({ own, setOwn, favorites, setFavorites, onRun }: {
  own: Snippet[];
  setOwn: (s: Snippet[]) => void;
  favorites: string[];
  setFavorites: (f: string[]) => void;
  onRun: (s: RunnableSnippet, enter: boolean) => void;
}) {
  const [filter, setFilter] = useState<Filter>("all");
  const [q, setQ] = useState("");
  const [adding, setAdding] = useState(false);
  const [draft, setDraft] = useState({ name: "", command: "", category: "" });
  const [copied, setCopied] = useState("");

  const rows: Row[] = useMemo(() => [
    ...own.map((s) => ({ ...s, category: s.category || "Moje", own: true })),
    ...LIBRARY,
  ], [own]);

  const visible = useMemo(() => {
    const words = q.toLowerCase().split(/\s+/).filter(Boolean);
    return rows.filter((r) => {
      if (filter === "fav" && !favorites.includes(r.id)) return false;
      if (filter === "own" && !r.own) return false;
      if (!["all", "fav", "own"].includes(filter) && r.category !== filter) return false;
      const hay = (r.name + " " + r.command + " " + r.category).toLowerCase();
      return words.every((w) => hay.includes(w));
    });
  }, [rows, filter, q, favorites]);

  const count = (f: Filter) =>
    f === "all" ? rows.length : f === "fav" ? favorites.length : f === "own" ? own.length : rows.filter((r) => r.category === f).length;

  const toggleFav = (id: string) => setFavorites(favorites.includes(id) ? favorites.filter((f) => f !== id) : [...favorites, id]);
  const copy = (r: Row) => { navigator.clipboard.writeText(r.command); setCopied(r.id); setTimeout(() => setCopied(""), 1200); };

  const grouped = filter === "all" && !q;
  const groups = grouped ? [...new Set(visible.map((r) => r.category))] : [""];

  const side = (f: Filter, label: string) => (
    <li className={filter === f ? "active" : ""} onClick={() => setFilter(f)}>
      <span>{label}</span><span className="dim">{count(f)}</span>
    </li>
  );

  return (
    <div className="view snippets-view">
      <aside className="snip-cats">
        <ul>
          {side("all", "Wszystkie")}
          {side("fav", "★ Ulubione")}
          {side("own", "Moje")}
        </ul>
        <div className="snip-cats-label">Kategorie</div>
        <ul>{CATEGORIES.map((c) => <Fragment key={c}>{side(c, c)}</Fragment>)}</ul>
      </aside>

      <section className="snip-main">
        <header className="view-head">
          <div>
            <h1>Snippety</h1>
            <p>{rows.length} komend · kliknij <b>Uruchom</b>, aby wysłać do aktywnego terminala, <b>Wstaw</b> — bez Enter</p>
          </div>
          <div className="view-actions">
            <button className="btn primary" onClick={() => setAdding(!adding)}><Plus size={14} /> Własny snippet</button>
          </div>
        </header>

        <div className="quick-connect">
          <div className="search-field">
            <Search size={15} className="dim" />
            <input autoFocus placeholder="Szukaj: docker logs, proxmox snapshot, git stash…" value={q} onChange={(e) => setQ(e.target.value)} />
          </div>
        </div>

        {adding && (
          <form className="form-grid" onSubmit={(e) => {
            e.preventDefault();
            if (!draft.command.trim()) return;
            setOwn([...own, { id: crypto.randomUUID(), name: draft.name.trim() || draft.command.trim(), command: draft.command.trim(), category: draft.category.trim() || undefined }]);
            setDraft({ name: "", command: "", category: "" });
            setAdding(false);
          }}>
            <label className="span3">Nazwa<input autoFocus value={draft.name} placeholder="Deploy na produkcję" onChange={(e) => setDraft({ ...draft, name: e.target.value })} /></label>
            <label className="span3">Kategoria<input value={draft.category} placeholder="Moje" list="snip-cats" onChange={(e) => setDraft({ ...draft, category: e.target.value })} />
              <datalist id="snip-cats">{CATEGORIES.map((c) => <option key={c} value={c} />)}</datalist></label>
            <label className="span6">Komenda<input className="mono" value={draft.command} placeholder="ssh {{host}} 'docker compose pull && docker compose up -d'" onChange={(e) => setDraft({ ...draft, command: e.target.value })} /></label>
            <div className="form-actions">
              <span className="setting-hint grow">{"{{nazwa}}"} w komendzie = pole do uzupełnienia przed uruchomieniem.</span>
              <button className="btn" type="button" onClick={() => setAdding(false)}>Anuluj</button>
              <button className="btn primary" type="submit">Dodaj</button>
            </div>
          </form>
        )}

        {visible.length === 0 && <div className="empty big">{filter === "fav" ? "Brak ulubionych — kliknij ★ przy snippecie." : "Brak wyników"}</div>}

        {groups.map((g) => (
          <div key={g || "_"}>
            {grouped && <div className="section-title">{g}</div>}
            <ul className="snip-list">
              {visible.filter((r) => !grouped || r.category === g).map((r) => {
                const foreign = r.os && (r.os === "mac") !== isMac;
                return (
                  <li key={r.id} className="snip-row" onDoubleClick={() => onRun(r, true)}>
                    <button className={`icon-btn sm ghost star ${favorites.includes(r.id) ? "on" : ""}`} title="Ulubione" onClick={() => toggleFav(r.id)}>
                      <Star size={14} fill={favorites.includes(r.id) ? "currentColor" : "none"} />
                    </button>
                    <div className="snip-text">
                      <div className="snip-name">
                        {r.name}
                        {!grouped && <span className="tag">{r.category}</span>}
                        {r.os && <span className={`tag ${foreign ? "remote" : ""}`} title={foreign ? "Zwykle uruchamiane na zdalnym serwerze (SSH)" : undefined}>{r.os === "mac" ? "macOS" : "Linux"}</span>}
                        {r.danger && <span className="tag danger"><TriangleAlert size={11} /> ostrożnie</span>}
                      </div>
                      <code className="snip-cmd">{r.command}</code>
                    </div>
                    <div className="snip-actions">
                      {r.own && <button className="icon-btn sm ghost" title="Usuń" onClick={() => setOwn(own.filter((s) => s.id !== r.id))}><Trash2 size={13} /></button>}
                      <button className="icon-btn sm ghost" title="Kopiuj" onClick={() => copy(r)}><Copy size={13} /></button>
                      <button className="btn sm" title="Wstaw do terminala bez Enter" onClick={() => onRun(r, false)}><TextCursorInput size={13} /> {copied === r.id ? "Skopiowano" : "Wstaw"}</button>
                      <button className="btn sm primary" onClick={() => onRun(r, true)}><CornerDownLeft size={13} /> Uruchom</button>
                    </div>
                  </li>
                );
              })}
            </ul>
          </div>
        ))}
      </section>
    </div>
  );
}

