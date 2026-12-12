import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/** OpenTerm's own copy of the Codex CLI, as codex_install.rs reports it. */
export interface CodexInstall {
  supported: boolean;
  /** the user has a Codex of their own, which is used instead */
  own: boolean;
  version: string | null;
  phase: { state: "idle" | "checking" | "elsewhere" | "verifying" } | { state: "downloading"; percent: number } | { state: "failed"; error: string };
  /** an older version that running turns still use */
  finishing: string | null;
  checked: number | null;
}

export interface CodexRow {
  /** key in locales/providers.ts */
  note: { key: string; vars?: Record<string, string | number> } | null;
  error?: string;
  action: "check" | "retry" | "remove" | null;
}

/** The second line and the button of the Runtime row. */
export function codexRow(s: CodexInstall, accounts: number): CodexRow {
  if (!s.supported) return { note: null, action: null };
  const idle = !accounts && s.version ? "remove" : null;
  if (s.own) return { note: { key: "codexOwn" }, action: idle };
  switch (s.phase.state) {
    case "checking": return { note: { key: "codexChecking" }, action: null };
    case "elsewhere": return { note: { key: "codexElsewhere" }, action: null };
    case "verifying": return { note: { key: "codexVerifying" }, action: null };
    case "downloading": return { note: { key: "codexDownloading", vars: { percent: s.phase.percent } }, action: null };
  }
  // without an account nothing is fetched, so there is nothing to check or to try again
  if (!accounts) return { note: null, action: idle };
  if (s.phase.state === "failed") return { note: null, error: s.phase.error, action: "retry" };
  if (s.finishing) return { note: { key: "codexFinishing", vars: { old: s.finishing } }, action: "check" };
  if (!s.version) return { note: null, action: null };
  return { note: s.checked ? { key: "codexUpToDate" } : null, action: "check" };
}

/** The live state; `onSettled` runs when a check, download or failure ends. */
export function useCodexInstall(onSettled: () => void) {
  const [status, setStatus] = useState<CodexInstall | null>(null);
  const load = () => invoke<CodexInstall>("codex_install_status").then(setStatus, () => {});
  useEffect(() => {
    load();
    const un = listen<CodexInstall["phase"]>("codex-install", (e) => {
      setStatus((s) => s && { ...s, phase: e.payload });
      if (e.payload.state === "idle" || e.payload.state === "failed") { load(); onSettled(); }
    });
    // running turns end without an event
    window.addEventListener("focus", load);
    return () => { un.then((f) => f()).catch(() => {}); window.removeEventListener("focus", load); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return { status, reload: load };
}
