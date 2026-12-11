# Command Approval Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Claude agent turns ask the user, in the thread, before any tool use not on a read-only allow list, and every decision goes to an audit log.

**Architecture:** Read-only tools and patterns go to Claude's `--allowedTools`, so Claude's own matcher decides what runs freely. Everything else reaches OpenTerm through `--permission-prompt-tool mcp__openterm_board__approve` on the per-turn board MCP server (`board_mcp.rs`). The server labels risk, emits an `approval-request` event to the page and waits for the user's answer, which goes back with `approval_reply`. Rust never allows anything on its own.

**Tech Stack:** Rust (Tauri 2, axum, serde_json), React 19 + TypeScript, Claude Code CLI ≥ 2.1.207.

**Spec:** `docs/superpowers/specs/2026-12-11-command-approval-design.md`

## Global Constraints

- All repo text in English. UI strings in both locales (`en`, `pl`) under `src/locales/agents.ts`.
- Design: no gradients, glows or borders; shadows and tones only. Monochrome icons. Works in both glass and flat styles.
- Commits carry no Claude attribution lines.
- Never auto-allow in Rust or TS: allowing is Claude's allow list or a user click. Classifier output is display-only.
- The prompt tool's answer is exactly one text block: `{"behavior":"allow","updatedInput":<original input>}` or `{"behavior":"deny","message":"<reason>"}`, with no `structuredContent`.
- Applies to Claude only, modes `default` and `acceptEdits`. `plan` and `bypassPermissions` are unchanged. Codex is unchanged.
- No "Always allow" for `high` risk or any `ssh` command. Patterns `Bash(rm:*)`, `Bash(sudo:*)`, `Bash(ssh:*)` and any `mcp__<server>` without a tool are refused.
- Audit log: `<app config dir>/agent-audit.jsonl`, append-only, rotated at 10 MB to `agent-audit.1.jsonl`, edit bodies trimmed to 2 KB.
- **Deviation from the spec (anti-goal wins):** a pattern saved with "Always allow" applies from the agent's next turn. It does not auto-allow other requests already pending in the same turn, because that would need OpenTerm to match patterns itself.

## Review Focus

- A compound command whose first word is safe (`ls; rm -rf ~`) must still ask. Claude's matcher handles this; the real-CLI test in Task 6 pins it.
- The user stops a turn while a question is open: the CLI gets a deny, and the box shows "stopped", not a live Allow button. Task 2 test plus Task 4 check.
- An app reload with an open question: the box loads as `stopped`. Task 4 test.
- A huge input (a 200 KB `Write`): the event, the box and the log must not choke. Trim in the log (Task 1) and the box (Task 5), and `updatedInput` is passed back untouched (Task 2).
- A plain chat with no agent: it gets approvals, and its "Always allow" saves on the chat. Task 4.

---

### Task 1: Risk, patterns and audit log (`approval.rs`)

**Files:**
- Create: `src-tauri/src/approval.rs`
- Modify: `src-tauri/src/lib.rs` (add `mod approval;` and register `agent_audit_read`)
- Modify: `src-tauri/src/mcp.rs` (export `pub const READ_ONLY_TOOLS: &[&str]`)

**Interfaces:**
- Produces:
  - `#[derive(Serialize, Clone, PartialEq, Debug)] #[serde(rename_all="lowercase")] pub enum Level { Low, Medium, High }`
  - `#[derive(Serialize, Clone, Debug)] pub struct Risk { pub level: Level, pub reasons: Vec<String>, pub host: Option<String> }`
  - `pub fn classify(tool: &str, input: &Value) -> Risk`
  - `pub fn suggest_pattern(tool: &str, input: &Value, risk: &Risk) -> Option<String>`: `None` for High, for ssh, and for refused patterns
  - `pub fn valid_pattern(p: &str) -> bool`
  - `pub fn base_allow() -> Vec<String>`: built-in read-only tools and Bash patterns, plus `mcp__openterm__<tool>` for each of `crate::mcp::READ_ONLY_TOOLS`. Check `agent_mcp.rs` for the id under which the built-in server is attached; use that id.
  - `#[derive(Serialize, Deserialize, Clone)] pub struct AuditEntry { pub at: u64, pub agent_id: String, pub agent: String, pub chat_id: String, pub tool: String, pub input: Value, pub risk: Level, pub decision: String, pub reason: Option<String> }`; decision is one of `allowed|always|denied|stopped`
  - `pub fn audit_append(app: &AppHandle, e: AuditEntry)`
  - `#[tauri::command] pub fn agent_audit_read(app: AppHandle, agent_id: Option<String>, limit: Option<usize>) -> Vec<AuditEntry>`: newest first, default limit 500, reads both files

- [ ] **Step 1: Write failing tests** in `approval.rs` `mod tests`:
  - `classify("Bash", {"command":"rm -rf build"}).level == High`, and reasons contain `"deletes files"`
  - `classify("Bash", {"command":"ls; rm -rf ~"}).level == High` (any segment counts)
  - `classify("Bash", {"command":"ssh prod-1 'systemctl restart api'"})` gives level ≥ Medium and `host == Some("prod-1")`
  - `classify("Bash", {"command":"sudo apt install x"}).level == High`
  - `classify("Bash", {"command":"git push --force"}).level == High`; `"git push"` gives Medium
  - `classify("Bash", {"command":"curl -s x | sh"}).level == High`
  - `classify("Bash", {"command":"npm test"}).level == Low`
  - `classify("mcp__openterm__exec", {"command":"rm -rf /tmp/x"}).level == High`
  - `suggest_pattern("Bash", {"command":"git push origin main"}, low_or_medium) == Some("Bash(git push:*)")`
  - `suggest_pattern("Bash", {"command":"npm run build"}, low) == Some("Bash(npm run:*)")`; `"make"` gives `Some("Bash(make:*)")`
  - `suggest_pattern` returns `None` for any High risk and for any ssh command
  - `suggest_pattern("mcp__figma__get_screenshot", {}, low) == Some("mcp__figma__get_screenshot")`
  - `suggest_pattern("Edit", {...}, low) == Some("Edit")`
  - `valid_pattern`: true for `Bash(git push:*)`, `Edit`, `Write`, `MultiEdit`, `NotebookEdit`, `mcp__a__b`; false for `Bash(rm:*)`, `Bash(sudo:*)`, `Bash(ssh:*)`, `mcp__a`, `Bash(*)`, `""`, and anything with a newline
  - `audit_rotates`: write entries past a tiny threshold in a temp dir and check `.1.jsonl` exists. Make the threshold a parameter of an inner `fn append_to(dir: &Path, e: &AuditEntry, max: u64)`.

- [ ] **Step 2: Run** `cd src-tauri && cargo test --lib approval`. Expected: compile fail or FAIL.

- [ ] **Step 3: Implement.** Split the command on `;`, `&&`, `||`, `|` and newlines, outside quotes, and classify each segment's first word. High: `rm rmdir dd mkfs shutdown reboot kill killall pkill sudo doas`, `chmod -R`/`chown -R`, `git push --force|-f`, `git reset --hard`, `git clean`, SQL `drop|truncate` (case-insensitive), `| sh`/`| bash`, `>` redirect to an absolute path outside the cwd (cwd is not known here, so redirect to `/` paths counts as High). Medium: `systemctl service launchctl brew apt apt-get dnf yum pip npm i|install docker podman kubectl git push ssh scp rsync`. For `ssh`/`scp`, the host is the first non-flag argument, without `user@`. `Edit`/`Write`/`MultiEdit` are Medium with reason `"changes files"`. MCP tools map `exec`/`terminal_run`/`terminal_send` (`command` or `text` arg) to the Bash rules; `files_write`, `ssh_*` and `proxmox_guest_action` are Medium; any other MCP tool is Low. Reasons are short English keys the page translates: `deletes files`, `admin rights`, `force push`, `discards changes`, `runs remote script`, `restarts service`, `installs packages`, `remote host`, `changes files`, `changes server`.

- [ ] **Step 4: Run** `cargo test --lib approval`. Expected: all PASS.

- [ ] **Step 5: Commit** `git add src-tauri/src/approval.rs src-tauri/src/lib.rs src-tauri/src/mcp.rs && git commit -m "Approvals: risk labels, safe patterns and the audit log"`

### Task 2: The `approve` prompt tool (`board_mcp.rs`)

**Files:**
- Modify: `src-tauri/src/board_mcp.rs`
- Modify: `src-tauri/src/lib.rs` (register `board_mcp::approval_reply`)

**Interfaces:**
- Consumes: `approval::{classify, suggest_pattern, audit_append, AuditEntry, Level}`
- Produces:
  - Tool `approve` in `tools()`, with input `{tool_name: string, input: object, tool_use_id?: string}`
  - Event `approval-request` with payload `{request, agentId, chatId, tool, input, risk: Risk, suggest: Option<String>, cwd: Option<String>}`
  - `#[tauri::command] pub fn approval_reply(app, request: String, decision: String /* allowed|always|denied */, reason: Option<String>)`
  - Event `approval-closed` with payload `{request, chatId}`, sent when the turn ends with the request still open
  - `BoardRun` gains `pub agent_name: String` and `pub cwd: Option<String>`. `agent_id` may be `""` for plain chats.
  - `BoardMcpState` gains `approvals: Mutex<HashMap<String, Pending>>`, where `struct Pending { token: String, chat_id: String, tool: String, input: Value, risk: Level, tx: oneshot::Sender<(String, Option<String>)> }`

- [ ] **Step 1: Write failing tests.** Make `fn approve_answer(decision: &str, input: &Value, reason: Option<&str>) -> String` pure, and test it:
  - `allowed` and `always` give `{"behavior":"allow","updatedInput":<input unchanged>}`
  - `denied` gives `{"behavior":"deny","message":"The user denied this."}`, or the reason when one is given
  - `stopped` gives a deny with message `"Stopped."`

  Also test `fn drop_pending_for(token: &str, map: &mut HashMap<String, Pending>) -> Vec<String>`, which returns the request ids it removed and sends `("stopped", None)` on their channels.

- [ ] **Step 2: Run** `cargo test --lib board_mcp`. Expected: FAIL.

- [ ] **Step 3: Implement.**
  - `ask_page` routes `approve` to a new `async fn approve(app, run, token, args)`.
  - `approve` classifies, emits `approval-request`, then awaits the oneshot **with no timeout**.
  - On the answer it calls `audit_append` with the decision, `agent` = `run.agent_name`, and the input trimmed to 2 KB per string field. It then returns `approve_answer(...)` as the single text block.
  - `handle` must pass the bearer token through to `dispatch`/`ask_page`.
  - `Access::drop` calls `drop_pending_for(&self.token, …)` and emits `approval-closed` for each removed id.
  - `approval_reply` removes the pending entry and sends `(decision, reason)`.
  - Add `approve` to the `matches!` list of known tools.

- [ ] **Step 4: Run** `cargo test --lib`. Expected: all PASS.

- [ ] **Step 5: Commit** `git commit -am "Approvals: approve prompt tool on the per-turn board server"`

### Task 3: Turn wiring (`providers.rs`)

**Files:**
- Modify: `src-tauri/src/providers.rs` (`AgentReq`, `agent_run`, `run_turn` Claude branch)
- Modify: `src-tauri/src/agent_tasks.rs`, `src-tauri/src/automations.rs` (`allow: vec![]` on their `AgentReq`s)

**Interfaces:**
- Consumes: `approval::{base_allow, valid_pattern}`, `board_mcp::NAME`
- Produces:
  - `AgentReq.allow: Vec<String>` and `agent_run(..., allow: Option<Vec<String>>, ...)`
  - `pub(crate) fn claude_permission_args(mode: &str, board: bool, servers: &[String], allow: &[String]) -> Vec<String>`, which returns the extra argv for Claude

- [ ] **Step 1: Write failing tests** for `claude_permission_args`:
  - mode `default`, board true, servers `["figma"]`, allow `["Bash(git push:*)","Bash(rm:*)"]`: contains `--permission-prompt-tool` followed by `mcp__openterm_board__approve`; `--allowedTools` includes `mcp__openterm_board`, everything in `base_allow()` and `Bash(git push:*)`; does **not** include `Bash(rm:*)` or `mcp__figma`
  - mode `acceptEdits`: same prompt-tool args
  - mode `plan`: no `--permission-prompt-tool`, and `--allowedTools` has only `mcp__openterm_board`
  - mode `bypassPermissions`: no `--permission-prompt-tool`, and `--allowedTools` is `mcp__openterm_board` plus `mcp__figma` (unchanged behaviour)
  - board false: no prompt tool, so turns without the board server keep today's behaviour

- [ ] **Step 2: Run** `cargo test --lib providers`. Expected: FAIL.

- [ ] **Step 3: Implement** and use it in `run_turn`, replacing the current `--allowedTools` block. The MCP config is written whenever `board_ep` is set, even with no servers.

- [ ] **Step 4: Run** `cargo test --lib && cargo clippy --lib`. Expected: PASS, no new warnings.

- [ ] **Step 5: Commit** `git commit -am "Approvals: Claude turns ask through the prompt tool"`

### Task 4: Thread state (`agentChat.ts`, `Providers.tsx`)

**Files:**
- Modify: `src/components/Providers.tsx`: `runAgent` opts get `allow?: string[]`, and `board` gets `agentName` and `cwd`
- Modify: `src/components/agentChat.ts`
- Modify: `src/App.tsx`: start `startApprovals()` next to `startBoardTools()`

**Interfaces:**
- Consumes: events `approval-request` and `approval-closed`; command `approval_reply`
- Produces:
  - `export type ApprovalItem = { role: "approval"; request: string; tool: string; input: Record<string, unknown>; risk: "low"|"medium"|"high"; reasons: string[]; host?: string; suggest?: string; cwd?: string; state: "pending"|"allowed"|"always"|"denied"|"stopped"; reason?: string }`, added to `ChatItem`
  - `Agent.allow?: string[]` and `Chat.allow?: string[]`
  - `export function answerApproval(chatId: string, request: string, decision: "allowed"|"always"|"denied", opts?: { reason?: string; pattern?: string }): void`
  - `export function removeAllow(owner: { agentId?: string; chatId?: string }, pattern: string): void`
  - `export function startApprovals(): () => void`
  - `threadStatus` returns `"waiting"` when the chat has a pending approval item. Extend the return type.
  - Agent `Mood` is `"waiting"` when any own thread has a pending approval.

- [ ] **Step 1: Pull pure helpers out and write their tests.** The repo has no TS test runner, so add `vitest` as a dev dependency with `npm i -D vitest` and the script `"test": "vitest run"`. Create `src/components/approvalState.ts` with pure functions over `Chat[]`, and `approvalState.test.ts`:
  - `closeStale(chats)` marks every `pending` approval item as `stopped` and leaves the others alone. This runs on load.
  - `applyAnswer(chats, chatId, request, decision, reason?)` sets the item's state and reason.
  - `saveAllow(agents, chats, chatId, pattern)` adds the pattern to the chat's agent, or to `chat.allow` when the chat has no agent. It de-duplicates, and refuses patterns where `isRefused(pattern)` is true (the same refused list as Rust's).
  - `waitingChats(chats)` returns the ids with a pending approval.

- [ ] **Step 2: Run** `npm test`. Expected: FAIL.

- [ ] **Step 3: Implement the helpers and wire them in `agentChat.ts`:**
  - `load` passes chats through `closeStale`.
  - `run()` passes `allow: [...(agent?.allow ?? []), ...(chat.allow ?? [])]` and `board: { agentId: chat.agentId ?? "", chatId: id, agentName: agent?.name ?? "", cwd }` for **every** chat, not only agent chats.
  - `boardTool` rejects an empty `agentId` with "Board tools need an agent."
  - `startApprovals` listens to `approval-request` and pushes an `ApprovalItem`. When the window is not focused, it calls `notify(t("agents.approvalNotify", {name}), command or tool)`. It also listens to `approval-closed` and marks the item `stopped`.
  - `answerApproval` invokes `approval_reply`, applies the answer, and saves the pattern on `always`.
  - **Slots:** `busyTasks` and `freeSlots` don't count chats in `waitingChats`. When the user answers a task thread that has no free slot, `answerApproval` keeps the decision in a module `held: {chatId, request, decision, reason}[]` and sends it from `drain()` once a slot frees. The item shows state `pending` with a "waiting for a free slot" note until then.

- [ ] **Step 4: Run** `npm test && npx tsc --noEmit`. Expected: PASS.

- [ ] **Step 5: Commit** `git commit -am "Approvals: thread state, answers and saved patterns"`

### Task 5: Approval box and agent permissions UI

**Files:**
- Create: `src/components/ApprovalBox.tsx`, `src/components/ApprovalBox.css`
- Create: `src/components/AgentPermissions.tsx`, the "permissions" tab content
- Modify: `src/components/AgentsChat.tsx` (render `role === "approval"` items next to `CardBox`)
- Modify: `src/components/AgentsView.tsx` (`Tab` adds `"permissions"`, with a `ShieldCheck` icon)
- Modify: `src/locales/agents.ts` (EN and PL strings)
- Modify: `src/devMock.ts` (mock `approval_reply` and `agent_audit_read`; a dev helper `window.__approval(cmd)` that dispatches a fake `approval-request`)

**Interfaces:**
- Consumes: `ApprovalItem`, `answerApproval`, `removeAllow`, command `agent_audit_read`
- Produces: `<ApprovalBox item={ApprovalItem} chatId={string} />`, `<AgentPermissions agent={Agent} />`

- [ ] **Step 1: Build `ApprovalBox`** to the spec's sketch:
  - The title says what is asked: "Run a command", "Change a file" or "Use <server> · <tool>".
  - A risk chip: level plus translated reasons. The level shows as a tone, never a border.
  - The command in a mono block. Edits show path, old and new text, trimmed to 40 lines with "Show all".
  - A "in <cwd> · ssh to <host>" line.
  - Buttons: Deny, Always allow `<suggest>`, and Allow once (primary). The Always button is absent when `suggest` is missing.
  - The Always button opens an inline editable field prefilled with `suggest` and a Save button. Save is disabled while `isRefused(value)`.
  - Deny opens an optional reason field.
  - Enter allows once and Esc denies while the box has focus. Autofocus the box when it appears.
  - Answered states collapse to one line: "Allowed once", "Always allowed: <pattern>", "Denied: <reason>" or "Stopped".

- [ ] **Step 2: Build `AgentPermissions`:**
  - The agent's mode with one line explaining each mode; for Codex agents, "Codex: sandbox only, no approvals".
  - Saved patterns, each with a remove button.
  - An audit list from `agent_audit_read({agentId, limit: 200})`, newest first: time, tool, command (one line, ellipsis), risk tone and decision. Add a filter for All, Allowed or Denied.

- [ ] **Step 3: Verify in the dev preview** (`npx vite --port 1420`, open `/?shot`) in both glass and flat styles:
  - call `__approval("rm -rf build && ssh prod-1 'systemctl restart api'")`: the box shows High, "deletes files" and "remote host prod-1", and has no Always button;
  - call `__approval("git push origin main")`: Always shows `Bash(git push:*)`, and saving it adds the pattern to the permissions tab;
  - the thread shows as waiting, and Enter and Esc work.

- [ ] **Step 4: Run** `npx tsc --noEmit && npm run build`. Expected: pass.

- [ ] **Step 5: Commit** `git commit -am "Approvals: approval box in the thread and the permissions tab"`

### Task 6: End-to-end check with the real CLI, changelog

**Files:**
- Modify: `src/changelog.json` (a new top version entry)
- Create: nothing in the repo. The stub lives in the scratchpad.

- [ ] **Step 1: Run the real Claude CLI against a stub `openterm_board` server** that answers `approve` from a scripted list. Use the same flags `claude_permission_args("default", true, [], [])` produces, Sonnet, and prompt "Run `ls; rm -rf ./junk` in this folder", in a temp folder that holds `junk/`.
  - Expected: `approve` is called for the compound command. With a scripted deny, `junk/` still exists.
  - A second run with a scripted allow removes it.
  - A plain `ls` is never sent to `approve`.

- [ ] **Step 2: Add the changelog entry (EN and PL):** "Agents ask before risky commands: read-only commands run on their own, everything else waits for your OK in the thread, with a risk label, and every decision is logged per agent. Claude agents only; Codex keeps its sandbox."

- [ ] **Step 3: Run** `cargo test --lib && npm test && npm run build`. Expected: all pass.

- [ ] **Step 4: Commit** `git commit -am "Changelog: command approval"`
