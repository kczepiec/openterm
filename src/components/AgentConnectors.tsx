// Connectors: MCP servers an agent can use. The list lives in Rust (secrets in the keychain); this
// tab shows a catalog of common servers, a form for any other, and a switch per agent.
import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Globe, KeyRound, Pencil, Plus, Plug, Terminal, Trash2, X } from "lucide-react";
import { useT } from "../i18n";
import { patchAgent, type Agent } from "./agentChat";

type Var = { name: string; secret: boolean; value: string };
export type Server = {
  id: string; name: string; transport: "stdio" | "http"; command: string; args: string[]; url: string;
  vars: Var[]; bearer: boolean; set: string[]; token_set: boolean;
};

let servers: Server[] = [];
const subs = new Set<() => void>();
export async function loadConnectors() {
  servers = await invoke<Server[]>("agent_mcp_list").catch(() => servers);
  subs.forEach((f) => f());
}
export function useConnectors(): Server[] {
  const [, tick] = useState(0);
  useEffect(() => {
    const f = () => tick((n) => n + 1);
    subs.add(f);
    if (!servers.length) void loadConnectors();
    return () => { subs.delete(f); };
  }, []);
  return servers;
}

type Preset = { key: string; name: string; about: string; draft: Omit<Draft, "name"> };
type Draft = {
  id?: string; name: string; transport: "stdio" | "http"; command: string; args: string; url: string;
  /** `hint`: placeholder for the value, from a preset. */
  vars: (Var & { has?: boolean; hint?: string })[]; bearer: boolean; token: string; tokenSet?: boolean; tokenHint?: string;
};

const stdio = (command: string, args: string[], vars: Draft["vars"] = []): Omit<Draft, "name"> =>
  ({ transport: "stdio", command, args: args.join("\n"), url: "", vars, bearer: false, token: "" });
const http = (url: string, bearer: boolean, vars: Var[] = [], tokenHint?: string): Omit<Draft, "name"> =>
  ({ transport: "http", command: "", args: "", url, vars, bearer, token: "", tokenHint });

/** Servers whose setup is known; each one only needs the user's own token where it asks for one. */
const PRESETS: Preset[] = [
  { key: "github", name: "GitHub", about: "presetGithub", draft: http("https://api.githubcopilot.com/mcp/", true, [], "ghp_… / github_pat_…") },
  { key: "context7", name: "Context7", about: "presetContext7", draft: http("https://mcp.context7.com/mcp", false, [{ name: "CONTEXT7_API_KEY", secret: true, value: "" }]) },
  { key: "playwright", name: "Playwright", about: "presetPlaywright", draft: stdio("npx", ["-y", "@playwright/mcp@latest"]) },
  { key: "filesystem", name: "Filesystem", about: "presetFilesystem", draft: stdio("npx", ["-y", "@modelcontextprotocol/server-filesystem", "~/Documents"]) },
  { key: "fetch", name: "Fetch", about: "presetFetch", draft: stdio("uvx", ["mcp-server-fetch"]) },
  // Figma's official remote server: reads designs and writes to the canvas; sign-in is OAuth, done once in the CLI
  { key: "figma", name: "Figma", about: "presetFigma", draft: http("https://mcp.figma.com/mcp", false) },
  // Jira Cloud through the community mcp-atlassian server; the API token goes to the keychain
  { key: "jira", name: "Jira", about: "presetJira", draft: stdio("uvx", ["mcp-atlassian"], [
    { name: "JIRA_URL", secret: false, value: "", hint: "https://your-company.atlassian.net" },
    { name: "JIRA_USERNAME", secret: false, value: "", hint: "you@company.com" },
    { name: "JIRA_API_TOKEN", secret: true, value: "", hint: "id.atlassian.com → Security → API tokens" },
  ]) },
  { key: "notion", name: "Notion", about: "presetNotion", draft: stdio("npx", ["-y", "@notionhq/notion-mcp-server"], [{ name: "NOTION_TOKEN", secret: true, value: "" }]) },
  { key: "thinking", name: "Sequential Thinking", about: "presetThinking", draft: stdio("npx", ["-y", "@modelcontextprotocol/server-sequential-thinking"]) },
];

const fromServer = (s: Server): Draft => ({
  id: s.id, name: s.name, transport: s.transport, command: s.command, args: s.args.join("\n"), url: s.url,
  vars: s.vars.map((v) => ({ ...v, has: s.set.includes(v.name) })), bearer: s.bearer, token: "", tokenSet: s.token_set,
});

export function ConnectorsTab({ agent, agents }: { agent: Agent; agents: Agent[] }) {
  const t = useT();
  const list = useConnectors();
  const [draft, setDraft] = useState<Draft | null>(null);
  const [error, setError] = useState("");
  const [confirm, setConfirm] = useState<string | null>(null);
  const on = new Set(agent.mcp ?? []);
  const toggle = (id: string) => patchAgent(agent.id, { mcp: on.has(id) ? [...on].filter((x) => x !== id) : [...on, id] });
  const users = (id: string) => agents.filter((a) => a.mcp?.includes(id)).length;

  const save = async () => {
    if (!draft) return;
    try {
      const s = await invoke<Server>("agent_mcp_save", {
        server: {
          id: draft.id ?? null, name: draft.name, transport: draft.transport, command: draft.command,
          args: draft.args.split("\n").map((a) => a.trim()).filter(Boolean), url: draft.url, bearer: draft.bearer,
          // a secret left empty keeps what is stored
          vars: draft.vars.filter((v) => v.name.trim()).map((v) => ({ name: v.name, secret: v.secret, value: v.secret && !v.value ? null : v.value })),
          token: draft.bearer && draft.token ? draft.token : draft.bearer ? null : "",
        },
      });
      if (!draft.id) patchAgent(agent.id, { mcp: [...new Set([...(agent.mcp ?? []), s.id])] });
      await loadConnectors();
      setDraft(null); setError("");
    } catch (e) { setError(String(e)); }
  };
  const remove = async (id: string) => {
    try {
      await invoke("agent_mcp_delete", { id });
      agents.filter((a) => a.mcp?.includes(id)).forEach((a) => patchAgent(a.id, { mcp: a.mcp!.filter((x) => x !== id) }));
      setConfirm(null); await loadConnectors();
    } catch (e) { setError(String(e)); }
  };

  if (draft) {
    const set = (p: Partial<Draft>) => setDraft({ ...draft, ...p });
    const setVar = (i: number, p: Partial<Var>) => set({ vars: draft.vars.map((v, j) => (j === i ? { ...v, ...p } : v)) });
    const ok = draft.name.trim() && (draft.transport === "stdio" ? draft.command.trim() : /^https?:\/\//.test(draft.url.trim()));
    return (
      <div className="agv-pane agv-form">
        <div className="agv-row">
          <label className="agv-field grow"><span>{t("agents.mcpName")}</span>
            <input className="agv-input" value={draft.name} maxLength={60} onChange={(e) => set({ name: e.target.value })} /></label>
          <div className="agv-field"><span>{t("agents.mcpType")}</span>
            <div className="agv-filter">
              <button className={draft.transport === "stdio" ? "on" : ""} onClick={() => set({ transport: "stdio" })}><Terminal size={13} /> {t("agents.mcpLocal")}</button>
              <button className={draft.transport === "http" ? "on" : ""} onClick={() => set({ transport: "http" })}><Globe size={13} /> {t("agents.mcpRemote")}</button>
            </div>
          </div>
        </div>
        {draft.transport === "stdio" ? (
          <div className="agv-row">
            <label className="agv-field"><span>{t("agents.mcpCommand")}</span>
              <input className="agv-input agv-mono" value={draft.command} spellCheck={false} placeholder="npx" onChange={(e) => set({ command: e.target.value })} /></label>
            <label className="agv-field grow"><span>{t("agents.mcpArgs")}</span>
              <textarea className="agv-area agv-mono" rows={3} value={draft.args} spellCheck={false} placeholder={"-y\n@scope/server"} onChange={(e) => set({ args: e.target.value })} /></label>
          </div>
        ) : (
          <>
            <label className="agv-field"><span>URL</span>
              <input className="agv-input agv-mono" value={draft.url} spellCheck={false} placeholder="https://example.com/mcp" onChange={(e) => set({ url: e.target.value })} /></label>
            <label className="agv-check">
              <span className="switch"><input type="checkbox" checked={draft.bearer} onChange={(e) => set({ bearer: e.target.checked })} /><span /></span>
              <span><strong>{t("agents.mcpBearer")}</strong><small>{t("agents.mcpBearerHint")}</small></span>
            </label>
            {draft.bearer && (
              <label className="agv-field"><span>{t("agents.mcpToken")}</span>
                <input className="agv-input agv-mono" type="password" autoComplete="off" value={draft.token} spellCheck={false}
                  placeholder={draft.tokenSet ? t("agents.mcpKeep") : draft.tokenHint ?? ""} onChange={(e) => set({ token: e.target.value })} /></label>
            )}
          </>
        )}
        <div className="agv-field">
          <span>{draft.transport === "stdio" ? t("agents.mcpEnv") : t("agents.mcpHeaders")}</span>
          {draft.vars.map((v, i) => (
            <div key={i} className="agv-var">
              <input className="agv-input agv-mono" value={v.name} spellCheck={false} placeholder={draft.transport === "stdio" ? "API_KEY" : "X-Api-Key"} onChange={(e) => setVar(i, { name: e.target.value })} />
              <input className="agv-input agv-mono grow" type={v.secret ? "password" : "text"} autoComplete="off" value={v.value} spellCheck={false}
                placeholder={v.secret && v.has ? t("agents.mcpKeep") : v.hint ?? ""} onChange={(e) => setVar(i, { value: e.target.value })} />
              <button className={`icon-btn sm ghost${v.secret ? " on" : ""}`} title={t("agents.mcpSecret")} aria-label={t("agents.mcpSecret")} aria-pressed={v.secret}
                onClick={() => setVar(i, { secret: !v.secret, value: "" })}><KeyRound size={13} /></button>
              <button className="icon-btn sm ghost" title={t("agents.remove")} aria-label={t("agents.remove")} onClick={() => set({ vars: draft.vars.filter((_, j) => j !== i) })}><X size={13} /></button>
            </div>
          ))}
          <button className="btn sm ghost agv-var-add" onClick={() => set({ vars: [...draft.vars, { name: "", secret: true, value: "" }] })}><Plus size={13} /> {t("agents.mcpAddVar")}</button>
        </div>
        {error && <p className="ag-error">{error}</p>}
        <div className="ag-actions">
          <span className="ac-hint">{t("agents.mcpSecretsHint")}</span>
          <span className="spacer" />
          <button className="btn sm ghost" onClick={() => { setDraft(null); setError(""); }}>{t("agents.cancel")}</button>
          <button className="btn primary sm" disabled={!ok} onClick={save}>{t("agents.save")}</button>
        </div>
      </div>
    );
  }

  const added = new Set(list.map((s) => s.name.toLowerCase()));
  return (
    <div className="agv-pane">
      <div className="agv-skill-bar">
        <p className="ac-hint">{t("agents.mcpHint", { name: agent.name })}</p>
        <span className="spacer" />
        <button className="btn sm" onClick={() => setDraft({ name: "", ...stdio("", []) })}><Plus size={13} /> {t("agents.mcpCustom")}</button>
      </div>
      {error && <p className="ag-error">{error}</p>}

      {list.length > 0 && (
        <ul className="ag-list">
          {list.map((s) => (
            <li key={s.id} className="ag-task">
              <div className="ag-row agv-routine">
                <label className="switch" title={t("agents.mcpAttach")}>
                  <input type="checkbox" checked={on.has(s.id)} onChange={() => toggle(s.id)} /><span />
                </label>
                <span className="ag-main">
                  <span className="ag-title">{s.name}</span>
                  <span className="ag-sub agv-mono-sub">{s.transport === "http" ? s.url : [s.command, ...s.args].join(" ")}
                    {users(s.id) > 0 && ` · ${t("agents.usedBy", { count: users(s.id) })}`}</span>
                </span>
                {confirm === s.id
                  ? <><button className="btn sm agv-danger" onClick={() => remove(s.id)}>{t("agents.remove")}</button>
                      <button className="btn sm ghost" onClick={() => setConfirm(null)}>{t("agents.cancel")}</button></>
                  : <>
                      <button className="icon-btn sm ghost" title={t("agents.edit_skill")} aria-label={t("agents.edit_skill")} onClick={() => setDraft(fromServer(s))}><Pencil size={13} /></button>
                      <button className="icon-btn sm ghost" title={t("agents.remove")} aria-label={t("agents.remove")} onClick={() => setConfirm(s.id)}><Trash2 size={13} /></button>
                    </>}
              </div>
            </li>
          ))}
        </ul>
      )}

      <div className="agv-found">
        <div className="agv-found-head"><strong>{t("agents.mcpCatalog")}</strong></div>
        <ul className="agv-catalog">
          {PRESETS.map((p) => (
            <li key={p.key}>
              <span className="agv-cat-icon">{p.draft.transport === "http" ? <Globe size={15} /> : <Plug size={15} />}</span>
              <span className="ag-main">
                <span className="ag-title">{p.name}</span>
                <span className="ag-sub">{t(`agents.${p.about}`)}</span>
              </span>
              <button className="btn sm" disabled={added.has(p.name.toLowerCase())} onClick={() => setDraft({ name: p.name, ...p.draft, vars: p.draft.vars.map((v) => ({ ...v })) })}>
                {added.has(p.name.toLowerCase()) ? t("agents.inLibrary") : t("agents.mcpAdd")}
              </button>
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}
