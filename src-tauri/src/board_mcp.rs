//! Board tools for agent runs: a small MCP server (Streamable HTTP, JSON responses) on 127.0.0.1 at a
//! random port. It is separate from the user's built-in MCP server and always on, but it answers only
//! tokens handed to a running agent turn: each turn gets its own token, which names the agent and the
//! chat and is dropped when the turn ends. The board lives in the page, so every tool call goes to the
//! page as a `board-tool` event and waits for its answer (`board_tool_reply`).

use axum::{extract::State, http::{HeaderMap, StatusCode}, response::{IntoResponse, Response}, routing::post, Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::oneshot;

/// The server's name in the agent's MCP config; tools show up as `mcp__openterm_board__*`.
pub const NAME: &str = "openterm_board";

#[derive(Default)]
pub struct BoardMcpState {
    port: Mutex<Option<u16>>,
    runs: Mutex<HashMap<String, BoardRun>>,
    pending: Mutex<HashMap<String, oneshot::Sender<Result<String, String>>>>,
    /// Open approval questions by request id.
    approvals: Mutex<HashMap<String, Pending>>,
    /// Open `team_ask` questions by request id.
    asks: Mutex<HashMap<String, PendingAsk>>,
    /// Asks made so far this turn: token -> member id -> count.
    rounds: Mutex<HashMap<String, HashMap<String, u32>>>,
}

/// A `team_ask` waiting for a member's reply; `tx` gets the reply text.
pub struct PendingAsk {
    token: String,
    tx: oneshot::Sender<String>,
}

/// All asks one orchestrator turn may make, whatever the members.
const TEAM_MAX_ASKS: u32 = 12;
/// Longest reply handed back to the orchestrator, in characters.
const ANSWER_MAX_CHARS: usize = 8_000;

/// The user's answer to an approval question: decision, reason, the "Always allow" patterns saved,
/// and for an `AskUserQuestion` the checked answers (question text -> answer).
#[derive(Default)]
struct Answer {
    decision: String,
    reason: Option<String>,
    patterns: Vec<String>,
    answers: Option<Map<String, Value>>,
}

impl Answer {
    fn stopped() -> Self {
        Answer { decision: "stopped".into(), ..Default::default() }
    }
}

/// Claude Code's built-in question tool: it reaches the permission prompt, which answers it.
const ASK_TOOL: &str = "AskUserQuestion";
/// Longest answer to one question, in characters.
const ASK_ANSWER_MAX: usize = 2_000;

/// An approval question waiting for the user; `tx` gets the answer.
pub struct Pending {
    token: String,
    chat_id: String,
    /// The tool the question is about: a saved pattern only becomes a session rule for this tool.
    tool: String,
    /// The request's input: an `AskUserQuestion`'s answers are checked against its questions.
    input: Value,
    tx: oneshot::Sender<Answer>,
}

/// Who a turn's token speaks for.
#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct BoardRun {
    /// Empty for a chat with no agent: it gets approvals, not the board tools.
    pub agent_id: String,
    pub chat_id: String,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Set for a team's orchestrator: the members it may ask.
    #[serde(default)]
    pub team: Option<Team>,
    /// A turn in a group thread; set by the backend from the turn's team role, never by the page.
    #[serde(skip)]
    pub group: bool,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Team {
    pub members: Vec<TeamMember>,
    pub max_rounds: u32,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TeamMember {
    pub agent_id: String,
    pub name: String,
}

pub fn init(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Ok(listener) = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await else { return };
        let Ok(addr) = listener.local_addr() else { return };
        *app.state::<BoardMcpState>().port.lock().unwrap() = Some(addr.port());
        let router = Router::new().route("/board", post(handle)).with_state(app.clone());
        let _ = axum::serve(listener, router).await;
    });
}

/// A turn's access to the board: its URL and token, given up when dropped.
pub struct Access {
    app: AppHandle,
    pub url: String,
    pub token: String,
}

impl Drop for Access {
    fn drop(&mut self) {
        let st = self.app.state::<BoardMcpState>();
        st.runs.lock().unwrap().remove(&self.token);
        // questions this turn left open are answered for it: the CLI is gone
        let mut map = st.approvals.lock().unwrap();
        let chats: HashMap<String, String> = map.iter().filter(|(_, p)| p.token == self.token).map(|(r, p)| (r.clone(), p.chat_id.clone())).collect();
        for request in drop_pending_for(&self.token, &mut map) {
            let _ = self.app.emit("approval-closed", json!({ "request": request, "chatId": chats.get(&request) }));
        }
        drop(map);
        drop_asks_for(&self.token, &mut st.asks.lock().unwrap());
        st.rounds.lock().unwrap().remove(&self.token);
    }
}

pub fn register(app: &AppHandle, run: BoardRun) -> Option<Access> {
    let st = app.state::<BoardMcpState>();
    let port = (*st.port.lock().unwrap())?;
    let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    st.runs.lock().unwrap().insert(token.clone(), run);
    Some(Access { app: app.clone(), url: format!("http://127.0.0.1:{port}/board"), token })
}

/// Removes the questions of one turn and answers each "stopped"; returns their request ids.
fn drop_pending_for(token: &str, map: &mut HashMap<String, Pending>) -> Vec<String> {
    let ids: Vec<String> = map.iter().filter(|(_, p)| p.token == token).map(|(r, _)| r.clone()).collect();
    for id in &ids {
        if let Some(p) = map.remove(id) {
            let _ = p.tx.send(Answer::stopped());
        }
    }
    ids
}

/// Answers every open question with "stopped": the page that would answer them is gone.
fn drop_all(map: &mut HashMap<String, Pending>) -> Vec<String> {
    let ids: Vec<String> = map.keys().cloned().collect();
    for id in &ids {
        if let Some(p) = map.remove(id) {
            let _ = p.tx.send(Answer::stopped());
        }
    }
    ids
}

/// Removes the asks of one turn and answers each "stopped"; returns their request ids.
fn drop_asks_for(token: &str, map: &mut HashMap<String, PendingAsk>) -> Vec<String> {
    let ids: Vec<String> = map.iter().filter(|(_, p)| p.token == token).map(|(r, _)| r.clone()).collect();
    for id in &ids {
        if let Some(p) = map.remove(id) {
            let _ = p.tx.send("stopped".into());
        }
    }
    ids
}

/// Counts one ask of a member; `Err` is the text the orchestrator gets when a limit is reached.
fn count_round(rounds: &mut HashMap<String, u32>, agent_id: &str, max_rounds: u32) -> Result<(), String> {
    if rounds.get(agent_id).copied().unwrap_or(0) >= max_rounds {
        return Err("Round limit reached for this member; finish with what you have.".into());
    }
    if rounds.values().sum::<u32>() >= TEAM_MAX_ASKS {
        return Err(format!("The team has used its {TEAM_MAX_ASKS} asks for this message; finish with what you have."));
    }
    *rounds.entry(agent_id.to_string()).or_insert(0) += 1;
    Ok(())
}

/// A member's reply as the orchestrator reads it: long ones are cut.
fn cut_answer(text: &str) -> String {
    if text.chars().count() <= ANSWER_MAX_CHARS {
        return text.to_string();
    }
    let head: String = text.chars().take(ANSWER_MAX_CHARS).collect();
    format!("{head}\n\n(cut; the full reply is in the thread)")
}

/// Logs a decision exactly once, as "stopped" if the wait never finished (the CLI dropped the call).
struct LogOnDrop<F: FnOnce(&str)>(Option<F>);

impl<F: FnOnce(&str)> LogOnDrop<F> {
    fn new(f: F) -> Self {
        Self(Some(f))
    }
    fn finish(&mut self, decision: &str) {
        if let Some(f) = self.0.take() {
            f(decision);
        }
    }
}

impl<F: FnOnce(&str)> Drop for LogOnDrop<F> {
    fn drop(&mut self) {
        self.finish("stopped");
    }
}

/// The board tools an agent may call without asking; never `approve`, which only the CLI calls.
pub fn allowed_tools() -> Vec<String> {
    ["board_list", "board_add_card", "board_take_card", "board_move_card", "memory_search", "agent_propose"].iter().map(|t| format!("mcp__{NAME}__{t}")).collect()
}

/// A saved "Always allow" pattern as a Claude Code permission rule, or None when OpenTerm would not
/// save it (`approval::valid_pattern`): then nothing is widened.
fn pattern_rule(p: &str) -> Option<Value> {
    if !crate::approval::valid_pattern(p) {
        return None;
    }
    Some(match p.strip_prefix("Bash(").and_then(|r| r.strip_suffix(')')) {
        Some(content) => json!({ "toolName": "Bash", "ruleContent": content }),
        None => json!({ "toolName": p }),
    })
}

/// Most patterns one answer may save: one per part of a compound command.
const MAX_PATTERNS: usize = 16;

/// The patterns sent with an answer, kept only when every one is valid and its rule is for the tool
/// the question is about (an answer to a Write question can't add a Bash rule); otherwise none.
fn patterns_for(tool: &str, patterns: Vec<String>) -> Vec<String> {
    let fits = |p: &String| pattern_rule(p).is_some_and(|r| r["toolName"] == tool);
    if patterns.len() > MAX_PATTERNS || !patterns.iter().all(fits) {
        return vec![];
    }
    let mut out: Vec<String> = vec![];
    for p in patterns {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// The prompt tool's answer as Claude reads it: one JSON text, the input passed back unchanged.
/// "always" with valid patterns also adds them as session rules, so Claude's own matcher applies them
/// for the rest of the turn (later turns get them through `--allowedTools`). One invalid pattern and
/// none is added: a plain allow.
fn approve_answer(decision: &str, input: &Value, reason: Option<&str>, patterns: &[String]) -> String {
    let rules: Option<Vec<Value>> = patterns.iter().map(|p| pattern_rule(p)).collect();
    let v = match decision {
        "always" => match rules.filter(|r| !r.is_empty()) {
            Some(rules) => json!({ "behavior": "allow", "updatedInput": input, "updatedPermissions": [
                { "type": "addRules", "rules": rules, "behavior": "allow", "destination": "session" }
            ] }),
            None => json!({ "behavior": "allow", "updatedInput": input }),
        },
        "allowed" => json!({ "behavior": "allow", "updatedInput": input }),
        "stopped" => json!({ "behavior": "deny", "message": "Stopped." }),
        _ => json!({ "behavior": "deny", "message": match reason.map(str::trim).filter(|r| !r.is_empty()) {
            Some(r) => format!("The user denied this: {r}"),
            None => "The user denied this.".into(),
        } }),
    };
    v.to_string()
}

/// The answers to an `AskUserQuestion`, kept only when they answer exactly its questions (keys are
/// the question texts) with strings of at most `ASK_ANSWER_MAX` characters.
fn ask_answers(input: &Value, answers: Option<Value>) -> Option<Map<String, Value>> {
    let Value::Object(answers) = answers? else { return None };
    let questions: std::collections::HashSet<&str> = input.get("questions")?.as_array()?.iter().map(|q| q.get("question").and_then(|v| v.as_str())).collect::<Option<_>>()?;
    let keys: std::collections::HashSet<&str> = answers.keys().map(String::as_str).collect();
    let fits = |v: &Value| v.as_str().is_some_and(|s| s.chars().count() <= ASK_ANSWER_MAX);
    (!questions.is_empty() && keys == questions && answers.values().all(fits)).then_some(answers)
}

/// The prompt tool's answer to an `AskUserQuestion`: allow with the user's answers added to the
/// input, or deny when there are none (stopped, or nothing valid came back).
fn ask_answer(input: &Value, answers: Option<&Map<String, Value>>, stopped: bool) -> String {
    let v = match (answers, input) {
        (Some(a), Value::Object(o)) if !stopped => {
            let mut o = o.clone();
            o.insert("answers".into(), Value::Object(a.clone()));
            json!({ "behavior": "allow", "updatedInput": o })
        }
        _ => json!({ "behavior": "deny", "message": if stopped { "Stopped." } else { "No answer." } }),
    };
    v.to_string()
}

/// The answers as the audit log keeps them: one line per question, long text cut.
fn ask_summary(answers: &Map<String, Value>) -> String {
    let cut = |s: &str, n: usize| if s.chars().count() > n { format!("{}…", s.chars().take(n).collect::<String>()) } else { s.to_string() };
    answers.iter().map(|(q, a)| format!("{} = {}", cut(q, 120), cut(a.as_str().unwrap_or(""), 200))).collect::<Vec<_>>().join("\n")
}

/// The user's answer to an `approval-request`: allowed, always, denied or answered. `patterns` are the
/// "Always allow" patterns the page saved; they are checked again here and in `approve_answer`.
/// `answers` only count for an `AskUserQuestion` request and are checked against its questions.
#[tauri::command]
pub fn approval_reply(app: AppHandle, request: String, decision: String, reason: Option<String>, patterns: Option<Vec<String>>, answers: Option<Value>) {
    if let Some(p) = app.state::<BoardMcpState>().approvals.lock().unwrap().remove(&request) {
        let answers = if p.tool == ASK_TOOL { ask_answers(&p.input, answers) } else { None };
        let _ = p.tx.send(Answer { decision, reason, patterns: patterns_for(&p.tool, patterns.unwrap_or_default()), answers });
    }
}

/// Called when the page loads: questions from before a reload can no longer be answered.
#[tauri::command]
pub fn approval_reset(app: AppHandle) {
    drop_all(&mut app.state::<BoardMcpState>().approvals.lock().unwrap());
}

/// A member's reply to a `team-ask`.
#[tauri::command]
pub fn team_reply(app: AppHandle, request: String, text: String) {
    if let Some(p) = app.state::<BoardMcpState>().asks.lock().unwrap().remove(&request) {
        let _ = p.tx.send(text);
    }
}

/// Called when the page loads: asks from before a reload can no longer be answered, and team turns
/// from before it are stopped.
#[tauri::command]
pub fn team_reset(app: AppHandle) {
    // team turns from before the reload: nothing shows them any more, and one may be an editor
    crate::providers::cancel_team_runs();
    let st = app.state::<BoardMcpState>();
    let mut map = st.asks.lock().unwrap();
    for (_, p) in map.drain() {
        let _ = p.tx.send("stopped".into());
    }
}

/// The page's answer to a `board-tool` event.
#[tauri::command]
pub fn board_tool_reply(app: AppHandle, request: String, ok: bool, text: String) {
    if let Some(tx) = app.state::<BoardMcpState>().pending.lock().unwrap().remove(&request) {
        let _ = tx.send(if ok { Ok(text) } else { Err(text) });
    }
}

async fn handle(State(app): State<AppHandle>, headers: HeaderMap, body: String) -> Response {
    // only local CLIs: no browser page may reach it
    if headers.contains_key("origin") {
        return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
    }
    let token = headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    let token = token.to_string();
    let Some(run) = app.state::<BoardMcpState>().runs.lock().unwrap().get(&token).cloned() else {
        return (StatusCode::UNAUTHORIZED, "missing or invalid bearer token").into_response();
    };
    let Ok(msg) = serde_json::from_str::<Value>(&body) else {
        return Json(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "parse error" } })).into_response();
    };
    match msg {
        Value::Array(items) => {
            let mut out = vec![];
            for m in items {
                if let Some(r) = dispatch(&app, &run, &token, m).await {
                    out.push(r);
                }
            }
            if out.is_empty() { StatusCode::ACCEPTED.into_response() } else { Json(Value::Array(out)).into_response() }
        }
        m => match dispatch(&app, &run, &token, m).await {
            Some(r) => Json(r).into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        },
    }
}

const INSTRUCTIONS: &str = "The OpenTerm board is a kanban shared by the user and their agents. \
Use these tools to see it, to propose cards (the user adds or skips each one), to take a card into a new task of yours and to move cards.";

fn tools(team: bool) -> Value {
    let t = |name: &str, desc: &str, props: Value, req: &[&str]| json!({ "name": name, "description": desc, "inputSchema": { "type": "object", "properties": props, "required": req } });
    let mut list = json!([
        t("board_list", "Lists the open cards on the OpenTerm board: id, title, column, who it is for, project and Jira key.", json!({}), &[]),
        t("board_add_card", "Proposes a new card for the OpenTerm board. The user sees it in this chat and adds it or skips it, so tell them you proposed it. Use it when the user asks for a task or card on the board, or for work worth tracking.",
          json!({ "title": { "type": "string", "description": "Short title" }, "description": { "type": "string", "description": "What needs doing, what done looks like" }, "for": { "type": "string", "description": "Name of the agent the card is for; leave out for anybody" } }), &["title"]),
        t("board_take_card", "Starts working on a card in a new task of yours; the card moves to in progress.", json!({ "id": { "type": "string", "description": "Card id from board_list" } }), &["id"]),
        t("approve", "OpenTerm's permission prompt: asks the user whether a tool call may run. Claude calls it itself; agents never call it directly.",
          json!({ "tool_name": { "type": "string" }, "input": { "type": "object" }, "tool_use_id": { "type": "string" } }), &["tool_name", "input"]),
        t("memory_search", "Searches your saved memories (the older ones not in your instructions) by words; returns the best matches.",
          json!({ "query": { "type": "string", "description": "Words to look for" } }), &["query"]),
        t("board_move_card", "Moves a card to another column: review when the user should check it, done when nothing is left.",
          json!({ "id": { "type": "string" }, "column": { "type": "string", "enum": ["todo", "doing", "review", "done"] } }), &["id", "column"]),
        t("agent_propose", "Proposes a new OpenTerm agent. The user sees it in this chat and adds it or skips it; nothing is created until they add it, so tell them you proposed it. Use it when the user asks you to create or set up agents. Do not write .claude/agents files to create OpenTerm agents: those are Claude Code subagents, not OpenTerm agents.",
          json!({
              "name": { "type": "string", "description": format!("Short name, at most {PROPOSE_NAME} characters") },
              "description": { "type": "string", "description": format!("What the agent is for, at most {PROPOSE_DESCRIPTION} characters") },
              "instructions": { "type": "string", "description": format!("The agent's role and rules: its system instructions, at most {PROPOSE_INSTRUCTIONS} characters") },
              "mode": { "type": "string", "enum": PROPOSE_MODES, "description": "How it asks before acting: default asks before edits and commands, acceptEdits edits files without asking, plan only plans. Leave out for default." },
              "skills": { "type": "array", "items": { "type": "string" }, "description": "Names of the user's skills to attach; unknown names are dropped" },
          }), &["name"]),
    ]);
    if team {
        list.as_array_mut().unwrap().push(t("team_ask", &format!("Asks one member of your team to do a task and waits for the reply. Each member can be asked at most as many times as the team's round limit, and the whole team at most {TEAM_MAX_ASKS} times per user message."),
            json!({ "agent": { "type": "string", "description": "Name of the team member" }, "task": { "type": "string", "description": "What the member should do, with the context it needs" } }), &["agent", "task"]));
    }
    list
}

async fn dispatch(app: &AppHandle, run: &BoardRun, token: &str, msg: Value) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(json!({}));
    let result = match method {
        "initialize" => json!({
            "protocolVersion": params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or("2025-06-18"),
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": NAME, "title": "OpenTerm board", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools(run.team.is_some()) }),
        "tools/call" => {
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            if name == "approve" {
                // exactly one text block and no structuredContent, or Claude refuses the answer
                json!({ "content": [{ "type": "text", "text": approve(app, run, token, &args).await }] })
            } else if name == "agent_propose" {
                let (text, is_error) = match agent_proposal(&args) {
                    Ok(p) => match ask_page(app, run, &name, p.args).await {
                        Ok(t) => (match p.note { Some(n) => format!("{t} {n}"), None => t }, false),
                        Err(e) => (e, true),
                    },
                    Err(e) => (e, true),
                };
                json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
            } else if name == "team_ask" {
                let (text, is_error) = match team_ask(app, run, token, &args).await {
                    Ok(t) => (t, false),
                    Err(e) => (e, true),
                };
                json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
            } else {
                match ask_page(app, run, &name, args).await {
                    Ok(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
                    Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
                }
            }
        }
        _ => return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("method not found: {method}") } })),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// Claude's permission prompt: shows the question in the thread and waits, with no time limit, for
/// the user. The turn ending answers it "stopped" (see `Access::drop`). Every answer is logged.
async fn approve(app: &AppHandle, run: &BoardRun, token: &str, args: &Value) -> String {
    let tool = args.get("tool_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let input = args.get("input").cloned().unwrap_or(json!({}));
    let risk = crate::approval::classify(&tool, &input);
    let ask = tool == ASK_TOOL;
    let suggest = if ask { vec![] } else { crate::approval::suggest_patterns(&tool, &input, &risk) };
    let request = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = oneshot::channel();
    app.state::<BoardMcpState>().approvals.lock().unwrap().insert(request.clone(), Pending { token: token.into(), chat_id: run.chat_id.clone(), tool: tool.clone(), input: input.clone(), tx });
    let sent = app.emit("approval-request", json!({
        "request": request, "agentId": run.agent_id, "chatId": run.chat_id, "tool": tool, "input": input,
        "risk": risk, "suggest": suggest, "cwd": run.cwd,
    }));
    let logged_reason = std::sync::Arc::new(Mutex::new(None::<String>));
    let mut log = {
        let (app, run, input, why, req) = (app.clone(), run.clone(), crate::approval::trim_input(&input), logged_reason.clone(), request.clone());
        LogOnDrop::new(move |decision: &str| {
            // dropped mid-wait: forget the question too
            app.state::<BoardMcpState>().approvals.lock().unwrap().remove(&req);
            crate::approval::audit_append(&app, crate::approval::AuditEntry {
                at: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
                agent_id: run.agent_id,
                agent: run.agent_name,
                chat_id: run.chat_id,
                tool,
                input,
                risk: risk.level,
                decision: decision.into(),
                reason: why.lock().unwrap().take(),
            });
        })
    };
    let a = match sent {
        Ok(()) => rx.await.unwrap_or_else(|_| Answer::stopped()),
        Err(_) => Answer::stopped(),
    };
    if ask {
        // a question is answered with the user's choices, never with a plain allow
        let stopped = a.decision == "stopped";
        *logged_reason.lock().unwrap() = a.answers.as_ref().map(ask_summary);
        log.finish(if stopped { "stopped" } else if a.answers.is_some() { "answered" } else { "denied" });
        return ask_answer(&input, a.answers.as_ref(), stopped);
    }
    *logged_reason.lock().unwrap() = a.reason.clone();
    log.finish(&a.decision);
    approve_answer(&a.decision, &input, a.reason.as_deref(), &a.patterns)
}

/// An orchestrator's question to a team member: shown to the page, which runs the member and sends
/// the reply back (`team_reply`). Like `approve` it has no time limit and ends with the turn.
async fn team_ask(app: &AppHandle, run: &BoardRun, token: &str, args: &Value) -> Result<String, String> {
    let Some(team) = &run.team else { return Err("team_ask is only for a team's orchestrator.".into()) };
    let agent = args.get("agent").and_then(|v| v.as_str()).unwrap_or("").trim();
    let task = args.get("task").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let Some(member) = member(team, agent) else {
        let names: Vec<&str> = team.members.iter().map(|m| m.name.as_str()).collect();
        return Err(format!("{agent} is not in this team. Members: {}.", names.join(", ")));
    };
    let st = app.state::<BoardMcpState>();
    count_round(st.rounds.lock().unwrap().entry(token.to_string()).or_default(), &member.agent_id, team.max_rounds)?;
    let request = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = oneshot::channel();
    st.asks.lock().unwrap().insert(request.clone(), PendingAsk { token: token.into(), tx });
    // dropped mid-wait (the CLI hung up): forget the ask
    let mut forget = {
        let (app, request) = (app.clone(), request.clone());
        LogOnDrop::new(move |_: &str| {
            app.state::<BoardMcpState>().asks.lock().unwrap().remove(&request);
        })
    };
    let reply = match app.emit("team-ask", json!({ "request": request, "chatId": run.chat_id, "agentId": member.agent_id, "task": task })) {
        Ok(()) => rx.await.unwrap_or_else(|_| "stopped".into()),
        Err(_) => "stopped".into(),
    };
    forget.finish("");
    Ok(cut_answer(&reply))
}

/// The team member an orchestrator names, ignoring case and spaces around either name.
fn member<'a>(team: &'a Team, agent: &str) -> Option<&'a TeamMember> {
    let agent = agent.trim();
    team.members.iter().find(|m| m.name.trim().eq_ignore_ascii_case(agent))
}

/// Why a board tool is refused for this turn: in a group (or a flow run from a thread), taking a card
/// would start an editing task beside the conversation's own work.
fn refused(run: &BoardRun, name: &str) -> Option<String> {
    (run.group && name == "board_take_card").then(|| "Cards can't be taken here: a card starts a task that edits files outside this conversation. Propose or move cards instead.".to_string())
}

const PROPOSE_NAME: usize = 60;
const PROPOSE_DESCRIPTION: usize = 200;
const PROPOSE_INSTRUCTIONS: usize = 8_000;
const PROPOSE_SKILLS: usize = 20;
/// The modes a proposed agent may get: all of them ask the user (or only plan). Never `bypassPermissions`.
const PROPOSE_MODES: [&str; 3] = ["default", "acceptEdits", "plan"];

/// An `agent_propose` call, checked: the arguments the page gets, and a note for the agent when
/// something it asked for was changed.
#[derive(Debug)]
struct Proposal {
    args: Value,
    note: Option<String>,
}

/// Checks and cuts an `agent_propose` call: a name is required; lengths are cut; a mode outside
/// `PROPOSE_MODES` falls back to "default" (the agent is told); skills are plain names. The page
/// checks again and keeps only skills the user has.
fn agent_proposal(args: &Value) -> Result<Proposal, String> {
    let text = |k: &str, max: usize, lines: bool| -> String {
        let s = args.get(k).and_then(|v| v.as_str()).unwrap_or("");
        let s: String = if lines {
            s.chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t').collect()
        } else {
            s.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).collect()
        };
        s.trim().chars().take(max).collect::<String>().trim_end().to_string()
    };
    let name = text("name", PROPOSE_NAME, false);
    if name.is_empty() {
        return Err("An agent needs a name.".into());
    }
    let asked = args.get("mode").and_then(|v| v.as_str()).unwrap_or("").trim();
    let (mode, note) = match asked {
        "" => ("default", None),
        m if PROPOSE_MODES.contains(&m) => (m, None),
        m => ("default", Some(format!("Mode \"{}\" is not offered for proposed agents; it gets \"default\" (asks before edits and commands).", m.chars().take(40).collect::<String>()))),
    };
    let skills: Vec<String> = args.get("skills").and_then(|v| v.as_array()).map(|a| {
        a.iter().filter_map(|v| v.as_str()).map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).take(80).collect::<String>())
            .filter(|s| !s.is_empty()).take(PROPOSE_SKILLS).collect()
    }).unwrap_or_default();
    Ok(Proposal {
        args: json!({
            "name": name,
            "description": text("description", PROPOSE_DESCRIPTION, false),
            "instructions": text("instructions", PROPOSE_INSTRUCTIONS, true),
            "mode": mode,
            "skills": skills,
        }),
        note,
    })
}

async fn ask_page(app: &AppHandle, run: &BoardRun, name: &str, args: Value) -> Result<String, String> {
    if !matches!(name, "board_list" | "board_add_card" | "board_take_card" | "board_move_card" | "memory_search" | "agent_propose") {
        return Err(format!("unknown tool: {name}"));
    }
    if let Some(why) = refused(run, name) {
        return Err(why);
    }
    let request = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = oneshot::channel();
    app.state::<BoardMcpState>().pending.lock().unwrap().insert(request.clone(), tx);
    app.emit("board-tool", json!({ "request": request, "agentId": run.agent_id, "chatId": run.chat_id, "name": name, "args": args }))
        .map_err(|e| e.to_string())?;
    match tokio::time::timeout(Duration::from_secs(15), rx).await {
        Ok(Ok(r)) => r,
        _ => {
            app.state::<BoardMcpState>().pending.lock().unwrap().remove(&request);
            Err("OpenTerm did not answer; is its window open?".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers() {
        let input = json!({ "command": "ls", "n": 1 });
        let a: Value = serde_json::from_str(&approve_answer("allowed", &input, None, &[])).unwrap();
        assert_eq!(a, json!({ "behavior": "allow", "updatedInput": input }));
        let a: Value = serde_json::from_str(&approve_answer("always", &input, None, &[])).unwrap();
        assert_eq!(a["behavior"], "allow");
        let d: Value = serde_json::from_str(&approve_answer("denied", &input, None, &[])).unwrap();
        assert_eq!(d, json!({ "behavior": "deny", "message": "The user denied this." }));
        let d: Value = serde_json::from_str(&approve_answer("denied", &input, Some("not on prod"), &[])).unwrap();
        assert_eq!(d["message"], "The user denied this: not on prod");
        let s: Value = serde_json::from_str(&approve_answer("stopped", &input, None, &[])).unwrap();
        assert_eq!(s, json!({ "behavior": "deny", "message": "Stopped." }));
    }

    #[test]
    fn pattern_rules() {
        assert_eq!(pattern_rule("Bash(git push:*)"), Some(json!({ "toolName": "Bash", "ruleContent": "git push:*" })));
        assert_eq!(pattern_rule("Write"), Some(json!({ "toolName": "Write" })));
        assert_eq!(pattern_rule("mcp__srv__do_thing"), Some(json!({ "toolName": "mcp__srv__do_thing" })));
        assert_eq!(pattern_rule("Bash(rm:*)"), None);
        assert_eq!(pattern_rule("Bash(git push:*)\nBash(rm:*)"), None);
        assert_eq!(pattern_rule("Write\n"), None);
        assert_eq!(pattern_rule("Bash(*)"), None);
        assert_eq!(pattern_rule("anything"), None);
        assert_eq!(pattern_rule(""), None);
    }

    fn v(p: &[&str]) -> Vec<String> {
        p.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_pattern_must_fit_the_request() {
        assert_eq!(patterns_for("Write", v(&["Write"])), v(&["Write"]));
        assert_eq!(patterns_for("Bash", v(&["Bash(npm test:*)"])), v(&["Bash(npm test:*)"]));
        assert_eq!(patterns_for("mcp__s__t", v(&["mcp__s__t"])), v(&["mcp__s__t"]));
        // a Write question answered with a Bash rule, or another tool's rule: no session rule
        assert!(patterns_for("Write", v(&["Bash(npm:*)"])).is_empty());
        assert!(patterns_for("Bash", v(&["Write"])).is_empty());
        assert!(patterns_for("mcp__s__t", v(&["mcp__s__other"])).is_empty());
        assert!(patterns_for("Write", v(&["Bash(rm:*)"])).is_empty());
        assert!(patterns_for("Write", vec![]).is_empty());
    }

    #[test]
    fn several_patterns_all_or_none() {
        assert_eq!(patterns_for("Bash", v(&["Bash(cd:*)", "Bash(git pull:*)", "Bash(tail:*)", "Bash(cd:*)"])), v(&["Bash(cd:*)", "Bash(git pull:*)", "Bash(tail:*)"]));
        // one refused or foreign pattern drops them all
        assert!(patterns_for("Bash", v(&["Bash(git pull:*)", "Bash(rm:*)"])).is_empty());
        assert!(patterns_for("Bash", v(&["Bash(git pull:*)", "Write"])).is_empty());
        assert!(patterns_for("Bash", v(&["Bash(ls:*)", "Bash(ls:*)\nBash(rm:*)"])).is_empty());
        assert!(patterns_for("Bash", (0..17).map(|i| format!("Bash(c{i}:*)")).collect()).is_empty());
        let input = json!({ "command": "cd x && git pull | tail -3" });
        let a: Value = serde_json::from_str(&approve_answer("always", &input, None, &v(&["Bash(cd:*)", "Bash(git pull:*)", "Bash(tail:*)"]))).unwrap();
        assert_eq!(a["updatedPermissions"], json!([{ "type": "addRules", "rules": [
            { "toolName": "Bash", "ruleContent": "cd:*" }, { "toolName": "Bash", "ruleContent": "git pull:*" }, { "toolName": "Bash", "ruleContent": "tail:*" },
        ], "behavior": "allow", "destination": "session" }]));
        let a: Value = serde_json::from_str(&approve_answer("always", &input, None, &v(&["Bash(cd:*)", "Bash(sudo:*)"]))).unwrap();
        assert_eq!(a, json!({ "behavior": "allow", "updatedInput": input }));
    }

    #[test]
    fn always_carries_the_session_rule() {
        let input = json!({ "file_path": "a.txt" });
        let a: Value = serde_json::from_str(&approve_answer("always", &input, None, &v(&["Write"]))).unwrap();
        assert_eq!(a, json!({ "behavior": "allow", "updatedInput": input, "updatedPermissions": [
            { "type": "addRules", "rules": [{ "toolName": "Write" }], "behavior": "allow", "destination": "session" }
        ] }));
        // an invalid or missing pattern never widens anything: a plain allow
        for p in [v(&[]), v(&["Bash(rm:*)"]), v(&["nonsense"])] {
            let a: Value = serde_json::from_str(&approve_answer("always", &input, None, &p)).unwrap();
            assert_eq!(a, json!({ "behavior": "allow", "updatedInput": input }), "{p:?}");
        }
        // only "always" adds a rule
        let a: Value = serde_json::from_str(&approve_answer("allowed", &input, None, &v(&["Write"]))).unwrap();
        assert!(a.get("updatedPermissions").is_none());
        let d: Value = serde_json::from_str(&approve_answer("denied", &input, None, &v(&["Write"]))).unwrap();
        assert_eq!(d["behavior"], "deny");
    }

    #[test]
    fn startup_answers_every_open_question() {
        let mut map = HashMap::new();
        let (tx, mut rx) = oneshot::channel();
        map.insert("r".to_string(), Pending { token: "t".into(), chat_id: "c".into(), tool: "Bash".into(), input: json!({}), tx });
        assert_eq!(drop_all(&mut map), vec!["r".to_string()]);
        assert!(map.is_empty());
        assert_eq!(rx.try_recv().unwrap().decision, "stopped");
    }

    #[test]
    fn unfinished_wait_still_logs() {
        let seen = std::sync::Arc::new(Mutex::new(None));
        {
            let s = seen.clone();
            let _g = LogOnDrop::new(move |d: &str| *s.lock().unwrap() = Some(d.to_string()));
        }
        assert_eq!(seen.lock().unwrap().as_deref(), Some("stopped"));
        let seen2 = std::sync::Arc::new(Mutex::new(None));
        {
            let s = seen2.clone();
            let mut g = LogOnDrop::new(move |d: &str| *s.lock().unwrap() = Some(d.to_string()));
            g.finish("denied");
        }
        assert_eq!(seen2.lock().unwrap().as_deref(), Some("denied"));
    }

    #[test]
    fn drops_only_this_turns_questions() {
        let mut map = HashMap::new();
        let mut rxs = vec![];
        for (req, tok) in [("r1", "t1"), ("r2", "t2"), ("r3", "t1")] {
            let (tx, rx) = oneshot::channel();
            rxs.push(rx);
            map.insert(req.to_string(), Pending { token: tok.into(), chat_id: "c".into(), tool: "Bash".into(), input: json!({}), tx });
        }
        let mut gone = drop_pending_for("t1", &mut map);
        gone.sort();
        assert_eq!(gone, vec!["r1".to_string(), "r3".to_string()]);
        assert!(map.contains_key("r2"));
        assert_eq!(rxs.remove(0).try_recv().unwrap().decision, "stopped");
    }

    fn ask_input() -> Value {
        json!({ "questions": [
            { "question": "Tea or coffee?", "header": "Drink", "options": [{ "label": "Tea", "description": "" }, { "label": "Coffee", "description": "" }], "multiSelect": false },
            { "question": "Which sides?", "header": "Sides", "options": [{ "label": "Milk", "description": "" }, { "label": "Sugar", "description": "" }], "multiSelect": true },
        ] })
    }

    #[test]
    fn questions_are_answered_with_the_users_choices() {
        let input = ask_input();
        let a = ask_answers(&input, Some(json!({ "Tea or coffee?": "Tea", "Which sides?": "Milk, Sugar" }))).expect("valid");
        let out: Value = serde_json::from_str(&ask_answer(&input, Some(&a), false)).unwrap();
        assert_eq!(out["behavior"], "allow");
        assert_eq!(out["updatedInput"]["questions"], input["questions"]);
        assert_eq!(out["updatedInput"]["answers"], json!({ "Tea or coffee?": "Tea", "Which sides?": "Milk, Sugar" }));
        // the user's own words count as an answer
        assert!(ask_answers(&input, Some(json!({ "Tea or coffee?": "Water, please", "Which sides?": "The user skipped this question" }))).is_some());
    }

    #[test]
    fn answers_must_fit_the_questions() {
        let input = ask_input();
        for bad in [
            json!({ "Tea or coffee?": "Tea" }),
            json!({ "Tea or coffee?": "Tea", "Which sides?": "Milk", "Extra?": "x" }),
            json!({ "Tea or coffee?": "Tea", "Which sides": "Milk" }),
            json!({ "Tea or coffee?": 1, "Which sides?": "Milk" }),
            json!({ "Tea or coffee?": "x".repeat(2_001), "Which sides?": "Milk" }),
            json!(["Tea"]),
        ] {
            assert!(ask_answers(&input, Some(bad.clone())).is_none(), "{bad}");
        }
        assert!(ask_answers(&input, None).is_none());
        assert!(ask_answers(&json!({}), Some(json!({}))).is_none());
        assert!(ask_answers(&input, Some(json!({ "Tea or coffee?": "ż".repeat(2_000), "Which sides?": "" }))).is_some());
        // no answer: a deny, never a plain allow with the unchanged input
        let d: Value = serde_json::from_str(&ask_answer(&input, None, false)).unwrap();
        assert_eq!(d, json!({ "behavior": "deny", "message": "No answer." }));
        let s: Value = serde_json::from_str(&ask_answer(&input, None, true)).unwrap();
        assert_eq!(s, json!({ "behavior": "deny", "message": "Stopped." }));
    }

    #[test]
    fn the_log_keeps_short_answers() {
        let mut m = Map::new();
        m.insert("Q?".into(), json!("x".repeat(500)));
        let s = ask_summary(&m);
        assert!(s.starts_with("Q? = xxx") && s.chars().count() < 220, "{s}");
    }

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

    fn run(group: bool) -> BoardRun {
        BoardRun { agent_id: "a".into(), chat_id: "c".into(), agent_name: "A".into(), cwd: None, team: None, group }
    }

    #[test]
    fn group_turns_cannot_take_cards() {
        let err = refused(&run(true), "board_take_card").expect("refused in a group turn");
        // the same refusal reaches flow runs from a thread: no word about teams
        assert!(err.starts_with("Cards can't be taken here") && !err.contains("team"), "{err}");
        assert!(refused(&run(true), "board_list").is_none());
        assert!(refused(&run(false), "board_take_card").is_none());
    }

    #[test]
    fn agent_propose_is_listed_and_allowed() {
        let list = tools(false).to_string();
        assert!(list.contains("agent_propose") && list.contains(".claude/agents"));
        assert!(allowed_tools().contains(&format!("mcp__{NAME}__agent_propose")));
        // mirrors board_add_card: proposing is fine in a group turn
        assert!(refused(&run(true), "agent_propose").is_none());
    }

    #[test]
    fn agent_proposals_are_checked_and_cut() {
        let p = agent_proposal(&json!({ "name": "  Release\n  helper ", "description": "Ships releases", "instructions": "You ship.", "mode": "plan", "skills": ["git", 3, " ", "docs"] })).unwrap();
        assert_eq!(p.args, json!({ "name": "Release helper", "description": "Ships releases", "instructions": "You ship.", "mode": "plan", "skills": ["git", "docs"] }));
        assert!(p.note.is_none());
        assert_eq!(agent_proposal(&json!({ "name": "   " })).unwrap_err(), "An agent needs a name.");
        assert!(agent_proposal(&json!({})).is_err());
        let long = agent_proposal(&json!({ "name": "n".repeat(100), "description": "d".repeat(500), "instructions": "ż".repeat(9_000) })).unwrap();
        assert_eq!(long.args["name"].as_str().unwrap().chars().count(), 60);
        assert_eq!(long.args["description"].as_str().unwrap().chars().count(), 200);
        assert_eq!(long.args["instructions"].as_str().unwrap().chars().count(), 8_000);
        // no mode: the most careful asking mode; a mode that skips questions falls back to it, and the agent is told
        assert_eq!(long.args["mode"], "default");
        assert!(long.note.is_none());
        let b = agent_proposal(&json!({ "name": "x", "mode": "bypassPermissions" })).unwrap();
        assert_eq!(b.args["mode"], "default");
        assert!(b.note.unwrap().contains("bypassPermissions"));
        assert_eq!(agent_proposal(&json!({ "name": "x", "mode": "acceptEdits" })).unwrap().args["mode"], "acceptEdits");
        // control characters go; instructions keep their lines
        let c = agent_proposal(&json!({ "name": "a\u{0}b", "instructions": "one\ntwo\u{7}" })).unwrap();
        assert_eq!(c.args["name"], "ab");
        assert_eq!(c.args["instructions"], "one\ntwo");
        let many = agent_proposal(&json!({ "name": "x", "skills": (0..50).map(|i| format!("s{i}")).collect::<Vec<_>>() })).unwrap();
        assert_eq!(many.args["skills"].as_array().unwrap().len(), 20);
    }

    #[test]
    fn members_match_by_trimmed_name() {
        let team = Team { members: vec![TeamMember { agent_id: "c".into(), name: "Coder ".into() }], max_rounds: 3 };
        assert_eq!(member(&team, " coder").map(|m| m.agent_id.as_str()), Some("c"));
        assert!(member(&team, "Cod").is_none());
    }

    #[test]
    fn asks_drop_with_their_turn() {
        let mut map = HashMap::new();
        let mut rxs = vec![];
        for (req, tok) in [("r1", "t1"), ("r2", "t2")] {
            let (tx, rx) = oneshot::channel();
            rxs.push(rx);
            map.insert(req.to_string(), PendingAsk { token: tok.into(), tx });
        }
        assert_eq!(drop_asks_for("t1", &mut map), vec!["r1".to_string()]);
        assert!(map.contains_key("r2"));
        assert_eq!(rxs.remove(0).try_recv().unwrap(), "stopped");
    }
}
