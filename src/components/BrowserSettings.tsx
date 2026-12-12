import { useEffect, useState } from "react";
import { Trash2 } from "lucide-react";
import { api, isMac } from "../api";
import { useT } from "../i18n";
import { pageText } from "./approvalState";
import { screenshotLines } from "./browserPaneState";

function Row({ title, hint, children }: { title: string; hint?: string; children?: React.ReactNode }) {
  return (
    <div className="set-row">
      <div className="set-text"><div>{title}</div>{hint && <div className="setting-hint">{hint}</div>}</div>
      <div className="set-control">{children}</div>
    </div>
  );
}

const VENDORS = ["chrome", "edge", "brave", "chromium"];

/** Settings: which browser the OpenTerm browser runs on, and deleting its profile (logins, cookies) and,
 *  if the user also wants it, the screenshots in the agents' conversations. */
export function BrowserSettings() {
  const t = useT();
  const [vendor, setVendor] = useState<string | null | undefined>(undefined);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msgs, setMsgs] = useState<{ ok: boolean; text: string }[]>([]);
  const [shots, setShots] = useState(false);
  const [found, setFound] = useState<number | null>(null);
  useEffect(() => { api.browserInfo().then(setVendor, () => setVendor(null)); }, []);

  const ask = () => {
    setMsgs([]);
    setShots(false);
    setFound(null);
    setConfirm(true);
    api.browserScreenshotsRemove(false).then((r) => setFound(r.removed), () => {});
  };
  const clear = async () => {
    setBusy(true);
    const said: typeof msgs = [];
    const failed = (e: unknown) => said.push({ ok: false, text: pageText(String(e)) });
    await api.browserClearData().then(() => said.push({ ok: true, text: t("browser.clearDataDone") }), failed);
    // the user asked for both: one that fails does not stop the other
    if (shots) await api.browserScreenshotsRemove(true).then((r) => said.push(...screenshotLines(r).map(([key, count]) => ({ ok: key !== "browser.shotsFailed", text: t(key, { count }) }))), failed);
    setMsgs(said);
    setConfirm(false);
    setBusy(false);
  };
  const name = vendor && VENDORS.includes(vendor) ? t(`browser.vendor_${vendor}`) : vendor;
  return (
    <section className="set-group">
      <div className="set-card">
        <Row title={t("browser.inUseBy")} hint={t("browser.settingsHint")}>
          {vendor === undefined ? null : <span className="set-value">{name ?? t(isMac ? "browser.noBrowser" : "browser.notHere")}</span>}
        </Row>
        <Row title={t("browser.clearData")} hint={t("browser.clearDataHint")}>
          {confirm ? null : <button className="btn sm ghost-danger" disabled={busy} onClick={ask}><Trash2 size={13} />{t("browser.clearData")}</button>}
        </Row>
        {confirm && (
          <div className="set-row bs-confirm" role="alertdialog" aria-label={t("browser.clearData")}>
            <span className="bs-warn">{t("browser.clearDataConfirm")}</span>
            <label className="bs-also">
              <span className="set-text">
                <span>{t("browser.shots")}</span>
                <span className="setting-hint">{t("browser.shotsHint")}{found !== null && ` ${t("browser.shotsFound", { count: found })}`}</span>
              </span>
              <span className="switch"><input type="checkbox" checked={shots} disabled={busy} onChange={(e) => setShots(e.target.checked)} /><span /></span>
            </label>
            <span className="bs-acts">
              <button className="btn sm ghost" disabled={busy} onClick={() => setConfirm(false)}>{t("browser.cancel")}</button>
              <button className="btn sm agv-danger" disabled={busy} onClick={clear}>{t(shots ? "browser.clearDataDeleteShots" : "browser.clearDataDelete")}</button>
            </span>
          </div>
        )}
        {msgs.length > 0 && <div className="set-row bs-said">{msgs.map((m) => <div key={m.text} className={m.ok ? "setting-hint" : "mcp-error"} role={m.ok ? "status" : "alert"}>{m.text}</div>)}</div>}
      </div>
    </section>
  );
}
