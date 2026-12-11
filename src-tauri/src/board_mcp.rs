//! Board tools for agent runs: a small MCP server (Streamable HTTP, JSON responses) on 127.0.0.1 at a
//! random port. It is separate from the user's built-in MCP server and always on, but it answers only
//! tokens handed to a running agent turn: each turn gets its own token, which names the agent and the
//! chat and is dropped when the turn ends. The board lives in the page, so every tool call goes to the
//! page as a `board-tool` event and waits for its answer (`board_tool_reply`).

use axum::{extract::State, http::{HeaderMap, StatusCode}, response::{IntoResponse, Response}, routing::post, Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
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
}

/// Who a turn's token speaks for.
#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct BoardRun {
    pub agent_id: String,
    pub chat_id: String,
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
        self.app.state::<BoardMcpState>().runs.lock().unwrap().remove(&self.token);
    }
}

pub fn register(app: &AppHandle, run: BoardRun) -> Option<Access> {
    let st = app.state::<BoardMcpState>();
    let port = (*st.port.lock().unwrap())?;
    let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    st.runs.lock().unwrap().insert(token.clone(), run);
    Some(Access { app: app.clone(), url: format!("http://127.0.0.1:{port}/board"), token })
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
    let Some(run) = app.state::<BoardMcpState>().runs.lock().unwrap().get(token).cloned() else {
        return (StatusCode::UNAUTHORIZED, "missing or invalid bearer token").into_response();
    };
    let Ok(msg) = serde_json::from_str::<Value>(&body) else {
        return Json(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "parse error" } })).into_response();
    };
    match msg {
        Value::Array(items) => {
            let mut out = vec![];
            for m in items {
                if let Some(r) = dispatch(&app, &run, m).await {
                    out.push(r);
                }
            }
            if out.is_empty() { StatusCode::ACCEPTED.into_response() } else { Json(Value::Array(out)).into_response() }
        }
        m => match dispatch(&app, &run, m).await {
            Some(r) => Json(r).into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        },
    }
}

const INSTRUCTIONS: &str = "The OpenTerm board is a kanban shared by the user and their agents. \
Use these tools to see it, to propose cards (the user adds or skips each one), to take a card into a new task of yours and to move cards.";

fn tools() -> Value {
    let t = |name: &str, desc: &str, props: Value, req: &[&str]| json!({ "name": name, "description": desc, "inputSchema": { "type": "object", "properties": props, "required": req } });
    json!([
        t("board_list", "Lists the open cards on the OpenTerm board: id, title, column, who it is for, project and Jira key.", json!({}), &[]),
        t("board_add_card", "Proposes a new card for the OpenTerm board. The user sees it in this chat and adds it or skips it, so tell them you proposed it. Use it when the user asks for a task or card on the board, or for work worth tracking.",
          json!({ "title": { "type": "string", "description": "Short title" }, "description": { "type": "string", "description": "What needs doing, what done looks like" }, "for": { "type": "string", "description": "Name of the agent the card is for; leave out for anybody" } }), &["title"]),
        t("board_take_card", "Starts working on a card in a new task of yours; the card moves to in progress.", json!({ "id": { "type": "string", "description": "Card id from board_list" } }), &["id"]),
        t("board_move_card", "Moves a card to another column: review when the user should check it, done when nothing is left.",
          json!({ "id": { "type": "string" }, "column": { "type": "string", "enum": ["todo", "doing", "review", "done"] } }), &["id", "column"]),
    ])
}

async fn dispatch(app: &AppHandle, run: &BoardRun, msg: Value) -> Option<Value> {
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
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match ask_page(app, run, &name, args).await {
                Ok(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
                Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
            }
        }
        _ => return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("method not found: {method}") } })),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

async fn ask_page(app: &AppHandle, run: &BoardRun, name: &str, args: Value) -> Result<String, String> {
    if !matches!(name, "board_list" | "board_add_card" | "board_take_card" | "board_move_card") {
        return Err(format!("unknown tool: {name}"));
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
