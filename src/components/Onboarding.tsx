import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ArrowRight, Bell, Bot, Check, KeyRound, Loader2 } from "lucide-react";
import { isPermissionGranted, requestPermission } from "@tauri-apps/plugin-notification";
import { useT } from "../i18n";
import OpenTermLogo from "./Logo";
import "./Onboarding.css";

type NavItem = { id: string; label: string; icon: React.ComponentType<{ size?: number }> };
type Perm = "idle" | "busy" | "ok" | "err";

const LOCKED = new Set(["terminal", "settings"]);
const STEPS = ["welcome", "sidebar", "permissions", "done"];

export default function Onboarding({ nav, hidden, setHidden, onDone }: {
  nav: NavItem[]; hidden: string[]; setHidden: (h: string[]) => void; onDone: (tour: boolean) => void;
}) {
  const t = useT();
  const [step, setStep] = useState(0);
  const [keychain, setKeychain] = useState<Perm>("idle");
  const [keyErr, setKeyErr] = useState("");
  const [notif, setNotif] = useState<Perm>("idle");

  const toggle = (id: string) => setHidden(hidden.includes(id) ? hidden.filter((x) => x !== id) : [...hidden, id]);
  const unlock = async () => {
    setKeychain("busy");
    try { await invoke("vault_unlock"); setKeychain("ok"); } catch (e) { setKeychain("err"); setKeyErr(String(e)); }
  };
  const askNotif = async () => {
    setNotif("busy");
    try { setNotif((await isPermissionGranted()) || (await requestPermission()) === "granted" ? "ok" : "err"); } catch { setNotif("err"); }
  };
  const permBtn = (p: Perm, run: () => void, label: string) =>
    p === "ok" ? <span className="ob-ok"><Check size={14} /> {t("common.done")}</span>
      : <button className="btn sm" disabled={p === "busy"} onClick={run}>{p === "busy" ? <Loader2 size={13} className="spin" /> : null}{p === "err" ? t("common.retry") : label}</button>;

  return (
    <div className="ob">
      <div className="ob-card">
        <div className="ob-steps">
          {STEPS.map((s, i) => <span key={s} className={i === step ? "on" : i < step ? "done" : ""}>{t(`onboarding.step_${s}`)}</span>)}
        </div>

        <div className="ob-body" key={step}>
          {step === 0 && (
            <div className="ob-hello">
              <div className="ob-logo"><OpenTermLogo size={44} /></div>
              <h1>{t("onboarding.helloTitle")}</h1>
              <p>{t("onboarding.helloText")}</p>
            </div>
          )}

          {step === 1 && (
            <>
              <h2>{t("onboarding.sidebarTitle")}</h2>
              <p className="ob-lead">{t("onboarding.sidebarLead")}</p>
              <div className="ob-grid">
                {nav.map((n) => {
                  const on = LOCKED.has(n.id) || !hidden.includes(n.id);
                  return (
                    <button key={n.id} className={`ob-tile${on ? " on" : ""}${LOCKED.has(n.id) ? " locked" : ""}`} disabled={LOCKED.has(n.id)} onClick={() => toggle(n.id)}>
                      <span className="ob-tile-icon"><n.icon size={16} /></span>
                      <span className="ob-tile-text"><b>{n.label}</b><small>{t(`onboarding.desc_${n.id}`)}</small></span>
                      <span className="ob-check">{on && <Check size={12} />}</span>
                    </button>
                  );
                })}
              </div>
            </>
          )}

          {step === 2 && (
            <>
              <h2>{t("onboarding.permsTitle")}</h2>
              <p className="ob-lead">{t("onboarding.permsLead")}</p>
              <div className="ob-perms">
                <div className="ob-perm">
                  <span className="ob-tile-icon"><KeyRound size={16} /></span>
                  <div><b>{t("onboarding.keychain")}</b><small>{t("onboarding.keychainText")} <i>{t("onboarding.keychainEm")}</i>.{keychain === "err" && <em> {keyErr}</em>}</small></div>
                  {permBtn(keychain, unlock, t("onboarding.allow"))}
                </div>
                <div className="ob-perm">
                  <span className="ob-tile-icon"><Bell size={16} /></span>
                  <div><b>{t("onboarding.notifications")}</b><small>{t("onboarding.notificationsText")}</small></div>
                  {permBtn(notif, askNotif, t("onboarding.allow"))}
                </div>
                <div className="ob-perm">
                  <span className="ob-tile-icon"><Bot size={16} /></span>
                  <div><b>{t("onboarding.ai")}</b><small>{t("onboarding.aiText")}</small></div>
                  <span className="ob-ok"><Check size={14} /> {t("onboarding.always")}</span>
                </div>
              </div>
            </>
          )}

          {step === 3 && (
            <div className="ob-hello">
              <div className="ob-logo"><Check size={30} /></div>
              <h1>{t("onboarding.finishTitle")}</h1>
              <p>{t("onboarding.finishText")}</p>
            </div>
          )}
        </div>

        <footer className="ob-foot">
          {step > 0 && step < 3 && <button className="btn ghost sm" onClick={() => setStep(step - 1)}>{t("common.back")}</button>}
          <span className="grow" />
          {step < 3 ? (
            <button className="btn primary" onClick={() => setStep(step + 1)}>{step === 0 ? t("onboarding.start") : t("common.next")} <ArrowRight size={14} /></button>
          ) : (
            <>
              <button className="btn" onClick={() => onDone(false)}>{t("common.skip")}</button>
              <button className="btn primary" onClick={() => onDone(true)}>{t("onboarding.tour")} <ArrowRight size={14} /></button>
            </>
          )}
        </footer>
      </div>
    </div>
  );
}
