import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  Boxes, ChevronDown, ChevronRight, ChevronUp, Cog, Folder, ListTree, Network, Plus, ScrollText,
  Globe, Package, Search, Server, Settings as SettingsIcon, SquareTerminal, TerminalSquare, Columns2, Rows2, PanelRight, PanelLeft, Pin, PinOff, HardDrive, History, RadioTower, FolderOpen, Activity, Sparkles, X, Zap, Workflow, Monitor, KeyRound, Bot, SquareKanban,
} from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { api, basename, Container, GitStatus, isMac, load, modKey, Port, save, SystemStats, tildify } from "./api";
import { getTheme, applyTheme, xtermTheme } from "./themes";
import { parseQuick, SshConn, sshAddress, sshCommand } from "./ssh";
import TerminalPane, { CommandRecord, getPaneOutput, panes } from "./components/TerminalPane";
import HistoryView from "./components/HistoryView";
import BroadcastBar from "./components/BroadcastBar";
import RightPanel from "./components/RightPanel";
import CommandPalette, { Command } from "./components/CommandPalette";
import OpenTermLogo from "./components/Logo";
import SnippetsView, { RunnableSnippet, Snippet } from "./components/SnippetsView";
import SnippetRunDialog from "./components/SnippetRunDialog";
import PackagesView from "./components/PackagesView";
import FilesView from "./components/FilesView";
import MonitorView from "./components/MonitorView";
import { notify } from "./notify";
import { tr, useLang, useT } from "./i18n";
import ProxmoxView from "./components/ProxmoxView";
import AutomationsView from "./components/AutomationsView";
import AgentsView from "./components/AgentsView";
import BrowserView from "./components/BrowserView";
import BoardView from "./components/BoardView";
import { getCards, migrateAutoMode, setBoardWs, startApprovals, startBoardTools, startFlows, startTeams } from "./components/agentChat";
import { startJiraSync, syncJira } from "./components/jiraSync";
import AiPanel from "./components/AiPanel";
import VaultView from "./components/VaultView";
import UpdateIsland from "./components/UpdateIsland";
import { SidebarAccounts } from "./components/Providers";
import Tour from "./components/Tour";
import Onboarding from "./components/Onboarding";
import WhatsNew, { entriesBetween } from "./components/WhatsNew";
import appPkg from "../package.json";
import WorkspaceMenu, { Workspace } from "./components/WorkspaceMenu";
import { catLabel, LIBRARY, placeholders } from "./snippetLibrary";
import {
  applyWindowEffects, ContainersView, DEFAULT_SETTINGS, LogsView, PortsView, SessionsView, Settings, SettingsView, SshView,
} from "./components/Views";

interface Pane { key: string; cwd?: string; command?: string; title?: string; mcpRequest?: string }
interface Tab {
  id: string; ws: string; title?: string; icon?: "ssh" | "docker"; cwd?: string;
  panes: Pane[]; focused: number; dir: "row" | "column"; ratio: number;
}

type View = "terminal" | "sessions" | "history" | "ssh" | "files" | "monitor" | "proxmox" | "containers" | "ports" | "packages" | "snippets" | "automations" | "agents" | "board" | "logs" | "browser" | "vault" | "settings";

const NAV_DEF: { id: View; icon: typeof TerminalSquare }[] = [
  { id: "terminal", icon: TerminalSquare },
  { id: "sessions", icon: ListTree },
  { id: "history", icon: History },
  { id: "ssh", icon: Server },
  { id: "files", icon: FolderOpen },
  { id: "monitor", icon: Activity },
  { id: "proxmox", icon: HardDrive },
  { id: "containers", icon: Boxes },
  { id: "ports", icon: Network },
  { id: "packages", icon: Package },
  { id: "snippets", icon: Zap },
  { id: "automations", icon: Workflow },
  { id: "agents", icon: Bot },
  { id: "board", icon: SquareKanban },
  { id: "logs", icon: ScrollText },
  { id: "browser", icon: Globe },
  { id: "vault", icon: KeyRound },
  { id: "settings", icon: SettingsIcon },
];

const uid = () => Math.random().toString(36).slice(2, 10);
let currentWsId = load<string>("currentWs", "default");
const newTab = (opts: Partial<Pane> & { title?: string; icon?: Tab["icon"]; ws?: string } = {}): Tab => ({
  id: uid(), ws: opts.ws ?? currentWsId, title: opts.title, icon: opts.icon, cwd: opts.cwd,
  panes: [{ key: uid(), cwd: opts.cwd, command: opts.command, title: opts.title, mcpRequest: opts.mcpRequest }], focused: 0, dir: "row", ratio: 0.5,
});


interface TabLayout { title?: string; icon?: Tab["icon"]; dir: Tab["dir"]; ratio: number; panes: { cwd?: string; command?: string }[] }

/** Saved shape of a tab. Commands are kept only for SSH tabs: re-running e.g. `brew uninstall` on restore would be wrong. */
const toLayout = (t: Tab): TabLayout => ({
  title: t.title, icon: t.icon, dir: t.dir, ratio: t.ratio,
  panes: t.panes.map((p, i) => ({ cwd: i === t.focused ? t.cwd ?? p.cwd : p.cwd ?? t.cwd, command: t.icon === "ssh" ? p.command : undefined })),
});

function restoreLayout(ws: string): Tab[] {
  const layout = load<TabLayout[]>("layout." + ws, []);
  if (!layout.length) return [newTab({ ws })];
  return layout.map((l) => ({
    id: uid(), ws, title: l.title, icon: l.icon, dir: l.dir, ratio: l.ratio, focused: 0, cwd: l.panes[0]?.cwd,
    panes: l.panes.map((p) => ({ key: uid(), cwd: p.cwd, command: p.command, title: l.title })),
  }));
}

export default function App() {
  const t = useT();
  const lang = useLang();
  const NAV = useMemo(() => NAV_DEF.map((n) => ({ ...n, label: tr("app.nav_" + n.id) })), [lang]);
  const [workspaces, setWorkspacesState] = useState<Workspace[]>(() => load("workspaces", [{ id: "default", name: tr("app.localWs") }]));
  const [currentWs, setCurrentWs] = useState(() => (workspaces.some((w) => w.id === currentWsId) ? currentWsId : (currentWsId = workspaces[0].id)));
  const [tabs, setTabs] = useState<Tab[]>(() => restoreLayout(currentWsId));
  const [activeId, setActiveId] = useState(() => tabs[0].id);
  const [view, setViewRaw] = useState<View>("terminal");
  // the agent chat the Browser view shows first (from a handoff card of a thread that has no pane)
  const [browserFocus, setBrowserFocus] = useState<string | null>(null);
  // an agent's tab is asked for once: opening the Browser any other way shows the user's own
  useEffect(() => { if (view !== "browser") setBrowserFocus(null); }, [view]);
  const [slim, setSlim] = useState(() => localStorage.getItem("openterm.sidebar.slim") === "1");
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsTab, setSettingsTab] = useState<"look" | "mcp" | "providers">("look");
  const [onboarding, setOnboarding] = useState(() => !load<boolean>("onboarded", false));
  const [tourOn, setTourOn] = useState(false);
  // Release notes after an update. Users who were onboarded before this existed have no
  // "lastVersion" yet: they get the notes of the current version.
  const [news, setNews] = useState(() => {
    const last = load<string | null>("lastVersion", null);
    if (!load<boolean>("onboarded", false) || last === appPkg.version) return [];
    return entriesBetween(last, appPkg.version);
  });
  useEffect(() => { if (!onboarding) save("lastVersion", appPkg.version); }, [onboarding]);
  // Unlock the secret vault once at launch, so the OS asks for keychain access here and nowhere later.
  useEffect(() => { if (!onboarding) invoke("vault_unlock").catch(() => {}); }, [onboarding]);
  const startTour = useCallback(() => { setSettingsOpen(false); setPalette(false); setViewRaw("terminal"); setTimeout(() => setTourOn(true), 80); }, []);
  // The window starts hidden (tauri.conf.json) so a transparent, empty window with only the traffic
  // lights never shows. Show it once the first render is in the DOM. Not by animation frame: a hidden
  // WebView may not run frames at all.
  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    const id = setTimeout(() => {
      import("@tauri-apps/api/window").then(async ({ getCurrentWindow }) => {
        const w = getCurrentWindow();
        await w.show();
        await w.setFocus();
      }).catch(() => {});
    }, 0);
    return () => clearTimeout(id);
  }, []);
  // the board and its Jira sync follow the workspace in front
  useEffect(() => startJiraSync(() => currentWsId, getCards), []);
  useEffect(() => startBoardTools(), []);
  useEffect(() => startApprovals(), []);
  useEffect(() => { void migrateAutoMode(); }, []);
  useEffect(() => startTeams(), []);
  useEffect(() => startFlows(), []);
  useEffect(() => { setBoardWs(currentWs); void syncJira(currentWs); }, [currentWs]);
  const [fullscreen, setFullscreen] = useState(false);
  // Settings open as a dialog over the current view, never as a page.
  useEffect(() => {
    if (!isMac) return;
    let un: (() => void) | undefined;
    import("@tauri-apps/api/window").then(async ({ getCurrentWindow }) => {
      const w = getCurrentWindow();
      const check = () => w.isFullscreen().then(setFullscreen).catch(() => {});
      check();
      un = await w.onResized(check);
    }).catch(() => {});
    return () => un?.();
  }, []);
  // Sliding highlight behind the active nav item (one element that moves, instead of per-item backgrounds).
  const navRef = useRef<HTMLUListElement>(null);
  const [navInd, setNavInd] = useState<{ y: number; h: number } | null>(null);
  useLayoutEffect(() => {
    const el = navRef.current?.querySelector<HTMLElement>("li.active");
    setNavInd(el ? { y: el.offsetTop, h: el.offsetHeight } : null);
  }, [view, settingsOpen]);
  const setView = (v: View) => (v === "settings" ? setSettingsOpen(true) : setViewRaw(v));
  const [sshNew, setSshNew] = useState(0);
  const [palette, setPalette] = useState(false);
  const [renaming, setRenaming] = useState<string | null>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQ, setSearchQ] = useState("");
  const [aiOpen, setAiOpen] = useState(false);
  const [broadcastOn, setBroadcastOn] = useState(false);
  const [aiSeed, setAiSeed] = useState<{ prompt: string; nonce: number } | undefined>();
  const [settings, setSettingsState] = useState<Settings>(() => ({ ...DEFAULT_SETTINGS, ...load<Partial<Settings>>("settings", {}) }));
  // pinned views come first, in the order they were pinned
  const shownNav = NAV.filter((n) => n.id === "terminal" || n.id === "settings" || !settings.hiddenNav.includes(n.id));
  const pinned = settings.pinnedNav.map((id) => shownNav.find((n) => n.id === id)).filter((n): n is (typeof shownNav)[number] => !!n);
  const visibleNav = [...pinned, ...shownNav.filter((n) => !settings.pinnedNav.includes(n.id))];
  const [snippets, setSnippetsState] = useState<Snippet[]>(() => load<Snippet[]>("snippets", []));
  const [projects, setProjectsState] = useState<string[] | null>(() => load<string[] | null>("projects", null));
  const [favSnippets, setFavSnippetsState] = useState<string[]>(() => load("snippetFavorites", []));
  const [pendingRun, setPendingRun] = useState<{ snippet: RunnableSnippet; enter: boolean } | null>(null);

  // A modal covers the whole app: what is behind it is inert, the focus moves into it, and goes back
  // when it closes (unless closing it put the focus somewhere else).
  const newsOpen = !onboarding && news.length > 0;
  const covered = settingsOpen || palette || !!pendingRun || onboarding || tourOn || newsOpen;
  const modals = useRef<HTMLDivElement>(null);
  const wasCovered = useRef(false);
  const behind = useRef<Element | null>(null);
  // read before the commit makes the app inert, which takes the focus away
  if (covered && !wasCovered.current) behind.current = document.activeElement;
  useLayoutEffect(() => {
    const free = () => { const at = document.activeElement; return !at || at === document.body || at === modals.current || !!at.closest("[inert]"); };
    if (covered && free()) (modals.current?.querySelector<HTMLElement>("[role=dialog]") ?? modals.current)?.focus();
    // after the key that closed it: an Enter would go on to press the button that gets the focus
    if (!covered && wasCovered.current) setTimeout(() => {
      if (wasCovered.current || !free()) return;
      if (behind.current instanceof HTMLElement && behind.current !== document.body) behind.current.focus({ preventScroll: true });
      // open since the start (release notes, onboarding): the terminal could not take the focus then
      else if (view === "terminal") focusedPane()?.term.focus();
    });
    wasCovered.current = covered;
  }, [covered, settingsOpen, palette, pendingRun, onboarding, tourOn, newsOpen]);
  const [conns, setConnsState] = useState<SshConn[]>([]);
  const [sshStatus, setSshStatus] = useState<Record<string, boolean | undefined>>({});

  const [home, setHome] = useState("");
  const [shell, setShell] = useState("");
  const [hosts, setHosts] = useState<string[]>([]);
  const [stats, setStats] = useState<SystemStats | null>(null);
  const [cpuHistory, setCpuHistory] = useState<number[]>([]);
  const [containers, setContainers] = useState<Container[] | null>(null);
  const [ports, setPorts] = useState<Port[]>([]);
  const [git, setGit] = useState<GitStatus | null>(null);

  const setSettings = (s: Settings) => { setSettingsState(s); save("settings", s); };
  const patchSettings = (p: Partial<Settings>) => setSettings({ ...settings, ...p });
  const setSnippets = (s: Snippet[]) => { setSnippetsState(s); save("snippets", s); };
  const setFavSnippets = (f: string[]) => { setFavSnippetsState(f); save("snippetFavorites", f); };
  const setProjects = (p: string[]) => { setProjectsState(p); save("projects", p); };
  const setConns = (c: SshConn[]) => { setConnsState(c); invoke("ssh_conns_set", { conns: c }); };

  const wsTabs = tabs.filter((t) => t.ws === currentWs);
  const active = wsTabs.find((t) => t.id === activeId) ?? wsTabs[0] ?? tabs[0];
  const theme = getTheme(settings.themeId);
  const termTheme = useMemo(() => xtermTheme(theme), [theme]);

  // ---------- appearance ----------
  useEffect(() => applyTheme(theme, settings.opacity), [theme, settings.opacity]);
  useEffect(() => { applyWindowEffects(settings.blur, settings.opacity); }, [settings.blur, settings.opacity < 1]);

  // ---------- one-time data ----------
  useEffect(() => {
    api.homeDir().then(setHome);
    api.shellName().then(setShell);
    api.sshHosts().then(setHosts);
    if (projects === null) api.defaultProjects().then(setProjects);

    // SSH connections live in the backend (shared with MCP); migrate the old localStorage list once
    const loadConns = () => invoke<SshConn[]>("ssh_conns_get").then(setConnsState);
    invoke<SshConn[]>("ssh_conns_get").then((saved) => {
      const legacy = load<SshConn[]>("ssh", []);
      if (saved.length === 0 && legacy.length > 0) {
        invoke("ssh_conns_set", { conns: legacy });
        localStorage.removeItem("openterm.ssh");
        setConnsState(legacy);
      } else setConnsState(saved);
    });

    const unlisten = [
      listen("ssh-conns-changed", loadConns),
      listen<{ name: string; level: string; message: string }>("monitor-alert", (e) =>
        notify(`${e.payload.level === "ok" ? "✓" : "⚠"} ${e.payload.name}`, e.payload.message)),
      listen<{ status: string; automation_name: string; trigger?: string }>("automation-finished", (e) => {
        // a run from an agent's thread ends in that thread
        if (e.payload.trigger !== "chat" && !document.hasFocus()) notify(tr("app.notifAutomation", { name: e.payload.automation_name }), e.payload.status === "ok" ? tr("app.notifAutomationOk") : tr("app.notifStatus", { status: e.payload.status }));
      }),
      listen<{ request: string; cwd?: string; command?: string; title?: string }>("mcp-open-tab", (e) =>
        openTab({ cwd: e.payload.cwd ?? undefined, command: e.payload.command ?? undefined, title: e.payload.title ?? undefined, mcpRequest: e.payload.request })),
    ];
    return () => { unlisten.forEach((p) => p.then((f) => f())); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // ---------- polling ----------
  useEffect(() => {
    const tick = () => api.systemStats().then((s) => {
      setStats(s);
      setCpuHistory((h) => [...h.slice(-59), s.cpu]);
    });
    tick();
    const t = setInterval(tick, 2000);
    return () => clearInterval(t);
  }, []);

  const refreshContainers = useCallback(() => { api.containers().then(setContainers); }, []);
  useEffect(() => {
    const tick = () => { refreshContainers(); api.ports().then(setPorts); };
    tick();
    const t = setInterval(tick, 5000);
    return () => clearInterval(t);
  }, [refreshContainers]);

  // reachability of saved SSH hosts
  const connKey = conns.map((c) => `${c.id}:${c.host}:${c.port ?? 22}`).join("|");
  useEffect(() => {
    const tick = () => conns.forEach((c) =>
      invoke<boolean>("tcp_check", { host: c.host, port: c.port ?? 22 }).then((ok) => setSshStatus((s) => ({ ...s, [c.id]: ok }))));
    tick();
    const t = setInterval(tick, 30000);
    return () => clearInterval(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [connKey]);

  // track cwd of the focused pane in the active tab
  const activeRef = useRef(active);
  activeRef.current = active;
  useEffect(() => {
    const tick = async () => {
      const tab = activeRef.current;
      const pane = panes.get(tab.panes[tab.focused]?.key);
      if (!pane) return;
      invoke("pty_set_active", { id: pane.ptyId, title: tab.title ?? null });
      const cwd = await api.ptyCwd(pane.ptyId);
      if (cwd && cwd !== tab.cwd) setTabs((ts) => ts.map((t) => (t.id === tab.id ? { ...t, cwd } : t)));
    };
    tick();
    const t = setInterval(tick, 1500);
    return () => clearInterval(t);
  }, [activeId]);

  useEffect(() => {
    if (!active.cwd) { setGit(null); return; }
    const cwd = active.cwd;
    const tick = () => api.git(cwd).then(setGit);
    tick();
    const t = setInterval(tick, 4000);
    return () => clearInterval(t);
  }, [active.cwd]);

  // ---------- tab actions ----------
  const updateTab = (id: string, p: Partial<Tab>) => setTabs((ts) => ts.map((t) => (t.id === id ? { ...t, ...p } : t)));

  const openTab = useCallback((opts?: Parameters<typeof newTab>[0]) => {
    const t = newTab(opts);
    setTabs((ts) => [...ts, t]);
    setActiveId(t.id);
    setView("terminal");
  }, []);

  const closeTab = useCallback((id: string) => {
    setTabs((ts) => {
      const ws = ts.find((t) => t.id === id)?.ws ?? currentWsId;
      const same = ts.filter((t) => t.ws === ws);
      const idx = same.findIndex((t) => t.id === id);
      const next = ts.filter((t) => t.id !== id);
      const rest = same.filter((t) => t.id !== id);
      if (rest.length === 0) {
        const fresh = newTab({ ws });
        setActiveId(fresh.id);
        return [...next, fresh];
      }
      setActiveId((cur) => (cur === id ? rest[Math.max(0, idx - 1)].id : cur));
      return next;
    });
  }, []);

  // ---------- workspaces ----------
  const setWorkspaces = (w: Workspace[]) => { setWorkspacesState(w); save("workspaces", w); };
  const lastActive = useRef<Record<string, string>>({});
  const switchWorkspace = useCallback((id: string) => {
    lastActive.current[currentWsId] = activeRef.current.id;
    currentWsId = id;
    save("currentWs", id);
    setCurrentWs(id);
    setView("terminal");
    setTabs((ts) => {
      const mine = ts.filter((t) => t.ws === id);
      if (mine.length) {
        setActiveId(mine.find((t) => t.id === lastActive.current[id])?.id ?? mine[0].id);
        return ts;
      }
      const restored = restoreLayout(id);
      setActiveId(restored[0].id);
      return [...ts, ...restored];
    });
  }, []);
  const createWorkspace = (name: string) => {
    const w = { id: uid(), name };
    setWorkspaces([...workspaces, w]);
    switchWorkspace(w.id);
  };
  const deleteWorkspace = (id: string) => {
    const left = workspaces.filter((w) => w.id !== id);
    setWorkspaces(left);
    localStorage.removeItem("openterm.layout." + id);
    if (id === currentWsId) switchWorkspace(left[0].id);
    setTabs((ts) => ts.filter((t) => t.ws !== id));
  };
  // persist each workspace's layout so it comes back after restart
  useEffect(() => {
    const t = setTimeout(() => {
      for (const w of workspaces) {
        const mine = tabs.filter((t) => t.ws === w.id);
        if (mine.length) save("layout." + w.id, mine.map(toLayout));
      }
    }, 800);
    return () => clearTimeout(t);
  }, [tabs, workspaces]);

  const closePane = useCallback((tabId: string, key: string) => {
    setTabs((ts) => {
      const tab = ts.find((t) => t.id === tabId);
      if (!tab) return ts;
      if (tab.panes.length <= 1) {
        setTimeout(() => closeTab(tabId));
        return ts;
      }
      return ts.map((t) => (t.id === tabId ? { ...t, panes: t.panes.filter((p) => p.key !== key), focused: 0 } : t));
    });
  }, [closeTab]);

  const split = useCallback((dir: "row" | "column" = "row") => {
    setView("terminal");
    setTabs((ts) => ts.map((t) => {
      if (t.id !== activeRef.current.id) return t;
      if (t.panes.length > 1) return t.dir === dir ? { ...t, panes: [t.panes[t.focused]], focused: 0 } : { ...t, dir };
      return { ...t, dir, ratio: 0.5, panes: [...t.panes, { key: uid(), cwd: t.cwd }], focused: 1 };
    }));
  }, []);

  const cycleTab = useCallback((dir: number) => {
    setTabs((ts) => {
      const mine = ts.filter((t) => t.ws === currentWsId);
      const i = mine.findIndex((t) => t.id === activeRef.current.id);
      setActiveId(mine[(i + dir + mine.length) % mine.length].id);
      return ts;
    });
    setView("terminal");
  }, []);

  const focusedPane = () => {
    const tab = activeRef.current;
    return panes.get(tab.panes[tab.focused]?.key);
  };

  /** Last lines of the focused terminal as plain text (context for the AI assistant). */
  const terminalText = (maxLines = 120) => {
    const buf = focusedPane()?.term.buffer.active;
    if (!buf) return "";
    const lines: string[] = [];
    for (let i = Math.max(0, buf.length - maxLines); i < buf.length; i++) lines.push(buf.getLine(i)?.translateToString(true) ?? "");
    return lines.join("\n").trimEnd();
  };
  const explainWithAi = (prompt: string) => { setView("terminal"); setAiOpen(true); setAiSeed({ prompt, nonce: Date.now() }); };

  const sendToTerminal = useCallback((text: string, enter = true) => {
    const pane = focusedPane();
    if (!pane) return;
    setView("terminal");
    api.ptyWrite(pane.ptyId, enter ? text + "\r" : text);
    // after the commit: while a dialog that runs this is still open, the terminal is inert
    setTimeout(() => pane.term.focus());
  }, []);

  /** Snippets with {{placeholders}} or destructive commands go through the dialog first. */
  const runSnippet = useCallback((s: RunnableSnippet, enter = true) => {
    if (s.danger || placeholders(s.command).length) setPendingRun({ snippet: s, enter });
    else sendToTerminal(s.command, enter);
  }, [sendToTerminal]);

  const connectSsh = (c: SshConn) => openTab({ command: sshCommand(c), title: c.name, icon: "ssh" });
  const openLogs = (c: Container) => openTab({ command: `docker logs -f --tail 200 ${c.name}`, title: `logs: ${c.name}`, icon: "docker" });
  const fontZoom = (d: number) => patchSettings({ fontSize: d === 0 ? DEFAULT_SETTINGS.fontSize : Math.min(24, Math.max(9, settings.fontSize + d)) });

  const addProject = async () => {
    const dir = await openDialog({ directory: true, multiple: false });
    if (typeof dir === "string" && !(projects ?? []).includes(dir)) setProjects([...(projects ?? []), dir]);
  };

  const runSearch = (q: string, back = false) => {
    const p = focusedPane();
    if (!p || !q) return;
    const opts = { decorations: { matchOverviewRuler: theme.accent, activeMatchColorOverviewRuler: theme.accent, matchBackground: theme.accent + "55", activeMatchBackground: theme.accent } };
    back ? p.search.findPrevious(q, opts) : p.search.findNext(q, opts);
  };
  const closeSearch = () => {
    setSearchOpen(false);
    const p = focusedPane();
    p?.search.clearDecorations();
    p?.term.focus();
  };

  // ---------- split divider drag ----------
  const dragRef = useRef<{ tabId: string; rect: DOMRect; dir: "row" | "column" } | null>(null);
  useEffect(() => {
    const move = (e: MouseEvent) => {
      const d = dragRef.current;
      if (!d) return;
      const r = d.dir === "row" ? (e.clientX - d.rect.left) / d.rect.width : (e.clientY - d.rect.top) / d.rect.height;
      updateTab(d.tabId, { ratio: Math.min(0.85, Math.max(0.15, r)) });
    };
    const up = () => { dragRef.current = null; document.body.classList.remove("dragging-row", "dragging-column"); };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
    return () => { window.removeEventListener("mousemove", move); window.removeEventListener("mouseup", up); };
  }, []);

  // ---------- keyboard shortcuts ----------
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const mod = isMac ? e.metaKey : e.ctrlKey && e.shiftKey;
      if (!mod) return;
      const k = e.key.toLowerCase();
      const handled = () => { e.preventDefault(); e.stopPropagation(); };
      if (k === "t") { handled(); openTab({ cwd: activeRef.current.cwd }); }
      else if (k === "w") { handled(); closeTab(activeRef.current.id); }
      else if (k === "k") { handled(); setPalette((p) => !p); }
      else if (k === "d") { handled(); split(isMac && e.shiftKey ? "column" : "row"); }
      else if (k === "f") {
        // the automation editor has its own canvas search
        if ((document.querySelector(".wf-canvas") as HTMLElement | null)?.offsetParent) return;
        handled(); setView("terminal"); setSearchOpen(true);
      }
      else if (k === ",") { handled(); setSettingsOpen(true); }
      else if (k === "/" || k === "?") { handled(); startTour(); }
      else if (k === "i") { handled(); setView("terminal"); setAiOpen((o) => !o); }
      else if (k === "b") { handled(); patchSettings({ showRightPanel: !settings.showRightPanel }); }
      else if (k === "=" || k === "+") { handled(); fontZoom(1); }
      else if (k === "-") { handled(); fontZoom(-1); }
      else if (k === "0") { handled(); fontZoom(0); }
      else if (k === "[" || k === "{") { handled(); cycleTab(-1); }
      else if (k === "]" || k === "}") { handled(); cycleTab(1); }
      else if (/^[1-9]$/.test(k)) { const n = visibleNav[Number(k) - 1]; if (n) { handled(); setView(n.id); } }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  });

  // ---------- palette commands ----------
  const commands = useMemo<Command[]>(() => [
    { id: "new-tab", group: t("app.group_terminal"), label: t("app.cmd_newTab"), hint: `${modKey}T`, run: () => openTab({ cwd: activeRef.current.cwd }) },
    { id: "close-tab", group: t("app.group_terminal"), label: t("app.cmd_closeTab"), hint: `${modKey}W`, run: () => closeTab(activeRef.current.id) },
    { id: "rename-tab", group: t("app.group_terminal"), label: t("app.cmd_renameTab"), run: () => setRenaming(activeRef.current.id) },
    { id: "split", group: t("app.group_terminal"), label: t("app.cmd_splitV"), hint: `${modKey}D`, run: () => split("row") },
    { id: "split-h", group: t("app.group_terminal"), label: t("app.cmd_splitH"), hint: isMac ? "⇧⌘D" : undefined, run: () => split("column") },
    { id: "find", group: t("app.group_terminal"), label: t("app.cmd_find"), hint: `${modKey}F`, run: () => { setView("terminal"); setSearchOpen(true); } },
    { id: "clear", group: t("app.group_terminal"), label: t("app.cmd_clear"), run: () => focusedPane()?.term.clear() },
    { id: "panel", group: t("app.group_view"), label: t("app.cmd_togglePanel"), hint: `${modKey}B`, run: () => patchSettings({ showRightPanel: !settings.showRightPanel }) },
    { id: "font+", group: t("app.group_view"), label: t("app.cmd_fontUp"), hint: `${modKey}+`, run: () => fontZoom(1) },
    { id: "font-", group: t("app.group_view"), label: t("app.cmd_fontDown"), hint: `${modKey}-`, run: () => fontZoom(-1) },
    ...[0.6, 0.8, 1].map((o) => ({ id: "op" + o, group: t("app.group_view"), label: t("app.cmd_opacity", { pct: o * 100 }), run: () => patchSettings({ opacity: o }) })),
    ...visibleNav.map((n, i) => ({ id: "nav-" + n.id, group: t("app.group_go"), label: n.label, hint: `${modKey}${i + 1}`, run: () => setView(n.id) })),
    { id: "ssh-new", group: "SSH", label: t("app.cmd_sshNew"), run: () => { setSshNew((n) => n + 1); setView("ssh"); } },
    ...conns.map((c) => ({ id: "ssh-" + c.id, group: "SSH", label: `${c.name}  ·  ${sshAddress(c)}`, run: () => connectSsh(c) })),
    ...hosts.filter((h) => !conns.some((c) => c.host === h)).map((h) => ({ id: "sshc-" + h, group: "SSH", label: h, run: () => connectSsh({ id: h, name: h, host: h }) })),
    ...(projects ?? []).map((p) => ({ id: "proj-" + p, group: t("app.group_project"), label: t("app.cmd_open", { name: basename(p) }), run: () => openTab({ cwd: p }) })),
    ...[...snippets.map((s) => ({ ...s, category: s.category ? s.category : catLabel("Moje") })), ...LIBRARY]
      .sort((a, b) => Number(favSnippets.includes(b.id)) - Number(favSnippets.includes(a.id)))
      .map((s) => ({ id: "snip-" + s.id, group: t("app.group_snippet"), label: `${favSnippets.includes(s.id) ? "★ " : ""}${s.name}  ·  ${s.command}`, hint: s.category, run: () => runSnippet(s) })),
    ...(containers ?? []).filter((c) => c.state === "running").map((c) => ({ id: "logs-" + c.id, group: t("app.group_logs"), label: `docker logs ${c.name}`, run: () => openLogs(c) })),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    ...workspaces.map((w) => ({ id: "ws-" + w.id, group: t("app.group_workspace"), label: t("app.cmd_switchTo", { name: w.name }), run: () => switchWorkspace(w.id) })),
    { id: "guide", group: t("app.group_help"), label: t("app.cmd_tour"), hint: `${modKey}/`, run: startTour },
    { id: "ai-open", group: "AI", label: t("app.cmd_ai"), hint: `${modKey}I`, run: () => { setView("terminal"); setAiOpen(true); } },
    { id: "ai-explain", group: "AI", label: t("app.cmd_aiExplain"), run: () => explainWithAi(t("app.aiExplainPrompt")) },
    { id: "broadcast", group: t("app.group_terminal"), label: broadcastOn ? t("app.cmd_broadcastOff") : t("app.cmd_broadcastOn"), run: () => { setView("terminal"); setBroadcastOn(!broadcastOn); } },
  ], [hosts, projects, snippets, favSnippets, containers, settings, conns, workspaces, broadcastOn, lang]);

  const dynamicCommands = (q: string): Command[] => {
    const c = /@|^ssh\s/.test(q) ? parseQuick(q) : null;
    return c ? [{ id: "quick-ssh", group: "SSH", label: t("app.cmd_connect", { addr: sshAddress(c) }), run: () => connectSsh(c) }] : [];
  };


  const toggleSlim = () => setSlim((s) => { localStorage.setItem("openterm.sidebar.slim", s ? "0" : "1"); return !s; });

  const tabTitle = (t: Tab) => t.title ?? (t.cwd ? tildify(t.cwd, home) : "~");
  const closePaneTitle = t("app.closePane");
  const tl = t; // `t` is shadowed by tab variables inside the tabs.map below
  const quick = conns.some((c) => c.favorite) ? conns.filter((c) => c.favorite) : conns;

  return (
    <div className={`app ${isMac ? "mac" : "win"} ${fullscreen ? "fullscreen" : ""} ${theme.light ? "light" : ""}`}>
      {/* ---------- top bar ---------- */}
      <div className="topbar" data-tauri-drag-region inert={covered}>
        <div className="brand" data-tauri-drag-region>
          <OpenTermLogo size={22} />
          <span data-tauri-drag-region>OpenTerm</span>
          <button className="icon-btn sm ghost side-toggle" title={t(slim ? "app.sidebarExpand" : "app.sidebarCollapse")}
            aria-label={t(slim ? "app.sidebarExpand" : "app.sidebarCollapse")} aria-pressed={slim} onClick={toggleSlim}><PanelLeft size={15} /></button>
        </div>
        <div className="tabs">
          {wsTabs.map((t) => (
            <div key={t.id} className={`tab ${t.id === active.id && view === "terminal" ? "active" : ""}`}
              onMouseDown={() => { setActiveId(t.id); setView("terminal"); }}
              onDoubleClick={() => setRenaming(t.id)}
              onAuxClick={(e) => e.button === 1 && closeTab(t.id)}>
              {t.icon === "ssh" ? <Server size={15} /> : t.icon === "docker" ? <Boxes size={15} /> : <SquareTerminal size={15} />}
              {renaming === t.id ? (
                <input className="tab-rename" autoFocus defaultValue={tabTitle(t)}
                  onMouseDown={(e) => e.stopPropagation()}
                  onBlur={(e) => { updateTab(t.id, { title: e.target.value.trim() || undefined }); setRenaming(null); }}
                  onKeyDown={(e) => { if (e.key === "Enter" || e.key === "Escape") (e.target as HTMLInputElement).blur(); }} />
              ) : <span className="tab-title">{tabTitle(t)}</span>}
              {t.panes.length > 1 && (t.dir === "row" ? <Columns2 size={13} className="dim" /> : <Rows2 size={13} className="dim" />)}
              {t.id === active.id ? <span className="tab-live" /> : null}
              <button className="tab-close" onMouseDown={(e) => e.stopPropagation()} onClick={() => closeTab(t.id)}><X size={13} /></button>
            </div>
          ))}
          <button className="icon-btn" title={t("app.newTabTitle", { key: modKey })} onClick={() => openTab({ cwd: active.cwd })}><Plus size={17} /></button>
        </div>
        <div className="spacer" data-tauri-drag-region />
        <div className="top-actions">
          <button className="icon-btn" title={t("app.searchTitle", { key: modKey })} onClick={() => { setView("terminal"); setSearchOpen(true); }}><Search size={17} /></button>
          <button className={`icon-btn ${aiOpen ? "on" : ""}`} data-tour="ai" title={t("app.aiTitle", { key: modKey })} onClick={() => { setView("terminal"); setAiOpen(!aiOpen); }}><Sparkles size={17} /></button>
          <button className="kbd-btn" onClick={() => setPalette(true)}>{modKey}K</button>
          <button className={`icon-btn ${settings.showRightPanel ? "on" : ""}`} title={t("app.panelTitle", { key: modKey })}
            onClick={() => patchSettings({ showRightPanel: !settings.showRightPanel })}><PanelRight size={17} /></button>
          <button className="icon-btn" data-tour="settings" title={t("common.settings")} onClick={() => setView("settings")}><Cog size={17} /></button>
        </div>
      </div>

      <div className="body" inert={covered}>
        {/* ---------- sidebar ---------- */}
        <nav className={`sidebar${slim ? " slim" : ""}`}>
          <div className="side-label">{t("app.workspace")}</div>
          <WorkspaceMenu compact={slim} workspaces={workspaces} current={currentWs}
            tabCounts={Object.fromEntries(workspaces.map((w) => [w.id, tabs.filter((t) => t.ws === w.id).length]))}
            onSwitch={switchWorkspace} onCreate={createWorkspace} onDelete={deleteWorkspace}
            onRename={(id, name) => setWorkspaces(workspaces.map((w) => (w.id === id ? { ...w, name } : w)))} />

          <ul className="nav" ref={navRef}>
            {navInd && <span className="nav-indicator" style={{ transform: `translateY(${navInd.y}px)`, height: navInd.h }} />}
            {visibleNav.map((n, i) => (
              <li key={n.id} className={`${(n.id === "settings" ? settingsOpen : view === n.id) ? "active" : ""}${i === pinned.length - 1 && i < visibleNav.length - 1 ? " pin-end" : ""}`} onClick={() => setView(n.id)}
                title={slim ? (i < 9 ? `${n.label} (${modKey}${i + 1})` : n.label) : undefined}>
                <n.icon size={17} />
                <span>{n.label}</span>
                <button className={`nav-pin${settings.pinnedNav.includes(n.id) ? " on" : ""}`}
                  title={t(settings.pinnedNav.includes(n.id) ? "app.unpin" : "app.pin")} aria-label={t(settings.pinnedNav.includes(n.id) ? "app.unpin" : "app.pin")}
                  onClick={(e) => { e.stopPropagation(); patchSettings({ pinnedNav: settings.pinnedNav.includes(n.id) ? settings.pinnedNav.filter((x) => x !== n.id) : [...settings.pinnedNav, n.id] }); }}>
                  {settings.pinnedNav.includes(n.id) ? <PinOff size={13} /> : <Pin size={13} />}
                </button>
                {i < 9 && <kbd>{modKey}{i + 1}</kbd>}
              </li>
            ))}
          </ul>

          <div className="side-section">
            <div className="side-label row-between">
              <span>{t("app.quickConns")}</span>
              <button className="icon-btn sm ghost" title={t("app.newSsh")} onClick={() => { setSshNew((n) => n + 1); setView("ssh"); }}><Plus size={14} /></button>
            </div>
            {quick.length === 0 && (
              <div className="side-empty">{t("app.quickEmpty", { key: modKey })}</div>
            )}
            <ul className="side-list">
              {quick.slice(0, 8).map((c) => (
                <li key={c.id} onClick={() => connectSsh(c)} title={slim ? `${c.name}\n${sshCommand(c)}` : sshCommand(c)}>
                  <span className={`dot ${sshStatus[c.id] === undefined ? "neutral" : sshStatus[c.id] ? "on" : "err"}`} />
                  <Server size={15} /><span>{c.name}</span>
                </li>
              ))}
            </ul>
          </div>

          <div className="side-section">
            <div className="side-label row-between">
              <span>{t("app.projects")}</span>
              <button className="icon-btn sm ghost" title={t("app.addProject")} onClick={addProject}><Plus size={14} /></button>
            </div>
            <ul className="side-list">
              {(projects ?? []).map((p) => (
                <li key={p} onClick={() => openTab({ cwd: p })} title={slim ? `${basename(p)}\n${p}` : p}>
                  <Folder size={15} /><span>{basename(p)}</span>
                  <button className="side-remove" title={t("app.removeFromList")}
                    onClick={(e) => { e.stopPropagation(); setProjects((projects ?? []).filter((x) => x !== p)); }}><X size={12} /></button>
                </li>
              ))}
            </ul>
          </div>
          <SidebarAccounts onOpen={() => { setSettingsTab("providers"); setSettingsOpen(true); }} />
          <UpdateIsland />
        </nav>

        {/* ---------- main ---------- */}
        <main className="main">
          <div className="workspace-area">
            <div className="terminals" style={{ display: view === "terminal" ? "flex" : "none" }}>
              {broadcastOn && (
                <BroadcastBar onClose={() => setBroadcastOn(false)}
                  panes={tabs.flatMap((t) => t.panes.map((p, i) => ({ key: p.key, label: tabTitle(t) + (t.panes.length > 1 ? ` · ${i + 1}` : "") })))} />
              )}
              <AiPanel open={aiOpen} onClose={() => setAiOpen(false)} seed={aiSeed}
                getContext={() => ({ cwd: activeRef.current.cwd, output: getPaneOutput(activeRef.current.panes[activeRef.current.focused]?.key) || terminalText() })}
                onSend={sendToTerminal} onOpenSettings={() => { setAiOpen(false); setView("settings"); }} />
              {searchOpen && (
                <div className="term-search">
                  <Search size={14} className="dim" />
                  <input autoFocus value={searchQ} placeholder={t("app.searchPlaceholder")}
                    onChange={(e) => { setSearchQ(e.target.value); runSearch(e.target.value); }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") runSearch(searchQ, e.shiftKey);
                      if (e.key === "Escape") closeSearch();
                    }} />
                  <button className="icon-btn sm ghost" title={t("app.prev")} onClick={() => runSearch(searchQ, true)}><ChevronUp size={14} /></button>
                  <button className="icon-btn sm ghost" title={t("app.nextMatch")} onClick={() => runSearch(searchQ)}><ChevronDown size={14} /></button>
                  <button className="icon-btn sm ghost" title={t("app.closeEsc")} onClick={closeSearch}><X size={14} /></button>
                </div>
              )}
              {tabs.map((t) => {
                const isSplit = t.panes.length > 1;
                return (
                  <div key={t.id} className={`tab-panes ${isSplit ? "split" : ""} dir-${t.dir}`}
                    style={{ display: t.id === active.id ? "flex" : "none" }}>
                    {t.panes.map((p, i) => (
                      <Fragment key={p.key}>
                        {i === 1 && (
                          <div className="divider" onMouseDown={(e) => {
                            e.preventDefault();
                            dragRef.current = { tabId: t.id, dir: t.dir, rect: (e.currentTarget.parentElement as HTMLElement).getBoundingClientRect() };
                            document.body.classList.add(`dragging-${t.dir}`);
                          }} onDoubleClick={() => updateTab(t.id, { ratio: 0.5 })} />
                        )}
                        <div className={`pane ${isSplit && t.focused === i ? "focused" : ""} ${isSplit && t.focused !== i ? "dimmed" : ""}`}
                          style={isSplit ? { flex: `${i === 0 ? t.ratio : 1 - t.ratio} 1 0` } : undefined}>
                          {isSplit && (
                            <button className="pane-close" title={closePaneTitle} onClick={() => closePane(t.id, p.key)}><X size={12} /></button>
                          )}
                          <TerminalPane
                            paneKey={p.key}
                            cwd={p.cwd}
                            command={p.command}
                            title={p.title}
                            mcpRequest={p.mcpRequest}
                            visible={view === "terminal" && t.id === active.id}
                            focused={t.focused === i}
                            fontSize={settings.fontSize}
                            theme={termTheme}
                            cursorStyle={settings.cursorStyle}
                            onFocus={() => updateTab(t.id, { focused: i })}
                            onExit={() => closePane(t.id, p.key)}
                            onExplain={(command, output) => explainWithAi(`${tl("app.aiExplainCmd", { command })}\n\n${output.slice(-6000)}`)}
                            onLongCommand={(r: CommandRecord) => notify(r.exit_code === 0 ? tl("app.cmdDone") : tl("app.cmdFailed", { code: r.exit_code ?? "?" }), `${r.command} · ${Math.round(r.duration_ms / 1000)} s`)}
                          />
                        </div>
                      </Fragment>
                    ))}
                  </div>
                );
              })}
            </div>

            {view === "history" && <HistoryView onSend={sendToTerminal} />}
            {view === "sessions" && <SessionsView tabs={wsTabs.map((t) => ({ id: t.id, title: tabTitle(t) }))} activeId={active.id}
              onSelect={(id) => { setActiveId(id); setView("terminal"); }} onClose={closeTab} />}
            {view === "ssh" && <SshView key={sshNew} conns={conns} setConns={setConns} status={sshStatus} configHosts={hosts}
              onConnect={connectSsh} initialEdit={sshNew > 0} />}
            {view === "containers" && <ContainersView containers={containers} onRefresh={refreshContainers} onLogs={openLogs} />}
            {view === "ports" && <PortsView ports={ports} />}
            {view === "files" && <FilesView onCommand={(command, title) => openTab({ command, title, icon: "ssh" })} />}
            {view === "monitor" && <MonitorView onCommand={(command, title) => openTab({ command, title, icon: "ssh" })} />}
            {view === "proxmox" && <ProxmoxView onCommand={(command, title) => openTab({ command, title, icon: "ssh" })} />}
            {view === "packages" && <PackagesView onCommand={(command, title) => openTab({ command, title, cwd: active.cwd })} />}
            {view === "snippets" && <SnippetsView own={snippets} setOwn={setSnippets} favorites={favSnippets} setFavorites={setFavSnippets} onRun={runSnippet} />}
            {view === "vault" && <VaultView />}
            {view === "automations" && <AutomationsView onCommand={(command, title) => openTab({ command, title })} />}
            {view === "agents" && <AgentsView projects={projects ?? []} onOpenTerminal={(cwd) => openTab({ cwd })}
              onOpenProviders={() => { setSettingsTab("providers"); setSettingsOpen(true); }}
              onOpenBrowser={(chatId) => { setBrowserFocus(chatId); setView("browser"); }} />}
            {view === "browser" && <BrowserView focus={browserFocus} />}
            {view === "board" && <BoardView projects={projects ?? []} ws={currentWs} wsName={workspaces.find((w) => w.id === currentWs)?.name ?? ""} />}
            {view === "logs" && <LogsView containers={containers} onOpen={openLogs} />}

          </div>

          {/* ---------- bottom bar ---------- */}
          <footer className="bottombar">
            <button className="chip" onClick={() => setPalette(true)}><kbd>{modKey}K</kbd>{t("app.chipCommands")}</button>
            <ChevronRight size={14} className="dim" />
            <button className="chip" onClick={() => openTab({ cwd: active.cwd })}><kbd>{modKey}T</kbd>{t("app.chipNewTab")}</button>
            <button className="chip" onClick={() => setView("logs")}><ScrollText size={15} />{t("app.chipLogs")}</button>
            <button className={`chip ${broadcastOn ? "on" : ""}`} title={t("app.chipBroadcastTitle")} onClick={() => { setView("terminal"); setBroadcastOn(!broadcastOn); }}><RadioTower size={15} />Broadcast</button>
            <button className="chip" onClick={() => split("row")}><Columns2 size={15} />{active.panes.length > 1 ? t("app.chipMerge") : t("app.chipSplit")}</button>
            <div className="spacer" />
            <div className="chip static"><span className="dot on" />{shell || "Shell"}{!isMac && <Monitor size={14} />}</div>
          </footer>
        </main>

        {/* stays mounted so it can slide in and out instead of popping */}
        <div className={`rp-shell${settings.showRightPanel ? " open" : ""}`} inert={!settings.showRightPanel} aria-hidden={!settings.showRightPanel}>
          <RightPanel stats={stats} cpuHistory={cpuHistory} containers={containers} ports={ports} git={git} onRefreshContainers={refreshContainers} />
        </div>
      </div>

      <div ref={modals} className="modals" tabIndex={-1}>
        {pendingRun && <SnippetRunDialog snippet={pendingRun.snippet} enter={pendingRun.enter} onRun={sendToTerminal} onClose={() => setPendingRun(null)} />}
        {palette && <CommandPalette commands={commands} dynamic={dynamicCommands} onClose={() => setPalette(false)} />}
        {onboarding && (
          <Onboarding nav={NAV} hidden={settings.hiddenNav} setHidden={(hiddenNav) => patchSettings({ hiddenNav })}
            onDone={(tour) => { setOnboarding(false); save("onboarded", true); if (tour) startTour(); }} />
        )}
        {tourOn && <Tour onClose={() => setTourOn(false)} />}
        {newsOpen && <WhatsNew entries={news} onClose={() => setNews([])} />}
        {settingsOpen && <SettingsView settings={settings} setSettings={setSettings} shell={shell} initialTab={settingsTab} nav={NAV} onGuide={startTour} onCommand={(command, title) => openTab({ command, title })} onClose={() => { setSettingsOpen(false); setSettingsTab("look"); }} />}
      </div>
    </div>
  );
}
