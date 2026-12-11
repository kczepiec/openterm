# Agent Loop Rules Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An agent can use an automation as its own loop: loops with limits, Agent nodes that keep their conversation, approvals in the agent's thread.

**Architecture:** The automation engine (`src-tauri/src/automations.rs`) learns loops (per-node run counts, a 50-visit cap), session hand-off between Agent nodes, and a thread run started by the page with a snapshot of the thread's context. Thread runs stream `flow-event`s; the page (`src/components/agentChat.ts`) turns them into thread items and stores each node's session per thread. The UI adds a "Loop rules" picker, a stage line in the thread, and loop/session fields in the automation editor.

**Tech Stack:** Rust (Tauri 2, tokio, serde), React 19 + TypeScript, vitest, cargo test.

**Spec:** `docs/superpowers/specs/2026-12-11-agent-loop-rules-design.md`

## Global Constraints

- Existing automations, scheduled/manual runs and agents without `loop` behave exactly as before; a flow with no back edge runs exactly as today.
- OpenTerm never allows an agent's command on its own judgement: thread-run Agent nodes use the board server, `approve` and the agent's allow list, as plain turns do.
- `{{message}}` is never substituted into a Command node; Command nodes get `OPENTERM_MESSAGE` in their environment (thread runs only).
- `max_runs` per node: default 3, clamped to 1–10. Hard cap: 50 node visits per run, a visit being a run or a limit skip.
- A node at its limit takes its fail branch; with no fail branch the run fails with "<node> ran <n> times, its limit" (EN) / "<node> wykonał się <n> razy, to jego limit" (PL).
- Thread runs: target Local, cwd = the thread's cwd; the agent's mode and allow list replace each node's `permission`; board card tools refused; never blocked by "this automation is already running".
- Resuming a session pins the account that session was made on.
- All repo text English; UI strings EN and PL; no gradients, glows or borders; glass/flat, light/dark.
- No Claude co-author or "Generated with" lines in commits.

## Review Focus

1. A fail branch that leads back into a loop whose nodes are all at their limit: the run must end (50-visit cap), not spin.
2. A chat message containing shell syntax (`"; rm -rf ~; echo "`) sent to an agent whose flow has a Command node with `{{message}}`: the text must reach the command only through `OPENTERM_MESSAGE`, never as code.
3. Stop pressed while an Agent node waits for an approval: the run ends, the approval is answered, the composer is enabled again.
4. App reload mid-run: the thread shows the run as stopped, the stored node sessions stay usable on the next message.
5. The node's last session belongs to an account that was removed: the node starts a new session instead of failing.

---

### Task 1: Loops in the engine

**Files:**
- Modify: `src-tauri/src/automations.rs` (`Node`, `StepRun`, `run_host`, tests)

**Interfaces:**
- Produces: `Node.max_runs: Option<u32>` (field `max_runs`, the file's own snake_case, `#[serde(default, skip_serializing_if = "Option::is_none")]`); `fn limit_of(n: &Node) -> u32` (default 3, clamp 1..=10); `const MAX_VISITS: u32 = 50`; `StepRun.run_no: Option<u32>` (serde default, skip when None).

- [ ] **Step 1: Write the failing tests** (in the existing `mod tests`, using `run_auto`, `cmd`, `edge`):
  - `loop_runs_until_its_limit`: nodes `a: true`, `b: false` with `max_runs: 2` on `b`; edges trigger→a, a→b, b→a (Fail). Expect run `failed`, two StepRuns for `b` with `run_no` 1 and 2, and the last `b` output contains "ran 2 times".
  - `limit_takes_the_fail_branch`: `a: true` (max 1), `b: true`, `c: echo limit`; edges trigger→a, a→b, b→a, a→c (Fail). Expect `a` ran once, `b` once, `c` ran, run `ok`.
  - `fail_loop_is_capped`: `a: false` and `b: false`, both `max_runs: 10`, edges trigger→a, a→b (Fail), b→a (Fail). Expect run `failed` and the total of StepRuns ≤ 50.
  - `no_back_edge_runs_as_before`: the existing `stops_on_failure` / `continue_on_error_keeps_going` still pass unchanged.
  - Replace `loop_is_stopped` with `loop_without_failure_ends_at_the_limit`: a→b→a all `true`, default limit 3 → run `failed`, `a` ran 3 times.

- [ ] **Step 2: Run to see them fail:** `cd src-tauri && cargo test --lib automations` → FAIL (field missing / "flow has a loop").

- [ ] **Step 3: Implement.** In `run_host`, replace `visited` with `runs: Vec<u32>` and a `visits` counter. Before running node `ni`: `visits += 1`; if `visits > MAX_VISITS` fail the run. If `runs[ni] >= limit_of(node)`: write the limit message to that node's latest StepRun, then go to `graph.next(&node.id, Some(Branch::Fail))` if any, else fail the run. Otherwise `runs[ni] += 1`; on the first run use the pre-allocated slot; on later runs push a new `StepRun` (copy name/command, `run_no: Some(n)`, status `running`) to `r.hosts[hi].steps` and use its index as `step_index` in progress events. Set `run_no: Some(1)` on the first run only when the node can repeat (has `max_runs` or any back edge), so old run files and loop-free runs look the same. Remove the "flow has a loop" string.

- [ ] **Step 4: Run:** `cd src-tauri && cargo test --lib` → all pass.

- [ ] **Step 5: Commit:** `git commit -am "Automations: loops with a limit per step"`

---

### Task 2: Sessions and the message in the engine

**Files:**
- Modify: `src-tauri/src/automations.rs`

**Interfaces:**
- Consumes: Task 1's run loop.
- Produces:
  - `NodeKind::Agent` gains `#[serde(default)] r#continue: bool` (serialized `continue`) and `#[serde(default)] fresh: bool`.
  - `pub struct FlowCtx` (serde camelCase, `Clone, Default`): `message: String`, `node_sessions: HashMap<String, NodeSession>` (the thread's stored sessions), plus the thread fields used in Task 3 (left `Option`/default here).
  - `#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)] pub struct NodeSession { account: String, kind: Kind, id: String }` (serde camelCase).
  - `fn pick_session(node: &Node, ran: &[(String, NodeSession)], stored: &HashMap<String, NodeSession>) -> Option<NodeSession>` — pure.
  - `ask_agent` returns `Ok(AgentAnswer { text: String, session: Option<NodeSession> })` (it now keeps `AgentEvent::Account` and `AgentEvent::Session`).
  - `fn fill_graph(auto, params, message: Option<&str>)`: `{{message}}` goes into Agent prompts, Condition values and Notify title/body; Command text keeps `{{message}}` literally.
  - Command nodes get env `OPENTERM_MESSAGE=<message>` when the run has a message (local and SSH: for SSH, pass it the way the existing remote exec can — if it cannot set env safely, leave it unset on SSH and note it; thread runs are Local only).

- [ ] **Step 1: Write the failing tests:**
  - `message_never_enters_commands`: Command `echo "{{message}}"` with message `"; echo PWNED; "` → output equals `{{message}}\n` and does not contain `PWNED`.
  - `command_reads_message_from_env`: Command `printf %s "$OPENTERM_MESSAGE"` with message `a"b;c` → output `a"b;c`.
  - `message_fills_agent_prompts`: Agent prompt `do: {{message}}` with message `fix it` → fake agent output `got: do: fix it`.
  - `pick_session_order` (pure): continue on + earlier ran session with same account/kind → that one; continue on but no match → the node's stored session; `fresh` on → None; nothing → None; continue never matches a session of another kind.
  - `agent_session_is_captured`: fake agent emits `Session { id: "s1" }` and `Account { id: "p1" }` → the run's result exposes `("node id", NodeSession { account: "p1", kind, id: "s1" })` (add `sessions: Vec<(String, NodeSession)>` to the value `run_host` returns or to `Run` behind `#[serde(skip)]`).
  - `resume_pins_the_account`: when a session is picked, the `AgentReq` the fake agent receives has `provider_id == Some(account)`, `session_id == Some(id)`, `resume == true`. A recording fake agent captures the request.
  - Condition nodes with an agent test never resume (request has `resume == false`).

- [ ] **Step 2: Run to see them fail:** `cargo test --lib automations` → FAIL.

- [ ] **Step 3: Implement** the interfaces above. The fake agent in tests gains a `Session` event; keep its existing behavior otherwise. For a picked session whose account no longer exists (`crate::providers` lookup fails) start fresh: `pick_session` callers drop it. A turn that fails while resuming is retried once fresh only if the error says the session was not found (match the CLI's message, case-insensitive "session" and "not found"); otherwise it fails normally.

- [ ] **Step 4: Run:** `cd src-tauri && cargo test --lib` → all pass.

- [ ] **Step 5: Commit:** `git commit -am "Automations: agent steps keep their conversation, the message stays out of commands"`

---

### Task 3: Thread runs

**Files:**
- Modify: `src-tauri/src/automations.rs`, `src-tauri/src/providers.rs` (`AgentReq`), `src-tauri/src/board_mcp.rs` (only if `group` needs renaming), `src-tauri/src/lib.rs` (register command), `src-tauri/src/agent_tasks.rs` (new `AgentReq` field = false)

**Interfaces:**
- Consumes: `FlowCtx`, `pick_session`, `AgentAnswer` (Task 2).
- Produces:
  - `FlowCtx` completed (serde camelCase): `chat_id: String, agent_id: String, agent_name: String, cwd: String, mode: String, allow: Vec<String>, system: Option<String>, skills: bool, mcp: Vec<String>, files: Vec<String>, provider_id: Option<String>, kind: Option<Kind>, model: Option<String>, message: String, node_sessions: HashMap<String, NodeSession>`.
  - `#[tauri::command] pub fn automation_run_thread(app, id: String, ctx: FlowCtx) -> Result<String, String>` → run id. Trigger `"chat"`.
  - `AgentReq.no_cards: bool` — `run_turn` registers the board with `group: team_role.is_some() || no_cards`.
  - Event `flow-event`, payload camelCase `{ runId, chatId, nodeId, name, runNo, kind, text?, session?, status? }` with `kind` ∈ `stage` (status running|ok|failed|skipped), `answer` (an Agent node's answer text), `step` (Command/Condition output, `status`), `session` (`session: NodeSession`), `done` (`status` ok|failed|cancelled, `text` = final answer per spec §8).
- For each Agent node in a thread run: `AgentReq { provider_id: node.provider or ctx.provider_id, kind: node.agent_kind or ctx.kind, model: node.model if non-empty else ctx.model, cwd: Some(ctx.cwd), permission_mode: Some(ctx.mode), system: ctx.system, skills: ctx.skills, mcp: ctx.mcp, files: ctx.files only for the first Agent node that runs, board: Some(BoardRun { agent_id, chat_id, agent_name, cwd, team: None, group: false }), allow: ctx.allow, team_role: None, no_cards: true, session/resume from pick_session }`.
- `launch`'s "already running" check skips runs with trigger `"chat"` and is not triggered by them.

- [ ] **Step 1: Write the failing tests:**
  - `thread_run_uses_the_thread_context`: recording fake agent; a one-Agent-node flow with node `permission: "bypassPermissions"`; ctx mode `"default"`, allow `["Bash(ls:*)"]` → the request has `permission_mode == Some("default")`, `allow == ["Bash(ls:*)"]`, `board.is_some()`, `no_cards == true`, `cwd == Some(ctx.cwd)`.
  - `files_go_to_the_first_agent_only`: two Agent nodes → first request has the files, second has none.
  - `final_answer_is_the_last_agent_answer`: Agent then Command → `done` text is the agent's answer; Command only → the command's output.
  - `scheduled_runs_keep_node_permission`: a manual run of the same flow → request `permission_mode == Some("bypassPermissions")`, `board.is_none()`.
  - In providers.rs: `no_cards_turns_refuse_cards` — `run_turn`'s board registration helper (extract `fn board_run(b, team_role, no_cards) -> BoardRun` if needed) sets `group == true` when `no_cards`.
- [ ] **Step 2: Run:** `cargo test --lib` → FAIL.
- [ ] **Step 3: Implement**; emit `flow-event`s through the existing `Emit` only for thread runs (keep `automation-progress` too, so history works). Register `automation_run_thread` in `lib.rs`.
- [ ] **Step 4: Run:** `cd src-tauri && cargo test --lib` → all pass.
- [ ] **Step 5: Commit:** `git commit -am "Automations: run a flow from an agent's thread"`

---

### Task 4: The page runtime

**Files:**
- Create: `src/components/flowState.ts`, `src/components/flowState.test.ts`
- Modify: `src/components/agentChat.ts`, `src/components/Providers.tsx` (only if a typed invoke helper lives there)

**Interfaces:**
- Consumes: `automation_run_thread`, `flow-event` (Task 3), `automation_cancel` (existing).
- Produces:
  - `Agent.loop?: string` (automation id).
  - `Chat.flowSessions?: Record<string, NodeSession>`; `type NodeSession = { account: string; kind: "claude" | "codex"; id: string }`.
  - New items: `{ role: "flow"; runId: string; stages: { nodeId: string; name: string; runNo: number; status: "running" | "ok" | "failed" | "skipped" }[]; status: "running" | "ok" | "failed" | "cancelled" | "stopped" }`, `{ role: "agent"; text: string; node?: string }` (existing agent item gains optional `node`), `{ role: "step"; name: string; text: string; ok: boolean }`.
  - Pure in `flowState.ts`: `applyFlowEvent(items: ChatItem[], ev: FlowEvent): ChatItem[]` (updates the flow item's stages; appends answer/step items), `stageLine(item): string` (e.g. `"Plan → Do (2/3) → Check"`, using `runNo` and the node's limit when known — pass limits in the `stage` event if needed and add `limit` to its payload in Task 3), `staleFlows(items): ChatItem[]` (running flow items → `stopped`).
- `sendChat`: if the chat's agent has `loop` pointing at an existing automation and the chat is a plain agent thread (no `task`, no `routine`, no `groupId`), call `runFlow(id, text, files)` instead of `run(...)`. A missing automation falls back to `run(...)`.
- `runFlow`: builds `FlowCtx` from the same values `run()` uses (system prompt, skills, mcp, cwd, chat.mode, allow = agent.allow + chat.allow, pick → providerId/kind, model), `nodeSessions: chat.flowSessions ?? {}`; invokes `automation_run_thread`; puts a cancel into `running` that calls `automation_cancel(runId)`; handles `flow-event` for its `runId` with `applyFlowEvent`; on `session` stores `chat.flowSessions[nodeId]`; on `done` calls `applyMemory`/`applyBoard(…, team=true)` once on the final answer, pushes an error item on failure, removes from `running`, `commit()`.
- `closeStale` (or load) applies `staleFlows`.

- [ ] **Step 1: Write the failing tests** in `flowState.test.ts`: `applyFlowEvent` adds a stage, updates a repeated stage's `runNo`, appends an `answer` as `{ role: "agent", node }`, appends a `step`; `stageLine` renders `"Plan → Do (2/3) → Check"`; `staleFlows` marks a running flow `stopped` and leaves finished ones.
- [ ] **Step 2: Run:** `npm test` → FAIL.
- [ ] **Step 3: Implement** `flowState.ts` and the `agentChat.ts` wiring.
- [ ] **Step 4: Run:** `npm test && npx tsc --noEmit` → pass.
- [ ] **Step 5: Commit:** `git commit -am "Agents: messages run the agent's loop rules"`

---

### Task 5: UI

**Files:**
- Modify: `src/components/AgentsView.tsx`/`.css` (drawer picker), `src/components/AgentsChat.tsx`/`.css` (flow and step items, node label on answers), `src/components/AutomationCanvas.tsx`, `src/components/AutomationsView.tsx`, `src/components/automationShared.tsx` (node fields), `src/locales/*` (EN, PL), `src/devMock.ts`

**Interfaces:**
- Consumes: Task 4's `Agent.loop`, items, `stageLine`.
- Produces: no new exports beyond components.

- [ ] **Step 1:** Agent drawer: "Loop rules" picker (None + automations by name), warning when the id is missing.
- [ ] **Step 2:** Thread: the flow item as one quiet line with the running stage marked; answers labelled with the node name; step items folded, opened on click; composer disabled while running; Stop cancels the run.
- [ ] **Step 3:** Editor: remove the `makesCycle` refusal (keep the layout's pass cap); each node shows and edits `max_runs` (1–10, default 3); Agent node gets "Continue the conversation" and "Start fresh on every message" toggles, with the hint naming the node it would continue, or the warning when the nearest earlier Agent node has another account/kind; a Command containing `{{message}}` shows the hint "Use $OPENTERM_MESSAGE in commands".
- [ ] **Step 4:** devMock: `automation_run_thread` fakes a three-stage run with a repeat and an approval; check in the Vite preview (`npx vite --port 1423 --strictPort`, `/?shot`) in glass/flat, light/dark.
- [ ] **Step 5:** `npx tsc --noEmit && npm run build && npm test` → pass. Commit: `git commit -am "Agents: loop rules picker, flow in the thread, loop fields in the editor"`

---

### Task 6: Real CLI check and changelog

**Files:**
- Modify: `src/changelog.json`

- [ ] **Step 1:** Real CLI check of session hand-off, outside the app: run `claude -p --output-format stream-json --verbose "Remember the word kiwi. Reply OK."`, take the `session_id` from the stream, then `claude -p --resume <id> "Which word did I ask you to remember?"` → the answer contains "kiwi". Record commands and output in the report.
- [ ] **Step 2:** Changelog: new top version block `0.2.20` with one `added` entry, EN: "Agents: loop rules — pick an automation as an agent's own loop: steps, retries with limits, each step keeps its conversation, approvals in the thread." and a natural PL translation. Valid JSON.
- [ ] **Step 3:** `cd src-tauri && cargo test --lib && cd .. && npm test && npm run build` → pass. Commit: `git commit -am "Changelog: agent loop rules"`
