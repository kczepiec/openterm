# Agent harnesses and agent prompts: comparison with OpenTerm

Date: 2026-12-11. Scope: open-source agent loops and published agent instructions, compared with
OpenTerm's loop rules (`automations.rs`, `providers.rs`, `board_mcp.rs`, `agentChat.ts`) and
`systemPrompt()`. Star counts are from `gh` on this date. Full research notes with the source
paths that were read are kept outside the repo (side-session notes, `harness-research-brief.md`).

License rule: we learn from all of these and copy code only from permissive licenses (MIT,
Apache-2.0, CC0), with attribution where required. Learn-only sources are marked.

## 1. Harness bases

| Repo | Stars | License | What it does well | Worth borrowing for OpenTerm |
|---|---|---|---|---|
| anomalyco/opencode (was sst/opencode) | 232k | MIT | Wildcard permission rules per action; compaction that reserves part of the window | Rule shape for allow-lists (we already have one) |
| openai/codex | 138k | Apache-2.0 | Approval policy and sandbox mode as two separate axes; stream retries with backoff; handoff-style compaction prompt; AGENTS.md read from git root to cwd | Handoff summary between nodes; retry with backoff |
| google-gemini/gemini-cli | 110k | Apache-2.0 | Retry (10 attempts); ALLOW / DENY / ASK_USER policy engine; three-layer loop detection (same tool call 5x, repeated content 10x, LLM check after 30 turns) | Loop detection layers |
| cline/cline | 72k | Apache-2.0 | Identical tool call: warn at 3, stop at 5; consecutive-mistake limit; checkpoints | Soft/hard thresholds for stuck runs |
| aaif-goose/goose (was block/goose) | 58k | Apache-2.0 | `max_turns`; retry config with shell `success_checks` and an `on_failure` command; tool repetition monitor | Shell checks as an external verifier (our Command + Condition already allow this) |
| Aider-AI/aider | 50k | Apache-2.0 | Up to 3 "reflections" that feed lint/test failures back; git as undo. Last push 2026-05 | Bounded reflection loop |
| langchain-ai/langgraph | 46k | MIT | Per-node `RetryPolicy` (3 attempts, exponential with jitter); checkpointer per step with resume and fork; `recursion_limit` | Per-node retry policy; per-step state |
| huggingface/smolagents | 31k | Apache-2.0 | `max_steps`; `final_answer_checks` can reject an answer | Validators on the final answer |
| SWE-agent/SWE-agent | 21k | MIT | Exits on cost, time, context, timeouts; requery up to 3x on format errors; review-on-submit checklist; autosubmit of `git diff` on failure | Distinct exit statuses; salvage on failure |
| SWE-agent/mini-swe-agent | 10.5k | MIT | ~100-line loop; step, cost (3 USD) and wall-time limits checked before every model call; trajectory saved each step | Budgets checked before each node, outside the model |
| anthropics/claude-agent-sdk-python | 8.8k | MIT | Drives the `claude` CLI with `stream-json`, same as OpenTerm; exposes `--max-turns`, `--max-budget-usd`, `--fallback-model`, `--fork-session` | Closest template for our Agent node |
| OpenHands/software-agent-sdk | 1.5k | MIT | Best stuck detector (repeated action/observation, repeated error, monologue, A/B alternation; one nudge, then stop); confirmation policies with risk analysis; LLM condenser; a "goal judge" that treats "claimed but unverified" as not done | Stuck detection; verifier node idea |
| nightly-labs/openbot | 16k | custom (NOASSERTION); OpenBot is PolyForm Noncommercial | Study only | Nothing copied |

Repos not inspected in source: Kilo-Org/kilocode (28k, MIT), continuedev/continue (37k,
Apache-2.0), RooCodeInc/Roo-Code (24k, Apache-2.0, archived).

**Conclusion on a base.** None of these should replace OpenTerm's engine. Every top harness owns
the model loop; OpenTerm deliberately delegates the inner loop to the `claude` / `codex` CLIs
(Max plan, their tool use, their allow-list matcher) and owns the outer loop. The closest
reference for that split is claude-agent-sdk-python (inner loop) plus LangGraph (outer graph,
per-node retry, checkpoints). What OpenTerm lacks is not a base but a few harness mechanisms
that all good loops share: hard budgets, retries, stuck detection, typed exits and verification.

## 2. Agent instructions

| Source | Stars | License | What makes it effective |
|---|---|---|---|
| agentsmd/agents.md (AGENTS.md convention) | 26k | MIT | Plain Markdown for agents: runnable build/test commands, where CI is, "all tests must pass". Codex concatenates every AGENTS.md from git root to cwd |
| Codex CLI prompt (`codex-rs/core/*_prompt.md`) | in openai/codex | Apache-2.0 | Short (~1.2k words). Hard git rules (never revert others' changes, no destructive commands unless asked, stop and ask on unexpected changes); plan tool only for multi-step work; final-message style rules |
| mini-swe-agent `config/mini.yaml` | in repo | MIT | One-line system prompt; numbered workflow (analyse, reproduce, edit, rerun, edge cases, submit); explicit submit sentinel; says each command runs in a fresh shell |
| SWE-agent `config/default.yaml` | in repo | MIT | Task in XML tags; minimal changes; review-on-submit: first submit returns a checklist (rerun repro, remove scratch files, show diff), second submit finalizes |
| Cline system prompt (`act.ts`) | in repo | Apache-2.0 | Gather context first, follow conventions, use only libraries present, state assumptions, batch independent tool calls, verify edited files at the end |
| Anthropic: Building effective agents; Effective context engineering; Writing tools for agents; Claude Code best practices; prompting best practices | docs | no open license (learn-only) | Start simple; evaluator-optimizer pattern; smallest high-signal context; notes files for long work; give the agent a check to run; keep instruction files short; avoid hardcoding to pass tests; read before answering |
| PatrickJS/awesome-cursorrules | 41k | CC0-1.0 | Uneven quality; useful as stack-specific do/don't lists |
| x1xhlol/system-prompts-and-models-of-ai-tools | 145k | GPL-3.0 over leaked vendor text | Learn-only. Not used |

Shared traits of the good ones: short; a numbered workflow; an explicit definition of done
with a verification step; explicit stop / ask conditions; rules for destructive actions; a
fixed shape for the final message; facts kept in files, not in the prompt.

## 3. OpenTerm today

Loop (outer, `run_host`): graph walk; per-node `max_runs` (default 3, 1–10) with fail branch;
hard cap of 50 node visits; per-node timeout (default 1800 s); Stop cancels; sessions resumed
per node per thread (`pick_session`), one fresh retry when the CLI no longer knows a session;
`{{message}}` never reaches a shell (env `OPENTERM_MESSAGE` instead).

Approvals: only Claude's allow-list matcher or a user click (`--permission-prompt-tool
mcp__openterm_board__approve`); Codex mapped to sandbox modes.

Prompt (`systemPrompt()`): identity, user instructions, skills list, memories with
`<remember>`/`<forget>`, board how-to with tag fallback. Team lead gets `teamBrief`.

## 4. Gaps

1. No retry on transient failures. An overloaded API, a network drop or a 429 fails the node
   (only "session missing" is retried). Every top harness retries with backoff.
2. No cost or turn budget per run. `Done.cost_usd` is parsed but never summed; Claude's
   `--max-turns` / `--max-budget-usd` are not used. The only bounds are 50 visits and time.
3. No stuck detection. A Do → Check → Do loop that produces the same output each time runs to
   its `max_runs` limit.
4. Exits are untyped: a node is ok or failed. A Condition cannot tell timeout from limit from
   error, and `is_error` results (e.g. max turns hit) look like any other error.
5. Agent Condition parses YES/NO from the first or last word (`yes_no`). Claude's
   `--json-schema` gives a validated verdict and a reason.
6. Only `{{prev.output}}` (last 16 KB) passes data between nodes. `{{node.<name>.output}}` was
   planned in the canvas plan but is not implemented. No handoff summary format.
7. No verifier pattern out of the box: nothing in the prompt or templates says what "done"
   means or asks the agent to run a check before it answers.
8. `systemPrompt()` has no working rules: no definition of done, no verification step, no
   "ask before destructive actions", no final-message shape, no AGENTS.md / CLAUDE.md hint.
   (The CLIs add their own base prompts, so this layer only needs OpenTerm-specific rules.)
9. Read-only allow-list (`approval::base_allow`) has entries that can write:
   `git diff --output=<file>` and `git log --output=<file>` write files, and `git branch:*`
   also allows `git branch -D`. (`cat` reads any file the user can read, but so does the
   allowed `Read` tool, so it adds nothing new.)

## 5. Proposed improvements (ranked by benefit / cost)

| # | Improvement | Benefit | Cost | Notes |
|---|---|---|---|---|
| 1 | Tighten `base_allow`: drop `git branch` (or allow only `git branch --list`/`--show-current`), and guard `git diff`/`git log` against `--output` | Closes a hole in the never-allow-on-own-judgement rule | S | Needs a check of how Claude's matcher treats extra flags; may need deny rules (`--disallowedTools "Bash(git diff --output:*)"`) |
| 2 | Retry transient errors in `ask_agent`: up to 3 attempts, exponential backoff with jitter (e.g. 2 s, 8 s, 30 s), only for overloaded / 429 / 5xx / network; never for budget, permission, content or user stop. Resume the same session on retry | Fewer failed flows for reasons outside the task | S | Pattern from LangGraph RetryPolicy and mini-swe-agent; our own code |
| 3 | Run budget: sum `cost_usd` and turns per run; optional per-agent "max cost per message" (Claude `--max-budget-usd` per node, checked again before each node); optional per-node `max_turns` | Loops have a money end, not only a step end | S–M | Codex reports no cost; for Codex only turns/time apply |
| 4 | Stuck detection in `run_host`: when a node's output (normalised hash) equals its previous run's output, or the git diff of cwd did not change between two runs of the same node, take its fail branch with "no progress" | Ends useless loops early, saves quota | S | Simplified OpenHands / Cline idea, our own code |
| 5 | Typed exits: `ok`, `failed`, `timeout`, `limit`, `no_progress`, `budget`, `cancelled`, stored on the step and exposed to Conditions (new test "previous step ended with …") | Flows can react differently to a timeout and a real failure | M | Touches Condition editor (EN/PL) |
| 6 | Agent Condition with `--json-schema` (`{"verdict": boolean, "reason": string}`) on Claude; keep `yes_no` for Codex | Reliable branching, reason shown in the thread | S | Codex `--output-schema` could follow |
| 7 | Working rules in `systemPrompt()`: short block on definition of done, run the project's check before saying done, say what was not verified, ask before destructive or irreversible actions, read AGENTS.md / CLAUDE.md in the workspace, final answer shape (result first, then what is left) | Better answers in every thread, at no runtime cost | S | Written in our own words; adds ~120 words per turn |
| 8 | `{{node.<name>.output}}` and a "handoff" output: when a flow node ends, the next Agent node can get a summary block (goal, done, decisions, open items) instead of the raw last 16 KB | Better context between stages | M | Optional prompt template in the Agent node |
| 9 | Flow templates: "Do → Check (tests) → Fix" with a Command check node, and "Plan → Do → Review" with a read-only reviewer Agent node (evaluator-optimizer) | Users get a good harness without building one | M | Ships as built-in automations the user can copy |
| 10 | Salvage on failure: when a thread flow fails, show `git diff --stat` of cwd in the error item | User sees what was changed before the failure | S | Read-only command run by OpenTerm, not by the agent |

Not proposed: replacing the engine with any of the repos above; an own model loop on API keys
(non-goal of the loop-rules spec); LLM-based loop detection (costs a model call per check);
copying any prompt text from leaked or unlicensed collections.

Suggested first batch: 1, 2, 4, 6, 7 (all small, independent, testable with `cargo test --lib`
and `npm test`). Then 3 and 5, then 8–10.

## 6. Done in batch 1 (branch `harness-research`)

- **1. Allow-list:** `git branch` is allowed only as `git branch` and
  `git branch --show-current`. Asking turns pass
  `--settings {"permissions":{"ask":[...]}}` with `git diff|log|show *--output*`, so those
  forms go to the user even though their prefix is allowed (`approval::ASK_ALWAYS`).
- **2. Retries:** `ask_retrying` in `automations.rs` wraps every flow agent turn (Agent nodes
  and agent Conditions). Passing errors (overloaded, 5xx, 429 rate-limit errors, network)
  are tried again after 5 s and 20 s, three tries in all. Usage limits, refused sessions,
  timeouts and Stop are not retried, and Stop ends the wait.
- **4. No progress:** `run_host` ends the run with "no progress" when an Agent node gives
  the same answer as its previous run, or a failed Command gives the same non-empty output
  as before. Spacing differences are ignored. A silent failed check, such as `test -f`, never
  counts.
- **6. Verdicts:** agent Conditions pass `--json-schema` (`VERDICT_SCHEMA`: verdict and
  reason). `parse_claude` takes `structured_output` as the result. Codex and older CLIs fall
  back to YES/NO in the text. Checked live with `claude -p --permission-mode plan`.
- **7. Working rules:** `WORK_RULES` (`src/components/agentPrompt.ts`, about 110 words)
  sits right after the agent's identity in `systemPrompt()`, before the user's own
  instructions, so those instructions win where they differ.

Tests: `cargo test --lib` 132 passed, `npm test` 75 passed, `tsc` clean.

## 7. Batch 2: tokens, cost and secure code

Finding: Claude CLI's `--system-prompt-snapshot` is `on` by default. It records the system
prompt on a conversation's first request and resends that record on every resume. Because of
this, OpenTerm's appended prompt (memories, board cards) was frozen in resumed threads.

- **A. Stable but current prompt:** turns that append OpenTerm's prompt pass
  `--system-prompt-snapshot off` and `--exclude-dynamic-system-prompt-sections`. The prompt
  is fresh on every turn, and the per-machine sections (git status, cwd) no longer break the
  cache. The open board cards left the system prompt. A plain thread turn sends them in an
  `<openterm_board>` block of the message, on the first turn and when they changed
  (`boardUpdate`, `chat.boardSent`). Team and flow turns call `board_list`.
- **B. Memory cap:** only the 30 newest memories go into the system prompt
  (`memoryBlock`). Before, the cap was 256 × 500 characters, about 30k tokens per turn. The
  rest are found with the new `memory_search` tool of `openterm_board`, which is read-only
  and always allowed.
- **C. Cheap Conditions:** agent Conditions on Claude run on `haiku` with
  `--fallback-model sonnet`.
- **G. Secure code:** `WORK_RULES` gained a "Secure code" block: no secrets in code, logs or
  commits; untrusted input is validated, parameterized and never built into shell commands;
  no weakened checks; small changes with tests; new dependencies only with a reason.
- **H. Restricted judgements:** agent Conditions pass `--restricted --strict-mcp-config
  --tools Read,Glob,Grep`. They get no shell and no settings, hooks or MCP servers from the
  repo, and no other tool definitions. A live check of one Condition cost USD 0.13 with
  every tool loaded and USD 0.03 with the three read tools.

Every new flag is used only when `claude --help` lists it (`claude_turn_flags`, help cached
per binary), so an older CLI keeps working.

Tests: `cargo test --lib` 133 passed, `npm test` 82 passed, `tsc` clean.
