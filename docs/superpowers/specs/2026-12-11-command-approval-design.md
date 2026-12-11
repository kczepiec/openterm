# Command approval for agents

## Intent

Agents in OpenTerm should be able to run commands and change files, including on servers over
`ssh`, while the user keeps control of anything risky. Read-only work runs on its own; anything else
stops and waits for the user, who sees the exact command with a plain risk label and allows or
denies it. Every decision is logged. This is the feature that makes OpenTerm agents safe to point
at real infrastructure, and the argument for teams.

It also fixes a gap: agent turns run `claude -p`, where nobody can answer a permission prompt, so in
`default` mode the CLI silently denies every command. Today an agent can only run commands in
`acceptEdits` (edits only) or `bypassPermissions` (no control at all).

## Goals

- Claude agents in chat threads and task threads (including board cards and routines) ask before
  any tool use that is not on the allow list.
- Read-only commands (`ls`, `cat`, `git status`, `grep`, …) run without asking.
- The question shows in the thread as a box: the command (or file and change), the working folder,
  a risk label, and three answers: **Allow once**, **Always allow for this agent**, **Deny** (with an
  optional reason the agent sees).
- The thread and the agent show as waiting while a question is open; the app notifies the user if
  the window is not in front.
- Each decision goes to an append-only audit log, which the user can read per agent.
- Per-agent rules: the user can see and remove the patterns they allowed with "Always allow".

## Non-goals

- Codex: `codex exec` has no way to ask for permission, only a sandbox. Codex agents keep their
  sandbox modes; the mode picker says approvals are Claude-only.
- Background agent tasks (`agent_tasks.rs`) and automation agent steps: no chat to ask in. They keep
  their current modes.
- Approval from the phone, Slack or Telegram. Later.
- Sharing rules or the log between machines or users.

## Anti-goals

- OpenTerm must never allow something on its own judgement. Our risk classifier only writes labels;
  allowing is done by Claude's own pattern matcher (allow list) or by the user. A classifier bug
  may mislabel a command, never let it through.
- A question that nobody answers must not hang the CLI forever after the user has stopped the turn.
- No secrets in the log beyond what the command itself contains; never log vault values.

## Approaches

1. **OpenTerm decides everything** through `--permission-prompt-tool`: OpenTerm parses each command
   and auto-allows safe ones. Full control, but we would have to parse compound commands
   (`ls; rm -rf ~`, `cat $(curl …)`) correctly ourselves, and a parsing bug is a hole.
2. **A `PermissionRequest` hook** that calls a helper which asks OpenTerm. Same result as 1 with an
   extra helper binary and settings file to keep working.
3. **Hybrid (chosen).** Read-only commands go to `--allowedTools` as Claude permission patterns
   (`Bash(git status:*)`), so Claude's own matcher, which handles compound commands, redirects and
   substitutions, decides what runs freely. Everything else reaches OpenTerm through
   `--permission-prompt-tool`, which only labels the risk and asks the user. Chosen by the user:
   the hard, security-sensitive part stays with the tool built for it, and our mistakes cannot let
   anything through.

## Design

### Which runs get it

Claude chat and task threads in modes `default` and `acceptEdits`. `plan` stays read-only and
needs no prompt tool. `bypassPermissions` stays as it is (the user chose no control).

In `acceptEdits`, Claude allows file edits on its own; commands still come to the user. In
`default`, edits come to the user too.

### Wiring (Rust)

- The per-turn `openterm_board` MCP server (`board_mcp.rs`) gains a tool `approve`. Each Claude
  turn that gets the board server also gets
  `--permission-prompt-tool mcp__openterm_board__approve`.
- `approve` receives `{tool_name, input, tool_use_id}` from Claude. It sends a `board-tool` style
  event to the page (`approval-request`, with request id, agent id, chat id, tool, input, risk) and
  waits for the page's answer **with no timeout**. The pending entry is dropped and answered
  `deny` ("Stopped") when the turn ends or is stopped, so the CLI never waits on a dead turn.
- The answer is one text block, `{"behavior":"allow","updatedInput":<input>}` or
  `{"behavior":"deny","message":"…"}`, with no `structuredContent` (Claude rejects other shapes).
- `approve` is a tool on the board server, which is already on `--allowedTools`; Claude must not ask
  permission for the prompt tool itself.
- The allow list passed to `--allowedTools`: the built-in read-only set plus the agent's own
  patterns. Attached MCP servers are **no longer allowed wholesale** (decided by the user): only
  their read-only tools are on the list, everything else asks like a command.
  - OpenTerm's own server (`mcp.rs`): a fixed list of its read-only tools, e.g. `terminal_list`,
    `terminal_read`, `ssh_list`, `files_list`, `files_read`, `monitor_status`, `history_search`,
    `proxmox_list`, `proxmox_tasks`, `automation_list`, `automation_runs`, `docker_list`,
    `docker_logs`, `git_status`, `ports_list`, `system_info`, `brew_installed`, `brew_search`.
  - Other servers: no tool is known to be read-only up front, so each asks the first time; "Always
    allow" saves that one tool (`mcp__<server>__<tool>`), never the whole server.
  - The approval box for an MCP tool shows the server, the tool and its arguments; the risk
    classifier treats `exec`, `terminal_run`, `terminal_send`, `files_write`, `ssh_*` and
    `proxmox_guest_action` like the matching shell commands.

### Built-in read-only set (builder may extend)

`Read`, `Glob`, `Grep`, `LS`, `WebSearch`, and Bash patterns for: `ls`, `pwd`, `cat`, `head`, `tail`,
`wc`, `file`, `stat`, `du`, `df`, `which`, `echo`, `grep`, `rg`, `find` (without `-exec`/`-delete`
is not expressible as a pattern, so `find` is left out), `git status`, `git diff`, `git log`,
`git show`, `git branch`, `ps`, `uptime`, `whoami`, `uname`, `date`, `env` is left out (prints
secrets). Anything over `ssh` always asks, since the remote command is opaque to the matcher.

### Risk labels

A small classifier in Rust (`approval_risk.rs`), pure function of tool name and input, with unit
tests. It returns a level (`low`, `medium`, `high`) and short reasons, for example:

- `high`: `rm`, `rmdir`, `dd`, `mkfs`, `shutdown`, `reboot`, `kill`, `chmod -R`, `chown -R`,
  `git push --force`, `git reset --hard`, `DROP`/`TRUNCATE`, `sudo`, `curl … | sh`, writes outside
  the project folder.
- `medium`: `systemctl`/`service` actions, package installs, `git push`, `docker` actions,
  `ssh <host> …` (with the host named; a saved SSH connection marked production, if that flag exists,
  raises it to `high`).
- `low`: everything else.

Labels are shown, never acted on.

### The question in the thread (page)

A new chat item `{role:"approval", request, tool, input, cwd, risk, reasons, state, reason?}` where
`state` is `pending | allowed | always | denied | stopped`. It renders like the board card boxes
(`BoardChat.tsx` style: tones and shadows, no borders or glows):

```
 Run a command                                    HIGH · deletes files
 ┌──────────────────────────────────────────────┐
 │ rm -rf build/ && ssh prod-1 'systemctl restart api' │
 └──────────────────────────────────────────────┘
 in ~/Projects/api · ssh to prod-1
 [ Deny ]   [ Always allow `rm` for this agent ]   [ Allow once ]
```

For `Edit`/`Write` the box shows the file path and the diff (old and new strings), trimmed with a
"show all" toggle.

Keys while the box is focused: Enter allows once, Esc denies.

"Always allow" proposes a pattern the user can edit before saving: for Bash the first word, or the
first two for `git`, `docker`, `systemctl`, `npm`, `kubectl` (`Bash(git push:*)`); for edits the tool
name (`Edit`). Patterns save on the agent (`agent.allow: string[]`) and apply from the next tool
call within this turn too (the page also answers `allow` for matching requests still pending).

A thread with a pending approval counts as waiting: `threadStatus` and the agent mood show it, the
board card shows "waiting", and if the window is not focused a system notification says which
agent is waiting.

### Audit log

Append-only JSON lines at `<app data dir>/agent-audit.jsonl`, written by Rust: time, agent id and
name, chat id, tool, input (commands and paths; edit bodies trimmed to 2 KB), risk, decision,
who decided (`user`, `allow-list` is not logged since Claude never asks for those), reason.
Readable in the agent's settings as a list (newest first, filter by decision). No deletion from the
UI. Rotate at 10 MB to `agent-audit.1.jsonl`.

### Agent settings

A "Permissions" section per agent: its mode, the saved "Always allow" patterns with remove, a link
to its audit log. The mode picker gets a one-line explanation of each mode, and "Codex: sandbox only,
no approvals" for Codex agents.

## Calls made by the designer (check these)

- **Threads without an agent** (plain chats) get the board server and approvals too, so they are no
  longer silently denied in `default` mode. Their "Always allow" patterns live on the chat
  (`chat.allow`), not on an agent.
- **No "Always allow" for `high` risk or for `ssh`.** Those show only Allow once and Deny. For other
  commands "Always allow" proposes the narrowest useful pattern (command plus subcommand), which the
  user can edit before saving; patterns that end up as a bare `Bash(rm:*)`, `Bash(sudo:*)` or
  `Bash(ssh:*)` are refused.
- **Pending boxes after a reload or restart** are marked `stopped` on load. The turn is gone, so the
  CLI already got a deny.
- **Patterns reach the CLI** through a new `AgentReq` field (`allow: Vec<String>`) sent with each turn
  and validated in Rust (only `Bash(...)`, `Edit`, `Write`, `MultiEdit`, `NotebookEdit` shapes).

- **Unattended runs** (routines, board cards taken automatically) wait for the user with no time
  limit, notify the user, and free the agent's task slot while they wait, so other cards can run.
  A waiting thread takes its slot back when the user answers; if no slot is free then, it waits
  for one.

## Left to the builder

- Exact component split and names, CSS, locale strings (PL and EN).
- How the pending map in `board_mcp.rs` is cleared when a turn ends (the `Access` drop is the natural
  place).
- Exact read-only list beyond the one above, if a command is clearly read-only.
- Notification wording.
- Tests: classifier unit tests in Rust; a dev-preview mock (`devMock.ts`) for the approval event so
  the box can be checked in the browser; one real `claude -p` run against a stub server to check
  that a denied command is not run and an allowed one is.
