import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { KeyRound, Lock, Pencil, Plus, ShieldCheck, StickyNote, Trash2, User, X } from "lucide-react";
import "./VaultView.css";

type Kind = "token" | "login" | "note";
type Entry = { id: string; name: string; kind: Kind; username?: string | null; note?: string | null; updated: number };
type Form = { id?: string; name: string; kind: Kind; username: string; note: string; secret: string };

const KINDS: { id: Kind; label: string; icon: typeof KeyRound }[] = [
  { id: "token", label: "Token / klucz API", icon: KeyRound },
  { id: "login", label: "Dane logowania", icon: User },
  { id: "note", label: "Sekretna notatka", icon: StickyNote },
];
const EMPTY: Form = { name: "", kind: "token", username: "", note: "", secret: "" };
const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
const envName = (s: string) => s.toUpperCase().replace(/[\s-]+/g, "_").replace(/[^A-Z0-9_]/g, "");

export default function VaultView() {
  const [items, setItems] = useState<Entry[] | null>(null);
  const [locked, setLocked] = useState("");
  const [form, setForm] = useState<Form | null>(null);
  const [error, setError] = useState("");
  const [confirmDel, setConfirmDel] = useState("");

  const load = useCallback(() => {
    invoke<Entry[]>("vault_list").then((l) => { setItems(l); setLocked(""); }, (e) => setLocked(errText(e)));
  }, []);
  useEffect(load, [load]);

  const unlock = () => invoke("vault_unlock").then(load, (e) => setLocked(errText(e)));
  const save = async () => {
    if (!form) return;
    try {
      await invoke("vault_save", {
        item: { id: form.id ?? null, name: form.name, kind: form.kind, username: form.kind === "login" ? form.username : null, note: form.note },
        secret: form.secret || null,
      });
      setForm(null);
      setError("");
      load();
    } catch (e) { setError(errText(e)); }
  };
  const del = async (id: string) => {
    if (confirmDel !== id) return setConfirmDel(id);
    setConfirmDel("");
    try { await invoke("vault_delete", { id }); load(); } catch (e) { setError(errText(e)); }
  };

  const byKind = (k: Kind) => (items ?? []).filter((i) => i.kind === k);

  return (
    <div className="view vault">
      <header className="vault-hero">
        <div className="vault-hero-icon"><ShieldCheck size={26} /></div>
        <div className="vault-hero-text">
          <h1>Vault</h1>
          <p>Sekrety, których asystent AI używa, ale nigdy ich nie widzi.</p>
          <div className="vault-hero-meta">
            <span className={`vault-state ${locked ? "bad" : "ok"}`}><Lock size={11} /> {locked ? "Zablokowany" : "Odblokowany"}</span>
            {!locked && items && <span>{items.length} {items.length === 1 ? "sekret" : items.length < 5 && items.length > 0 ? "sekrety" : "sekretów"}</span>}
            <span>Pęk kluczy systemu</span>
          </div>
        </div>
        <div className="vault-how">
          <div className="vault-how-label">Jak to działa</div>
          <code><span className="c-dim">$</span> curl -H "Authorization: Bearer <b>$GITHUB_TOKEN</b>" …</code>
          <small>AI pisze nazwę zmiennej → OpenTerm podstawia wartość przy „Uruchom” → wynik wraca z maską <b>[vault:GITHUB_TOKEN]</b>.</small>
        </div>
      </header>

      {locked ? (
        <div className="vault-locked">
          <div className="vault-locked-icon"><Lock size={22} /></div>
          <h3>Sejf jest zablokowany</h3>
          <p>{locked}</p>
          <button className="btn primary" onClick={unlock}>Odblokuj Pęk kluczy</button>
        </div>
      ) : (
        <>
          <div className="vault-toolbar">
            <h2>Sekrety</h2>
            <span className="grow" />
            <button className="btn primary sm" onClick={() => { setForm({ ...EMPTY }); setError(""); }}><Plus size={13} /> Dodaj sekret</button>
          </div>

          {items && items.length === 0 && (
            <div className="vault-empty">
              <div className="vault-locked-icon"><KeyRound size={20} /></div>
              <h3>Brak sekretów</h3>
              <p>Dodaj np. <code>GITHUB_TOKEN</code>, a potem napisz asystentowi „pokaż moje repozytoria na GitHubie”.</p>
              <button className="btn sm" onClick={() => { setForm({ ...EMPTY }); setError(""); }}><Plus size={13} /> Dodaj pierwszy</button>
            </div>
          )}

          {KINDS.filter((k) => byKind(k.id).length).map((k) => (
            <section key={k.id} className="vault-group">
              <div className="vault-group-title"><k.icon size={12} /> {k.label} <span>{byKind(k.id).length}</span></div>
              <div className="vault-grid">
                {byKind(k.id).map((it) => (
                  <article key={it.id} className="vault-card">
                    <div className="vault-card-top">
                      <span className={`vault-card-icon k-${it.kind}`}><k.icon size={15} /></span>
                      <div className="vault-card-actions">
                        <button className="icon-btn sm ghost" title="Edytuj" onClick={() => { setForm({ id: it.id, name: it.name, kind: it.kind, username: it.username ?? "", note: it.note ?? "", secret: "" }); setError(""); }}><Pencil size={13} /></button>
                        <button className={`icon-btn sm ghost${confirmDel === it.id ? " danger" : ""}`} title={confirmDel === it.id ? "Kliknij ponownie, aby usunąć" : "Usuń"} onClick={() => void del(it.id)}><Trash2 size={13} /></button>
                      </div>
                    </div>
                    <code className="vault-card-name">${it.name}</code>
                    <div className="vault-card-note">{it.note || <i>bez opisu</i>}</div>
                    <div className="vault-card-secret">
                      {it.username && <span className="vault-user"><User size={11} /> {it.username}</span>}
                      <span className="vault-mask">{"•".repeat(12)}</span>
                      {confirmDel === it.id && <span className="vault-del-hint">kliknij ponownie</span>}
                    </div>
                  </article>
                ))}
              </div>
            </section>
          ))}
          {error && !form && <div className="mcp-error">{error}</div>}
        </>
      )}

      {form && (
        <div className="overlay vault-overlay" onMouseDown={(e) => e.target === e.currentTarget && setForm(null)}>
          <div className="vault-sheet" role="dialog" aria-label={form.id ? "Edytuj sekret" : "Nowy sekret"}>
            <div className="vault-form-head">
              <strong>{form.id ? "Edytuj sekret" : "Nowy sekret"}</strong>
              <button className="icon-btn sm ghost" onClick={() => setForm(null)} title="Anuluj"><X size={14} /></button>
            </div>
            <div className="vault-kinds">
              {KINDS.map((k) => (
                <button key={k.id} className={form.kind === k.id ? "on" : ""} onClick={() => setForm({ ...form, kind: k.id })}><k.icon size={15} /><span>{k.label}</span></button>
              ))}
            </div>
            <label className="vault-field">
              <span>Nazwa zmiennej</span>
              <div className="vault-name-input"><i>$</i><input className="field mono" autoFocus placeholder="GITHUB_TOKEN" value={form.name} onChange={(e) => setForm({ ...form, name: envName(e.target.value) })} /></div>
            </label>
            {form.kind === "login" && (
              <label className="vault-field">
                <span>Użytkownik</span>
                <input className="field" autoComplete="off" value={form.username} onChange={(e) => setForm({ ...form, username: e.target.value })} />
              </label>
            )}
            <label className="vault-field">
              <span>{form.kind === "login" ? "Hasło" : form.kind === "note" ? "Treść" : "Wartość"}</span>
              <input className="field mono" type="password" autoComplete="off" value={form.secret}
                placeholder={form.id ? "Zostaw puste, aby nie zmieniać" : ""} onChange={(e) => setForm({ ...form, secret: e.target.value })}
                onKeyDown={(e) => e.key === "Enter" && void save()} />
            </label>
            <label className="vault-field">
              <span>Opis dla asystenta <i>— widoczny dla AI</i></span>
              <input className="field" placeholder="np. token GitHub z uprawnieniem repo" value={form.note} onChange={(e) => setForm({ ...form, note: e.target.value })} />
            </label>
            {form.name && (
              <div className="vault-usage">
                <span>W komendach:</span>
                <code>${form.name}</code>
                {form.kind === "login" && <><code>${form.name}_USER</code><code>${form.name}_PASSWORD</code></>}
              </div>
            )}
            {error && <div className="mcp-error">{error}</div>}
            <div className="vault-form-foot">
              <span className="vault-foot"><Lock size={11} /> Wartość nie wróci do interfejsu ani do AI</span>
              <span className="grow" />
              <button className="btn sm" onClick={() => setForm(null)}>Anuluj</button>
              <button className="btn primary sm" disabled={!form.name || (!form.id && !form.secret)} onClick={() => void save()}>Zapisz</button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
