import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { KeyRound, Lock, Pencil, Plus, ShieldCheck, StickyNote, Trash2, User, X } from "lucide-react";
import { useT } from "../i18n";
import "./VaultView.css";

type Kind = "token" | "login" | "note";
type Entry = { id: string; name: string; kind: Kind; username?: string | null; note?: string | null; updated: number };
type Form = { id?: string; name: string; kind: Kind; username: string; note: string; secret: string };

const KINDS: { id: Kind; label: string; icon: typeof KeyRound }[] = [
  { id: "token", label: "vault.kind_token", icon: KeyRound },
  { id: "login", label: "vault.kind_login", icon: User },
  { id: "note", label: "vault.kind_note", icon: StickyNote },
];
const EMPTY: Form = { name: "", kind: "token", username: "", note: "", secret: "" };
const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
const envName = (s: string) => s.toUpperCase().replace(/[\s-]+/g, "_").replace(/[^A-Z0-9_]/g, "");

export default function VaultView() {
  const t = useT();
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
      <header className="view-head vault-head">
        <div>
          <h1>Vault</h1>
          <p>{t("vault.subtitle")}</p>
          <div className="vault-meta">
            <span className={`vault-state ${locked ? "bad" : "ok"}`}><Lock size={11} /> {locked ? t("vault.locked") : t("vault.unlocked")}</span>
            {!locked && items && <span>{t("vault.count", { count: items.length })}</span>}
            <span>{t("vault.keychain")}</span>
          </div>
        </div>
        {!locked && <button className="btn primary sm" onClick={() => { setForm({ ...EMPTY }); setError(""); }}><Plus size={13} /> {t("vault.add")}</button>}
      </header>

      <section className="vault-how">
        <span className="vault-how-icon"><ShieldCheck size={16} /></span>
        <div className="vault-how-text">
          <div className="vault-how-label">{t("vault.how_label")}</div>
          <small>{t("vault.how_a")}<b>[vault:GITHUB_TOKEN]</b>{t("vault.how_b")}</small>
        </div>
        <code><span className="c-dim">$</span> curl -H "Authorization: Bearer <b>$GITHUB_TOKEN</b>" …</code>
      </section>

      {locked ? (
        <div className="vault-locked">
          <div className="vault-locked-icon"><Lock size={22} /></div>
          <h3>{t("vault.locked_title")}</h3>
          <p>{locked}</p>
          <button className="btn primary" onClick={unlock}>{t("vault.unlock")}</button>
        </div>
      ) : (
        <>
          {items && items.length === 0 && (
            <div className="vault-empty">
              <div className="vault-locked-icon"><KeyRound size={20} /></div>
              <h3>{t("vault.empty_title")}</h3>
              <p>{t("vault.empty_a")}<code>GITHUB_TOKEN</code>{t("vault.empty_b")}</p>
              <button className="btn sm" onClick={() => { setForm({ ...EMPTY }); setError(""); }}><Plus size={13} /> {t("vault.add_first")}</button>
            </div>
          )}

          {KINDS.filter((k) => byKind(k.id).length).map((k) => (
            <section key={k.id} className="vault-group">
              <div className="vault-group-title"><k.icon size={12} /> {t(k.label)} <span>{byKind(k.id).length}</span></div>
              <div className="vault-grid">
                {byKind(k.id).map((it) => (
                  <article key={it.id} className="vault-card">
                    <div className="vault-card-top">
                      <span className={`vault-card-icon k-${it.kind}`}><k.icon size={15} /></span>
                      <div className="vault-card-actions">
                        <button className="icon-btn sm ghost" title={t("common.edit")} onClick={() => { setForm({ id: it.id, name: it.name, kind: it.kind, username: it.username ?? "", note: it.note ?? "", secret: "" }); setError(""); }}><Pencil size={13} /></button>
                        <button className={`icon-btn sm ghost${confirmDel === it.id ? " danger" : ""}`} title={confirmDel === it.id ? t("common.confirmDelete") : t("common.delete")} onClick={() => void del(it.id)}><Trash2 size={13} /></button>
                      </div>
                    </div>
                    <code className="vault-card-name">${it.name}</code>
                    <div className="vault-card-note">{it.note || <i>{t("vault.noNote")}</i>}</div>
                    <div className="vault-card-secret">
                      {it.username && <span className="vault-user"><User size={11} /> {it.username}</span>}
                      <span className="vault-mask">{"•".repeat(12)}</span>
                      {confirmDel === it.id && <span className="vault-del-hint">{t("vault.confirmHint")}</span>}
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
          <div className="vault-sheet" role="dialog" aria-label={form.id ? t("vault.edit_title") : t("vault.new_title")}>
            <div className="vault-form-head">
              <strong>{form.id ? t("vault.edit_title") : t("vault.new_title")}</strong>
              <button className="icon-btn sm ghost" onClick={() => setForm(null)} title={t("common.cancel")}><X size={14} /></button>
            </div>
            <div className="set-card">
              <div className="set-row col">
                <div className="set-text"><div>{t("vault.kind")}</div></div>
                <div className="nav-pick vault-kinds">
                  {KINDS.map((k) => (
                    <button key={k.id} className={form.kind === k.id ? "on" : ""} onClick={() => setForm({ ...form, kind: k.id })}><k.icon size={14} /><span>{t(k.label)}</span></button>
                  ))}
                </div>
              </div>
            </div>
            <div className="set-card">
              <label className="set-row col vault-field">
                <span>{t("vault.var_name")}</span>
                <div className="vault-name-input"><i>$</i><input className="field mono" autoFocus placeholder="GITHUB_TOKEN" value={form.name} onChange={(e) => setForm({ ...form, name: envName(e.target.value) })} /></div>
                {form.name && (
                  <div className="vault-usage">
                    <span>{t("vault.in_commands")}</span>
                    <code>${form.name}</code>
                    {form.kind === "login" && <><code>${form.name}_USER</code><code>${form.name}_PASSWORD</code></>}
                  </div>
                )}
              </label>
              {form.kind === "login" && (
                <label className="set-row col vault-field">
                  <span>{t("vault.username")}</span>
                  <input className="field" autoComplete="off" value={form.username} onChange={(e) => setForm({ ...form, username: e.target.value })} />
                </label>
              )}
              <label className="set-row col vault-field">
                <span>{form.kind === "login" ? t("vault.password") : form.kind === "note" ? t("vault.content") : t("vault.value")}</span>
                <input className="field mono" type="password" autoComplete="off" value={form.secret}
                  placeholder={form.id ? t("vault.keep_empty") : ""} onChange={(e) => setForm({ ...form, secret: e.target.value })}
                  onKeyDown={(e) => e.key === "Enter" && void save()} />
              </label>
              <label className="set-row col vault-field">
                <span>{t("vault.note_label")}<i>{t("vault.note_vis")}</i></span>
                <input className="field" placeholder={t("vault.note_ph")} value={form.note} onChange={(e) => setForm({ ...form, note: e.target.value })} />
              </label>
            </div>
            {error && <div className="mcp-error">{error}</div>}
            <div className="vault-form-foot">
              <span className="vault-foot"><Lock size={11} /> {t("vault.foot")}</span>
              <span className="grow" />
              <button className="btn sm" onClick={() => setForm(null)}>{t("common.cancel")}</button>
              <button className="btn primary sm" disabled={!form.name || (!form.id && !form.secret)} onClick={() => void save()}>{t("common.save")}</button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
