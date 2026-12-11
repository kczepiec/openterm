import { useEffect, useRef, useState } from "react";
import { ArrowDownToLine, Check, RotateCw, X } from "lucide-react";
import appPkg from "../../package.json";
import { beam } from "../beam";
import { useT } from "../i18n";
import "./UpdateIsland.css";

type Phase = "idle" | "available" | "downloading" | "ready" | "error";
type Found = { version: string; install: (onProgress: (p: number) => void) => Promise<void>; restart: () => Promise<void> };

/** latest.json is a small static file on GitHub's CDN, so frequent checks are cheap. */
const CHECK_EVERY_MS = 5 * 60 * 1000;
/** Also check when the window comes back to the front, at most this often. */
const FOCUS_MIN_GAP_MS = 60 * 1000;

/** Uses the Tauri updater plugin when it is configured; otherwise stays hidden. */
async function checkForUpdate(): Promise<Found | null> {
  const mock = (window as unknown as { __OPENTERM_MOCK_UPDATE__?: string }).__OPENTERM_MOCK_UPDATE__;
  if (mock) {
    return {
      version: mock,
      install: async (on) => { for (let p = 0; p <= 100; p += 4) { on(p); await new Promise((r) => setTimeout(r, 60)); } },
      restart: async () => { location.reload(); },
    };
  }
  try {
    const { check } = await import("@tauri-apps/plugin-updater");
    const u = await check();
    if (!u) return null;
    return {
      version: u.version,
      install: async (on) => {
        let total = 0, got = 0;
        await u.downloadAndInstall((e) => {
          if (e.event === "Started") total = e.data.contentLength ?? 0;
          else if (e.event === "Progress") { got += e.data.chunkLength; if (total) on(Math.round((got / total) * 100)); }
          else if (e.event === "Finished") on(100);
        });
      },
      restart: async () => { const { relaunch } = await import("@tauri-apps/plugin-process"); await relaunch(); },
    };
  } catch {
    return null; // updater not configured (dev build, no endpoint) or offline
  }
}

export default function UpdateIsland() {
  const t = useT();
  const [found, setFound] = useState<Found | null>(null);
  const [phase, setPhase] = useState<Phase>("idle");
  const [pct, setPct] = useState(0);
  const [dismissed, setDismissed] = useState("");
  const btn = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    let last = 0;
    const run = () => {
      last = Date.now();
      checkForUpdate().then((f) => { if (f) { setFound(f); setPhase((p) => (p === "idle" ? "available" : p)); } });
    };
    const onFocus = () => { if (Date.now() - last > FOCUS_MIN_GAP_MS) run(); };
    const onVisible = () => { if (document.visibilityState === "visible") onFocus(); };
    const first = setTimeout(run, 4000);
    const every = setInterval(run, CHECK_EVERY_MS);
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onVisible);
    // DOM focus events are unreliable in the macOS WebView when the app is re-activated; use the native window event.
    let unlisten: (() => void) | undefined;
    let gone = false;
    import("@tauri-apps/api/window")
      .then(({ getCurrentWindow }) => getCurrentWindow().onFocusChanged(({ payload }) => { if (payload) onFocus(); }))
      .then((u) => { if (gone) u(); else unlisten = u; })
      .catch(() => {}); // browser preview: no Tauri
    return () => {
      gone = true;
      clearTimeout(first); clearInterval(every);
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onVisible);
      unlisten?.();
    };
  }, []);

  const act = async () => {
    if (!found || !btn.current) return;
    if (phase === "available" || phase === "error") {
      void beam(btn.current, "out");
      setPhase("downloading");
      setPct(0);
      try { await found.install(setPct); setPhase("ready"); } catch { setPhase("error"); }
    } else if (phase === "ready") {
      await beam(btn.current, "in", 900);
      await found.restart();
    }
  };

  const open = !!found && phase !== "idle" && dismissed !== found.version;
  const title = phase === "downloading" ? t("update.downloading") : phase === "ready" ? t("update.ready") : phase === "error" ? t("update.failed") : t("update.available");

  const Icon = phase === "ready" ? Check : phase === "error" ? RotateCw : ArrowDownToLine;

  return (
    <div className="upd" data-open={open} data-phase={phase} aria-hidden={!open}>
      {found && (
        <>
          <div className="upd-head">
            <span className="upd-icon"><Icon key={phase} size={14} strokeWidth={2.2} /></span>
            <div className="upd-copy">
              <strong key={title}>{title}</strong>
              <span>{appPkg.version} <i>→</i> {found.version}</span>
            </div>
            {phase === "available" && (
              <button className="upd-close" title={t("common.later")} onClick={() => setDismissed(found.version)}><X size={12} /></button>
            )}
          </div>
          <button ref={btn} className="upd-btn" disabled={phase === "downloading"} onClick={() => void act()}
            style={{ "--pct": `${pct}%` } as React.CSSProperties}>
            {phase === "downloading" ? (
              <span className="upd-btn-label">{pct}%</span>
            ) : phase === "ready" ? (
              <><RotateCw size={12} strokeWidth={2.4} /> {t("update.restart")}</>
            ) : (
              <>{phase === "error" ? t("update.retry") : t("update.update")}</>
            )}
          </button>
        </>
      )}
    </div>
  );
}
