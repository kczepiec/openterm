import { useCallback, useEffect, useLayoutEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { ArrowLeft, ArrowRight, X } from "lucide-react";
import { modKey } from "../api";
import "./Tour.css";

type Step = { sel: string; title: string; text: string; keys?: string[] };
type Box = { x: number; y: number; w: number; h: number };

const M = modKey;
const STEPS: Step[] = [
  { sel: ".sidebar .nav", title: "Widoki", text: "Wszystkie narzędzia OpenTerm: terminal, SSH, pliki, Proxmox, Docker, Vault i więcej. Każdy widok ma skrót.", keys: [M + "1…9"] },
  { sel: ".ws-wrap", title: "Workspace'y", text: "Osobne zestawy kart, np. „Praca” i „Dom”. Przełączasz się bez zamykania sesji." },
  { sel: ".topbar .tabs", title: "Karty", text: "Każda karta to osobna sesja. Dwuklik zmienia nazwę, + otwiera nową w bieżącym katalogu.", keys: [M + "T", M + "W"] },
  { sel: ".main", title: "Terminal", text: "Twoja powłoka. Podziel panel na kilka, szukaj w wyniku, powiększaj czcionkę.", keys: [M + "D", M + "F", M + "+"] },
  { sel: "[data-tour=ai]", title: "Asystent AI", text: "Wyjaśnia błędy i wykonuje zadania krok po kroku — każdą komendę zatwierdzasz sam. Sekrety z Vaulta zna tylko z nazwy.", keys: [M + "I"] },
  { sel: ".kbd-btn", title: "Paleta komend", text: "Jedno pole do wszystkiego: akcje, serwery SSH, projekty, snippety. Wpisz user@host, żeby się połączyć.", keys: [M + "K"] },
  { sel: ".right-panel", title: "Panel na żywo", text: "CPU, RAM, dysk, kontenery Dockera, otwarte porty i stan gita w bieżącym katalogu.", keys: [M + "B"] },
  { sel: ".bottombar", title: "Szybkie akcje", text: "Podgląd logów, broadcast do wielu paneli naraz i podział widoku — zawsze pod ręką." },
  { sel: "[data-tour=settings]", title: "Ustawienia", text: "Motywy, czcionka, dostawca AI, serwer MCP. Tę wycieczkę uruchomisz ponownie skrótem " + M + "/.", keys: [M + ","] },
];
const PAD = 8;
const CARD_W = 320;

export default function Tour({ onClose }: { onClose: () => void }) {
  const steps = useMemo(() => STEPS.filter((s) => document.querySelector(s.sel)), []);
  const [i, setI] = useState(0);
  const [hole, setHole] = useState<Box | null>(null);
  const step = steps[i];
  const last = i === steps.length - 1;

  // Zoom the whole app toward the target, then cut a hole around it in the dimmed overlay.
  useLayoutEffect(() => {
    const app = document.querySelector<HTMLElement>(".app");
    const el = step && document.querySelector<HTMLElement>(step.sel);
    if (!app || !el) return;
    const W = window.innerWidth, H = window.innerHeight;
    // measure untransformed
    const prev = app.style.transform;
    app.style.transition = "none";
    app.style.transform = "none";
    const r = el.getBoundingClientRect();
    app.style.transform = prev;
    void app.offsetWidth;
    const b: Box = { x: r.left - PAD, y: r.top - PAD, w: r.width + PAD * 2, h: r.height + PAD * 2 };
    const s = Math.min(1.45, Math.max(1, Math.min((W * 0.5) / b.w, (H * 0.6) / b.h)));
    // keep the target's centre left of the card, clamp so the app never leaves the viewport
    const focusX = W / 2 - (s > 1.02 ? CARD_W / 2 : 0);
    const tx = Math.min(0, Math.max(W - W * s, focusX - (b.x + b.w / 2) * s));
    const ty = Math.min(0, Math.max(H - H * s, H / 2 - (b.y + b.h / 2) * s));
    app.style.transformOrigin = "0 0";
    app.style.transition = "transform .85s cubic-bezier(.32,.72,0,1)";
    app.style.transform = `translate(${tx}px, ${ty}px) scale(${s})`;
    setHole({ x: b.x * s + tx, y: b.y * s + ty, w: b.w * s, h: b.h * s });
  }, [step]);

  useEffect(() => () => {
    const app = document.querySelector<HTMLElement>(".app");
    if (app) { app.style.transform = ""; window.setTimeout(() => { app.style.transition = ""; app.style.transformOrigin = ""; }, 900); }
  }, []);

  const go = useCallback((d: number) => setI((n) => Math.min(steps.length - 1, Math.max(0, n + d))), [steps.length]);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      e.stopPropagation();
      if (e.key === "Escape") onClose();
      else if (e.key === "ArrowRight" || e.key === "Enter") last && e.key === "Enter" ? onClose() : go(1);
      else if (e.key === "ArrowLeft") go(-1);
      else return;
      e.preventDefault();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [go, last, onClose]);

  if (!step || !hole) return null;
  const W = window.innerWidth, H = window.innerHeight;
  const right = W - (hole.x + hole.w);
  const card: React.CSSProperties =
    right >= CARD_W + 40 ? { left: hole.x + hole.w + 20, top: Math.min(Math.max(hole.y, 20), H - 260) }
    : hole.x >= CARD_W + 40 ? { left: hole.x - CARD_W - 20, top: Math.min(Math.max(hole.y, 20), H - 260) }
    : hole.y + hole.h + 230 < H ? { left: Math.min(Math.max(hole.x, 20), W - CARD_W - 20), top: hole.y + hole.h + 18 }
    : { left: Math.min(Math.max(hole.x, 20), W - CARD_W - 20), top: Math.max(20, hole.y - 230) };

  return createPortal(
    <div className="tour" onMouseDown={(e) => e.preventDefault()}>
      <div className="tour-hole" style={{ left: hole.x, top: hole.y, width: hole.w, height: hole.h }} />
      <div className="tour-card" style={card}>
        <div className="tour-card-in" key={i}>
          <div className="tour-step">{i + 1} / {steps.length}</div>
          <h3>{step.title}</h3>
          <p>{step.text}</p>
          {step.keys && <div className="tour-keys">{step.keys.map((k) => <kbd key={k}>{k}</kbd>)}</div>}
        </div>
        <div className="tour-foot">
          <button className="tour-skip" onClick={onClose}><X size={12} /> Zakończ</button>
          <span className="grow" />
          {i > 0 && <button className="btn sm" onClick={() => go(-1)}><ArrowLeft size={13} /></button>}
          <button className="btn primary sm" onClick={() => (last ? onClose() : go(1))}>{last ? "Gotowe" : <>Dalej <ArrowRight size={13} /></>}</button>
        </div>
      </div>
    </div>,
    document.body,
  );
}
