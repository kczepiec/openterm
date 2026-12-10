import { Fragment, useMemo, useState } from "react";
import { Copy, CornerDownLeft, Plus, Star, Trash2, TriangleAlert, TextCursorInput, Search } from "lucide-react";
import { CATEGORIES, LIBRARY, catLabel, placeholderLabel } from "../snippetLibrary";
import { useT, useLang } from "../i18n";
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
  const t = useT();
  const lang = useLang();
  const [filter, setFilter] = useState<Filter>("all");
  const [q, setQ] = useState("");
  const [adding, setAdding] = useState(false);
  const [draft, setDraft] = useState({ name: "", command: "", category: "" });
  const [copied, setCopied] = useState("");

  const rows: Row[] = useMemo(() => [
    ...own.map((s) => ({ ...s, category: s.category || "Moje", own: true })),
    ...LIBRARY.map((s) => ({ ...s, category: s.catId })), // spread resolves the localized name now
  ], [own, lang]);

  const visible = useMemo(() => {
    const words = q.toLowerCase().split(/\s+/).filter(Boolean);
    return rows.filter((r) => {
      if (filter === "fav" && !favorites.includes(r.id)) return false;
      if (filter === "own" && !r.own) return false;
      if (!["all", "fav", "own"].includes(filter) && r.category !== filter) return false;
      const hay = (r.name + " " + r.command + " " + catLabel(r.category)).toLowerCase();
      return words.every((w) => hay.includes(w));
    });
  }, [rows, filter, q, favorites, lang]);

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
          {side("all", t("snippets.all"))}
          {side("fav", t("snippets.favorites"))}
          {side("own", t("snippets.mine"))}
        </ul>
        <div className="snip-cats-label">{t("snippets.categories")}</div>
        <ul>{CATEGORIES.map((c) => <Fragment key={c}>{side(c, catLabel(c))}</Fragment>)}</ul>
      </aside>

      <section className="snip-main">
        <header className="view-head">
          <div>
            <h1>{t("snippets.title")}</h1>
            <p dangerouslySetInnerHTML={{ __html: t("snippets.subtitle", { count: rows.length }) }} />
          </div>
          <div className="view-actions">
            <button className="btn primary" onClick={() => setAdding(!adding)}><Plus size={14} /> {t("snippets.addOwn")}</button>
          </div>
        </header>

        <div className="quick-connect">
          <div className="search-field">
            <Search size={15} className="dim" />
            <input autoFocus placeholder={t("snippets.searchPlaceholder")} value={q} onChange={(e) => setQ(e.target.value)} />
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
            <label className="span3">{t("snippets.nameLabel")}<input autoFocus value={draft.name} placeholder={t("snippets.namePlaceholder")} onChange={(e) => setDraft({ ...draft, name: e.target.value })} /></label>
            <label className="span3">{t("snippets.categoryLabel")}<input value={draft.category} placeholder={t("snippets.categoryPlaceholder")} list="snip-cats" onChange={(e) => setDraft({ ...draft, category: e.target.value })} />
              <datalist id="snip-cats">{CATEGORIES.map((c) => <option key={c} value={catLabel(c)} />)}</datalist></label>
            <label className="span6">{t("snippets.commandLabel")}<input className="mono" value={draft.command} placeholder="ssh {{host}} 'docker compose pull && docker compose up -d'" onChange={(e) => setDraft({ ...draft, command: e.target.value })} /></label>
            <div className="form-actions">
              <span className="setting-hint grow">{t("snippets.placeholderHint")}</span>
              <button className="btn" type="button" onClick={() => setAdding(false)}>{t("common.cancel")}</button>
              <button className="btn primary" type="submit">{t("common.add")}</button>
            </div>
          </form>
        )}

        {visible.length === 0 && <div className="empty big">{filter === "fav" ? t("snippets.noFavorites") : t("snippets.noResults")}</div>}

        {groups.map((g) => (
          <div key={g || "_"}>
            {grouped && <div className="section-title">{catLabel(g)}</div>}
            <ul className="snip-list">
              {visible.filter((r) => !grouped || r.category === g).map((r) => {
                const foreign = r.os && (r.os === "mac") !== isMac;
                return (
                  <li key={r.id} className="snip-row" onDoubleClick={() => onRun(r, true)}>
                    <button className={`icon-btn sm ghost star ${favorites.includes(r.id) ? "on" : ""}`} title={t("snippets.favorite")} onClick={() => toggleFav(r.id)}>
                      <Star size={14} fill={favorites.includes(r.id) ? "currentColor" : "none"} />
                    </button>
                    <div className="snip-text">
                      <div className="snip-name">
                        {r.name}
                        {!grouped && <span className="tag">{catLabel(r.category)}</span>}
                        {r.os && <span className={`tag ${foreign ? "remote" : ""}`} title={foreign ? t("snippets.onRemoteHost") : undefined}>{r.os === "mac" ? "macOS" : "Linux"}</span>}
                        {r.danger && <span className="tag danger"><TriangleAlert size={11} /> {t("snippets.careful")}</span>}
                      </div>
                      <code className="snip-cmd">{r.command.replace(/\{\{\s*([^}]+?)\s*\}\}/g, (_, n) => `{{${placeholderLabel(n)}}}`)}</code>
                    </div>
                    <div className="snip-actions">
                      {r.own && <button className="icon-btn sm ghost" title={t("snippets.remove")} onClick={() => setOwn(own.filter((s) => s.id !== r.id))}><Trash2 size={13} /></button>}
                      <button className="icon-btn sm ghost" title={t("common.copy")} onClick={() => copy(r)}><Copy size={13} /></button>
                      <button className="btn sm" title={t("snippets.insertTitle")} onClick={() => onRun(r, false)}><TextCursorInput size={13} /> {copied === r.id ? t("common.copied") : t("snippets.insert")}</button>
                      <button className="btn sm primary" onClick={() => onRun(r, true)}><CornerDownLeft size={13} /> {t("common.run")}</button>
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

