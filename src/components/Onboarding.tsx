import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ArrowRight, Bell, Bot, Check, KeyRound, Loader2 } from "lucide-react";
import { isPermissionGranted, requestPermission } from "@tauri-apps/plugin-notification";
import AuriLogo from "./Logo";
import "./Onboarding.css";

type NavItem = { id: string; label: string; icon: React.ComponentType<{ size?: number }> };
type Perm = "idle" | "busy" | "ok" | "err";

const DESC: Record<string, string> = {
  terminal: "Karty, podział paneli, wyszukiwanie",
  sessions: "Otwarte sesje i ich stan",
  history: "Historia komend z wynikami",
  ssh: "Zapisane serwery i szybkie połączenia",
  files: "Pliki na serwerach przez SFTP",
  monitor: "Obciążenie systemu na żywo",
  proxmox: "Węzły, VM i kontenery LXC",
  containers: "Docker: kontenery i logi",
  ports: "Co nasłuchuje na portach",
  packages: "Homebrew: wyszukiwanie i instalacja",
  snippets: "Zapisane komendy z polami",
  automations: "Przepisy z wielu kroków",
  logs: "Podgląd logów na żywo",
  vault: "Tokeny i hasła dla asystenta AI",
  settings: "Wygląd, AI, serwer MCP",
};
const LOCKED = new Set(["terminal", "settings"]);
const STEPS = ["Witaj", "Pasek boczny", "Uprawnienia", "Gotowe"];

export default function Onboarding({ nav, hidden, setHidden, onDone }: {
  nav: NavItem[]; hidden: string[]; setHidden: (h: string[]) => void; onDone: (tour: boolean) => void;
}) {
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
    p === "ok" ? <span className="ob-ok"><Check size={14} /> Gotowe</span>
      : <button className="btn sm" disabled={p === "busy"} onClick={run}>{p === "busy" ? <Loader2 size={13} className="spin" /> : null}{p === "err" ? "Spróbuj ponownie" : label}</button>;

  return (
    <div className="ob">
      <div className="ob-card">
        <div className="ob-steps">
          {STEPS.map((s, i) => <span key={s} className={i === step ? "on" : i < step ? "done" : ""}>{s}</span>)}
        </div>

        <div className="ob-body" key={step}>
          {step === 0 && (
            <div className="ob-hello">
              <div className="ob-logo"><AuriLogo size={44} /></div>
              <h1>Witaj w OpenTerm</h1>
              <p>Terminal, SSH, serwery, kontenery i asystent AI w jednym oknie. Trzy krótkie kroki i zaczynamy.</p>
            </div>
          )}

          {step === 1 && (
            <>
              <h2>Co pokazać w pasku bocznym?</h2>
              <p className="ob-lead">Zostaw tylko to, czego używasz. Zmienisz to później w Ustawieniach → Wygląd.</p>
              <div className="ob-grid">
                {nav.map((n) => {
                  const on = LOCKED.has(n.id) || !hidden.includes(n.id);
                  return (
                    <button key={n.id} className={`ob-tile${on ? " on" : ""}${LOCKED.has(n.id) ? " locked" : ""}`} disabled={LOCKED.has(n.id)} onClick={() => toggle(n.id)}>
                      <span className="ob-tile-icon"><n.icon size={16} /></span>
                      <span className="ob-tile-text"><b>{n.label}</b><small>{DESC[n.id]}</small></span>
                      <span className="ob-check">{on && <Check size={12} />}</span>
                    </button>
                  );
                })}
              </div>
            </>
          )}

          {step === 2 && (
            <>
              <h2>Uprawnienia</h2>
              <p className="ob-lead">OpenTerm pyta o nie raz, teraz — potem już nie przeszkadza.</p>
              <div className="ob-perms">
                <div className="ob-perm">
                  <span className="ob-tile-icon"><KeyRound size={16} /></span>
                  <div><b>Pęk kluczy</b><small>Klucze API, tokeny Proxmox i Vault są w jednym zaszyfrowanym wpisie. macOS zapyta o hasło — wybierz <i>Zawsze zezwalaj</i>.{keychain === "err" && <em> {keyErr}</em>}</small></div>
                  {permBtn(keychain, unlock, "Zezwól")}
                </div>
                <div className="ob-perm">
                  <span className="ob-tile-icon"><Bell size={16} /></span>
                  <div><b>Powiadomienia</b><small>Informacja o końcu długiej komendy, automatyzacji albo zadania Proxmoxa.</small></div>
                  {permBtn(notif, askNotif, "Zezwól")}
                </div>
                <div className="ob-perm">
                  <span className="ob-tile-icon"><Bot size={16} /></span>
                  <div><b>Asystent AI</b><small>Wykonuje komendy wyłącznie po Twoim kliknięciu „Uruchom”. Sekrety z Vaulta zna tylko z nazwy.</small></div>
                  <span className="ob-ok"><Check size={14} /> Zawsze</span>
                </div>
              </div>
            </>
          )}

          {step === 3 && (
            <div className="ob-hello">
              <div className="ob-logo"><Check size={30} /></div>
              <h1>Gotowe</h1>
              <p>Chcesz krótką wycieczkę po interfejsie? Pokażę, co robi każda część okna. Wrócisz do niej skrótem ⌘/.</p>
            </div>
          )}
        </div>

        <footer className="ob-foot">
          {step > 0 && step < 3 && <button className="btn ghost sm" onClick={() => setStep(step - 1)}>Wstecz</button>}
          <span className="grow" />
          {step < 3 ? (
            <button className="btn primary" onClick={() => setStep(step + 1)}>{step === 0 ? "Zaczynamy" : "Dalej"} <ArrowRight size={14} /></button>
          ) : (
            <>
              <button className="btn" onClick={() => onDone(false)}>Pomiń</button>
              <button className="btn primary" onClick={() => onDone(true)}>Pokaż wycieczkę <ArrowRight size={14} /></button>
            </>
          )}
        </footer>
      </div>
    </div>
  );
}
