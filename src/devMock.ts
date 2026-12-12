// Browser-only preview: fakes the Tauri backend so the UI can be opened at http://localhost:1420
// without the native shell. Loaded only in dev when no Tauri runtime is present.
const mockAi = { provider: "anthropic" };
if (!location.search.includes("shot")) (window as unknown as { __OPENTERM_MOCK_UPDATE__: string }).__OPENTERM_MOCK_UPDATE__ = "0.2.0";
let mockVault: { id: string; name: string; kind: string; username?: string; note?: string; updated: number }[] = [{ id: "1", name: "GITHUB_TOKEN", kind: "token", note: "repo, read:org", updated: 0 }, { id: "2", name: "PROD_DB", kind: "login", username: "admin", updated: 0 }];
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { emit } from "@tauri-apps/api/event";

type MockAsk = { request: string; agentId: string; chatId: string; tool: string; input: Record<string, unknown>; risk: { level: string; reasons: string[]; host: string | null }; suggest: string[] | null; cwd: string | null };
const mockAsked = new Map<string, MockAsk>();
const mockAudit: Record<string, unknown>[] = [];

/** Preview only: an agent's question, as board_mcp.rs sends it (risk guessed roughly). `at`: the thread
 *  that asks, else the first agent thread. */
function mockApproval(command: string, tool = "Bash", at?: { id: string; agentId: string }) {
  const chats = JSON.parse(localStorage.getItem("openterm.chats") ?? "[]") as { id: string; agentId?: string }[];
  const chat = at ?? chats.find((c) => c.agentId) ?? chats[0];
  if (!chat) return "no chat";
  const high = /(^|[;&| ])(rm|sudo|dd|reboot)\b|--force|reset --hard/.test(command);
  const host = /\bssh\s+(?:-\S+\s+)*(?:\S+@)?([\w.-]+)/.exec(command)?.[1] ?? null;
  const reasons = [...(/\brm\b/.test(command) ? ["deletes files"] : []), ...(host ? ["remote host"] : []), ...(/git push/.test(command) && !high ? ["pushes code"] : [])];
  const ask: MockAsk = {
    request: crypto.randomUUID(), agentId: chat.agentId ?? "", chatId: chat.id, tool, input: tool === "Bash" ? { command } : { file_path: command, old_string: "a", new_string: "b" },
    risk: { level: high ? "high" : host || reasons.length ? "medium" : "low", reasons, host },
    suggest: high || host ? null : tool === "Bash" ? [...new Set(command.split(/\s*(?:&&|\|\||;|\|)\s*/).map((c) => c.trim().split(/\s+/)).map((w) => `Bash(${["git", "npm", "docker"].includes(w[0]) && w[1] ? w.slice(0, 2).join(" ") : w[0]}:*)`))] : [tool],
    cwd: "/Users/demo/Projects/openterm",
  };
  mockAsked.set(ask.request, ask);
  void emit("approval-request", ask);
  return ask.request;
}

/** Preview only: flow runs from a thread that a Stop ends, by run id. */
const mockFlows = new Map<string, () => void>();

/** Preview only: an agent's loop rules (the "Plan, do, check" automation) answering a message. Plan answers,
 *  Do asks for an approval and answers, Check fails, the loop runs Do and Check again, and both pass. */
function mockFlowRun(a: Record<string, unknown>) {
  const ctx = a.ctx as { chatId: string; agentId: string };
  const runId = crypto.randomUUID();
  let stopped = false;
  mockFlows.set(runId, () => { stopped = true; });
  const base = { runId, chatId: ctx.chatId };
  const ev = (nodeId: string, name: string, runNo: number, kind: string, extra: Record<string, unknown>) =>
    emit("flow-event", { ...base, nodeId, name, runNo, kind, ...extra });
  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
  /** the stage now running, to mark it cancelled on a stop */
  let cur: [string, string, number] | null = null;
  const stage = async (id: string, name: string, runNo: number, status: string) => {
    cur = status === "running" ? [id, name, runNo] : null;
    await ev(id, name, runNo, "stage", { status, limit: 3, text: null });
  };
  void (async () => {
    const script: (() => Promise<unknown>)[] = [
      () => stage("plan", "Plan", 1, "running"), () => sleep(1200),
      () => ev("plan", "Plan", 1, "answer", { text: "Plan:\n1. Read how the parser treats an empty file\n2. Add the missing case\n3. Run the tests" }),
      () => stage("plan", "Plan", 1, "ok"),
      () => stage("do", "Do", 1, "running"), () => sleep(700),
      async () => {
        const req = mockApproval("npm install --save-dev vitest", "Bash", { id: ctx.chatId, agentId: ctx.agentId });
        while (!stopped && mockAsked.has(req)) await sleep(250);
        // a stop drops the question, as board_mcp.rs does when the agent's run ends
        if (mockAsked.delete(req)) await emit("approval-closed", { request: req, chatId: ctx.chatId });
      },
      () => ev("do", "Do", 1, "session", { session: { account: "p1", kind: "claude", id: "mock-session" } }),
      () => ev("do", "Do", 1, "answer", { text: "Added a case for empty files in `parse_config`." }),
      () => stage("do", "Do", 1, "ok"),
      () => stage("check", "Check", 1, "running"), () => sleep(1100),
      () => ev("check", "Check", 1, "step", { status: "failed", text: "$ npm test\n✗ parses an empty file\n  expected {} but got null\n\n13 passed, 1 failed" }),
      () => stage("check", "Check", 1, "failed"),
      () => stage("do", "Do", 2, "running"), () => sleep(1400),
      () => ev("do", "Do", 2, "answer", { text: "Fixed: an empty file now gives an empty config instead of `null`. The test expects `{}`." }),
      () => stage("do", "Do", 2, "ok"),
      () => stage("check", "Check", 2, "running"), () => sleep(900),
      () => ev("check", "Check", 2, "step", { status: "ok", text: "$ npm test\n14 passed" }),
      () => stage("check", "Check", 2, "ok"),
    ];
    for (const step of script) {
      if (stopped) break;
      await step();
    }
    mockFlows.delete(runId);
    const done = (status: string, text: string | null) => emit("flow-event", { ...base, nodeId: null, name: null, runNo: null, kind: "done", status, text });
    if (stopped) {
      const c = cur as [string, string, number] | null;
      if (c) await stage(c[0], c[1], c[2], "cancelled");
      await done("cancelled", null);
    } else await done("ok", "Fixed: an empty file now gives an empty config instead of `null`. The test expects `{}`.");
  })();
  return runId;
}

type Cb = { id: number };
/** Preview only: open team asks per chat, and agent runs that a Stop ends. */
const mockTeamAsks = new Map<string, string>();
const mockRuns = new Map<string, () => void>();

/** Preview only: the orchestrator of the first group thread hands `task` to the agent called `name`. Send the
 *  lead a message first: an ask only counts while its turn runs. */
function mockTeamAsk(name: string, task: string) {
  const chats = JSON.parse(localStorage.getItem("openterm.chats") ?? "[]") as { id: string; groupId?: string }[];
  const agents = JSON.parse(localStorage.getItem("openterm.agents.v1") ?? "[]") as { id: string; name: string }[];
  const chat = chats.find((c) => c.groupId);
  const agent = agents.find((a) => a.name.toLowerCase() === name.toLowerCase());
  if (!chat) return "no group chat";
  if (!agent) return "no such agent";
  const request = crypto.randomUUID();
  mockTeamAsks.set(request, chat.id);
  void emit("team-ask", { request, chatId: chat.id, agentId: agent.id, task });
  return request;
}

/** Preview only: a team turn. A member answers after a moment; the lead stays on while asks are open, at least 12 s. */
function mockTeamRun(a: Record<string, unknown>) {
  const ch = a.onEvent as Cb;
  let idx = 0;
  const send = (m: unknown) => (window as any).__TAURI_INTERNALS__.runCallback(ch.id, { message: m, index: idx++ });
  const board = a.board as { chatId: string } | null;
  const lead = a.teamRole === "orchestrator";
  const start = Date.now();
  return new Promise<null>((done) => {
    let over = false;
    const end = (m: unknown) => { if (over) return; over = true; window.clearInterval(tick); mockRuns.delete(a.runId as string); send(m); done(null); };
    mockRuns.set(a.runId as string, () => end({ type: "error", message: "Stopped" }));
    window.setTimeout(() => { if (!over) send({ type: "text", text: lead ? "On it. I'll split this between the team." : `Done: ${String(a.prompt).split("\n")[0]}` }); }, 700);
    const tick = window.setInterval(() => {
      const open = [...mockTeamAsks.values()].some((c) => c === board?.chatId);
      if (lead ? Date.now() - start > 12000 && !open : Date.now() - start > 2500) end({ type: "done", result: "", is_error: false, cost_usd: 0, duration_ms: Date.now() - start });
    }, 300);
  });
}

/** Preview only: an agent proposes an OpenTerm agent (board_mcp.rs `agent_propose`), as the backend
 *  sends it after its checks. `at`: the thread, else the first agent thread. */
function mockAgentPropose(at?: { chatId: string; agentId: string }) {
  const chats = JSON.parse(localStorage.getItem("openterm.chats") ?? "[]") as { id: string; agentId?: string }[];
  const chat = at ?? (() => { const c = chats.find((x) => x.agentId); return c && { chatId: c.id, agentId: c.agentId! }; })();
  if (!chat) return "no agent chat";
  void emit("board-tool", {
    request: crypto.randomUUID(), agentId: chat.agentId, chatId: chat.chatId, name: "agent_propose",
    args: {
      name: "Release captain", description: "Prepares releases: changelog, version bump, tag and notes. Never pushes without asking.",
      instructions: "You prepare OpenTerm releases.\nRead the commits since the last tag and write the changelog in plain English.\nBump the version in package.json, Cargo.toml and tauri.conf.json together.\nRun the tests before you tag.\nAsk before any push.\nKeep release notes short: what changed for the user, not how.",
      mode: "default", skills: ["release"],
    },
  });
  return "proposed";
}

/** Preview only: a plain turn whose message mentions agents: the agent proposes one and answers. */
function mockPlainRun(a: Record<string, unknown>) {
  const ch = a.onEvent as Cb;
  let idx = 0;
  const send = (m: unknown) => (window as any).__TAURI_INTERNALS__.runCallback(ch.id, { message: m, index: idx++ });
  const board = a.board as { chatId: string; agentId: string } | null;
  return new Promise<null>((done) => {
    const timer = window.setTimeout(() => {
      if (board) mockAgentPropose({ chatId: board.chatId, agentId: board.agentId });
      send({ type: "text", text: "I proposed a release agent above. Add it if it looks right." });
      send({ type: "done", result: "", is_error: false, cost_usd: 0, duration_ms: 900 });
      mockRuns.delete(a.runId as string);
      done(null);
    }, 900);
    mockRuns.set(a.runId as string, () => { window.clearTimeout(timer); send({ type: "error", message: "Stopped" }); done(null); });
  });
}

/** Preview only: the "Always ask" list (providers.rs `agent_ask_get`). */
const mockAsk = (): string[] => JSON.parse(localStorage.getItem("openterm.mock.ask") ?? "null")
  ?? ["Bash(rm:*)", "Bash(sudo:*)", "Bash(git push:*)", "Bash(git reset:*)", "Bash(git clean:*)", "Bash(git rebase:*)", "Bash(git branch -D:*)", "Bash(ssh:*)", "Bash(scp:*)", "Bash(dd:*)"];

/** Preview only: answers to AskUserQuestion requests, by request id. */
const mockAnswers = new Map<string, Record<string, string>>();

/** Preview only: a turn whose message mentions a question: the agent asks with AskUserQuestion (two
 *  questions, one multi-select), waits for the card's answer and replies with it. */
function mockAskRun(a: Record<string, unknown>) {
  const ch = a.onEvent as Cb;
  let idx = 0;
  const send = (m: unknown) => (window as any).__TAURI_INTERNALS__.runCallback(ch.id, { message: m, index: idx++ });
  const board = a.board as { chatId: string; agentId: string } | null;
  const multi = /\bquestions\b/i.test(String(a.prompt ?? ""));
  const questions = [
    { question: "Which database should the new service use?", header: "Database", multiSelect: false, options: [
      { label: "PostgreSQL", description: "Relational, already runs on the prod host" },
      { label: "SQLite", description: "One file, no server; fine for a single node" },
      { label: "Redis", description: "In memory; fast, but data needs snapshots" },
    ] },
    ...(multi ? [{ question: "Which checks should run before deploy?", header: "Checks", multiSelect: true, options: [
      { label: "Unit tests", description: "npm test" }, { label: "Type check", description: "tsc --noEmit" }, { label: "Lint", description: "eslint" },
    ] }] : []),
  ];
  const request = crypto.randomUUID();
  let over = false;
  return new Promise<null>((done) => {
    const end = (m: unknown) => { if (over) return; over = true; mockRuns.delete(a.runId as string); send(m); done(null); };
    mockRuns.set(a.runId as string, () => {
      if (mockAsked.delete(request)) void emit("approval-closed", { request, chatId: board?.chatId });
      end({ type: "error", message: "Stopped" });
    });
    window.setTimeout(async () => {
      if (!board || over) return end({ type: "done", result: "", is_error: false, cost_usd: 0, duration_ms: 400 });
      send({ type: "text", text: "A couple of choices before I start." });
      const ask: MockAsk = { request, agentId: board.agentId, chatId: board.chatId, tool: "AskUserQuestion", input: { questions }, risk: { level: "low", reasons: [], host: null }, suggest: null, cwd: null };
      mockAsked.set(request, ask);
      await emit("approval-request", ask);
      while (!over && mockAsked.has(request)) await new Promise((r) => setTimeout(r, 250));
      if (over) return;
      const got = mockAnswers.get(request);
      send({ type: "text", text: got ? Object.entries(got).map(([q, v]) => `${q} **${v}**`).join("\n") : "No answer; I'll stop here." });
      end({ type: "done", result: "", is_error: false, cost_usd: 0, duration_ms: 1200 });
    }, 700);
  });
}


// ---------- the built-in browser (browser_pane.rs, board_mcp.rs) ----------

/** Preview only: a small plain login page as the live picture (640x400, drawn once). */
let mockPicture = "";
function browserPicture(): string {
  if (mockPicture) return mockPicture;
  const c = document.createElement("canvas");
  c.width = 640; c.height = 400;
  const g = c.getContext("2d")!;
  g.fillStyle = "#f3f4f6"; g.fillRect(0, 0, 640, 400);
  g.fillStyle = "#ffffff"; g.fillRect(190, 50, 260, 290);
  g.fillStyle = "#111827"; g.font = "600 20px sans-serif"; g.fillText("Sign in", 215, 95);
  g.fillStyle = "#6b7280"; g.font = "12px sans-serif"; g.fillText("Email", 215, 130); g.fillText("Password", 215, 188);
  g.strokeStyle = "#d1d5db"; g.strokeRect(215, 138, 210, 30); g.strokeRect(215, 196, 210, 30);
  g.fillStyle = "#374151"; g.fillRect(215, 250, 210, 34);
  g.fillStyle = "#ffffff"; g.font = "600 13px sans-serif"; g.fillText("Continue", 288, 272);
  mockPicture = c.toDataURL("image/jpeg", 0.7).split(",")[1];
  return mockPicture;
}

/** Preview only: per chat, who holds the browser and which tabs are open; and the commands the page sent. */
const mockBrowser = new Map<string, "agent" | "user">();
const mockHandoffs = new Map<string, string>();
/** Chats whose picture is watched: the picture starts with the tab, as in browser_pane.rs. */
const mockWatched = new Set<string>();
const sendFrame = (chatId: string) => window.setTimeout(() => void emit("browser-frame", { chatId, seq: 1, data: browserPicture(), width: 1280, height: 800 }), 60);
const browserLog: string[] = [];
const loginPage = { url: "https://accounts.shop.example/login?next=%2Fcart", title: "Sign in" };

function mockBrowserOpen(chatId: string) {
  browserLog.push(`open ${chatId}`);
  // `localStorage.openterm.mock.noBrowser = "1"`: the machine has no Chromium browser (the pane's empty state)
  if (localStorage.getItem("openterm.mock.noBrowser")) throw "No Chromium browser found. Install Google Chrome, Microsoft Edge, Brave or Chromium to use the OpenTerm browser.";
  if (localStorage.getItem("openterm.mock.openFail")) throw "The browser did not start.";
  if (!mockBrowser.has(chatId)) {
    mockBrowser.set(chatId, chatId === "user" ? "user" : "agent");
    void emit("browser-page", { chatId, url: "about:blank", title: "" });
    window.setTimeout(() => void emit("browser-page", { chatId, ...loginPage }), 30);
  }
  if (mockWatched.has(chatId)) sendFrame(chatId);
  return { ...loginPage, control: mockBrowser.get(chatId)!, width: 1280, height: 800 };
}

function agentChat(): { id: string; agentId: string } | undefined {
  const chats = JSON.parse(localStorage.getItem("openterm.chats") ?? "[]") as { id: string; agentId?: string; task?: boolean }[];
  const c = chats.find((x) => x.agentId && !x.task);
  return c && { id: c.id, agentId: c.agentId! };
}

/** Preview only: an agent asks the user to take over (the card at the end of the thread). */
function mockHandoff(reason = "Log in to the shop, then press Done.", at?: string) {
  const chat = at ?? agentChat()?.id;
  if (!chat) return "no agent chat";
  mockBrowserOpen(chat);
  mockBrowser.set(chat, "user");
  void emit("browser-control", { chatId: chat, control: "user" });
  const request = crypto.randomUUID();
  mockHandoffs.set(request, chat);
  void emit("browser-handoff", { request, chatId: chat, reason });
  return request;
}

/** Preview only: a page's dialog as browser_dialog.rs sends it. */
type MockDialog = { chatId: string; dialog: number; kind: string; host: string; text: string; cut: boolean; preset: string; row: number };
const mockDialogs = new Map<string, MockDialog>();
let mockDialogNo = 0;
function mockDialog(kind = "confirm", text = "Delete this order?\nThis cannot be undone.", more: Partial<MockDialog> = {}) {
  const chatId = more.chatId ?? agentChat()?.id;
  if (!chatId) return "no agent chat";
  if (!mockBrowser.has(chatId)) mockBrowserOpen(chatId);
  const d = { chatId, dialog: ++mockDialogNo, kind, host: "accounts.shop.example", text, cut: false, preset: "", row: 1, ...more };
  mockDialogs.set(chatId, d);
  void emit("browser-dialog", d);
  return d.dialog;
}

/** Preview only: a browser question as board_mcp.rs sends it, with the page context of task 5b. */
function mockBrowserApproval(kind: "click" | "navigate" | "long" = "click") {
  const chat = agentChat();
  if (!chat) return "no agent chat";
  const long = "accounts." + "very-long-subdomain-name.".repeat(5) + "shop.example";
  const ask = {
    request: crypto.randomUUID(), agentId: chat.agentId, chatId: chat.id,
    tool: `mcp__openterm_board__browser_${kind === "navigate" ? "navigate" : "click"}`,
    input: kind === "navigate" ? { url: "https://billing.shop.example/pay" } : { ref: "e12" },
    risk: { level: "medium", reasons: ["acts in the browser"], host: null }, suggest: null, cwd: null,
    browser: kind === "navigate"
      ? { url: loginPage.url, host: "accounts.shop.example", title: loginPage.title, opens: { url: "https://billing.shop.example/pay", host: "billing.shop.example" } }
      : kind === "long"
        ? { url: `https://${long}/cart?token=abc#top`, host: long, title: "Cart", target: 'button "Pay 129,00 zł now and place the order"' }
        : { url: loginPage.url, host: "accounts.shop.example", title: loginPage.title, target: 'button "Continue"' },
  };
  mockAsked.set(ask.request, ask as unknown as MockAsk);
  void emit("approval-request", ask);
  return ask.request;
}

/** Preview only: OpenTerm's copy of Codex. `localStorage.openterm.mock.codex` picks the state: downloading,
 *  checking, elsewhere, verifying, installed, finishing, failed, failedUpdate, own or unsupported (else: not installed);
 *  `openterm.mock.codexAccount = "1"` saves a ChatGPT account. */
function mockCodex() {
  const m = localStorage.getItem("openterm.mock.codex") ?? "";
  const failed = m.startsWith("failed");
  return {
    supported: m !== "unsupported", own: m === "own", version: ["installed", "finishing", "failedUpdate"].includes(m) ? "0.177.3" : null,
    phase: m === "downloading" ? { state: "downloading", percent: 42 } : failed ? { state: "failed", error: "GitHub could not be reached. OpenTerm tries again later." }
      : { state: ["checking", "elsewhere", "verifying"].includes(m) ? m : "idle" },
    finishing: m === "finishing" ? "0.177.2" : null, checked: m === "installed" ? Date.now() / 1000 : null,
  };
}

async function mockCodexRun() {
  const step = (phase: unknown, ms: number) => emit("codex-install", phase).then(() => new Promise((r) => setTimeout(r, ms)));
  await step({ state: "checking" }, 300);
  if (!mockCodex().version) for (let percent = 0; percent <= 100; percent += 2) await step({ state: "downloading", percent }, 40);
  await step({ state: "verifying" }, 500);
  localStorage.setItem("openterm.mock.codex", "installed");
  await emit("codex-install", { state: "idle" });
}

export function installDevMock() {
  (window as unknown as { __agentPropose: typeof mockAgentPropose }).__agentPropose = mockAgentPropose;
  (window as unknown as { __approval: typeof mockApproval }).__approval = mockApproval;
  (window as unknown as { __teamAsk: typeof mockTeamAsk }).__teamAsk = mockTeamAsk;
  Object.assign(window, { __browserHandoff: mockHandoff, __browserApproval: mockBrowserApproval, __browserDialog: mockDialog, __browserPage: () => { const c = agentChat(); if (c) mockBrowserOpen(c.id); return !!c; }, __browserLog: browserLog });
  // ?shot: skip onboarding so a fresh headless browser lands on the main view (README screenshots)
  if (location.search.includes("shot")) localStorage.setItem("openterm.onboarded", "true");
  mockWindows("main");
  mockIPC((cmd, args) => {
    const a = args as Record<string, unknown>;
    switch (cmd) {
      case "pty_spawn": {
        const ch = a.onData as { id: number } & Record<string, unknown>;
        const text = "\x1b[32m➜\x1b[0m  \x1b[36m~/Projects/openterm\x1b[0m \x1b[35mgit:(main)\x1b[0m podgląd w przeglądarce (bez PTY)\r\n";
        setTimeout(() => (window as any).__TAURI_INTERNALS__.runCallback(ch.id, { message: new TextEncoder().encode(text).buffer, index: 0 }), 50);
        return 1;
      }
      case "app_set_lang": return null;
case "provider_runtimes": {
  const c = mockCodex();
  const codex = c.own ? { path: "/opt/homebrew/bin/codex", version: "codex-cli 0.177.3", managed: false }
    : { path: c.version && "/Users/demo/Library/Application Support/app.openterm.terminal/cli/codex/codex", version: c.version, managed: !!c.version };
  return [{ kind: "claude", path: "/Users/demo/.local/bin/claude", version: "2.1.335 (Claude Code)", managed: false }, { kind: "codex", ...codex }];
}
case "codex_install_status": return mockCodex();
case "codex_install_run": return a.signIn && (mockCodex().own || mockCodex().version) ? null : mockCodexRun();
case "codex_install_remove": localStorage.removeItem("openterm.mock.codex"); return null;
case "provider_add": if (a.kind === "codex") localStorage.setItem("openterm.mock.codexAccount", "1"); return a.kind === "codex" ? "p4" : "p3";
case "provider_remove": if (a.id === "p4") localStorage.removeItem("openterm.mock.codexAccount"); return null;
case "provider_login_command": return `echo sign in ${a.id}`;
case "agent_mcp_list":
      return [{ id: "github", name: "GitHub", transport: "http", command: "", args: [], url: "https://api.githubcopilot.com/mcp/", vars: [], bearer: true, set: [], token_set: true }];
    case "agent_attach_save":
      return `/Users/demo/OpenTerm/Attachments/1a2b3c4d-${(args as { name: string }).name}`;
    case "skills_list":
      return [
        { slug: "release", name: "Release", description: "Use when preparing a release: changelog, version bump, tag", path: "~/Library/Application Support/app.openterm.terminal/skills/release/SKILL.md", files: 2 },
        { slug: "code-review", name: "Code review", description: "Review a diff for bugs and risky changes", path: "~/Library/Application Support/app.openterm.terminal/skills/code-review/SKILL.md", files: 1 },
      ];
    case "skills_discover":
      return [{ path: "~/.claude/skills/pdf", name: "pdf", description: "Read and fill PDF files", source: "Claude Code" }];
    case "skill_read":
      return { name: "Release", description: "Use when preparing a release", body: "# Steps\n1. Update the changelog\n2. Run scripts/release.sh" };
    case "agent_tasks_list": {
  const now = Date.now() / 1000;
  const base = { kind: null, provider_id: null, model: null, permission_mode: "acceptEdits", cost_usd: 0, duration_ms: 0, error: "", result: "" };
  return [
    { ...base, id: "t1", prompt: "Add tests for the config parser and fix what fails", cwd: "/Users/demo/Projects/openterm", status: "running", created: now - 300, started: now - 240, finished: null, account: "Claude Max",
      log: [{ kind: "text", text: "Reading src-tauri/src/config.rs to see how the parser works." }, { kind: "tool", text: "Read" }, { kind: "tool", text: "Edit" }, { kind: "text", text: "Writing tests for empty and malformed files." }] },
    { ...base, id: "t2", prompt: "Update the README install section for Homebrew", cwd: "/Users/demo/Projects/nuvio", status: "queued", created: now - 60, started: null, finished: null, account: null, log: [] },
    { ...base, id: "t3", prompt: "Find unused CSS classes in src/components", cwd: "/Users/demo/Projects/openterm", status: "done", created: now - 7200, started: now - 7100, finished: now - 6800, account: "Work",
      result: "Found 6 unused classes in 3 files. Removed them; the build still passes.", log: [{ kind: "tool", text: "Grep" }, { kind: "text", text: "Checking each class against the TSX files." }], cost_usd: 0.04, duration_ms: 300000 },
    { ...base, id: "t4", prompt: "Bump dependencies and run the test suite", cwd: "/Users/demo/Projects/nuvio", status: "failed", created: now - 90000, started: now - 89900, finished: now - 89000, account: "Work",
      error: "npm test exited with code 1: 2 snapshot tests failed", log: [] },
  ];
}
case "agent_task_add": case "agent_task_cancel": case "agent_task_retry": case "agent_tasks_remove": return null;
case "providers_settings": return { default_kind: "claude", pooled: ["claude"] };
case "providers_set_settings": return null;
case "agent_ask_get": return mockAsk();
case "agent_ask_set": localStorage.setItem("openterm.mock.ask", JSON.stringify(a.list ?? null)); return mockAsk();
case "providers_list": return [
  { id: "p1", kind: "claude", running: 1, name: "Claude Max", usage: { five_hour: { utilization: 0.42, resets_at: Date.now() / 1000 + 7200 }, seven_day: { utilization: 0.15, resets_at: Date.now() / 1000 + 400000 }, updated: Date.now() / 1000 }, auth: { logged_in: true, email: "demo@example.com", subscription: "max", method: "claude.ai", org: null } },
  { id: "p2", kind: "claude", running: 0, name: "Work", usage: { five_hour: { utilization: 0.93, resets_at: Date.now() / 1000 + 1500 }, seven_day: { utilization: 0.74, resets_at: Date.now() / 1000 + 90000 }, updated: Date.now() / 1000 }, auth: { logged_in: true, email: "work@example.com", subscription: "pro", method: "claude.ai", org: null } },
  { id: "p3", kind: "claude", running: 0, name: "Claude 3", usage: null, auth: { logged_in: false, email: null, subscription: null, method: null, org: null } },
  ...(localStorage.getItem("openterm.mock.codexAccount") ? [{ id: "p4", kind: "codex", running: 0, name: "ChatGPT 1", usage: null, auth: { logged_in: false, email: null, subscription: null, method: null, org: null } }] : []),
];

      case "pty_cwd": return "/Users/demo/Projects/openterm";
      case "shell_name": return "Zsh";
      case "home_dir": return "/Users/demo";
      case "app_info": return { os: "macOS 27.2", os_version: "27.2", kernel: "27.2.0", arch: "arm64", host: "MacBook-Air", profile: "debug" };
      case "ssh_hosts": return ["proxmox", "truenas"];
      case "default_projects": return ["/Users/demo/Projects/openterm", "/Users/demo/Projects/nuvio"];
      case "system_stats": return { cpu: 20 + Math.random() * 25, mem_used: 8.2e9, mem_total: 16e9, disk_used: 172e9, disk_total: 256e9, host: "MacBook-Air", os: "macOS 26" };
      case "docker_containers": return [
        { id: "a", name: "api", image: "node:22", state: "running", status: "Up 2 hours", ports: "0.0.0.0:3000->3000/tcp" },
        { id: "b", name: "db", image: "postgres:17", state: "running", status: "Up 2 hours", ports: "0.0.0.0:5432->5432/tcp" },
        { id: "c", name: "redis", image: "redis:7", state: "exited", status: "Exited (0) 1 day ago", ports: "" },
      ];
      case "listening_ports": return [{ port: 3000, process: "node", pid: "1" }, { port: 5432, process: "postgres", pid: "2" }];
      case "git_status": return { is_repo: true, branch: "main", ahead: 0, behind: 0, changed: 0 };
      case "tcp_check": return Math.random() > 0.3;
      case "brew_status": return { installed: true, version: "5.0.0", supported: true };
      case "brew_installed": return [
        { name: "git", kind: "formula", version: "2.52.0", latest: null, on_request: true },
        { name: "node", kind: "formula", version: "24.1.0", latest: "24.2.0", on_request: true },
        { name: "openssl@3", kind: "formula", version: "3.6.0", latest: null, on_request: false },
        { name: "visual-studio-code", kind: "cask", version: "1.107.0", latest: null, on_request: true },
      ];
      case "brew_search": case "brew_lookup": return [
        { name: "ripgrep", kind: "formula", desc: "Search tool like grep and The Silver Searcher", version: "15.1.0", homepage: "https://github.com/BurntSushi/ripgrep" },
        { name: "git", kind: "formula", desc: "Distributed revision control system", version: "2.52.0", homepage: "https://git-scm.com" },
        { name: "orbstack", kind: "cask", desc: "OrbStack — Replacement for Docker Desktop", version: "2.0.0", homepage: "https://orbstack.dev/" },
      ];
      case "ai_status": return { provider: mockAi.provider, has_key: true, model: mockAi.provider === "openai" ? "gpt-6.2-astra" : "claude-sonnet-5-5" };
      case "ai_exec": return new Promise((res) => setTimeout(() => res({ stdout: "COMMAND   PID USER   FD   TYPE\nnode    48211 demo   22u  IPv6  TCP *:3000 (LISTEN)", stderr: "", code: 0, duration_ms: 842, timed_out: false, cancelled: false }), 900));
      case "vault_unlock": return null;
      case "vault_list": return mockVault;
      case "vault_save": { const a = args as { item: { id?: string; name: string; kind: string; username?: string; note?: string } }; const it = { ...a.item, id: a.item.id ?? String(Date.now()), updated: Date.now() / 1000 }; mockVault = [...mockVault.filter((x) => x.id !== it.id), it]; return null; }
      case "vault_delete": mockVault = mockVault.filter((x) => x.id !== (args as { id: string }).id); return null;
      case "ai_set_provider": mockAi.provider = (args as { provider: string }).provider; return null;
      case "ai_models": return mockAi.provider === "openai"
        ? [{ id: "gpt-6.2-astra", label: "gpt-6.2-astra" }, { id: "o4-mini", label: "o4-mini" }]
        : [{ id: "claude-sonnet-5-5", label: "Sonnet 5.5" }, { id: "claude-haiku-5-5", label: "Haiku 5.5" }, { id: "claude-opus-5-5", label: "Opus 5.5" }];
      case "ai_suggest": return "ls -la";
      case "secret_has": return true;
      case "ai_chat": {
        const ch = (a as { onEvent: { id: number } }).onEvent;
        const send = (m: unknown) => (window as any).__TAURI_INTERNALS__.runCallback(ch.id, { message: m, index: idx++ });
        let idx = 0;
        return new Promise((done) => setTimeout(() => { send({ type: "delta", text: "Port 3000 jest zajęty. Sprawdź proces:\n\n```sh\nlsof -i :3000\n```\n\nPotem go zakończ:\n\n```sh\nkill -9 12345\n```" }); send({ type: "done" }); done(null); }, 300));
      }
      // Jira: a small project whose statuses follow the board
      case "jira_token_has": return !!(window as unknown as { __jiraToken?: boolean }).__jiraToken;
      case "jira_token_set": (window as unknown as { __jiraToken?: boolean }).__jiraToken = !!(args as { token: string }).token; return null;
      case "jira_test": return "Demo User · Operations";
      case "jira_issues": return [
        { key: "OPS-12", summary: "Renew the wildcard TLS certificate", description: "Expires on the 20th.", status: "To Do", category: "new", updated: "2026-12-11T10:00:00.000+0100" },
        { key: "OPS-9", summary: "Move backups to the new bucket", description: "", status: "In Progress", category: "indeterminate", updated: "2026-12-10T10:00:00.000+0100" },
        { key: "OPS-7", summary: "Review the firewall rules", description: "", status: "In Review", category: "indeterminate", updated: "2026-12-09T10:00:00.000+0100" },
      ];
      case "jira_move": return ({ todo: "To Do", doing: "In Progress", review: "In Review", done: "Done" } as Record<string, string>)[(args as { column: string }).column];
      case "jira_create": return "OPS-13";
      case "proxmox_clusters": return [{ id: "c1", name: "Homelab", host: "192.168.1.10", port: 8006, token_id: "root@pam!openterm", verify_tls: false, ssh_conn: null, has_secret: true }];
      case "proxmox_test": return "Proxmox VE 8.2.4";
      case "proxmox_overview": return {
        nodes: [{ node: "pve1", status: "online", cpu: 0.07, maxcpu: 8, mem: 12884901888, maxmem: 34359738368, disk: 53687091200, maxdisk: 214748364800, uptime: 1234567 }],
        guests: [
          { vmid: 100, name: "web", type: "qemu", node: "pve1", status: "running", cpu: 0.03, maxcpu: 2, mem: 2147483648, maxmem: 4294967296, disk: 0, maxdisk: 34359738368, uptime: 86400, tags: ["prod"] },
          { vmid: 101, name: "home-assistant", type: "qemu", node: "pve1", status: "running", cpu: 0.12, maxcpu: 2, mem: 3221225472, maxmem: 4294967296, disk: 0, maxdisk: 34359738368, uptime: 486400, tags: [] },
          { vmid: 200, name: "dns", type: "lxc", node: "pve1", status: "stopped", cpu: 0, maxcpu: 1, mem: 0, maxmem: 536870912, disk: 0, maxdisk: 8589934592, uptime: 0, tags: [] },
        ],
      };
      case "proxmox_snapshots": return [{ name: "before_update", description: "przed aktualizacją", snaptime: 1760000000, vmstate: 0, parent: null }];
      case "proxmox_tasks": return [{ upid: "UPID:pve1:1:2:3:vzdump:100:root@pam!openterm:", node: "pve1", type: "vzdump", id: "100", user: "root@pam!openterm", status: "OK", starttime: 1760000000, endtime: 1760000060, running: false, ok: true }];
      case "proxmox_task_status": return { running: false, ok: true, exitstatus: "OK" };
      case "automation_run_thread": return mockFlowRun(a);
      case "automation_cancel": mockFlows.get(a.runId as string)?.(); return null;
      case "automation_reset_chat_runs": return null;
      case "automations_get": return [MOCK_LOOP, { id: "a1", name: "Sprzątanie Dockera", description: "Co noc czyści stare obrazy", steps: [{ name: "Zajętość", command: "docker system df", continue_on_error: true }, { name: "Prune", command: "docker image prune -f", continue_on_error: false }], target: { kind: "local" }, schedule: { kind: "daily", time: "03:00" }, enabled: true }];
      case "automation_run": return "run1";
      case "automation_test": return mockTestRun(a);
      case "automation_runs": return [{ id: "run0", automation_id: "a1", automation_name: "Sprzątanie Dockera", trigger: "schedule", started: 1765000000, finished: 1765000004, status: "ok", hosts: [{ target: "Lokalnie", steps: [{ name: "Zajętość", command: "docker system df", status: "ok", exit_code: 0, output: "TYPE  SIZE\nImages  1.2GB\n", duration_ms: 850 }] }] }];
      case "sftp_home": return "/root";
      case "sftp_list": return [
        { name: "etc", kind: "d", target: "d", size: 4096, mtime: 1700000000, mode: "755" },
        { name: "docker-compose.yml", kind: "f", target: "f", size: 1834, mtime: 1765000100, mode: "644" },
        { name: "notes.txt", kind: "f", target: "f", size: 1234, mtime: 1700000100, mode: "644" },
      ];
      case "sftp_read_text": return "services:\n  web:\n    image: nginx\n";
      case "monitor_config_get": return { hosts: [{ conn_id: "c1", services: ["nginx", "docker"], enabled: true }], interval_secs: 30, thresholds: { disk: 90, mem: 90, load_per_cpu: 2 } };
      case "monitor_snapshot": case "monitor_refresh": return [{
        conn_id: "c1", name: "Proxmox", online: true, error: null, last_update: Math.floor(Date.now() / 1000), hostname: "pve1",
        uptime_secs: 93784, cpus: 8, load1: 0.52, load5: 0.4, load15: 0.3, cpu: 12.5,
        mem_total: 33554432000, mem_available: 16777216000, swap_total: 0, swap_free: 0,
        disk_total: 100000000000, disk_used: 95000000000, failed_count: 1, failed_units: ["a.service"],
        services: [{ name: "nginx", state: "active", ok: true }, { name: "docker", state: "inactive", ok: false }],
        history: Array.from({ length: 30 }, (_, i) => ({ ts: i, cpu: 10 + 8 * Math.sin(i / 3), mem: 50 + i / 3, disk: 95, load1: 0.5 })),
      }];
      case "history_search": return [
        { id: "h1", session: 1, command: "npm run build", cwd: "/Users/demo/Projects/openterm", started_ms: Date.now() - 60000, duration_ms: 4200, exit_code: 0, output_tail: "✓ built in 190ms" },
        { id: "h2", session: 1, command: "cargo test", cwd: "/Users/demo/Projects/openterm/src-tauri", started_ms: Date.now() - 300000, duration_ms: 31000, exit_code: 101, output_tail: "test result: FAILED. 1 failed" },
      ];
      case "ssh_conns_get": return JSON.parse(localStorage.getItem("openterm.mock.ssh") ?? "[]");
      case "ssh_conns_set": localStorage.setItem("openterm.mock.ssh", JSON.stringify(a.conns)); return null;
      case "approval_reply": {
        const q = mockAsked.get(a.request as string);
        mockAsked.delete(a.request as string);
        if (a.answers) mockAnswers.set(a.request as string, a.answers as Record<string, string>);
        if (q) mockAudit.unshift({ at: Math.floor(Date.now() / 1000), agent_id: q.agentId, agent: "", chat_id: q.chatId, tool: q.tool, input: q.input, risk: q.risk.level, decision: a.decision, reason: a.reason ?? null });
        return null;
      }
      case "browser_open": return mockBrowserOpen(a.chatId as string);
      case "browser_watch": browserLog.push(`watch ${a.chatId} ${a.on ? "on" : "off"}`);
        if (a.on) { mockWatched.add(a.chatId as string); if (mockBrowser.has(a.chatId as string)) sendFrame(a.chatId as string); } else mockWatched.delete(a.chatId as string);
        return null;
      case "browser_frame_done": return null;
      case "browser_input": {
        // only the kind of input is logged, never what was typed
        const input = a.input as { kind: string; type?: string };
        browserLog.push(`input ${input.kind}${input.type ? ` ${input.type}` : ""} ${a.chatId}`);
        if (a.chatId !== "user" && mockBrowser.get(a.chatId as string) !== "user") throw "The agent holds the browser.";
        return null;
      }
      case "browser_copy":
        browserLog.push(`copy ${a.chatId}${a.cut ? " cut" : ""}`);
        return localStorage.getItem("openterm.mock.copy") ?? "all";
      case "browser_control": {
        browserLog.push(`control ${a.chatId} ${a.control}`);
        if (a.chatId === "user") throw "The user's own browser always stays with the user.";
        mockBrowser.set(a.chatId as string, a.control as "agent" | "user");
        void emit("browser-control", { chatId: a.chatId, control: a.control });
        if (a.control === "agent") for (const [r, c] of mockHandoffs) if (c === a.chatId) { mockHandoffs.delete(r); void emit("browser-handoff-closed", { request: r, chatId: c }); }
        return null;
      }
      case "browser_close": browserLog.push(`close ${a.chatId}`);
        if (mockBrowser.delete(a.chatId as string)) void emit("browser-gone", { chatId: a.chatId });
        return null;
      case "browser_go": browserLog.push(`go ${a.chatId} ${a.action}`); return null;
      case "browser_handoff_done": {
        browserLog.push(`handoff_done ${a.note ? "with note" : "no note"}`);
        const chat = mockHandoffs.get(a.request as string);
        if (chat) { mockHandoffs.delete(a.request as string); mockBrowser.set(chat, "agent"); void emit("browser-control", { chatId: chat, control: "agent" }); }
        void emit("browser-handoff-closed", { request: a.request, chatId: chat ?? "" });
        return null;
      }
      case "browser_dialogs": return [...mockDialogs.values()];
      case "browser_dialog_answer": {
        // only the choice is logged, never what was typed
        browserLog.push(`dialog ${a.dialog} ${a.answer}${a.text === undefined ? "" : " with text"}`);
        const d = mockDialogs.get(a.chatId as string);
        if (d?.dialog !== a.dialog) throw "This dialog is already closed.";
        mockDialogs.delete(a.chatId as string);
        void emit("browser-dialog-closed", { chatId: a.chatId, dialog: a.dialog });
        if (a.answer === "close") { mockBrowser.delete(a.chatId as string); void emit("browser-gone", { chatId: a.chatId }); }
        return null;
      }
      case "browser_tabs": return [...mockBrowser].filter(([c]) => c !== "user").map(([chatId, control]) => ({ chatId, control, ...loginPage }));
      case "browser_info": return localStorage.getItem("openterm.mock.browser") === "none" ? null : localStorage.getItem("openterm.mock.browser") ?? "chrome";
      case "browser_clear_data":
        browserLog.push("clear_data");
        if (localStorage.getItem("openterm.mock.clearFail")) throw "Could not delete the browser data: Directory not empty";
        return null;
      case "browser_screenshots_remove":
        browserLog.push(`screenshots ${a.apply ? "remove" : "count"}`);
        return JSON.parse(localStorage.getItem("openterm.mock.screenshots") ?? '{"removed":12,"unsure":0,"busy":0,"failed":0}');
      case "team_reset": mockTeamAsks.clear(); return null;
      case "team_reply": mockTeamAsks.delete(a.request as string); return null;
      case "agent_run": return a.teamRole ? mockTeamRun(a) : /\b(question|pytani)/i.test(String(a.prompt ?? "").split("\n").pop() ?? "") ? mockAskRun(a) : /\bagent/i.test(String(a.prompt ?? "").split("\n").pop() ?? "") ? mockPlainRun(a) : null;
      case "board_tool_reply": return null;
      case "agent_cancel": mockRuns.get(a.runId as string)?.(); return null;
      case "agent_audit_read": return mockAudit.filter((e) => !a.agentId || e.agent_id === a.agentId);
      case "mcp_status": case "mcp_configure":
        return { enabled: !!a.enabled, running: !!a.enabled, port: 47200, token: "openterm_demo", url: "http://127.0.0.1:47200/mcp", error: null };
      default: return null;
    }
  }, { shouldMockEvents: true });
}

/** Preview only: an automation an agent can take as its loop rules: plan, do, check, and back to do on a failed check. */
const MOCK_LOOP = {
  id: "a-loop", name: "Plan, do, check", description: "An agent plans, works, and fixes until the tests pass", target: { kind: "local" }, enabled: false,
  nodes: [
    { id: "plan", name: "Plan", x: 340, y: 0, kind: "agent", prompt: "Plan how to do this, in short steps:\n{{message}}", model: "", permission: "plan" },
    { id: "do", name: "Do", x: 680, y: 0, kind: "agent", prompt: "Do the plan:\n{{prev.output}}", model: "", permission: "acceptEdits", continue: true },
    { id: "check", name: "Check", x: 1020, y: 0, kind: "command", command: "npm test", continue_on_error: false, max_runs: 3 },
  ],
  edges: [{ from: "trigger", to: "plan" }, { from: "plan", to: "do" }, { from: "do", to: "check" }, { from: "check", to: "do", branch: "fail" }],
};

/** Walks the draft from the trigger (success / yes edges), streaming progress like the runner does. */
async function mockTestRun(a: Record<string, unknown>) {
  type N = { id: string; name?: string; kind: string; command?: string; title?: string; prompt?: string };
  type E = { from: string; to: string; branch?: string };
  const draft = a.draft as { nodes: N[]; edges: E[] };
  const runId = a.runId as string;
  const nodeId = a.nodeId as string | null;
  const host = "Lokalnie";
  const path: N[] = [];
  if (nodeId) path.push(...draft.nodes.filter((n) => n.id === nodeId));
  else {
    let cur = draft.edges.find((e) => e.from === "trigger" && !e.branch);
    while (cur && path.length < 50) {
      const n = draft.nodes.find((x) => x.id === cur!.to);
      if (!n || path.includes(n)) break;
      path.push(n);
      cur = draft.edges.find((e) => e.from === n.id && (!e.branch || e.branch === "yes"));
    }
  }
  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
  const steps: { node_id: string; status: string; output: string }[] = [];
  for (const n of path) {
    const send = (status: string, chunk?: string) => emit("automation-progress", { run_id: runId, host, node_id: n.id, status, chunk: chunk ?? null });
    await send("running");
    await sleep(500);
    const output = n.kind === "command" ? `$ ${n.command}\nok\n`
      : n.kind === "notify" ? n.title ?? ""
      : n.kind === "agent" ? "konto: Claude Max\n▸ Bash\nSprawdziłem logi: brak błędów, 3 ostrzeżenia o miejscu na dysku.\n"
      : "tak";
    if (n.kind === "command" || n.kind === "agent") await send("running", output);
    await sleep(400);
    const failed = !!n.command?.includes("false");
    await send(failed ? "failed" : "ok");
    steps.push({ node_id: n.id, status: failed ? "failed" : "ok", output });
    if (failed) break;
  }
  const ran = new Set(steps.map((s) => s.node_id));
  for (const n of draft.nodes) if (!ran.has(n.id) && !nodeId) steps.push({ node_id: n.id, status: "skipped", output: "" });
  return { id: runId, status: steps.some((s) => s.status === "failed") ? "failed" : "ok", hosts: [{ target: host, steps }] };
}
