import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useT } from "../i18n";
import { ArrowUpCircle, Download, ExternalLink, Info, Package, RotateCw, Search, Trash2 } from "lucide-react";

interface Pkg { name: string; kind: "formula" | "cask"; desc: string; version: string; homepage: string }
interface Installed { name: string; kind: "formula" | "cask"; version: string; latest: string | null; on_request: boolean }
interface BrewStatus { installed: boolean; version: string | null; supported: boolean }

type Tab = "installed" | "search" | "recommended";

const RECOMMENDED: { group: string; names: string[] }[] = [
  { group: "packages.group_cli", names: ["git", "gh", "ripgrep", "fd", "bat", "eza", "fzf", "zoxide", "jq", "yq", "tmux", "neovim", "starship", "lazygit", "btop", "htop", "tealdeer", "wget", "httpie", "tree"] },
  { group: "packages.group_lang", names: ["node", "pnpm", "bun", "python", "uv", "go", "rustup", "deno", "openjdk"] },
  { group: "packages.group_devops", names: ["kubernetes-cli", "helm", "k9s", "terraform", "ansible", "awscli", "mtr", "nmap", "iperf3"] },
  { group: "packages.group_apps", names: ["visual-studio-code", "orbstack", "docker-desktop", "raycast", "rectangle", "obsidian", "postman", "tableplus", "google-chrome", "firefox", "stats", "the-unarchiver", "vlc"] },
];

const INSTALL_BREW =
  '/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"' +
  " && { [ -x /opt/homebrew/bin/brew ] && ! grep -q 'brew shellenv' ~/.zprofile 2>/dev/null" +
  " && echo 'eval \"$(/opt/homebrew/bin/brew shellenv)\"' >> ~/.zprofile; true; }";

export default function PackagesView({ onCommand }: { onCommand: (command: string, title: string) => void }) {
  const t = useT();
  const [status, setStatus] = useState<BrewStatus | null>(null);
  const [tab, setTab] = useState<Tab>("installed");
  const [installed, setInstalled] = useState<Installed[] | null>(null);
  const [q, setQ] = useState("");
  const [kind, setKind] = useState<"" | "formula" | "cask">("");
  const [results, setResults] = useState<Pkg[]>([]);
  const [searching, setSearching] = useState(false);
  const [error, setError] = useState("");
  const [recommended, setRecommended] = useState<Pkg[] | null>(null);
  const [filter, setFilter] = useState("");
  const [confirm, setConfirm] = useState("");

  const refresh = useCallback(() => {
    invoke<BrewStatus>("brew_status").then((s) => {
      setStatus(s);
      if (s.installed) invoke<Installed[]>("brew_installed").then(setInstalled);
    });
  }, []);

  useEffect(() => {
    refresh();
    const t = setInterval(refresh, 15000);
    return () => clearInterval(t);
  }, [refresh]);

  // debounced catalogue search
  useEffect(() => {
    if (tab !== "search" || q.trim().length < 2) { setResults([]); return; }
    setSearching(true);
    const t = setTimeout(() => {
      invoke<Pkg[]>("brew_search", { query: q, kind: kind || null })
        .then((r) => { setResults(r); setError(""); })
        .catch((e) => setError(String(e)))
        .finally(() => setSearching(false));
    }, 250);
    return () => clearTimeout(t);
  }, [q, kind, tab]);

  useEffect(() => {
    if (tab !== "recommended" || recommended) return;
    invoke<Pkg[]>("brew_lookup", { names: RECOMMENDED.flatMap((g) => g.names) }).then(setRecommended).catch((e) => setError(String(e)));
  }, [tab, recommended]);

  const installedMap = useMemo(() => new Map((installed ?? []).map((i) => [i.name, i])), [installed]);
  const outdated = (installed ?? []).filter((i) => i.latest);

  const run = (cmd: string, title: string) => onCommand(cmd, title);
  const flag = (k: string) => (k === "cask" ? "--cask " : "");

  const actions = (name: string, k: "formula" | "cask", homepage?: string) => {
    const inst = installedMap.get(name);
    return (
      <div className="pkg-actions">
        {homepage && <button className="icon-btn sm ghost" title={homepage} onClick={() => openUrl(homepage)}><ExternalLink size={13} /></button>}
        <button className="icon-btn sm ghost" title="brew info" onClick={() => run(`brew info ${flag(k)}${name}`, `brew: ${name}`)}><Info size={13} /></button>
        {inst?.latest && <button className="btn sm" onClick={() => run(`brew upgrade ${flag(k)}${name}`, `brew: ${name}`)}><ArrowUpCircle size={13} /> {t("packages.upgrade")}</button>}
        {inst ? (
          confirm === name
            ? <button className="btn sm primary danger" onClick={() => { setConfirm(""); run(`brew uninstall ${flag(k)}${name}`, `brew: ${name}`); }}>{t("packages.confirm_remove")}</button>
            : <button className="btn sm" onClick={() => setConfirm(name)}><Trash2 size={13} /> {t("common.delete")}</button>
        ) : (
          <button className="btn sm primary" onClick={() => run(`brew install ${flag(k)}${name}`, `brew: ${name}`)}><Download size={13} /> {t("packages.install")}</button>
        )}
      </div>
    );
  };

  const pkgRow = (p: Pkg) => {
    const inst = installedMap.get(p.name);
    return (
      <li key={p.kind + p.name} className="snip-row">
        <Package size={16} className="dim" />
        <div className="snip-text">
          <div className="snip-name">
            <b>{p.name}</b>
            <span className="tag">{p.kind === "cask" ? t("packages.cask") : t("packages.formula")}</span>
            {inst && <span className="badge ok">{t("packages.installed_ver", { version: inst.version })}</span>}
            {inst?.latest && <span className="badge">→ {inst.latest}</span>}
            {!inst && p.version && <span className="dim small">{p.version}</span>}
          </div>
          <div className="snip-cmd">{p.desc}</div>
        </div>
        {actions(p.name, p.kind, p.homepage)}
      </li>
    );
  };

  if (!status) return <div className="view"><div className="empty big">{t("packages.checking")}</div></div>;

  if (!status.supported) {
    return (
      <div className="view">
        <header className="view-head"><div><h1>{t("packages.packages")}</h1><p>Homebrew</p></div></header>
        <div className="empty big">{t("packages.unsupported")}</div>
      </div>
    );
  }

  if (!status.installed) {
    return (
      <div className="view">
        <header className="view-head"><div><h1>{t("packages.packages")}</h1><p>Homebrew</p></div></header>
        <div className="brew-hero">
          <Package size={36} />
          <h2>{t("packages.not_installed")}</h2>
          <p>{t("packages.not_installed_text")}</p>
          <button className="btn primary" onClick={() => run(INSTALL_BREW, t("packages.install_title"))}><Download size={15} /> {t("packages.install_homebrew")}</button>
          <button className="btn" onClick={refresh}><RotateCw size={14} /> {t("packages.check_again")}</button>
          <code className="run-preview">{INSTALL_BREW}</code>
        </div>
      </div>
    );
  }

  const shownInstalled = (installed ?? [])
    .filter((i) => !filter || i.name.includes(filter.toLowerCase()))
    .sort((a, b) => Number(!!b.latest) - Number(!!a.latest) || Number(b.on_request) - Number(a.on_request) || a.name.localeCompare(b.name));

  return (
    <div className="view">
      <header className="view-head">
        <div>
          <h1>{t("packages.packages")}</h1>
          <p>Homebrew {status.version} · {t("packages.status_installed", { n: installed?.length ?? "…" })}{outdated.length ? ` · ${t("packages.status_outdated", { n: outdated.length })}` : ""}</p>
        </div>
        <div className="view-actions">
          <button className="btn" onClick={refresh}><RotateCw size={14} /> {t("common.refresh")}</button>
          <button className="btn" onClick={() => run("brew update && brew outdated", "brew update")}>brew update</button>
          {outdated.length > 0 && <button className="btn primary" onClick={() => run("brew upgrade", "brew upgrade")}><ArrowUpCircle size={14} /> {t("packages.upgrade_all", { n: outdated.length })}</button>}
        </div>
      </header>

      <div className="seg">
        {([["installed", t("packages.tab_installed")], ["search", t("common.search")], ["recommended", t("packages.tab_recommended")]] as const).map(([id, label]) => (
          <button key={id} className={tab === id ? "on" : ""} onClick={() => setTab(id)}>{label}</button>
        ))}
      </div>

      {error && <div className="mcp-error" style={{ marginBottom: 12 }}>{error}</div>}

      {tab === "installed" && (
        <>
          <div className="quick-connect">
            <div className="search-field"><Search size={15} className="dim" />
              <input placeholder={t("packages.filter_ph")} value={filter} onChange={(e) => setFilter(e.target.value)} /></div>
          </div>
          {installed === null ? <div className="empty big">{t("packages.loading")}</div> : (
            <ul className="snip-list">
              {shownInstalled.map((i) => (
                <li key={i.kind + i.name} className="snip-row">
                  <Package size={16} className="dim" />
                  <div className="snip-text">
                    <div className="snip-name">
                      <b>{i.name}</b>
                      <span className="tag">{i.kind === "cask" ? t("packages.cask") : t("packages.formula")}</span>
                      {!i.on_request && <span className="tag" title={t("packages.dependency_tip")}>{t("packages.dependency")}</span>}
                      <span className="dim small mono">{i.version}</span>
                      {i.latest && <span className="badge">→ {i.latest}</span>}
                    </div>
                  </div>
                  {actions(i.name, i.kind)}
                </li>
              ))}
            </ul>
          )}
        </>
      )}

      {tab === "search" && (
        <>
          <div className="quick-connect">
            <div className="search-field"><Search size={15} className="dim" />
              <input autoFocus placeholder={t("packages.search_ph")} value={q} onChange={(e) => setQ(e.target.value)} /></div>
            <select className="select" value={kind} onChange={(e) => setKind(e.target.value as typeof kind)} style={{ height: 40 }}>
              <option value="">{t("packages.all")}</option><option value="formula">{t("packages.formulae")}</option><option value="cask">{t("packages.casks")}</option>
            </select>
          </div>
          {searching && results.length === 0 && <div className="empty">{t("packages.searching")}</div>}
          {!searching && q.trim().length >= 2 && results.length === 0 && !error && <div className="empty big">{t("packages.no_results")}</div>}
          <ul className="snip-list">{results.map(pkgRow)}</ul>
        </>
      )}

      {tab === "recommended" && (
        recommended === null ? <div className="empty big">{t("packages.loading_catalog")}</div> : RECOMMENDED.map((g) => (
          <div key={g.group}>
            <div className="section-title">{t(g.group)}</div>
            <ul className="snip-list">{g.names.map((n) => recommended.find((p) => p.name === n)).filter((p): p is Pkg => !!p).map(pkgRow)}</ul>
          </div>
        ))
      )}
    </div>
  );
}
