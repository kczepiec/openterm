# Built-in browser for agents

## Intent

Agents in OpenTerm should be able to use the web the way a person does: open a page, read it, click,
move the mouse, type, scroll, and work inside web apps the user is logged in to. The user watches
every step live, next to the agent's thread, and can take over at any moment, for example to type a
password themselves. This is the same idea as the built-in browser pane in the Claude desktop app,
but inside OpenTerm and under OpenTerm's approval rules.

## Goals

- An agent turn can open a page in a browser that OpenTerm runs, read it (text and an accessibility
  snapshot with element refs), take a screenshot, click, type, press keys, scroll and go back.
- The user sees the page live in a pane beside the agent's thread and can use it directly with the
  mouse and keyboard.
- The user can take over at any time; the agent cannot act while the user is in control.
- The agent can ask the user to take over (for a login, a CAPTCHA, a choice) and waits until they
  hand it back.
- Logins persist: one browser profile, kept between turns and app restarts.
- Every browser action an agent takes goes through the existing approval flow.

## Non-goals

- Codex agents. `codex exec` has no permission prompt hook, so browser tools there would run without
  the user's decision. Codex gets no browser tools in this version.
- Downloads and file uploads.
- Browser extensions, bookmarks, history UI, multiple tabs per agent chat.
- Using the user's everyday Chrome profile or its cookies.
- Bundling or downloading a Chromium build.

## Anti-goals (failure even if it works)

- OpenTerm allows a browser action on its own judgement. Only Claude's own matcher (a rule the user
  saved with "Always allow") or the user's click in the approval box allows it.
- An agent types into a password field, or OpenTerm stores a password anywhere.
- Another local process can drive the browser (and so the user's logged-in sessions).
- The pane looks bolted on: borders, gradients, glows, coloured icons, or only one of glass/flat or
  light/dark working.

## Constraints

- macOS, Tauri 2, React 19, TypeScript. Tauri's own webview on macOS is WKWebView, which has no CDP;
  this is why the browser is a separate Chromium process.
- Do not edit `src-tauri/src/approval.rs`, `src/components/ApprovalBox.tsx` or the permission-mode
  code until branch `agent-choices` is merged into main. Browser tools need no change there: they are
  ordinary MCP tools that the CLI sends through the existing `approve` prompt tool.
- Design: shadows and tones only (no borders, gradients or glows), monochrome lucide icons, glass and
  flat styles, light and dark themes. All repo text in English; UI strings through i18n.
- Secrets never on argv; no GitHub Actions; releases only through `scripts/release.sh`.

## Approaches considered

1. **Chrome over CDP, frames streamed into an OpenTerm pane** (chosen). OpenTerm starts the user's
   installed Chromium-family browser headless and drives it over the DevTools protocol: real mouse
   and key events (`isTrusted`), screenshots, accessibility tree. The picture is streamed into a
   pane; the user's input is forwarded. Most reliable for agents and looks built-in. Costs: needs
   Chrome (or Edge, Brave, Chromium) installed; native pickers, autofill and passkeys from the
   user's own browser are not available.
2. **Tauri child webview (WKWebView) in a pane.** Native interaction for the user, but agents would
   act through injected JavaScript (untrusted events that some sites ignore) or hand-written
   Objective-C for real events and screenshots, and it needs Tauri's `unstable` feature. Weak for the
   agent side, which is the point of the feature.
3. **Chrome over CDP in its own visible window.** Same control and simplest, but not inside
   OpenTerm, and the user cannot see the thread and the page together.

The user picked approach 1, with the pane beside the agent thread and one shared profile.

## Design

### Browser process (`src-tauri/src/browser.rs`)

- Finds an installed browser, in this order: Google Chrome, Microsoft Edge, Brave, Chromium, by their
  standard paths under `/Applications` and `~/Applications`. None found: the pane says so and how to
  fix it; nothing is downloaded.
- Starts it lazily, on the first browser tool call or when the user opens the pane, with
  `--headless=new`, `--user-data-dir=<app data>/browser-profile/<browser>` (one profile per
  browser vendor, since profiles do not move between them; builder's call), `--remote-debugging-pipe`,
  `--no-first-run`, `--no-default-browser-check`, and a fixed window size. No debugging port is
  opened, so no other process can connect: the protocol runs over file descriptors 3 (to the browser)
  and 4 (from it), each message JSON ended by a NUL byte.
- One CDP client in Rust: sends commands with ids, matches replies, routes events by `sessionId`
  (`Target.attachToTarget` with `flatten: true`).
- Downloads denied (`Browser.setDownloadBehavior` `deny`); file choosers intercepted and cancelled
  (`Page.setInterceptFileChooserDialog`); JavaScript dialogs auto-dismissed and reported to the agent.
- The binary is spawned directly (no `open`, no wrapper), with fds 3 and 4 set up in `pre_exec`.
  This is the first thing to prove in the plan.
- Quits the browser when OpenTerm quits. If it crashes, the next call starts it again.

### Tabs

- One tab (CDP page target) per agent chat, created on first use and kept while the app runs. Agents
  working in parallel never share a page. All tabs share the one profile, so a login done once works
  for every agent.
- The pane shows the tab of the chat it sits beside. The full-size Browser view has its own tab for
  the user (not tied to any agent) and lists agent tabs to watch.

### Agent tools

New tools on OpenTerm's board MCP server (`src-tauri/src/board_mcp.rs`), visible to Claude as
`mcp__openterm_board__browser_*`. They act on the calling chat's tab (from the turn token).

| Tool | Does | Returns |
|------|------|---------|
| `browser_navigate(url)` | Opens `http(s)` URLs only; waits for load | final URL, title |
| `browser_snapshot()` | Accessibility tree, trimmed, each actionable node with a `ref` | text |
| `browser_screenshot()` | Viewport PNG | image content |
| `browser_click(ref \| x,y)` | Real mouse move, press, release at the element's centre or point | new URL/title |
| `browser_type(text, ref?)` | Focuses `ref` if given, inserts text | ok |
| `browser_key(keys)` | Key presses, e.g. `Enter`, `Tab`, `Meta+A` | ok |
| `browser_scroll(dx, dy)` | Mouse wheel at the viewport centre | ok |
| `browser_back()` | History back | new URL/title |
| `browser_handoff(reason)` | Asks the user to take over; waits until they press Done | the user's note, if any |

- Except `browser_handoff`, none of these are in `allowed_tools()`, so in `default` and
  `acceptEdits` the CLI asks through `approve` for each call unless a saved rule allows it. The
  agent's permission mode applies as for any other tool: `bypassPermissions` runs them unasked (the
  user chose no control), `plan` refuses them. OpenTerm adds no allow rule of its own.
  (Builder's call, from the review.)
- `browser_handoff` is in `allowed_tools()`: it only asks the user to take over, so asking first to
  be allowed to ask would be two prompts for one question. (Builder's call.)
- **"Always allow" covers reads only** (the user's decision): a saved rule is honoured for
  `browser_snapshot` and `browser_screenshot`, never for `navigate`, `click`, `type`, `key`,
  `scroll` or `back`, which ask every time. Enforced in two places outside the frozen files:
  `board_mcp::pattern_for` drops such a pattern from the in-turn session rule, and
  `claude_permission_args` drops it from `--allowedTools`. The second is the permission-mode code
  that branch `agent-choices` is changing, so this branch rebases on main after `agent-choices`
  lands and adds that filter then. Until `ApprovalBox` can hide the button, "Always allow" on an
  action tool behaves as "Allow once"; hiding it is a follow-up after `agent-choices`.
  Per-site rules are a later version.
- They are offered only to Claude turns of agent chats (a chat with a token whose `agent_id` is
  set); plain chats and Codex get none. (Builder's call.)
- They run in Rust: `board_mcp` calls `browser.rs` directly instead of the page round trip
  (`board-tool` event, 15 s limit). `browser_handoff` waits with no limit; the turn's `Access` drop
  ends the wait and closes its card, like open approvals. (Builder's call.)
- `browser_screenshot` returns an MCP `image` content block (PNG, base64). Check early that the
  Claude CLI accepts it from this server.
- Refs come from the last snapshot (`backendDOMNodeId`); a stale ref returns an error telling the
  agent to snapshot again.
- Output is cut to a size limit (like `ANSWER_MAX_CHARS`) with a note that it was cut.

### Password rule

`browser_type` and `browser_key` refuse when the target element (the `ref`, else the focused
element) is an `input[type=password]` or has `autocomplete` of `current-password`/`new-password`.
The error tells the agent to call `browser_handoff`. This is checked in Rust over CDP before any
input is sent.

### Taking over

- The pane has two states: **Agent** and **You**. Clicking into the page, or the Take over button,
  switches to You. While the user is in control, every agent browser tool for that tab returns
  "The user has taken over the browser. Wait for them or call browser_handoff." without acting.
  Reads (`snapshot`, `screenshot`) are refused too, so the agent never sees what the user does
  while in control. (Builder's call.)
- The agent's tab works with no pane open; the pane only adds the live picture.
- **Give back** switches to Agent.
- `browser_handoff` shows a card in the agent's thread with the reason and a Done button, opens the
  pane and switches it to You. The tool waits until Done (or the turn ends); Done also gives control
  back.
- User input: mouse and wheel through `Input.dispatchMouseEvent`, keys through
  `Input.dispatchKeyEvent`, text through `Input.insertText`, with coordinates scaled from the pane to
  the page viewport. Keystrokes pass through OpenTerm in memory only and are never logged or stored.

### Live picture

- `Page.startScreencast` (JPEG) for the tab the visible pane shows, only while it is visible; each
  frame acknowledged with `Page.screencastFrameAck`. Frames reach the page as Tauri events and are
  drawn into one `<img>`/canvas. Stopped when the pane is hidden.

### UI

- **Pane beside the agent thread** (`AgentsView`): opens when the agent first uses the browser or
  when the user opens it from the thread header. Toolbar: back, reload, the URL (editable when the
  user is in control), the Agent/You state pill, Take over / Give back, close. The page fills the
  rest at the viewport's aspect ratio.
- **Browser view** in the nav: the same surface full-size, with the user's own tab and a list of
  agent tabs to switch between.
- Settings: "Clear browser data" (deletes the profile after a confirmation that says it signs out of
  every site), and the browser in use.
- Styles: shadows and tones only, lucide icons, glass and flat, light and dark.

## Left to the builder

- Exact snapshot format and trimming rules, size limits, frame size and quality.
- Where the full-size view's agent tab list sits.
- How the pane resizes against the thread.
- Test strategy beyond: unit tests for the pipe framing, the CDP id/session routing, the password
  check, URL validation, the takeover state machine, and the tool list per provider; `cargo test
  --lib`, `npm test`, `npx tsc --noEmit`, `npm run build`, and a visual check in the Vite preview
  (with the mock in `src/devMock.ts`).
