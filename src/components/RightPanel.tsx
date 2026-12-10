import { Apple, Boxes, Check, ExternalLink, GitBranch, Monitor, Network, Play, Square, ArrowUp, ArrowDown } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useT } from "../i18n";
import { api, Container, gb, GitStatus, isMac, Port, PORT_NAMES, SystemStats } from "../api";

/** "Up 2 hours (healthy)" -> "Up 2h", "Exited (0) 3 days ago" -> "Exited" */
export const shortStatus = (s: string) => {
  if (!s.startsWith("Up")) return s.split(" ")[0];
  return s
    .replace(/ \(.*\)/, "")
    .replace(/About an? /, "1 ")
    .replace(/Less than a second/, "0 seconds")
    .replace(/ (\d+) (second|minute|hour|day|week|month)s?/, (_m, n, u) => ` ${n}${u === "month" ? "mo" : u[0]}`);
};

function Gauge({ label, sub, value, color }: { label: string; sub?: string; value: number; color: string }) {
  // 240° arc, opening at the bottom
  const r = 26;
  const c = 2 * Math.PI * r;
  const arc = c * (240 / 360);
  const filled = arc * Math.min(Math.max(value, 0), 100) / 100;
  return (
    <div className="gauge">
      <div className="gauge-label">{label}</div>
      <div className="gauge-sub">{sub ?? " "}</div>
      <svg viewBox="0 0 64 56" className="gauge-svg">
        <g transform="rotate(150 32 32)">
          <circle cx="32" cy="32" r={r} fill="none" stroke="var(--track)" strokeWidth="6" strokeLinecap="round" strokeDasharray={`${arc} ${c}`} />
          <circle cx="32" cy="32" r={r} fill="none" stroke={color} strokeWidth="6" strokeLinecap="round" strokeDasharray={`${filled} ${c}`} style={{ transition: "stroke-dasharray .7s cubic-bezier(0.23, 1, 0.32, 1)" }} />
        </g>
        <text x="32" y="40" textAnchor="middle" className="gauge-value">{Math.round(value)}%</text>
      </svg>
    </div>
  );
}

function Sparkline({ data }: { data: number[] }) {
  const w = 300, h = 44;
  if (data.length < 2) return <svg className="spark" viewBox={`0 0 ${w} ${h}`} />;
  const max = Math.max(30, ...data);
  const pts = data.map((v, i) => [(i / (data.length - 1)) * w, h - 4 - (v / max) * (h - 8)]);
  const line = pts.map(([x, y], i) => `${i ? "L" : "M"}${x.toFixed(1)},${y.toFixed(1)}`).join(" ");
  return (
    <svg className="spark" viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none">
      <path d={`${line} L${w},${h} L0,${h} Z`} fill="var(--accent)" fillOpacity=".12" />
      <path d={line} fill="none" stroke="var(--accent)" strokeWidth="1.5" vectorEffect="non-scaling-stroke" />
    </svg>
  );
}

interface Props {
  stats: SystemStats | null;
  cpuHistory: number[];
  containers: Container[] | null;
  ports: Port[];
  git: GitStatus | null;
  onRefreshContainers: () => void;
}

export default function RightPanel({ stats, cpuHistory, containers, ports, git, onRefreshContainers }: Props) {
  const t = useT();
  const running = containers?.filter((c) => c.state === "running").length ?? 0;
  const toggle = async (c: Container) => {
    await api.dockerAction(c.id, c.state === "running" ? "stop" : "start").catch(() => {});
    onRefreshContainers();
  };
  const hostPort = (c: Container) => c.ports.match(/:(\d+)->/)?.[1];

  return (
    <aside className="right-panel">
      <section className="card">
        <header className="card-head">
          {isMac ? <Apple size={17} /> : <Monitor size={17} />}
          <span>{t("rightPanel.system")}</span>
          <span className="card-meta" title={stats?.os}>{stats?.host}</span>
        </header>
        <div className="gauges">
          <Gauge label="CPU" value={stats?.cpu ?? 0} color="#a78bfa" />
          <Gauge label="RAM" sub={stats ? `${gb(stats.mem_used)} / ${gb(stats.mem_total)} GB` : undefined}
            value={stats ? (stats.mem_used / stats.mem_total) * 100 : 0} color="#60a5fa" />
          <Gauge label={isMac ? "SSD" : t("rightPanel.disk")} sub={stats ? `${gb(stats.disk_used)} / ${gb(stats.disk_total)} GB` : undefined}
            value={stats && stats.disk_total ? (stats.disk_used / stats.disk_total) * 100 : 0} color="#34d399" />
        </div>
        <Sparkline data={cpuHistory} />
      </section>

      <section className="card">
        <header className="card-head">
          <Boxes size={17} />
          <span>{t("rightPanel.containers")}</span>
          {containers && <span className="card-meta ok">{t("rightPanel.running", { count: running })}</span>}
        </header>
        {containers === null ? (
          <div className="empty">{t("rightPanel.dockerDown")}</div>
        ) : containers.length === 0 ? (
          <div className="empty">{t("rightPanel.noContainers")}</div>
        ) : (
          <ul className="rows">
            {containers.slice(0, 6).map((c) => (
              <li key={c.id} className="row">
                <span className={`dot ${c.state === "running" ? "on" : "off"}`} />
                <span className="row-name" title={c.image}>{c.name}</span>
                <span className="row-dim">{shortStatus(c.status)}</span>
                <span className="row-dim mono">{hostPort(c) ? `:${hostPort(c)}` : ""}</span>
                <button className="icon-btn sm" title={c.state === "running" ? t("rightPanel.stop") : t("rightPanel.start")} onClick={() => toggle(c)}>
                  {c.state === "running" ? <Square size={10} fill="currentColor" /> : <Play size={11} fill="currentColor" />}
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>

      <section className="card">
        <header className="card-head">
          <Network size={17} />
          <span>{t("rightPanel.ports")}</span>
        </header>
        {ports.length === 0 ? (
          <div className="empty">{t("rightPanel.noPorts")}</div>
        ) : (
          <ul className="rows">
            {ports.slice(0, 6).map((p) => (
              <li key={p.port} className="row">
                <span className="dot on" />
                <span className="row-port mono">{p.port}</span>
                <span className="row-name dim">{PORT_NAMES[p.port] ?? p.process}</span>
                <button className="icon-btn sm ghost" title={t("rightPanel.openPort", { port: p.port })} onClick={() => openUrl(`http://localhost:${p.port}`)}>
                  <ExternalLink size={14} />
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>

      <section className="card">
        <header className="card-head">
          <GitBranch size={17} />
          <span>Git</span>
        </header>
        {!git?.is_repo ? (
          <div className="empty">{t("rightPanel.notRepo")}</div>
        ) : (
          <>
            <div className="git-line">
              <span className="branch-pill"><GitBranch size={14} />{git.branch}</span>
              <span className="git-ab"><ArrowUp size={14} />{git.ahead}</span>
              <span className="git-ab"><ArrowDown size={14} />{git.behind}</span>
            </div>
            <div className={`git-state mono ${git.changed ? "warn" : ""}`}>
              {git.changed ? t("rightPanel.changed", { count: git.changed }) : <><Check size={14} /> {t("rightPanel.clean")}</>}
            </div>
          </>
        )}
      </section>
    </aside>
  );
}
