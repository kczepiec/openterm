import { invoke } from "@tauri-apps/api/core";
import type { ScreenshotReport } from "./components/browserPaneState";

export interface SystemStats {
  cpu: number;
  mem_used: number;
  mem_total: number;
  disk_used: number;
  disk_total: number;
  host: string;
  os: string;
}
export interface Container {
  id: string;
  name: string;
  image: string;
  state: string;
  status: string;
  ports: string;
}
export interface Port {
  port: number;
  process: string;
  pid: string;
}
export interface GitStatus {
  is_repo: boolean;
  branch: string;
  ahead: number;
  behind: number;
  changed: number;
}

export type BrowserControl = "agent" | "user";
export interface BrowserTab {
  url: string;
  title: string;
  control: BrowserControl;
  width: number;
  height: number;
}

export const api = {
  systemStats: () => invoke<SystemStats>("system_stats"),
  containers: () => invoke<Container[] | null>("docker_containers"),
  dockerAction: (id: string, action: "start" | "stop" | "restart") =>
    invoke<void>("docker_action", { id, action }),
  ports: () => invoke<Port[]>("listening_ports"),
  git: (cwd: string) => invoke<GitStatus>("git_status", { cwd }),
  sshHosts: () => invoke<string[]>("ssh_hosts"),
  homeDir: () => invoke<string>("home_dir"),
  defaultProjects: () => invoke<string[]>("default_projects"),
  shellName: () => invoke<string>("shell_name"),
  ptyCwd: (id: number) => invoke<string | null>("pty_cwd", { id }),
  ptyWrite: (id: number, data: string) => invoke<void>("pty_write", { id, data }),
  // built-in browser (src-tauri/src/browser_pane.rs)
  browserOpen: (chatId: string) => invoke<BrowserTab>("browser_open", { chatId }),
  browserWatch: (chatId: string, watcher: string, on: boolean) => invoke<void>("browser_watch", { chatId, watcher, on }),
  browserFrameDone: (chatId: string, seq: number) => invoke<void>("browser_frame_done", { chatId, seq }),
  browserInput: (chatId: string, input: object) => invoke<void>("browser_input", { chatId, input }),
  browserControl: (chatId: string, control: BrowserControl) => invoke<void>("browser_control", { chatId, control }),
  browserGo: (chatId: string, action: "back" | "forward" | "reload" | "url", url?: string) => invoke<void>("browser_go", { chatId, action, url }),
  /** What became of the copy; the text itself never comes here. */
  browserCopy: (chatId: string, cut: boolean) => invoke<"all" | "part" | "nothing" | "password">("browser_copy", { chatId, cut }),
  browserDialogAnswer: (chatId: string, dialog: number, answer: "ok" | "cancel" | "close", text?: string) => invoke<void>("browser_dialog_answer", { chatId, dialog, answer, text }),
  browserClearData: () => invoke<void>("browser_clear_data"),
  /** Removes the browser's screenshots from the records of OpenTerm's Claude agents; without `apply` only counts them. */
  browserScreenshotsRemove: (apply: boolean) => invoke<ScreenshotReport>("browser_screenshots_remove", { apply }),
  browserInfo: () => invoke<string | null>("browser_info"),
};

export const isMac = navigator.userAgent.includes("Mac");
export const modKey = isMac ? "⌘" : "Ctrl+";

const GB = 1024 ** 3;
export const gb = (b: number) => (b / GB).toFixed(b / GB >= 100 ? 0 : 1);

export const basename = (p: string) => p.split(/[\\/]/).filter(Boolean).pop() ?? p;

export const tildify = (p: string, home: string) =>
  home && p.startsWith(home) ? "~" + p.slice(home.length) : p;

/** Well-known service names for common ports. */
export const PORT_NAMES: Record<number, string> = {
  22: "SSH",
  80: "HTTP",
  443: "HTTPS",
  1420: "Vite (Tauri)",
  3000: "Dev server",
  3306: "MySQL",
  5173: "Vite",
  5432: "PostgreSQL",
  6379: "Redis",
  8000: "HTTP",
  8080: "HTTP",
  9000: "Portainer",
  9200: "Elasticsearch",
  11434: "Ollama",
  27017: "MongoDB",
};

/** Small localStorage-backed store helper. */
export function load<T>(key: string, fallback: T): T {
  try {
    const v = localStorage.getItem("openterm." + key);
    return v ? (JSON.parse(v) as T) : fallback;
  } catch {
    return fallback;
  }
}
export function save(key: string, value: unknown) {
  localStorage.setItem("openterm." + key, JSON.stringify(value));
}
