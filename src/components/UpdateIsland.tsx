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
/**
 * scripts/release.sh posts to this public ntfy.sh topic right after publishing, so open apps check
 * at once instead of waiting for the next poll. A message only triggers a check: anything installed
 * still has to pass the updater's signature check, so a stranger posting here can't do more than
 * cause an extra request for latest.json.
 */
const RELEASE_FEED = "https://ntfy.sh/openterm-releases/sse";
/** latest.json can lag the release on GitHub's CDN by several minutes: keep checking until it names
 *  the new version (each check is one small request; they stop once an update is found). */
const PUSH_RETRIES_MS = [0, 15_000, 30_000, 60_000, 90_000, 120_000, 180_000, 240_000, 360_000, 480_000, 720_000];
const PUSH_MIN_GAP_MS = 30_000;

/** Settings → About asks for a check with UPDATE_CHECK; the island answers with UPDATE_RESULT. */
export const UPDATE_CHECK = "openterm:update-check";
export const UPDATE_RESULT = "openterm:update-result";
export type UpdateResult = { status: "found"; version: string } | { status: "latest" } | { status: "error" };

/** Uses the Tauri updater plugin when it is configured. "error": not configured (dev build, no endpoint) or offline. */
async function checkForUpdate(): Promise<Found | null | "error"> {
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
    return "error";
  }
}

export default function UpdateIsland() {
  const t = useT();
  const [found, setFound] = useState<Found | null>(null);
  const [phase, setPhase] = useState<Phase>("idle");
  const [pct, setPct] = useState(0);
  const [dismissed, setDismissed] = useState("");
  const foundVersion = useRef<string | null>(null);

  useEffect(() => {
    let last = 0;
    const run = () => {
      last = Date.now();
      return checkForUpdate().then((f) => {
        if (f && f !== "error") { foundVersion.current = f.version; setFound(f); setPhase((p) => (p === "idle" ? "available" : p)); }
        return f;
      });
    };
    // A check asked for by hand also brings back an update the user closed with "Later".
    const onAsk = () => {
      void run().then((f) => {
        if (f && f !== "error") setDismissed("");
        const detail: UpdateResult = f === "error" ? { status: "error" } : f ? { status: "found", version: f.version } : { status: "latest" };
        window.dispatchEvent(new CustomEvent(UPDATE_RESULT, { detail }));
      });
    };
    window.addEventListener(UPDATE_CHECK, onAsk);
    const onFocus = () => { if (Date.now() - last > FOCUS_MIN_GAP_MS) run(); };
    const onVisible = () => { if (document.visibilityState === "visible") onFocus(); };
    // Release push: retry a few times until latest.json names the new version.
    let lastPush = 0;
    let pushTimers: ReturnType<typeof setTimeout>[] = [];
    const feed = typeof EventSource === "undefined" ? null : new EventSource(RELEASE_FEED);
    feed?.addEventListener("message", (ev) => {
      try { if (JSON.parse(ev.data).event !== "message") return; } catch { return; }
      if (Date.now() - lastPush < PUSH_MIN_GAP_MS) return;
      lastPush = Date.now();
      pushTimers.forEach(clearTimeout);
      const before = foundVersion.current;
      pushTimers = PUSH_RETRIES_MS.map((ms) => setTimeout(() => { if (foundVersion.current === before) run(); }, ms));
    });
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
      window.removeEventListener(UPDATE_CHECK, onAsk);
      feed?.close();
      pushTimers.forEach(clearTimeout);
      clearTimeout(first); clearInterval(every);
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onVisible);
      unlisten?.();
    };
  }, []);

  /** `from` is the button that was pressed: the full one, or the icon-only one in the collapsed sidebar. */
  const act = async (from: HTMLElement) => {
    if (!found) return;
    if (phase === "available" || phase === "error") {
      void beam(from, "out");
      setPhase("downloading");
      setPct(0);
      try { await found.install(setPct); } catch { setPhase("error"); return; }
      setPhase("ready");
      // The ring that went out on "Update" comes back once the download is done.
      if (from.isConnected) void beam(from, "in", 900);
    } else if (phase === "ready") {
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
          <button className="upd-mini" disabled={phase === "downloading"} onClick={(e) => void act(e.currentTarget)}
            title={phase === "downloading" ? `${title} ${pct}%` : `${title}: ${appPkg.version} → ${found.version}`} aria-label={title}>
            <Icon key={phase} size={15} strokeWidth={2.2} />
          </button>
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
          <button className="upd-btn" disabled={phase === "downloading"} onClick={(e) => void act(e.currentTarget)}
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
