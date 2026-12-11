# Agent loop rules: automations as an agent's own loop

## Intent

People say that the bots built on top of CLI agents are "just wrappers" and that the best
results come from writing your own harness. What the user wants from that is control over
how an agent works step by step: their own stages, their own order, their own rules for
going back and trying again. They do not need a new model runtime: each step may stay a
turn of the `claude` or `codex` CLI, which keeps the Max plan and everything those CLIs
already do well.

OpenTerm already has most of this under another name. Automations (`automations.rs`,
`AutomationsView.tsx`, `AutomationCanvas.tsx`) are a node graph on a canvas with Agent,
Command, Condition and Notify nodes, yes / no / fail branches, `{{prev.output}}` and
`{{name}}` params. This design extends automations so that a flow can be an agent's loop.

## Goals

- An agent can have "Loop rules: none / automation X". With a flow set, every message in
  that agent's thread runs the flow instead of a plain turn.
- A flow can loop: an edge may lead back to an earlier node, with a limit per node.
- An Agent node can continue the conversation of an earlier Agent node, so "fix" remembers
  what "do" did.
- A flow started from a thread asks for approvals in that thread, like a plain turn.
- The thread shows the flow's progress and each agent's answer, and Stop stops the flow.

## Non-goals

- No own model loop on API keys (option 2 from the conversation). The node format must not
  rule it out later: a new executor would be a new node kind or a field on Agent nodes.
- No scripting (option C).
- No change to scheduled runs beyond what loops and the new fields need.
- No sharing of a session between different accounts or between `claude` and `codex`.

## Anti-goals

- OpenTerm must never allow an agent's command on its own judgement. Allowing is the CLI's
  own allow-list matcher or a user click, as today.
- A user's chat message must never become shell code.
- A loop must never run without an end.

## Approaches considered

- A. A form with fixed loop (prompt, tools, limits). Simple, but the order of steps is fixed.
- B. Stages with transitions and limits. Chosen: it is what "own loop rules" means.
- C. The loop as a user script. Most freedom, most work, hardest to keep the approval rule.

What a stage is:

- 1. A turn of the `claude` / `codex` CLI. Chosen: Max plan, reuses `agent_run`, approvals,
  roles. Inside a stage we do not see each tool call.
- 2. Our own loop on the API (`ai.rs`). Full control, token billing, much more work.
- 3. Both, per stage.

Where it lives:

- X. Extend Automations, and let an agent point at a flow. Chosen: one engine, one canvas.
- Y. A separate harness editor in Agents. Duplicates what automations have.

## Design

### 1. Attaching a flow to an agent

- `Agent` (in `agentChat.ts`) gets `loop?: string`, an automation id. The agent drawer gets
  a "Loop rules" picker: "None" plus every automation. It shows a warning when the picked
  automation no longer exists, and then the agent runs plain turns.
- With `loop` set, a message sent in a plain agent thread (not a task thread, not a group
  thread) runs the flow. Task threads, board cards, routines and group turns keep plain
  turns (builder's call whether a later version extends this).
- The flow runs with target Local and cwd = the agent's workspace (the same cwd a plain turn
  would use). The automation's own target is ignored for these runs.

### 2. The message in the flow

- The user's message is available as `{{message}}` in Agent prompts, Condition values and
  Notify text.
- `{{message}}` is never substituted into a Command node. Command nodes get it as the
  environment variable `OPENTERM_MESSAGE` instead. The editor shows a hint when a Command
  contains `{{message}}`, and the run leaves it as literal text.
- On a scheduled or manual run, `{{message}}` is empty and `OPENTERM_MESSAGE` unset.

### 3. Loops

- The `visited` check in `run_host` becomes a count per node. Each node has
  `max_runs` (default 3, range 1–10), shown on the node in the editor.
- When a node would run more times than its `max_runs`, the flow takes that node's "fail"
  branch if it has one; otherwise the run fails with "<node> ran <n> times, its limit".
- The whole run also has a hard cap of 50 node runs, whatever the per-node limits.
- The run record keeps one entry per node run (not one per node), each with its node id
  and run number, so the history shows "Do (2/3)". Old runs still load.
- The canvas allows edges that go back. A flow with no back edge behaves exactly as today.

### 4. Continuing a conversation

- An Agent node gets `continue: bool` (default false). When true, the node resumes the
  session of the most recent Agent node in this run that used the same account and kind.
  If there is none, it starts a new session.
- In the editor, the toggle says which node it would continue when that can be told from
  the graph, and warns when the nearest earlier Agent node uses another account or kind.
- Across messages (the user's choice): each Agent node remembers its last session in this
  thread. On the next message it resumes that session, so the agent keeps the conversation.
  The thread stores a map from node id to its last session (account and session id). An
  Agent node has a toggle "start fresh on every message" (default off) that skips this.
- Order when a node starts: if `continue` is on and an earlier Agent node in this run has a
  session on the same account and kind, resume that; otherwise resume the node's own last
  session from this thread, unless "start fresh" is on; otherwise start a new session.
- A session whose account no longer exists, or that the CLI refuses to resume, is dropped
  and the node starts a new one, as plain turns do today.
- The plain-turn session of the thread (from before the agent had loop rules) is not
  resumed by the flow.

### 5. Approvals and modes

- From a thread: each Agent node runs with the agent's permission mode and allow list, the
  per-turn board server and the `approve` prompt tool, exactly like a plain turn of that
  agent. The node's own `permission` field is ignored. Approval boxes appear in the thread.
- Scheduled and manual runs: unchanged (the node's `permission`, no approvals).
- Command nodes run as written in both cases: the user authored them.
- Agent nodes run without board card tools (`board_take_card` refused, no `<take>`), as in
  group turns.

### 6. The thread

- The user's message is shown as usual. Under it, one quiet line lists the stages as they
  run: "Plan → Do (2/3) → Check", the running one marked.
- Each Agent node's answer appears as an agent item, labelled with the node name. Command
  and Condition results appear folded, opened on click.
- Stop in the thread cancels the whole run. A failed run shows its error as an error item.
- While a flow runs, the composer of that thread is disabled, as for a running turn.
- A flow run from a thread also appears in the automation's run history.

### 7. Memory, mood, tasks

- Agent nodes in a flow run from a thread get the agent's system prompt and memories, and
  the final answer goes through `applyMemory` once, at the end of the run, from the last
  Agent node's answer. Mood and `mainThread` treat the run like one turn.

### 8. Settled details (builder check)

These are the designer's calls, made after a builder read this document.

- Approval context: when the page starts a flow from a thread it passes a snapshot of the
  agent's permission mode, the allow list (agent plus `chat.allow`), the chat id for the
  board server and the attached files. A pattern saved with "Always allow" during a run
  applies from the next message.
- Final answer: the thread's reply is the last Agent node's answer. With no Agent answer,
  it is the last node's output. Ending without an Agent answer is not a failure.
  `applyMemory` reads the final answer.
- Limits: when a node is at its `max_runs`, the flow takes its fail branch. If that branch
  leads to a node that is also at its limit, the run fails there. The 50 node-run cap is per
  run. Flows from a thread run on one host (Local), so the cap is effectively per host too.
- Run record: steps become a list of node runs, each with its node id and run number. Old
  runs load through a serde default that maps the old per-slot entries.
- Sessions: `ask_agent` keeps the `Session` event instead of dropping it. `continue` with no
  earlier session starts a new one. Condition nodes with an agent test never continue a
  session.
- Persistence: the stage line and each answer are stored as thread items like any agent
  item. A run interrupted by a reload or quit is marked stopped when the thread reloads, as
  stale plain turns are today.
- Concurrency: a run uses a snapshot of the graph taken at start. Editing or deleting the
  automation does not affect running runs. Two threads may run the same flow at once, and
  scheduled runs are independent of thread runs.
- Attachments: files attached to the message go to the first Agent node that runs.
- No whole-flow timeout: node timeouts, the 50-run cap and Stop bound a run.

## Constraints

- Existing automations, runs and agents behave exactly as before.
- All repo text in English; UI strings EN and PL.
- UI follows the app's design rules: no gradients, glows or borders, only shadows and tones;
  monochrome icons; glass and flat; light and dark.
- Secrets never reach the UI. The board server stays on 127.0.0.1 with per-turn tokens.

## Left to the builder

- Exact names of fields and commands, file layout, the event shape for thread progress.
- How the stage line looks, within the design rules.
- Whether the run's `max_runs` default lives on the node or on the automation, as long as
  each node shows its limit.
