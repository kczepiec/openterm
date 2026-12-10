import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open, save } from "@tauri-apps/plugin-dialog";
import {
  ArrowUp, Check, Download, File as FileIcon, Folder, FolderPlus, Link2, Pencil, RotateCw, Save, Terminal, Trash2, Upload, X,
} from "lucide-react";
import "./FilesView.css";

interface Conn { id: string; name: string; host: string; user?: string; port?: number; identity?: string }
interface Entry { name: string; kind: "d" | "f" | "l"; target: "d" | "f" | "?"; size: number; mtime: number; mode: string }
type SortKey = "name" | "size" | "mtime";

const sq = (s: string) => `'${s.replace(/'/g, "'\\''")}'`;
const isDir = (e: Entry) => e.kind === "d" || (e.kind === "l" && e.target === "d");

function human(n: number) {
  if (n < 1024) return `${n} B`;
  const u = ["KB", "MB", "GB", "TB"];
  let i = -1;
  do { n /= 1024; i++; } while (n >= 1024 && i < u.length - 1);
  return `${n.toFixed(n < 10 ? 1 : 0)} ${u[i]}`;
}

function when(t: number) {
  return t ? new Date(t * 1000).toLocaleString("pl-PL", { dateStyle: "short", timeStyle: "short" }) : "—";
}

function joinPath(dir: string, name: string) {
  return dir.endsWith("/") ? dir + name : `${dir}/${name}`;
}

function parentOf(p: string) {
  const i = p.replace(/\/+$/, "").lastIndexOf("/");
  return i <= 0 ? "/" : p.slice(0, i);
}

function sshCommand(c: Conn, remote: string) {
  const parts = ["ssh", "-t"];
  if (c.port && c.port !== 22) parts.push("-p", String(c.port));
  if (c.identity) parts.push("-i", sq(c.identity));
  parts.push(sq(c.user ? `${c.user}@${c.host}` : c.host), sq(remote));
  return parts.join(" ");
}

export default function FilesView({ onCommand }: { onCommand: (command: string, title: string) => void }) {
  const [conns, setConns] = useState<Conn[]>([]);
  const [connId, setConnId] = useState("");
  const [path, setPath] = useState("");
  const [pathEdit, setPathEdit] = useState<string | null>(null);
  const [entries, setEntries] = useState<Entry[]>([]);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [sort, setSort] = useState<{ key: SortKey; asc: boolean }>({ key: "name", asc: true });
  const [confirmDel, setConfirmDel] = useState("");
  const [renaming, setRenaming] = useState<{ name: string; value: string } | null>(null);
  const [newDir, setNewDir] = useState<string | null>(null);
  const [dragOver, setDragOver] = useState(false);
  const [editor, setEditor] = useState<{ path: string; text: string; orig: string; saving: boolean; confirmClose: boolean } | null>(null);

  const ctx = useRef({ connId, path });
  ctx.current = { connId, path };
  const loadSeq = useRef(0);

  useEffect(() => {
    invoke<Conn[]>("ssh_conns_get").then(setConns).catch((e) => setError(String(e)));
  }, []);

  const list = useCallback(async (conn: string, p: string) => {
    const seq = ++loadSeq.current;
    setLoading(true);
    setError("");
    try {
      const r = await invoke<Entry[]>("sftp_list", { conn, path: p });
      if (seq !== loadSeq.current) return;
      setEntries(r);
      setPath(p);
      setPathEdit(null);
    } catch (e) {
      if (seq === loadSeq.current) setError(String(e));
    } finally {
      if (seq === loadSeq.current) setLoading(false);
    }
  }, []);

  const connect = useCallback(async (id: string) => {
    setConnId(id);
    setEntries([]);
    setPath("");
    setEditor(null);
    if (!id) return;
    setLoading(true);
    setError("");
    try {
      const home = await invoke<string>("sftp_home", { conn: id });
      await list(id, home || "/");
    } catch (e) {
      setError(String(e));
      setLoading(false);
    }
  }, [list]);

  const reload = () => connId && path && list(connId, path);
  const go = (p: string) => connId && list(connId, p);

  const act = async (label: string, fn: () => Promise<unknown>, reloadAfter = true) => {
    setBusy(label);
    setError("");
    try {
      await fn();
      if (reloadAfter) await list(ctx.current.connId, ctx.current.path);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy("");
    }
  };

  const uploadFiles = useCallback(async (files: string[]) => {
    const { connId: c, path: p } = ctx.current;
    if (!c || !p || !files.length) return;
    setError("");
    const errors: string[] = [];
    for (let i = 0; i < files.length; i++) {
      setBusy(`Wysyłanie ${i + 1}/${files.length}: ${files[i].split("/").pop()}…`);
      try {
        await invoke("sftp_upload", { conn: c, local: files[i], remoteDir: p });
      } catch (e) {
        errors.push(String(e));
      }
    }
    setBusy("");
    if (errors.length) setError(errors.join("\n"));
    if (ctx.current.connId === c) await list(c, ctx.current.path);
  }, [list]);

  // Drag & drop from Finder
  useEffect(() => {
    let off: (() => void) | undefined;
    let dead = false;
    getCurrentWebview()
      .onDragDropEvent((ev) => {
        const t = ev.payload.type;
        if (t === "enter" || t === "over") setDragOver(true);
        else if (t === "leave") setDragOver(false);
        else if (t === "drop") {
          setDragOver(false);
          uploadFiles(ev.payload.paths);
        }
      })
      .then((u) => (dead ? u() : (off = u)))
      .catch(() => {});
    return () => { dead = true; off?.(); };
  }, [uploadFiles]);

  const sorted = useMemo(() => {
    const dir = sort.asc ? 1 : -1;
    return [...entries].sort((a, b) => {
      if (isDir(a) !== isDir(b)) return isDir(a) ? -1 : 1;
      const c = sort.key === "name" ? a.name.localeCompare(b.name, "pl", { numeric: true, sensitivity: "base" })
        : sort.key === "size" ? a.size - b.size : a.mtime - b.mtime;
      return c * dir;
    });
  }, [entries, sort]);

  const setSortKey = (key: SortKey) => setSort((s) => (s.key === key ? { key, asc: !s.asc } : { key, asc: true }));
  const arrow = (key: SortKey) => (sort.key === key ? (sort.asc ? " ▲" : " ▼") : "");

  const openEntry = async (e: Entry) => {
    const full = joinPath(path, e.name);
    if (isDir(e)) return go(full);
    if (e.kind === "l" && e.target === "?") {
      // unknown target: try as a directory first
      try { await invoke<Entry[]>("sftp_list", { conn: connId, path: full }); return go(full); } catch { /* it is a file */ }
    }
    setBusy(`Otwieranie ${e.name}…`);
    setError("");
    try {
      const text = await invoke<string>("sftp_read_text", { conn: connId, path: full });
      setEditor({ path: full, text, orig: text, saving: false, confirmClose: false });
    } catch (err) {
      setError(`${e.name}: ${err}`);
    } finally {
      setBusy("");
    }
  };

  const download = async (e: Entry) => {
    const dest = await save({ defaultPath: e.name });
    if (!dest) return;
    act(`Pobieranie ${e.name}…`, () => invoke("sftp_download", { conn: connId, remotePath: joinPath(path, e.name), local: dest }), false);
  };

  const pickUpload = async () => {
    const r = await open({ multiple: true, directory: false });
    if (r) uploadFiles(Array.isArray(r) ? r : [r]);
  };

  const submitRename = () => {
    if (!renaming) return;
    const { name, value } = renaming;
    setRenaming(null);
    if (!value.trim() || value === name) return;
    act("Zmiana nazwy…", () => invoke("sftp_rename", { conn: connId, from: joinPath(path, name), to: joinPath(path, value.trim()) }));
  };

  const submitMkdir = () => {
    const name = (newDir ?? "").trim();
    setNewDir(null);
    if (!name) return;
    act("Tworzenie folderu…", () => invoke("sftp_mkdir", { conn: connId, path: joinPath(path, name) }));
  };

  const doDelete = (e: Entry) => {
    setConfirmDel("");
    act(`Usuwanie ${e.name}…`, () => invoke("sftp_delete", { conn: connId, path: joinPath(path, e.name), isDir: e.kind === "d" }));
  };

  const saveEditor = async () => {
    if (!editor || editor.saving) return;
    const { path: p, text } = editor;
    setEditor({ ...editor, saving: true });
    try {
      await invoke("sftp_write_text", { conn: connId, path: p, content: text });
      setEditor((cur) => (cur && cur.path === p ? { ...cur, orig: text, saving: false } : cur));
    } catch (e) {
      setError(String(e));
      setEditor((cur) => (cur ? { ...cur, saving: false } : cur));
    }
  };

  const conn = conns.find((c) => c.id === connId);
  const crumbs = path.split("/").filter(Boolean);

  if (editor) {
    const dirty = editor.text !== editor.orig;
    return (
      <div className="view files-view">
        <header className="view-head">
          <div>
            <h1>{editor.path.split("/").pop()} {dirty && <span className="files-dirty" title="Niezapisane zmiany">●</span>}</h1>
            <p className="mono">{conn?.name}:{editor.path}</p>
          </div>
          <div className="view-actions">
            {editor.confirmClose ? (
              <>
                <span className="dim small">Odrzucić niezapisane zmiany?</span>
                <button className="btn primary danger sm" onClick={() => setEditor(null)}>Odrzuć</button>
                <button className="btn sm" onClick={() => setEditor({ ...editor, confirmClose: false })}>Wróć</button>
              </>
            ) : (
              <>
                <button className="btn primary" disabled={!dirty || editor.saving} onClick={saveEditor}>
                  <Save size={14} /> {editor.saving ? "Zapisywanie…" : "Zapisz (⌘S)"}
                </button>
                <button className="btn" onClick={() => (dirty ? setEditor({ ...editor, confirmClose: true }) : setEditor(null))}>
                  <X size={14} /> Zamknij
                </button>
              </>
            )}
          </div>
        </header>
        {error && <div className="mcp-error files-error">{error}</div>}
        <textarea
          className="files-editor mono"
          value={editor.text}
          spellCheck={false}
          autoFocus
          onChange={(e) => setEditor({ ...editor, text: e.target.value })}
          onKeyDown={(e) => {
            if ((e.metaKey || e.ctrlKey) && e.key === "s") { e.preventDefault(); saveEditor(); }
            if (e.key === "Tab") {
              e.preventDefault();
              const t = e.currentTarget, s = t.selectionStart;
              const v = t.value.slice(0, s) + "\t" + t.value.slice(t.selectionEnd);
              setEditor({ ...editor, text: v });
              requestAnimationFrame(() => { t.selectionStart = t.selectionEnd = s + 1; });
            }
          }}
        />
      </div>
    );
  }

  return (
    <div className={`view files-view${dragOver ? " files-drop" : ""}`}>
      <header className="view-head">
        <div>
          <h1>Pliki</h1>
          <p>Zdalny menedżer plików przez SSH</p>
        </div>
        <div className="view-actions">
          <select className="select" value={connId} onChange={(e) => connect(e.target.value)}>
            <option value="">Wybierz serwer…</option>
            {conns.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}
          </select>
        </div>
      </header>

      {!conn ? (
        <div className="empty big">
          {conns.length ? "Wybierz serwer, aby przeglądać pliki." : "Brak zapisanych połączeń SSH — dodaj je w widoku SSH."}
        </div>
      ) : (
        <>
          <div className="files-toolbar">
            <button className="icon-btn" title="Katalog wyżej" disabled={!path || path === "/"} onClick={() => go(parentOf(path))}><ArrowUp size={15} /></button>
            <button className="icon-btn" title="Odśwież" disabled={!path} onClick={reload}><RotateCw size={15} className={loading ? "spin" : ""} /></button>
            {pathEdit !== null ? (
              <input
                className="files-pathinput mono"
                autoFocus
                value={pathEdit}
                onChange={(e) => setPathEdit(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") go(pathEdit.trim() || "/");
                  if (e.key === "Escape") setPathEdit(null);
                }}
                onBlur={() => setPathEdit(null)}
              />
            ) : (
              <div className="files-crumbs" onDoubleClick={() => setPathEdit(path)} title="Kliknij dwukrotnie, aby wpisać ścieżkę">
                <button className="files-crumb" onClick={() => go("/")}>/</button>
                {crumbs.map((c, i) => (
                  <span key={i} className="files-crumb-wrap">
                    <button className="files-crumb" onClick={() => go("/" + crumbs.slice(0, i + 1).join("/"))}>{c}</button>
                    {i < crumbs.length - 1 && <span className="files-sep">/</span>}
                  </span>
                ))}
                <button className="icon-btn sm ghost files-edit" title="Edytuj ścieżkę" onClick={() => setPathEdit(path)}><Pencil size={12} /></button>
              </div>
            )}
            <div className="grow" />
            <button className="btn sm" disabled={!path} onClick={pickUpload}><Upload size={14} /> Wyślij plik</button>
            <button className="btn sm" disabled={!path} onClick={() => setNewDir("")}><FolderPlus size={14} /> Nowy folder</button>
            <button
              className="btn sm"
              disabled={!path}
              onClick={() => onCommand(sshCommand(conn, `cd ${sq(path)} && exec $SHELL -l`), `${conn.name}:${path}`)}
            >
              <Terminal size={14} /> Terminal tutaj
            </button>
          </div>

          {busy && <div className="files-busy"><RotateCw size={13} className="spin" /> {busy}</div>}
          {error && <div className="mcp-error files-error">{error}</div>}

          <div className="files-table card">
            <div className="files-row files-head">
              <span />
              <button onClick={() => setSortKey("name")}>Nazwa{arrow("name")}</button>
              <button className="files-num" onClick={() => setSortKey("size")}>Rozmiar{arrow("size")}</button>
              <button onClick={() => setSortKey("mtime")}>Zmodyfikowano{arrow("mtime")}</button>
              <span>Uprawnienia</span>
              <span />
            </div>
            {newDir !== null && (
              <div className="files-row">
                <span className="files-icon"><Folder size={15} /></span>
                <input
                  className="files-inline" autoFocus placeholder="Nazwa folderu" value={newDir}
                  onChange={(e) => setNewDir(e.target.value)}
                  onKeyDown={(e) => { if (e.key === "Enter") submitMkdir(); if (e.key === "Escape") setNewDir(null); }}
                />
                <span /><span /><span />
                <span className="files-actions">
                  <button className="icon-btn sm" title="Utwórz" onClick={submitMkdir}><Check size={14} /></button>
                  <button className="icon-btn sm" title="Anuluj" onClick={() => setNewDir(null)}><X size={14} /></button>
                </span>
              </div>
            )}
            {sorted.map((e) => (
              <div key={e.name} className="files-row" onDoubleClick={() => openEntry(e)}>
                <span className="files-icon">
                  {isDir(e) ? <Folder size={15} /> : e.kind === "l" ? <Link2 size={15} /> : <FileIcon size={15} />}
                </span>
                {renaming?.name === e.name ? (
                  <input
                    className="files-inline" autoFocus value={renaming.value}
                    onChange={(ev) => setRenaming({ name: e.name, value: ev.target.value })}
                    onKeyDown={(ev) => { if (ev.key === "Enter") submitRename(); if (ev.key === "Escape") setRenaming(null); }}
                  />
                ) : (
                  <span className="files-name" title={e.name}>{e.name}</span>
                )}
                <span className="files-num dim">{isDir(e) ? "—" : human(e.size)}</span>
                <span className="dim">{when(e.mtime)}</span>
                <span className="mono dim">{e.mode}</span>
                <span className="files-actions">
                  {confirmDel === e.name ? (
                    <>
                      <button className="btn primary danger sm" onClick={() => doDelete(e)}>Usuń{e.kind === "d" ? " z zawartością" : ""}</button>
                      <button className="btn sm" onClick={() => setConfirmDel("")}>Anuluj</button>
                    </>
                  ) : (
                    <>
                      {!isDir(e) && <button className="icon-btn sm" title="Pobierz" onClick={() => download(e)}><Download size={14} /></button>}
                      <button className="icon-btn sm" title="Zmień nazwę" onClick={() => setRenaming({ name: e.name, value: e.name })}><Pencil size={14} /></button>
                      <button className="icon-btn sm" title="Usuń" onClick={() => setConfirmDel(e.name)}><Trash2 size={14} /></button>
                    </>
                  )}
                </span>
              </div>
            ))}
            {!loading && !sorted.length && !error && <div className="empty">Pusty katalog.</div>}
          </div>
          <p className="dim small files-hint">Przeciągnij pliki z Findera, aby wysłać je do bieżącego katalogu.</p>
        </>
      )}
      {dragOver && conn && <div className="files-dropzone">Upuść, aby wysłać do {path}</div>}
    </div>
  );
}
