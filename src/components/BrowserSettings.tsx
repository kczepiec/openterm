import { useEffect, useState } from "react";
import { Trash2 } from "lucide-react";
import { api } from "../api";
import { useT } from "../i18n";
import { pageText } from "./approvalState";

function Row({ title, hint, children }: { title: string; hint?: string; children?: React.ReactNode }) {
  return (
    <div className="set-row">
      <div className="set-text"><div>{title}</div>{hint && <div className="setting-hint">{hint}</div>}</div>
      <div className="set-control">{children}</div>
    </div>
  );
}

const VENDORS = ["chrome", "edge", "brave", "chromium"];

/** Settings: which browser the OpenTerm browser runs on, and deleting its profile (logins, cookies). */
export function BrowserSettings() {
  const t = useT();
  const [vendor, setVendor] = useState<string | null | undefined>(undefined);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  useEffect(() => { api.browserInfo().then(setVendor, () => setVendor(null)); }, []);

  const clear = async () => {
    setBusy(true);
    try { await api.browserClearData(); setMsg({ ok: true, text: t("browser.clearDataDone") }); }
    catch (e) { setMsg({ ok: false, text: pageText(String(e)) }); }
    setConfirm(false);
    setBusy(false);
  };
  const name = vendor && VENDORS.includes(vendor) ? t(`browser.vendor_${vendor}`) : vendor;
  return (
    <section className="set-group">
      <h2>{t("browser.settings")}</h2>
      <div className="set-card">
        <Row title={t("browser.inUseBy")} hint={t("browser.settingsHint")}>
          {vendor === undefined ? null : <span className="set-value">{name ?? t("browser.noBrowser")}</span>}
        </Row>
        <Row title={t("browser.clearData")} hint={t("browser.clearDataHint")}>
          {confirm ? null : <button className="btn sm ghost-danger" disabled={busy} onClick={() => { setMsg(null); setConfirm(true); }}><Trash2 size={13} />{t("browser.clearData")}</button>}
        </Row>
        {confirm && (
          <div className="set-row bs-confirm" role="alertdialog" aria-label={t("browser.clearData")}>
            <span className="bs-warn">{t("browser.clearDataConfirm")}</span>
            <span className="bs-acts">
              <button className="btn sm ghost" disabled={busy} onClick={() => setConfirm(false)}>{t("browser.cancel")}</button>
              <button className="btn sm agv-danger" disabled={busy} onClick={clear}>{t("browser.clearDataDelete")}</button>
            </span>
          </div>
        )}
        {msg && <div className="set-row"><div className={msg.ok ? "setting-hint" : "mcp-error"} role={msg.ok ? "status" : "alert"}>{msg.text}</div></div>}
      </div>
    </section>
  );
}
