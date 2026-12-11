# Agent teams: an orchestrator and role-based members

## Intent

Let the user build a team of existing agents with different models and roles, for example:

- a cheap model searches the code;
- a better model writes the change;
- the best model reviews it;
- an orchestrator agent splits the user's task and hands the pieces out.

The point is quality at a lower cost: the expensive model works only where it pays off. The user gives one task in a group thread and gets back a finished, reviewed result. The whole exchange is visible as a conversation between the agents.

## Goals

- A **group** is a named set of existing agents. One of them is the orchestrator; the others are members with a role.
- The group has a thread. The user writes to the orchestrator there. Every member's turn shows in the same thread, under that member's name and colour.
- The orchestrator delegates with an MCP tool `team_ask(agent, task)` and gets the member's answer back as the tool result.
- The team runs to the end on its own (the user picked option A). OpenTerm enforces a **round limit** per member per user message (default 3), so a review loop can't run away.
- Each member keeps its own CLI session inside the group, so it remembers earlier rounds of that group.
- `@Agent` mentions are shown as coloured chips in the thread and the composer. `@Member` in a user message sends the message straight to that member instead of the orchestrator.

## Non-goals (v1)

- Members talking to each other directly. All delegation goes through the orchestrator.
- A Codex orchestrator. The orchestrator must be a Claude agent; members may be Claude or Codex.
- Groups in routines, automations or board tasks (unattended runs).
- Nested groups. A member never gets `team_ask`.

## Anti-goals (a failure even if it works)

- OpenTerm allows a command on its own. Member turns use the same approval rules as any agent turn: Claude's allow list or a user click.
- Costs run away: a loop of asks with no limit the user set.
- Two members edit the same files at once.
- A member reads another member's private chat outside the group.

## Constraints

- Claude CLI MCP over HTTP: each request has a per-request timer to the first response byte, 60 s by default ([docs](https://code.claude.com/docs/en/mcp)). A `team_ask` waits for a whole member turn, so the per-server `timeout` field in the 0600 MCP config must be raised (6 h). That field also sets the tool's wall-clock limit.
- The per-turn board MCP server (`board_mcp.rs`) already exists: 127.0.0.1, random port, per-turn token. `team_ask` goes there, offered only in an orchestrator's turn.
- The approvals feature (0.2.17) applies unchanged to member turns. Questions show in the group thread with the member's name.
- Design rules: no gradients, glows or borders; shadows and tones only; monochrome icons; glass and flat styles both supported.
- All repo text is in English; the UI has EN and PL strings.

## Approaches

1. **Orchestrator calls members through a tool (picked).** The orchestrator is a Claude agent with `team_ask`. The call runs a member turn and blocks until it ends. The round limit is enforced in Rust.
   - Pros: the model decides who to ask and what; little new logic.
   - Cons: long-running tool calls, which need the timeout raised.
2. **A fixed pipeline in OpenTerm** (search, code, review, fix), with no orchestrator model. Cheapest and predictable, but rigid, and not the orchestrator the user asked for.
3. **Orchestrator through board cards.** Members take cards as background tasks, and the orchestrator wakes when they finish. Nothing blocks, but every hand-off is a new orchestrator turn, and waking it is new, complex logic. This is the fallback if option 1 proves unstable.

## Design

### Data

The groups live in `localStorage` next to agents:

```
Group { id, name, orchestratorId, members: [{ agentId, role, edits: boolean }], maxRounds: number (default 3), allow: string[], cwd }
```

- `role` is free text the orchestrator sees, e.g. "searches the code", "writes changes", "reviews".
- `edits`: at most one member may have `edits: true`. That member runs in `acceptEdits` (see Builder's calls).
- Every other member runs in `default` mode and gets the tools that change files in `--disallowedTools`: `Edit`, `Write`, `MultiEdit`, `NotebookEdit`. These members can run:
  - the usual read-only commands (`base_allow`);
  - the group's own allow list, `Group.allow`, e.g. `Bash(npm test:*)` and `Bash(cargo test:*)`.
- Any other command a non-editor runs goes to the user as an approval in the group thread (the user picked option C).
- `Group.allow` patterns pass the same `valid_pattern` / `isRefused` checks as saved approvals, so `Bash(rm:*)` and similar can't be added.
- The orchestrator runs like a reader (default mode, no edits, approvals) with the board server and may call `team_ask`. Plan mode refuses MCP tools not marked read-only, and `team_ask` makes members change files, so it can't be marked so (found with the real CLI).
- An agent can be in several groups.
- The model comes from the agent (`agent.model`). That is how cheap and expensive models are picked.

The group thread is a `Chat` with:
- `groupId`;
- `sessions: Record<agentId, string>`, one CLI session per participant;
- items that carry `agentId`, so each reply shows its author.

### A user message

1. The message goes to the orchestrator, or to a member if it starts with `@Member`.
2. The orchestrator turn runs with:
   - the agent's own instructions and memory;
   - a team brief listing each member's name, role, model and whether it edits, plus the round limit;
   - the tool `team_ask`.
3. `team_ask({agent, task})`:
   - Rust checks that the name is a member of this group and counts the call against the round limit.
   - Over the limit, it returns the text "Round limit reached for <name>; finish with what you have." without running a turn.
   - Otherwise it emits `team-ask {request, groupChatId, agentId, task}`. The page runs the member's turn in the group thread through `runAgent`, using that member's group session.
   - The page then replies with `team_reply {request, text}`, the member's final answer. That answer is the tool result.
4. Members get only the task text plus their own group session. The orchestrator passes on what they need, such as the searcher's findings.
5. One turn per member at a time. A second ask to a busy member waits for the first. Asks to different read-only members may run in parallel.

### Stopping and errors

- The group's Stop button stops the orchestrator turn and every running member turn.
- A stopped or failed member turn answers its `team_ask` with "<name> stopped" or the error text.
- When the orchestrator turn ends, open asks are dropped. This mirrors `Access::drop` for approvals.
- On app reload, open asks are answered "stopped", like `approval_reset`.

### UI

- In the Agents view, the list gets a Groups section. A group row shows stacked mascots.
- Group editor:
  - a name;
  - pick the orchestrator (Claude agents only);
  - add members, each with a role and an "Edits files" switch (only one allowed);
  - set the round limit and the project folder.
- Group thread:
  - each message shows its author's mascot and name in that agent's colour;
  - `team_ask` hand-offs render as a quiet line "Orchestrator → Coder: <task>";
  - approvals show as usual, with the member's name.
- Composer: typing `@` lists the group's agents, and a chosen mention renders as a coloured chip.

### Approvals

- Member turns use `claude_permission_args` as any turn does.
- The orchestrator runs like a reader (default mode, no edits, approvals) with the board server and may call `team_ask`. Plan mode refuses MCP tools not marked read-only, and `team_ask` makes members change files, so it can't be marked so (found with the real CLI).
- `team_ask` is added to the orchestrator's `--allowedTools`. Calling it is not risky: what members do is checked in their own turns.

## Builder's calls (after the builder check)

- **Editor mode.** The editor member always runs in `acceptEdits` inside the group, whatever the agent's own mode. `bypassPermissions` would break the anti-goal, and `plan` couldn't edit. If the agent itself is set to `plan`, the group editor shows a warning.
- **Codex members.** Allowed:
  - read-only members run with `--sandbox read-only`, the editor with `workspace-write`;
  - each has its own group session, resumed through `exec resume`.
- **Ask lifecycle.** `team_ask` follows the `approve` path:
  - no page timeout;
  - open asks are dropped when the orchestrator turn ends;
  - on reload they are answered "stopped" via a reset command, like `approval_reset`.
- **Timeout.** Verified on the real CLI (2.1.335): with `"timeout": 86400000` on the server entry, an answer after 75 s arrives. Without it the CLI reports "Command timed out" (fix shipped in 0.2.19).
- **Answer size.** A member's answer to the orchestrator is its last assistant message. It is capped at 8,000 characters with a note "(cut; the full reply is in the thread)", so a long reply doesn't bloat the expensive context.
- **Edit vs read.** While the editor is running, asks to other members wait, so a reviewer never reads half-written files. Read-only members may run in parallel with each other.
- **Round limits.**
  - per member: `maxRounds` (default 3);
  - per group: at most 12 asks per user message;
  - a direct `@Member` message is its own user message, so its counters start fresh.
- **Privacy and state.**
  - group chats are excluded from the agent's own `mainThread`, task list and mood;
  - members never see other threads;
  - agents' instructions and memory are used as they are, and members don't write memory during group turns.
- **Broken groups.** If a member agent is deleted, the group shows a warning and `team_ask` returns "<name> is no longer in this group". Changing an agent's model takes effect on its next group turn.

## Left to the builder

- Agent colours: derive them from the existing mascot colour.
- How hand-off lines and member replies are grouped visually in the thread.
- Exact wording of the team brief given to the orchestrator.

## Related finding

The same 60 s per-request timer applies to the existing `approve` prompt tool. If the user takes more than about a minute to answer a question, the CLI may give up on it. The fix is the same `timeout` field on the `openterm_board` server entry, and it should ship before or with this feature.
