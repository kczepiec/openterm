# Built-in Browser Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Claude agents in OpenTerm drive a headless Chromium-family browser (navigate, read, screenshot, click, type) while the user watches the page live in a pane beside the thread and can take over.

**Architecture:** `cdp.rs` speaks the DevTools protocol over `--remote-debugging-pipe` (fds 3/4, NUL-framed JSON). `browser.rs` owns the browser process, one tab per agent chat, the takeover state and the tool logic. `board_mcp.rs` exposes `browser_*` tools that call `browser.rs` directly; `approval.rs`/`providers.rs` make the action tools fixed ask rules. The page shows a screencast in `BrowserPane` and forwards the user's input through Tauri commands.

**Tech Stack:** Rust (Tauri 2, tokio, serde_json), React 19 + TypeScript, Vite, vitest.

**Spec:** `docs/superpowers/specs/2026-12-11-built-in-browser-design.md`

## Global Constraints

- Work in worktree `/Volumes/NVME/Terminal/auri-browser`, branch `browser`, based on main with `agent-choices` (395f74a). Never merge or push without the user's word.
- No new network downloads: use only an installed Chrome, Edge, Brave or Chromium.
- No debugging port: `--remote-debugging-pipe` only.
- Action tools `browser_navigate`, `browser_click`, `browser_type`, `browser_key`, `browser_scroll`, `browser_back` are fixed ask rules in `default`, `acceptEdits`, `auto` and `bypassPermissions`; never in any allow list; `suggest_patterns` returns none for them.
- `browser_handoff` is in `board_mcp::allowed_tools()`. `browser_snapshot`, `browser_screenshot` are neither allowed nor fixed-ask.
- Browser tools only for Claude turns whose `BoardRun.agent_id` is non-empty.
- Never type into, read back or log a password; user keystrokes never logged or stored.
- UI: shadows and tones only (no borders, gradients, glows), monochrome lucide icons, glass + flat, light + dark. All strings through i18n (`src/locales/browser.ts`), English source text.
- No Claude co-author lines in commits.
- Checks: `cd src-tauri && cargo test --lib`, `npm test`, `npx tsc --noEmit`, `npm run build`.

## Review Focus

1. Two OpenTerm instances (dev + release) start the browser on the same profile: Chrome's profile lock makes the second fail. Expect a clear error ("The browser profile is in use by another OpenTerm") instead of a hang. Test in Task 2.
2. `browser_navigate` with `file://`, `chrome://`, `javascript:`, `data:`, `about:` or a bare host. Expect bare hosts to get `https://` and every non-http(s) scheme refused. Test in Task 3.
3. An agent reaches a password field by `browser_key("Tab")` and then `browser_type` without a `ref`. Expect the focused element to be checked at type time, and `browser_key` with printable keys refused in a password field too. Test in Task 3.
4. The pane is any size, on a Retina display. Expect the user's click to land on the same page pixel. Test the scaling helper in Task 6.
5. The turn ends while a handoff is waiting or the user is in control. Expect the handoff card to close and the wait to end. Control stays with the user until they press Give back, and the next turn's actions are refused while it does. Test in Task 4.

---

### Task 1: CDP pipe client (`cdp.rs`)

**Files:**
- Create: `src-tauri/src/cdp.rs`
- Modify: `src-tauri/src/lib.rs` (`mod cdp;`)

**Interfaces:**
- Produces:
  - `pub fn frame(msg: &Value) -> Vec<u8>`: JSON bytes followed by `0u8`.
  - `pub struct Splitter` with `pub fn push(&mut self, bytes: &[u8]) -> Vec<Value>`: whole messages; keeps a partial tail; skips unparsable frames.
  - `pub struct Cdp` (cheap `Clone`, `Arc` inside) with `pub fn new(write: impl AsyncWrite + Send + Unpin + 'static, read: impl AsyncRead + Send + Unpin + 'static) -> (Cdp, tokio::sync::mpsc::UnboundedReceiver<Event>)`; `pub async fn call(&self, method: &str, params: Value, session: Option<&str>) -> Result<Value, String>` (30 s timeout, error text from CDP `error.message`); `pub fn closed(&self) -> bool`.
  - `pub struct Event { pub method: String, pub params: Value, pub session: Option<String> }`.

- [ ] **Step 1: Write failing tests** in `cdp.rs` `#[cfg(test)]`:
  - `frame_ends_with_nul`: `frame(&json!({"id":1}))` ends with `0` and parses back.
  - `splitter_handles_partial_and_multiple`: push `{"id":1}\0{"id"` then `:2}\0`, which yields `[{id:1}]` then `[{id:2}]`.
  - `call_matches_reply_by_id_and_routes_events`: use `tokio::io::duplex` pairs. Fake browser task reads a frame, replies `{"id":<same>,"result":{"ok":true}}` and first sends an event `{"method":"Page.loadEventFired","params":{},"sessionId":"S"}`. Expect `call` to return `{"ok":true}` and the receiver to get an `Event` with `session == Some("S")`.
  - `call_returns_cdp_error_message`: reply `{"id":n,"error":{"message":"No node"}}`, which gives `Err("No node")`.
  - `call_fails_when_pipe_closes`: drop the fake browser side, which gives `Err` and `closed() == true`.
- [ ] **Step 2:** Run `cd src-tauri && cargo test --lib cdp::`. Expected: FAIL (module missing).
- [ ] **Step 3: Implement** with one reader task (Splitter, then either pending `oneshot` by id or event channel), a write half behind `tokio::sync::Mutex`, and ids from an `AtomicU64`. On EOF, fail all pending calls.
- [ ] **Step 4:** Run the same command. Expected: PASS.
- [ ] **Step 5: Commit** `Browser: CDP client over the debugging pipe`.

### Task 2: Browser process and tabs (`browser.rs` core)

**Files:**
- Create: `src-tauri/src/browser.rs`
- Modify: `src-tauri/src/lib.rs` (`mod browser;`, `.manage(browser::BrowserState::default())`, kill the browser on `RunEvent::Exit`)

**Interfaces:**
- Consumes: `cdp::Cdp`, `cdp::Event`.
- Produces:
  - `pub struct Installed { pub vendor: &'static str, pub path: PathBuf }`; `pub fn find_browser(home: &Path, exists: impl Fn(&Path) -> bool) -> Option<Installed>`. Order is Chrome, Edge, Brave, Chromium. Paths: `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome`, `/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge`, `/Applications/Brave Browser.app/Contents/MacOS/Brave Browser`, `/Applications/Chromium.app/Contents/MacOS/Chromium`, each also under `~/Applications`. Vendors are `chrome`, `edge`, `brave`, `chromium`.
  - `pub fn launch_args(profile: &Path) -> Vec<String>`: `--headless=new`, `--user-data-dir=<profile>`, `--remote-debugging-pipe`, `--no-first-run`, `--no-default-browser-check`, `--window-size=1280,800`, `about:blank`.
  - `#[derive(Default)] pub struct BrowserState` holds the process, `Option<Cdp>`, and `tabs: HashMap<String /*chat_id*/, Tab>`.
  - `pub struct Tab { pub target: String, pub session: String, pub control: Control, pub refs: HashMap<String, i64> }`; `#[derive(Clone, Copy, PartialEq, Debug, Serialize)] pub enum Control { Agent, User }`.
  - `pub async fn ensure(app: &AppHandle) -> Result<Cdp, String>`: starts the browser if needed or dead. The profile is `app_data_dir/browser-profile/<vendor>`. The binary is spawned directly; `pre_exec` `dup2`s our pipe ends onto fds 3 (browser reads) and 4 (browser writes). Then `Browser.setDownloadBehavior {behavior:"deny"}`. An event pump task forwards events (Task 5 consumes them).
  - `pub async fn tab(app: &AppHandle, chat_id: &str) -> Result<(Cdp, String /*session*/), String>`: creates the tab on first use with `Target.createTarget {url:"about:blank"}` and `Target.attachToTarget {flatten:true}`, then enables `Page`, `Page.setInterceptFileChooserDialog {enabled:true}` and `Page.javascriptDialogOpening` handling (dismiss).
- Errors (exact text): no browser gives `No Chromium browser found. Install Google Chrome, Microsoft Edge, Brave or Chromium to use the OpenTerm browser.`; process exits before the first reply gives `The browser profile is in use by another OpenTerm or the browser failed to start.`.

- [ ] **Step 1: Write failing tests**:
  - `finds_in_preference_order`: an `exists` closure that knows only Brave and Edge gives `edge`.
  - `finds_in_home_applications`: only `~/Applications/Chromium.app/...` exists, which gives `chromium`.
  - `none_found`: gives `None`.
  - `launch_args_use_pipe_not_port`: contains `--remote-debugging-pipe`; no arg starts with `--remote-debugging-port`; contains the `--user-data-dir=` of the given path.
  - `#[ignore] real_browser_opens_tab`: needs a real installed browser. `ensure`-like helper without `AppHandle` (`spawn(installed, profile_dir) -> Result<Cdp,String>` factored out for this), then `Target.createTarget` and `Runtime.evaluate("1+1")` gives `2`. Then a second `spawn` on the same profile returns the "in use" error within 10 s.
- [ ] **Step 2:** Run `cargo test --lib browser::`. Expected: FAIL.
- [ ] **Step 3: Implement** `find_browser`, `launch_args`, `spawn`, `ensure` and `tab`.
- [ ] **Step 4:** Run `cargo test --lib browser::` and `cargo test --lib browser:: -- --ignored`. Expected: PASS. If the pipe or the second-instance check fails, stop and report: the spec's first risk.
- [ ] **Step 5: Commit** `Browser: start an installed Chromium over the pipe, one tab per chat`.

### Task 3: Agent actions (`browser.rs` tools)

**Files:**
- Modify: `src-tauri/src/browser.rs`

**Interfaces:**
- Produces:
  - `pub enum Output { Text(String), Image { png_base64: String } }`.
  - `pub async fn run_tool(app: &AppHandle, chat_id: &str, name: &str, args: &Value) -> Result<Output, String>`, where `name` is without the `browser_` prefix: `navigate|snapshot|screenshot|click|type|key|scroll|back`.
  - Pure helpers (tested): `pub fn check_url(raw: &str) -> Result<String, String>`; `pub fn is_password(attrs: &[(String, String)]) -> bool` (tag `input` with `type=password`, or `autocomplete` of `current-password`/`new-password`); `pub fn snapshot_text(nodes: &[Value], refs: &mut HashMap<String, i64>) -> String`; `pub fn printable(keys: &str) -> bool`; `pub const TOOL_MAX_CHARS: usize = 20_000;`.
- Behaviour:
  - When `Tab.control == User`, every tool returns `Err("The user has taken over the browser. Wait for them or call browser_handoff.")`.
  - `navigate`: `check_url`, then `Page.navigate`, then wait for `Page.loadEventFired` (15 s cap, then return anyway). Returns `"<url>\n<title>"`.
  - `snapshot`: `Accessibility.getFullAXTree`. Keep nodes with a non-empty name or an interactive role (`button link textbox checkbox radio combobox menuitem tab option searchbox switch slider`). Lines look like `[e12] button "Sign in"`, with refs `e<n>` mapped to `backendDOMNodeId` and replacing the tab's previous refs. Page URL and title go on top. Cut at `TOOL_MAX_CHARS` with `\n[cut: page too long]`.
  - `screenshot`: `Page.captureScreenshot {format:"png"}`.
  - `click {ref?|x,y}`: ref goes through `DOM.scrollIntoViewIfNeeded` and `DOM.getBoxModel`, then the centre. Then `Input.dispatchMouseEvent` `mouseMoved`, `mousePressed`, `mouseReleased` (button left, clickCount 1). Returns URL and title. An unknown ref gives `Err("Unknown ref <r>: call browser_snapshot again.")`.
  - `type {text, ref?}`: focuses the ref (`DOM.focus`). Reads the focused element's attributes: `DOM.describeNode` on the ref, else `Runtime.evaluate` of `document.activeElement` attributes. A password field gives `Err("This is a password field. Call browser_handoff so the user types it.")`. Otherwise `Input.insertText`.
  - `key {keys}`: `+`-separated modifiers plus a key name, mapped to `Input.dispatchKeyEvent` keyDown/keyUp. A printable key in a password field gives the same refusal.
  - `scroll {dx,dy}`: `mouseWheel` at the viewport centre.
  - `back`: `Page.getNavigationHistory`, then `Page.navigateToHistoryEntry` of the previous entry. With none, `Err("No page to go back to.")`.

- [ ] **Step 1: Write failing tests**:
  - `check_url_accepts_http_and_https`, `check_url_adds_https_to_bare_host` (`example.com/a` gives `https://example.com/a`), `check_url_refuses_other_schemes` (`file:///etc/passwd`, `chrome://settings`, `javascript:alert(1)`, `data:text/html,x`, `about:blank`, `ftp://x` are all `Err`).
  - `is_password_cases`: `type=password` true; `autocomplete=current-password` on a text input true; `new-password` true; `type=text` false; `type=PASSWORD` true (case-insensitive).
  - `snapshot_keeps_named_and_interactive_and_numbers_refs`: three fake AX nodes (a named button, an unnamed generic, an unnamed textbox). Gives two lines `[e1] button "Go"` and `[e2] textbox`; `refs` maps `e1` and `e2` to their backend ids.
  - `snapshot_is_cut`: 5,000 nodes give a length `<= TOOL_MAX_CHARS + 30` and end with `[cut: page too long]`.
  - `printable_keys`: `"a"` true, `"Enter"` false, `"Meta+A"` false, `"Shift+A"` true.
  - `#[ignore] real_click_and_type`: needs a real browser. Navigate to a `data:` page via raw `Page.navigate` (bypassing `check_url`) with a button and a password input. Snapshot then click changes the title. `type` into the password ref is refused.
- [ ] **Step 2:** Run `cargo test --lib browser::`. Expected: FAIL.
- [ ] **Step 3: Implement** `run_tool` and the helpers.
- [ ] **Step 4:** Run `cargo test --lib browser::` (and `-- --ignored` locally). Expected: PASS.
- [ ] **Step 5: Commit** `Browser: navigate, read, click and type for agents, never into passwords`.

### Task 4: Board MCP tools, approvals, handoff

**Files:**
- Modify: `src-tauri/src/board_mcp.rs` (`BoardRun`, `tools`, `dispatch`, `allowed_tools`, `Access::drop`, new `handoff`, tests)
- Modify: `src-tauri/src/approval.rs` (`BROWSER_ACTIONS`, `suggest_patterns`, `classify`)
- Modify: `src-tauri/src/providers.rs` (`board_run`/turn start sets `claude`; `claude_permission_args` ask rules)
- Modify: `src-tauri/src/lib.rs` (register `browser_handoff_done`)

**Interfaces:**
- Consumes: `browser::run_tool`, `browser::Output`, `browser::set_control(app, chat_id, Control)` (from Task 5; add it here as a plain setter if Task 5 is not done yet).
- Produces:
  - `BoardRun.claude: bool` (`#[serde(skip)]`, set by the backend from the turn's provider kind, like `group`).
  - `approval::BROWSER_ACTIONS: &[&str]`: the six full names `mcp__openterm_board__browser_{navigate,click,type,key,scroll,back}`.
  - Event `browser-handoff` `{ request, chatId, reason }`; event `browser-handoff-closed` `{ request, chatId }`; command `browser_handoff_done(request: String, note: Option<String>)`.
  - `BoardMcpState.handoffs: Mutex<HashMap<String, PendingAsk>>` (reuse `PendingAsk`: token + `oneshot::Sender<String>`).
- Behaviour:
  - `tools(team, browser)`: `browser` is `run.claude && !run.agent_id.is_empty()` and adds the nine `browser_*` tools. Descriptions say actions ask the user, passwords need `browser_handoff`, and refs come from `browser_snapshot`.
  - `dispatch`: a `browser_*` name not offered gives an `isError` "not available". `browser_handoff` sets control to User and emits `browser-handoff`, then waits for `browser_handoff_done` (no time limit). It returns `"The user is done."` plus their note, and control goes back to Agent. The others call `run_tool`: `Text` gives a text block, `Image` gives `{type:"image", data, mimeType:"image/png"}`, `Err` gives `isError`.
  - `Access::drop` drops this token's handoffs and emits `browser-handoff-closed` for each. Control is not changed.
  - `allowed_tools()` adds `mcp__openterm_board__browser_handoff`.
  - `suggest_patterns` returns `vec![]` for any tool in `BROWSER_ACTIONS`. `classify` returns `Medium`, "acts in the browser", for them and `Low`, "reads the browser page", for snapshot and screenshot.
  - `claude_permission_args`: when `board && prompts`, the fixed ask list is `ASK_ALWAYS` (only when `asks`) followed by `BROWSER_ACTIONS`. So `bypassPermissions` also gets them.

- [ ] **Step 1: Write failing tests**:
  - board_mcp `browser_tools_only_for_claude_agents`: `tools(false, true)` names include all nine `browser_*`; `tools(false, false)` has none.
  - board_mcp `handoff_is_allowed_actions_are_not`: `allowed_tools()` contains `…browser_handoff`; it contains none of `BROWSER_ACTIONS` and not snapshot/screenshot.
  - board_mcp `drop_answers_handoffs`: insert a pending handoff for token `t`; `drop_asks_for("t", &mut map)` returns its id and the receiver gets an error. Mirrors the existing ask test.
  - approval `no_always_allow_for_browser_actions`: `suggest_patterns(a, &json!({}), &classify(a, &json!({})))` is empty for every `a` in `BROWSER_ACTIONS`; for `mcp__openterm_board__browser_snapshot` it is `[that name]`.
  - approval `browser_actions_are_valid_ask_patterns`: `valid_ask_pattern(a)` is true for each.
  - providers `browser_actions_ask_in_every_running_mode`: for modes `default`, `acceptEdits`, `auto` and `bypassPermissions` with board, the `--settings` JSON `permissions.ask` contains every `BROWSER_ACTIONS` entry; `--allowedTools` contains none. For `plan`, no `--permission-prompt-tool`.
  - providers `user_pattern_cannot_allow_browser_action`: `allow = ["mcp__openterm_board__browser_click"]` in `auto`, and the ask list still contains it (ask beats allow in Claude).
- [ ] **Step 2:** Run `cargo test --lib`. Expected: the new tests FAIL.
- [ ] **Step 3: Implement** as above. Set `claude` where `providers.rs` registers the board run (`board_run(…)` gets `claude: acc.kind == Kind::Claude`). In `automations.rs:1136` leave the default `false` unless that path runs Claude agent turns; check and set it the same way.
- [ ] **Step 4:** Run `cargo test --lib`. Expected: all PASS.
- [ ] **Step 5: Spike check (manual):** run `npm run tauri dev` and ask a `default`-mode Claude agent to "open example.com and take a screenshot". Expected: two approval boxes (navigate has no Always allow; screenshot has one). The agent describes the page, which shows the image block was accepted. If the CLI rejects the image block, fall back to saving the PNG to the chat's temp folder and returning its path as text; note it in the commit.
- [ ] **Step 6: Commit** `Agents: browser tools on the board server; actions always ask`.

### Task 5: Live picture, user input, control (backend for the pane)

**Files:**
- Modify: `src-tauri/src/browser.rs`
- Modify: `src-tauri/src/lib.rs` (register commands)

**Interfaces:**
- Produces Tauri commands:
  - `browser_open(chat_id: String) -> Result<TabInfo, String>`, where `TabInfo { url: String, title: String, control: Control, width: u32, height: u32 }` (`camelCase`). It starts the browser and tab and returns state. For the full-size view the user's own tab uses `chat_id = "user"`, with control always `User`.
  - `browser_watch(chat_id: String, on: bool)`: `Page.startScreencast {format:"jpeg", quality:70, maxWidth:1280, maxHeight:800, everyNthFrame:1}` or `stopScreencast`. Frames are emitted as `browser-frame { chatId, data, width, height }` (device width and height from frame metadata) and acked with `Page.screencastFrameAck`.
  - `browser_input(chat_id: String, input: UserInput)`, where `#[serde(tag="kind", rename_all="camelCase")] enum UserInput { Mouse { type_: String /*mouseMoved|mousePressed|mouseReleased*/, x: f64, y: f64, button: String, click_count: u32, modifiers: u32 }, Wheel { x: f64, y: f64, dx: f64, dy: f64 }, Key { type_: String /*keyDown|keyUp*/, key: String, code: String, text: Option<String>, modifiers: u32 }, Text { text: String } }`. Refused unless control is `User`. Never logged.
  - `browser_control(chat_id: String, control: Control)`: emits `browser-control { chatId, control }`.
  - `browser_go(chat_id: String, action: String /*back|forward|reload|url*/, url: Option<String>)`: user-only; `url` goes through `check_url`.
  - `browser_clear_data() -> Result<(), String>`: kills the browser, removes `app_data_dir/browser-profile`, clears tabs.
  - `pub fn set_control(app: &AppHandle, chat_id: &str, c: Control)` (used by Task 4).
  - Event `browser-page { chatId, url, title }` on `Page.frameNavigated` (main frame) and `loadEventFired`.

- [ ] **Step 1: Write failing tests**:
  - `user_input_refused_for_agent_control`: pure `fn input_allowed(c: Control) -> bool` is false for Agent and true for User.
  - `user_input_deserializes`: `{"kind":"mouse","type":"mousePressed","x":1,"y":2,"button":"left","clickCount":1,"modifiers":0}` parses into `Mouse`.
  - `go_url_checks_scheme`: `browser_go`'s pure helper `go_command("url", Some("file:///x"))` is `Err`.
- [ ] **Step 2:** Run `cargo test --lib browser::`. Expected: FAIL.
- [ ] **Step 3: Implement**, route events from the Task 2 pump by session to chat id.
- [ ] **Step 4:** Run `cargo test --lib`. Expected: PASS.
- [ ] **Step 5: Commit** `Browser: live picture and the user's own input`.

### Task 6: `BrowserPane` component

**Files:**
- Create: `src/components/browserPane.ts` (pure helpers), `src/components/browserPane.test.ts`, `src/components/BrowserPane.tsx`, `src/components/BrowserPane.css`, `src/locales/browser.ts`
- Modify: `src/api.ts` (typed wrappers for the Task 5 commands, if that is where the other commands live)

**Interfaces:**
- Consumes: Task 5 commands and events.
- Produces:
  - `export function toPage(clientX: number, clientY: number, rect: { left: number; top: number; width: number; height: number }, page: { width: number; height: number }): { x: number; y: number } | null`. It handles letterboxing (the image is fitted with `object-fit: contain`) and returns `null` outside the image.
  - `export function modifiers(e: { altKey: boolean; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean }): number` (CDP bits Alt=1, Ctrl=2, Meta=4, Shift=8).
  - `export function BrowserPane(props: { chatId: string; userOnly?: boolean; onClose?: () => void }): JSX.Element`.
- UI: toolbar with back, forward, reload, URL field (editable only when control is You), state pill `Agent`/`You` (i18n `browser.agent`, `browser.you`), Take over / Give back button, and close. Below it the frame `<img>` (`object-fit: contain`) with `tabIndex=0`. A mousedown on the image while Agent first switches to You. Mouse, wheel and key events are forwarded with `toPage`; printable keys also send `Text`. `browser_watch(chatId, true)` on mount and visible, `false` on unmount or hidden (`IntersectionObserver`). No browser shows the Task 2 error text with an empty state. Locale keys: `title, agent, you, takeOver, giveBack, back, forward, reload, close, urlPlaceholder, noBrowser, handoffTitle, done, clearData, clearDataConfirm, starting`.
- Style: tokens from existing CSS (`ApprovalBox.css`/`AgentsView.css`). Toolbar on a tone surface with a soft shadow, no borders. Glass and flat variants and light and dark come from the existing theme variables.

- [ ] **Step 1: Write failing tests** in `browserPane.test.ts`:
  - `toPage maps centre`: rect 0,0,640x400 and page 1280x800 give point (320,200) mapping to (640,400).
  - `toPage letterboxed`: rect 1000x400 and page 1280x800 (image 640 wide, offset 180). Expect (180,0) to give (0,0) and (170,10) to give `null`.
  - `toPage on Retina is independent of devicePixelRatio`: same inputs give the same result. CSS pixels only; document it.
  - `modifiers bits`: meta+shift gives 12.
- [ ] **Step 2:** Run `npm test -- browserPane`. Expected: FAIL.
- [ ] **Step 3: Implement** the helpers, the component, the CSS and the locale.
- [ ] **Step 4:** Run `npm test` and `npx tsc --noEmit`. Expected: PASS.
- [ ] **Step 5: Commit** `Browser: pane with live page and take over`.

### Task 7: Wire into Agents, nav view, handoff card, settings, mock

**Files:**
- Modify: `src/components/AgentsView.tsx`, `src/components/AgentsView.css` (pane beside the thread)
- Modify: `src/components/agentChat.ts` (listen `browser-handoff`, `browser-handoff-closed`, and `browser-page` to open the pane on the agent's first browser use)
- Modify: `src/components/AgentsChat.tsx` (handoff card in the thread: reason, optional note field, Done button that calls `browser_handoff_done`; a Browser button in the thread header)
- Create: `src/components/BrowserView.tsx` (full-size view: `BrowserPane chatId="user" userOnly` plus a list of agent tabs to watch)
- Modify: `src/App.tsx` (`View` adds `"browser"`; nav item `{ id: "browser", icon: Globe }` before `vault`; render `BrowserView`)
- Modify: settings view, wherever settings sections live: "Clear browser data" button and the browser in use (vendor from `browser_open`'s error or a new `browser_info() -> Option<String>` command), with a confirmation dialog (`browser.clearDataConfirm`: "Delete the OpenTerm browser profile? You will be signed out of every site in it.")
- Modify: `src/devMock.ts`: `browser_open` returns a fake `TabInfo`; `browser_watch` emits one `browser-frame` with a small inline JPEG; the other commands are no-ops. This lets the Vite preview show the pane.

**Interfaces:**
- Consumes: `BrowserPane`, Task 4 and 5 events and commands.

- [ ] **Step 1: Write failing test** in `src/components/agentChat` tests, or a new `browserHandoff.test.ts` if `agentChat.ts` logic is not unit-testable. A pure reducer `handoffs(state, event)` adds on `browser-handoff` and removes on `browser-handoff-closed` and on local Done.
- [ ] **Step 2:** Run `npm test`. Expected: FAIL.
- [ ] **Step 3: Implement** the wiring. The pane width is resizable, at least 360 px; the thread keeps at least 420 px.
- [ ] **Step 4:** Run `npm test`, `npx tsc --noEmit` and `npm run build`. Expected: PASS.
- [ ] **Step 5: Visual check:** start the Vite preview with the dev mock. Open Agents, then a chat, then Browser. Check the pane in glass and flat, light and dark, with no borders or gradients and monochrome icons. Check the Browser nav view and the handoff card (trigger it from the mock). Screenshot each.
- [ ] **Step 6: Commit** `Browser: pane beside the agent thread, Browser view, handoff card`.

### Task 8: End-to-end check and docs

**Files:**
- Modify: `src/changelog.json` (unreleased entry, if the project keeps one there before release), `README.md` (feature line, if features are listed)

- [ ] **Step 1:** Run `cd src-tauri && cargo test --lib`, then `cargo test --lib browser:: -- --ignored`, `npm test`, `npx tsc --noEmit` and `npm run build`. Expected: all pass.
- [ ] **Step 2: Manual E2E** in `npm run tauri dev` with a `default` Claude agent and with an `auto` one:
  - Ask the agent to "open news.ycombinator.com, read the top story title, click it". Expect each action approved separately with no Always allow on actions, the pane opening and showing the page, and the agent reporting the title.
  - Ask the agent to log in to a test site. Expect it to call `browser_handoff`; the card shows; you type in the pane; Done; the agent continues logged in.
  - Click into the pane while the agent works. Expect its next action to get the "user has taken over" error.
  - Restart OpenTerm. Expect the login to have persisted.
  - Clear browser data. Expect a confirmation, then you are signed out.
- [ ] **Step 3: Commit** `Docs: built-in browser`.
- [ ] **Step 4:** Ask the user before merging into main or pushing.
