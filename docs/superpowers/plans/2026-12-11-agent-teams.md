# Agent Teams Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Groups of agents in which an orchestrator hands work to members with roles and models through a `team_ask` tool, in one shared thread.

**Architecture:**
- **Rust.** The per-turn board MCP server (`board_mcp.rs`) gains `team_ask`, offered only in orchestrator turns. It counts rounds, emits `team-ask` to the page and waits for `team_reply`. `claude_permission_args` and the Codex sandbox learn group roles.
- **Page.** It keeps groups and group threads. It runs member turns through `runAgent` and replies with the member's last message.

**Tech Stack:** Tauri 2, Rust (axum, tokio), React 19, TypeScript, vitest.

**Spec:** `docs/superpowers/specs/2026-12-11-agent-teams-design.md`

## Global Constraints

- **Limits:**
  - round limit per member per user message: `maxRounds`, default 3;
  - group-wide limit: 12 asks per user message;
  - a member's answer to the orchestrator is cut at 8,000 characters, with the note `(cut; the full reply is in the thread)`;
  - a direct `@Member` message counts as a new user message, so the counters start fresh.
- **Roles:**
  - the orchestrator must be a Claude agent; it runs like a reader (default mode, no edits, approvals) with the board server and may call `team_ask`. Plan mode refuses MCP tools not marked read-only (found with the real CLI);
  - at most one member edits, in `acceptEdits`;
  - other Claude members run in `default` mode with `--disallowedTools Edit Write MultiEdit NotebookEdit`, and are allowed `base_allow` plus `Group.allow` (only patterns that pass `valid_pattern`);
  - Codex readers get the `read-only` sandbox; a Codex editor gets `workspace-write`.
- **Approvals:** OpenTerm never allows anything on its own. Member turns use the existing approvals.
- **Asks:**
  - follow the `approve` path: no page timeout;
  - dropped when the orchestrator turn ends;
  - on reload, answered "stopped" through `team_reset`.
- **Ordering:** while the editor runs, asks to other members wait. Read-only members may run in parallel with each other.
- **Privacy and state:**
  - group threads stay out of an agent's `mainThread`, task list and mood;
  - members don't write memory in group turns.
- **Design:** no gradients, glows or borders; shadows and tones only; monochrome icons; glass and flat styles both supported.
- **Text:** all repo text in English; UI strings in EN and PL.
- **Commits:** no Claude co-author lines. Don't commit to `main` while the user's `release.sh` runs: work in a worktree.

## Review Focus

1. The orchestrator asks for a name that is not a member, or a deleted agent. It must get an error text and no turn may start.
2. The user presses Stop while two members run. Every turn stops, and every open `team_ask` answers "stopped".
3. App reload mid-run. The orchestrator's CLI gets "stopped" for open asks and doesn't hang.
4. The orchestrator asks the editor and a reader at the same time. The reader starts only after the editor ends.
5. A 50,000-character member reply. The orchestrator gets 8,000 characters plus the note, and the thread keeps the full text.

---

### Task 1: Group roles in turn arguments (Rust)

**Files:**
- Modify: `src-tauri/src/providers.rs` (`AgentReq`, `agent_run`, `claude_permission_args`, `codex_sandbox` call sites, tests)
- Modify: `src-tauri/src/agent_tasks.rs`, `src-tauri/src/automations.rs` (new `AgentReq` field `team_role: None`)

**Interfaces:**
- Produces:
  - `AgentReq.team_role: Option<String>`, with values `"orchestrator" | "reader" | "editor"`;
  - `agent_run(..., team_role: Option<String>, ...)`;
  - `claude_permission_args(mode, board, servers, allow, team_role: Option<&str>) -> Vec<String>`;
  - `fn group_mode(mode: &str, team_role: Option<&str>) -> String`.

- [ ] **Step 1: Write the failing tests** in `providers.rs` tests:

```rust
#[test]
fn group_roles_set_modes_and_tools() {
    assert_eq!(group_mode("bypassPermissions", Some("editor")), "acceptEdits");
    assert_eq!(group_mode("acceptEdits", Some("reader")), "default");
    assert_eq!(group_mode("acceptEdits", Some("orchestrator")), "default");
    assert_eq!(group_mode("bypassPermissions", None), "bypassPermissions");
    let r = claude_permission_args("default", true, &[], &["Bash(npm test:*)".into(), "Bash(rm:*)".into()], Some("reader"));
    let i = r.iter().position(|x| x == "--disallowedTools").expect("readers can't edit");
    assert_eq!(&r[i + 1..i + 5], ["Edit", "Write", "MultiEdit", "NotebookEdit"]);
    assert!(r.contains(&"Bash(npm test:*)".to_string()) && !r.contains(&"Bash(rm:*)".to_string()));
    assert!(r.contains(&"--permission-prompt-tool".to_string()));
    let o = claude_permission_args("default", true, &[], &[], Some("orchestrator"));
    assert!(o.contains(&"mcp__openterm_board__team_ask".to_string()));
    assert!(!claude_permission_args("default", true, &[], &[], Some("reader")).iter().any(|x| x.ends_with("team_ask")));
}

#[test]
fn codex_readers_are_read_only() {
    assert_eq!(codex_sandbox(&group_mode("acceptEdits", Some("reader"))), "read-only");
    assert_eq!(codex_sandbox(&group_mode("bypassPermissions", Some("editor"))), "workspace-write");
}
```

- [ ] **Step 2: Run** `cd src-tauri && cargo test --lib group_roles codex_readers`. Expected: compile error, because `group_mode` and the extra parameter don't exist yet.
- [ ] **Step 3: Implement.**
  - `group_mode`: editor → `acceptEdits`; reader → `default`; orchestrator → `default` (like a reader); `None` → `mode` unchanged.
  - In `run_turn`, use `group_mode` before building Claude or Codex arguments.
  - `codex_sandbox` must map a reader to `read-only`. Codex has no default-with-prompts, so pass the reader's effective sandbox explicitly rather than relying on `"default"`, which maps to `workspace-write`.
  - `claude_permission_args` with `Some("reader")` appends `--disallowedTools Edit Write MultiEdit NotebookEdit`.
  - With `Some("orchestrator")`, add `mcp__openterm_board__team_ask` to the allowed tools, together with `board_mcp::allowed_tools()`.
  - Set `asks` for readers and editors. The orchestrator runs like a reader: it asks, cannot edit, and also gets `team_ask`.
- [ ] **Step 4: Run** `cargo test --lib`. Expected: all pass.
- [ ] **Step 5: Commit** "Teams: group roles set mode, sandbox and tools".

### Task 2: `team_ask` on the board server (Rust)

**Files:**
- Modify: `src-tauri/src/board_mcp.rs`
- Modify: `src-tauri/src/lib.rs` (register `team_reply`, `team_reset`)

**Interfaces:**
- Consumes: the role from Task 1 (`BoardRun` is built by the page).
- Produces:
  - `BoardRun.team: Option<Team>` (serde default);
  - `Team { members: Vec<TeamMember>, max_rounds: u32 }` and `TeamMember { agent_id: String, name: String }`;
  - `BoardMcpState.asks: Mutex<HashMap<String, PendingAsk>>`, `PendingAsk { token, tx: oneshot::Sender<String> }`;
  - `BoardMcpState.rounds: Mutex<HashMap<String /*token*/, HashMap<String /*agent_id*/, u32>>>`;
  - event `team-ask {request, chatId, agentId, task}`;
  - `#[tauri::command] team_reply(app, request, text)` and `#[tauri::command] team_reset(app)`;
  - `fn count_round(rounds: &mut HashMap<String, u32>, agent_id: &str, max_rounds: u32) -> Result<(), String>`, where `Err` is the limit text;
  - `fn cut_answer(text: &str) -> String`.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test]
fn rounds_are_limited_per_member_and_in_total() {
    let mut r = HashMap::new();
    for _ in 0..3 { assert!(count_round(&mut r, "a", 3).is_ok()); }
    assert_eq!(count_round(&mut r, "a", 3).unwrap_err(), "Round limit reached for this member; finish with what you have.");
    let mut t = HashMap::new();
    for i in 0..12 { assert!(count_round(&mut t, &format!("m{}", i % 6), 3).is_ok()); }
    assert_eq!(count_round(&mut t, "m0", 3).unwrap_err(), "The team has used its 12 asks for this message; finish with what you have.");
}

#[test]
fn long_answers_are_cut() {
    let s = cut_answer(&"x".repeat(50_000));
    assert!(s.starts_with(&"x".repeat(8_000)) && s.ends_with("(cut; the full reply is in the thread)"));
    assert_eq!(cut_answer("short"), "short");
}

#[test]
fn team_ask_is_only_listed_for_orchestrators() {
    assert!(!tools(false).to_string().contains("team_ask"));
    assert!(tools(true).to_string().contains("team_ask"));
}
```

  Also add `asks_drop_with_their_turn`, modelled on `drops_only_this_turns_questions`: an open `PendingAsk` of a token gets `"stopped"` when it is dropped.
- [ ] **Step 2: Run** `cargo test --lib board_mcp`. Expected: compile errors.
- [ ] **Step 3: Implement.**
  - `tools(team: bool)` lists `team_ask` with schema `{agent: string (member name), task: string}` and a description naming the round limits.
  - `dispatch` routes `team_ask`:
    1. Resolve `agent` by case-insensitive name against `run.team.members`. If there is no match, the text is "<agent> is not in this team. Members: <names>.", and no event is sent.
    2. Call `count_round`.
    3. Insert `PendingAsk` and emit `team-ask`.
    4. Await with no timeout.
    5. Return the text `cut_answer(reply)`.
  - `Access::drop` drops this token's asks with `"stopped"` and clears its `rounds`.
  - `team_reset` drops every open ask.
  - Note: a new user message is a new orchestrator turn, which means a new token, so the counters start fresh. That satisfies the constraint.
- [ ] **Step 4: Run** `cargo test --lib`. Expected: all pass.
- [ ] **Step 5: Commit** "Teams: team_ask on the per-turn board server".

### Task 3: Group model and rules (TS, pure)

**Files:**
- Create: `src/components/teamState.ts`, `src/components/teamState.test.ts`

**Interfaces:**
- Produces:
  - `type Group = { id; name; orchestratorId; members: { agentId; role; edits: boolean }[]; maxRounds: number; allow: string[]; cwd: string }`;
  - `validateGroup(g, agents): string | null`, which returns an error key or null;
  - `teamRole(g, agentId): "orchestrator" | "reader" | "editor" | null`;
  - `mentionTarget(text, g, agents): string | null`, the agentId when the text starts with `@Name`;
  - `mentions(text, names): { text: string; agentId?: string }[]`, which splits text into chips;
  - `mayStart(g, agentId, running: Set<string>): boolean`.

- [ ] **Step 1: Write the failing tests** (vitest):
  - `validateGroup`:
    - two editors → `"agents.teamOneEditor"`;
    - a Codex orchestrator → `"agents.teamClaudeLead"`;
    - an orchestrator that is also a member → `"agents.teamLeadNotMember"`;
    - a missing agent → `"agents.teamMissing"`;
    - a valid group → `null`;
    - a refused `allow` pattern (`Bash(rm:*)`) → `"agents.teamBadAllow"`.
  - `mentionTarget("@Coder fix it", g, agents)` → the coder's id. `"hi @Coder"` → `null`, because the mention must come first.
  - `mayStart`:
    - a reader with the editor in `running` → `false`;
    - a reader with another reader running → `true`;
    - the editor with a reader running → `false`.
- [ ] **Step 2: Run** `npm test`. Expected: fail, because the module is missing.
- [ ] **Step 3: Implement.** Use `isRefused` from `approvalState.ts` for `allow`. The kind of an agent comes from `agent.pick` (`kind:claude`), resolved to the provider kind for `id:` picks through a function passed in.
- [ ] **Step 4: Run** `npm test`. Expected: all pass.
- [ ] **Step 5: Commit** "Teams: group model and rules".

### Task 4: Group threads and member turns (TS runtime)

**Files:**
- Modify: `src/components/agentChat.ts`
- Modify: `src/components/Providers.tsx` (`runAgent` opts: `teamRole`, `board.team`)
- Modify: `src/App.tsx` (`startTeams()` beside `startApprovals()`)

**Interfaces:**
- Consumes: Task 2's `team-ask` and `team_reply`; Task 3's `teamRole`, `mentionTarget` and `mayStart`.
- Produces:
  - store `groups` in `localStorage` key `openterm.groups.v1`, with `useAgents()` returning `groups`;
  - `saveGroup(g)`, `deleteGroup(id)`, `newGroupChat(groupId): string`;
  - `Chat.groupId?: string` and `Chat.sessions?: Record<string, { id: string; started: boolean }>`;
  - `ChatItem` `agent` items gain an optional `agentId`;
  - new item `{ role: "handoff", from: string, to: string, task: string }`;
  - `sendGroup(chatId, text)`, `startTeams()`, `stopGroup(chatId)`.

- [ ] **Step 1: Write the failing test** in `teamState.test.ts` for one pure helper used here: `lastAnswer(items, agentId, since)`. It returns the text of that agent's last `agent` item after index `since`, or `""`.
- [ ] **Step 2: Run** `npm test`. Expected: fail.
- [ ] **Step 3: Implement.**
  - `sendGroup`:
    1. Push the user item.
    2. Resolve the target: `mentionTarget`, or else the orchestrator.
    3. Run `groupTurn(chatId, agentId, prompt)`.
  - `groupTurn`:
    - uses that agent's `sessions[agentId]` (created on first use);
    - passes `teamRole`;
    - passes `board: { agentId, chatId, agentName, cwd, team }`, where `team` is set only for the orchestrator and holds the members as `{agent_id, name}` plus `max_rounds`;
    - passes `allow: group.allow` for members;
    - passes the system prompt of the agent plus, for the orchestrator, the team brief;
    - pushes items with `agentId`;
    - runs no `applyMemory` for members;
    - tracks running turns per group in `running` under the key `${chatId}:${agentId}`.
  - Team brief for the orchestrator: "You lead a team. Members: <name> (<role>, model <model>, edits files: yes/no) … Hand work out with the team_ask tool; each member answers with its result. At most <maxRounds> asks per member and 12 in total for each user message. Members don't see each other; pass on what they need."
  - `startTeams`:
    1. `invoke("team_reset")`.
    2. Listen to `team-ask`:
       - push a `handoff` item;
       - wait until `mayStart` is true (re-check when any group turn ends);
       - run `groupTurn` for the member;
       - on end, call `team_reply` with `lastAnswer` (or `"<name> stopped."` / the error text).
       - If the agent is deleted, reply "<name> is no longer in this group." at once.
  - `stopGroup` cancels every running turn of the group.
  - Exclude `groupId` chats from `mainThread`, the task list, `busyTasks` and `agentMood`.
- [ ] **Step 4: Run** `npm test && npx tsc --noEmit`. Expected: pass.
- [ ] **Step 5: Commit** "Teams: group threads and member turns".

### Task 5: Groups UI

**Files:**
- Create: `src/components/TeamView.tsx`, `src/components/TeamView.css`, `src/components/MentionText.tsx`
- Modify: `src/components/AgentsView.tsx` (Groups section in the list, opening a group), `src/locales/agents.ts` (EN and PL), `src/devMock.ts` (`team_reply`, `team_reset`, `window.__teamAsk(name, task)`)

**Interfaces:**
- Consumes: Task 3 and Task 4 exports.

- [ ] **Step 1: Build `TeamView`.**
  - Header: stacked mascots, the group name, a members line with role, model chip and an "edits" mark, and a Stop button while running.
  - Thread:
    - agent items show the author's mascot and name in the agent's colour (taken from its mascot colour);
    - `handoff` items render as one quiet line: "Lead → Coder: task…";
    - approval items reuse `ApprovalBox`.
  - Composer: typing `@` shows a list of the group's agents; mentions render as colour chips through `MentionText`, which is also used in message text.
- [ ] **Step 2: Build the group editor** (drawer, like the agent profile):
  - name and project folder;
  - orchestrator picker (Claude agents only);
  - members, each with a role text and an "Edits files" switch (only one may be on);
  - round limit (1 to 5);
  - allowed commands as a list of patterns. Refused patterns are rejected with the `teamBadAllow` text.
  - Errors from `validateGroup` show inline.
- [ ] **Step 3: Groups section in the Agents list.** It goes below the agents and has a "New group" button.
- [ ] **Step 4: Preview check.** Run `npx vite --port <free>`, open `/?shot`, build a group, and use `__teamAsk` to fake a hand-off. Check glass, flat, light and dark.
- [ ] **Step 5: Run** `npx tsc --noEmit && npm run build`. Expected: pass.
- [ ] **Step 6: Commit** "Teams: group list, editor and thread".

### Task 6: Real CLI check and changelog

- [ ] **Step 1: Real CLI test.**
  - Run a stub `openterm_board` server that lists `team_ask` and answers a call after 70 s with "found 3 files".
  - Run real `claude -p` with the orchestrator argv from `claude_permission_args("default", true, &[], &[], Some("orchestrator"))` and a config with `"timeout": 86400000`, using the prompt "Ask the member Searcher to list the TypeScript files, then report what it said."
  - Expected: the stub logs a `team_ask` call with `agent: "Searcher"`, and the final text mentions "3 files".
- [ ] **Step 2: Changelog.** Add an entry `added` under 0.2.19, or under a new version if 0.2.19 has been released by then: "Agent teams: an orchestrator hands work to members with their own models and roles…" (EN and PL).
- [ ] **Step 3: Run** `cd src-tauri && cargo test --lib && cd .. && npm test && npm run build`. Expected: all pass.
- [ ] **Step 4: Commit** "Changelog: agent teams".
