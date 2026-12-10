//! Built-in MCP server (Streamable HTTP, JSON responses) bound to 127.0.0.1.
//! Every request must carry `Authorization: Bearer <token>`; the token lives in
//! `<app config dir>/mcp.json` and is shown in Settings.

use crate::{automations, brew, history, info, monitor, proxmox, pty::PtyState, sftp, ssh};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::oneshot;

const DEFAULT_PORT: u16 = 47200;

#[derive(Serialize, Deserialize, Clone)]
pub struct McpConfig {
    pub enabled: bool,
    pub port: u16,
    pub token: String,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self { enabled: false, port: DEFAULT_PORT, token: new_token() }
    }
}

fn new_token() -> String {
    format!("openterm_{}", uuid::Uuid::new_v4().simple())
}

#[derive(Default)]
pub struct McpState {
    config: Mutex<McpConfig>,
    shutdown: Mutex<Option<oneshot::Sender<()>>>,
    error: Mutex<Option<String>>,
}

#[derive(Serialize)]
pub struct McpStatus {
    enabled: bool,
    running: bool,
    port: u16,
    token: String,
    url: String,
    error: Option<String>,
}

fn config_file(app: &AppHandle) -> Option<std::path::PathBuf> {
    let dir = app.path().app_config_dir().ok()?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("mcp.json"))
}

fn save_config(app: &AppHandle, c: &McpConfig) {
    if let (Some(p), Ok(t)) = (config_file(app), serde_json::to_string_pretty(c)) {
        let _ = std::fs::write(p, t);
    }
}

/// Loads config at startup and starts the server when enabled.
pub fn init(app: &AppHandle) {
    let cfg = config_file(app)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<McpConfig>(&t).ok())
        .unwrap_or_else(|| {
            let c = McpConfig::default();
            save_config(app, &c);
            c
        });
    *app.state::<McpState>().config.lock().unwrap() = cfg.clone();
    if cfg.enabled {
        start(app.clone(), cfg.port);
    }
}

fn stop(app: &AppHandle) {
    if let Some(tx) = app.state::<McpState>().shutdown.lock().unwrap().take() {
        let _ = tx.send(());
    }
}

fn start(app: AppHandle, port: u16) {
    stop(&app);
    let (tx, rx) = oneshot::channel::<()>();
    *app.state::<McpState>().shutdown.lock().unwrap() = Some(tx);
    *app.state::<McpState>().error.lock().unwrap() = None;
    tauri::async_runtime::spawn(async move {
        let router = Router::new().route("/mcp", post(handle).get(not_allowed).delete(not_allowed)).with_state(app.clone());
        match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => {
                let _ = axum::serve(listener, router)
                    .with_graceful_shutdown(async {
                        let _ = rx.await;
                    })
                    .await;
            }
            Err(e) => {
                *app.state::<McpState>().error.lock().unwrap() = Some(crate::t!("Cannot open port {port}: {e}", "Nie można otworzyć portu {port}: {e}"));
                app.state::<McpState>().shutdown.lock().unwrap().take();
            }
        }
    });
}

fn status(app: &AppHandle) -> McpStatus {
    let st = app.state::<McpState>();
    let c = st.config.lock().unwrap().clone();
    McpStatus {
        enabled: c.enabled,
        running: st.shutdown.lock().unwrap().is_some(),
        port: c.port,
        url: format!("http://127.0.0.1:{}/mcp", c.port),
        token: c.token,
        error: st.error.lock().unwrap().clone(),
    }
}

#[tauri::command]
pub fn mcp_status(app: AppHandle) -> McpStatus {
    status(&app)
}

#[tauri::command]
pub async fn mcp_configure(app: AppHandle, enabled: bool, port: u16, regenerate_token: bool) -> McpStatus {
    let cfg = {
        let st = app.state::<McpState>();
        let mut c = st.config.lock().unwrap();
        c.enabled = enabled;
        c.port = port;
        if regenerate_token {
            c.token = new_token();
        }
        c.clone()
    };
    save_config(&app, &cfg);
    if enabled {
        start(app.clone(), cfg.port);
        tokio::time::sleep(Duration::from_millis(150)).await;
    } else {
        stop(&app);
    }
    status(&app)
}

// ---------------------------------------------------------------- HTTP

async fn not_allowed() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

async fn handle(State(app): State<AppHandle>, headers: HeaderMap, body: String) -> Response {
    // Block browsers on other sites from reaching the server (DNS rebinding / CSRF).
    if let Some(origin) = headers.get("origin").and_then(|o| o.to_str().ok()) {
        let ok = ["http://localhost", "http://127.0.0.1", "tauri://", "http://tauri.localhost"]
            .iter()
            .any(|p| origin.starts_with(p));
        if !ok {
            return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
        }
    }
    let token = app.state::<McpState>().config.lock().unwrap().token.clone();
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("");
    if auth != format!("Bearer {token}") {
        return (StatusCode::UNAUTHORIZED, "missing or invalid bearer token").into_response();
    }

    let Ok(msg) = serde_json::from_str::<Value>(&body) else {
        return Json(rpc_error(Value::Null, -32700, "parse error")).into_response();
    };
    match msg {
        Value::Array(items) => {
            let mut out = Vec::new();
            for m in items {
                if let Some(r) = dispatch(&app, m).await {
                    out.push(r);
                }
            }
            if out.is_empty() {
                StatusCode::ACCEPTED.into_response()
            } else {
                Json(Value::Array(out)).into_response()
            }
        }
        m => match dispatch(&app, m).await {
            Some(r) => Json(r).into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        },
    }
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Handles one JSON-RPC message; `None` for notifications/responses.
async fn dispatch(app: &AppHandle, msg: Value) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(json!({}));
    let result = match method {
        "initialize" => json!({
            "protocolVersion": params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or("2025-06-18"),
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "openterm", "title": "OpenTerm", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match call_tool(app, &name, &args).await {
                Ok(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
                Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
            }
        }
        _ => return Some(rpc_error(id, -32601, &format!("method not found: {method}"))),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

const INSTRUCTIONS: &str = "OpenTerm is the user's desktop terminal. Terminal sessions are real tabs visible to the user. \
Use terminal_run to execute a command in a tab and get its output, terminal_send/terminal_read for interactive programs \
(ssh prompts, REPLs, TUI apps), exec for quick non-interactive commands that need no tab. \
Saved SSH connections: ssh_list / ssh_connect / ssh_add; files_* browse/edit files on them; monitor_status shows server health. \
Proxmox: proxmox_*. Saved workflows: automation_*. What the user ran recently and what failed: history_search. \
Prefer the active session unless the user names another.";

// ---------------------------------------------------------------- tools

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": props, "required": required },
    })
}

fn tools() -> Vec<Value> {
    let mut all = core_tools();
    all.extend(history::mcp_tools());
    all.extend(sftp::mcp_tools());
    all.extend(monitor::mcp_tools());
    all.extend(proxmox::mcp_tools());
    all.extend(automations::mcp_tools());
    all
}

fn core_tools() -> Vec<Value> {
    let session = json!({ "type": "integer", "description": "Session id from terminal_list. Defaults to the active tab." });
    vec![
        tool("terminal_list", "List open terminal sessions (tabs/panes) with id, title, cwd and which one is active.", json!({}), &[]),
        tool("terminal_open", "Open a new terminal tab in OpenTerm, optionally in a directory and/or running a command. Returns the session id.",
            json!({
                "cwd": { "type": "string", "description": "Working directory" },
                "command": { "type": "string", "description": "Command to start in the tab (the shell stays open afterwards)" },
                "title": { "type": "string", "description": "Tab title" },
            }), &[]),
        tool("terminal_run", "Run a shell command in a terminal session, wait for it to finish and return its output and exit code. \
Works in local shells and inside SSH sessions. Not for full-screen/interactive programs (use terminal_send).",
            json!({
                "command": { "type": "string" },
                "session": session,
                "timeout_secs": { "type": "integer", "description": "Max wait, default 60, max 600" },
            }), &["command"]),
        tool("terminal_send", "Type text and/or press a key in a terminal session (for prompts, passwords the user dictated, REPLs, TUI apps).",
            json!({
                "text": { "type": "string", "description": "Text to type" },
                "enter": { "type": "boolean", "description": "Press Enter after the text (default true when text is given)" },
                "key": { "type": "string", "enum": ["enter", "tab", "escape", "backspace", "up", "down", "left", "right", "ctrl-c", "ctrl-d", "ctrl-z", "ctrl-l", "ctrl-r"], "description": "Special key to press after the text" },
                "session": session,
            }), &[]),
        tool("terminal_read", "Read the recent output of a terminal session as plain text.",
            json!({ "session": session, "lines": { "type": "integer", "description": "Number of last lines, default 100" } }), &[]),
        tool("terminal_close", "Close a terminal session (kills its process and closes the tab/pane).", json!({ "session": { "type": "integer" } }), &["session"]),
        tool("exec", "Run a non-interactive command in a login shell without opening a tab. Returns stdout, stderr and exit code.",
            json!({
                "command": { "type": "string" },
                "cwd": { "type": "string" },
                "timeout_secs": { "type": "integer", "description": "Default 60, max 600" },
            }), &["command"]),
        tool("ssh_list", "List saved SSH connections and hosts from ~/.ssh/config.", json!({}), &[]),
        tool("ssh_connect", "Open a new tab connected over SSH to a saved connection (by name or id) or to user@host[:port]. Returns the session id.",
            json!({ "target": { "type": "string", "description": "Saved connection name/id, ~/.ssh/config alias, or user@host[:port]" } }), &["target"]),
        tool("ssh_add", "Save (or update by name) an SSH connection so it appears in OpenTerm's quick connections.",
            json!({
                "name": { "type": "string" }, "host": { "type": "string" }, "user": { "type": "string" },
                "port": { "type": "integer" }, "identity": { "type": "string", "description": "Private key path" },
                "group": { "type": "string" }, "favorite": { "type": "boolean", "description": "Show in sidebar quick connections (default true)" },
                "extra": { "type": "string", "description": "Extra ssh arguments, e.g. -L 8006:localhost:8006" },
            }), &["name", "host"]),
        tool("ssh_remove", "Delete a saved SSH connection by name or id.", json!({ "target": { "type": "string" } }), &["target"]),
        tool("system_info", "CPU, memory and disk usage of this computer.", json!({}), &[]),
        tool("docker_list", "List Docker containers.", json!({}), &[]),
        tool("docker_action", "Start, stop or restart a Docker container.",
            json!({ "container": { "type": "string" }, "action": { "type": "string", "enum": ["start", "stop", "restart"] } }), &["container", "action"]),
        tool("docker_logs", "Last lines of a container's logs.",
            json!({ "container": { "type": "string" }, "tail": { "type": "integer", "description": "Default 200" } }), &["container"]),
        tool("ports_list", "List listening TCP ports with their processes.", json!({}), &[]),
        tool("brew_search", "Search the Homebrew catalogue (formulae and casks) by name or description.",
            json!({ "query": { "type": "string" }, "kind": { "type": "string", "enum": ["formula", "cask"] } }), &["query"]),
        tool("brew_installed", "List installed Homebrew packages; `latest` is set when an upgrade is available.", json!({}), &[]),
        tool("git_status", "Git branch, ahead/behind and changed file count for a directory (defaults to the active tab's cwd).",
            json!({ "path": { "type": "string" } }), &[]),
    ]
}

fn arg_str<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty())
}
fn arg_u64(a: &Value, k: &str) -> Option<u64> {
    a.get(k).and_then(|v| v.as_u64())
}

fn session_id(app: &AppHandle, a: &Value) -> Result<u32, String> {
    match arg_u64(a, "session") {
        Some(id) => Ok(id as u32),
        None => app.state::<PtyState>().active().ok_or_else(|| "no terminal session is open; use terminal_open".into()),
    }
}

fn pretty<T: Serialize>(v: &T) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

async fn open_tab(app: &AppHandle, cwd: Option<&str>, command: Option<&str>, title: Option<&str>) -> Result<u32, String> {
    let req = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = oneshot::channel();
    app.state::<PtyState>().pending.lock().unwrap().insert(req.clone(), tx);
    app.emit("mcp-open-tab", json!({ "request": req, "cwd": cwd, "command": command, "title": title }))
        .map_err(|e| e.to_string())?;
    match tokio::time::timeout(Duration::from_secs(10), rx).await {
        Ok(Ok(id)) => Ok(id),
        _ => {
            app.state::<PtyState>().pending.lock().unwrap().remove(&req);
            Err("OpenTerm did not open the tab in time".into())
        }
    }
}

async fn call_tool(app: &AppHandle, name: &str, a: &Value) -> Result<String, String> {
    // feature modules answer for their own tool names
    if let Some(r) = history::mcp_call(app, name, a).await { return r; }
    if let Some(r) = sftp::mcp_call(app, name, a).await { return r; }
    if let Some(r) = monitor::mcp_call(app, name, a).await { return r; }
    if let Some(r) = proxmox::mcp_call(app, name, a).await { return r; }
    if let Some(r) = automations::mcp_call(app, name, a).await { return r; }
    let ptys = app.state::<PtyState>();
    match name {
        "terminal_list" => Ok(pretty(&ptys.list())),

        "terminal_open" => {
            let id = open_tab(app, arg_str(a, "cwd"), arg_str(a, "command"), arg_str(a, "title")).await?;
            Ok(json!({ "session": id }).to_string())
        }

        "terminal_run" => {
            let id = session_id(app, a)?;
            let command = arg_str(a, "command").ok_or("command is required")?;
            let timeout = arg_u64(a, "timeout_secs").unwrap_or(60).min(600);
            run_in_session(app, id, command, timeout).await
        }

        "terminal_send" => {
            let id = session_id(app, a)?;
            let mut data = String::new();
            if let Some(t) = a.get("text").and_then(|v| v.as_str()) {
                data.push_str(t);
                let enter = a.get("enter").and_then(|v| v.as_bool()).unwrap_or(arg_str(a, "key").is_none());
                if enter {
                    data.push('\r');
                }
            }
            if let Some(k) = arg_str(a, "key") {
                data.push_str(match k {
                    "enter" => "\r", "tab" => "\t", "escape" => "\x1b", "backspace" => "\x7f",
                    "up" => "\x1b[A", "down" => "\x1b[B", "right" => "\x1b[C", "left" => "\x1b[D",
                    "ctrl-c" => "\x03", "ctrl-d" => "\x04", "ctrl-z" => "\x1a", "ctrl-l" => "\x0c", "ctrl-r" => "\x12",
                    other => return Err(format!("unknown key {other}")),
                });
            }
            if data.is_empty() {
                return Err("give text and/or key".into());
            }
            ptys.write(id, &data)?;
            tokio::time::sleep(Duration::from_millis(400)).await;
            Ok(tail_text(app, id, 30)?)
        }

        "terminal_read" => {
            let id = session_id(app, a)?;
            tail_text(app, id, arg_u64(a, "lines").unwrap_or(100) as usize)
        }

        "terminal_close" => {
            let id = arg_u64(a, "session").ok_or("session is required")? as u32;
            if ptys.kill(id) { Ok(format!("closed session {id}")) } else { Err(format!("no session {id}")) }
        }

        "exec" => {
            let command = arg_str(a, "command").ok_or("command is required")?.to_string();
            let cwd = arg_str(a, "cwd").map(String::from).or_else(|| ptys.active().and_then(|id| ptys.cwd(id)));
            let timeout = arg_u64(a, "timeout_secs").unwrap_or(60).min(600);
            tauri::async_runtime::spawn_blocking(move || exec(&command, cwd.as_deref(), timeout))
                .await
                .map_err(|e| e.to_string())?
        }

        "ssh_list" => {
            let conns: Vec<Value> = ssh::load(app)
                .iter()
                .map(|c| json!({ "id": c.id, "name": c.name, "command": ssh::command(c), "group": c.group, "favorite": c.favorite }))
                .collect();
            Ok(pretty(&json!({ "saved": conns, "ssh_config_hosts": info::ssh_hosts() })))
        }

        "ssh_connect" => {
            let target = arg_str(a, "target").ok_or("target is required")?;
            let conns = ssh::load(app);
            let found = conns.iter().find(|c| c.id == target || c.name.eq_ignore_ascii_case(target));
            let (cmd, title) = match found {
                Some(c) => (ssh::command(c), c.name.clone()),
                None => {
                    let (t, port) = match target.rsplit_once(':') {
                        Some((h, p)) if p.parse::<u16>().is_ok() => (h, Some(p)),
                        _ => (target, None),
                    };
                    let host = t.rsplit('@').next().unwrap_or(t).to_string();
                    let c = ssh::SshConn {
                        host,
                        user: t.split_once('@').map(|(u, _)| u.to_string()),
                        port: port.and_then(|p| p.parse().ok()),
                        ..Default::default()
                    };
                    (ssh::command(&c), t.to_string())
                }
            };
            let id = open_tab(app, None, Some(&cmd), Some(&title)).await?;
            tokio::time::sleep(Duration::from_millis(1500)).await;
            Ok(format!("session {id}: {cmd}\n\n{}", tail_text(app, id, 20)?))
        }

        "ssh_add" => {
            let name = arg_str(a, "name").ok_or("name is required")?;
            let host = arg_str(a, "host").ok_or("host is required")?;
            let mut conns = ssh::load(app);
            let existing = conns.iter().position(|c| c.name.eq_ignore_ascii_case(name));
            let conn = ssh::SshConn {
                id: existing.map(|i| conns[i].id.clone()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                name: name.into(),
                host: host.into(),
                user: arg_str(a, "user").map(String::from),
                port: arg_u64(a, "port").map(|p| p as u16),
                identity: arg_str(a, "identity").map(String::from),
                group: arg_str(a, "group").map(String::from),
                favorite: a.get("favorite").and_then(|v| v.as_bool()).unwrap_or(true),
                extra: arg_str(a, "extra").map(String::from),
            };
            let cmd = ssh::command(&conn);
            match existing {
                Some(i) => conns[i] = conn,
                None => conns.push(conn),
            }
            ssh::store_and_notify(app, &conns)?;
            Ok(format!("saved \"{name}\": {cmd}"))
        }

        "ssh_remove" => {
            let target = arg_str(a, "target").ok_or("target is required")?;
            let mut conns = ssh::load(app);
            let before = conns.len();
            conns.retain(|c| c.id != target && !c.name.eq_ignore_ascii_case(target));
            if conns.len() == before {
                return Err(format!("no saved connection \"{target}\""));
            }
            ssh::store_and_notify(app, &conns)?;
            Ok(format!("removed \"{target}\""))
        }

        "system_info" => Ok(pretty(&info::system_stats(app.state()))),
        "docker_list" => info::docker_containers().map(|c| pretty(&c)).ok_or("docker is not available".into()),
        "docker_action" => {
            let c = arg_str(a, "container").ok_or("container is required")?;
            let act = arg_str(a, "action").ok_or("action is required")?;
            info::docker_action(c.into(), act.into()).map(|_| format!("{act}: {c}"))
        }
        "docker_logs" => {
            let c = arg_str(a, "container").ok_or("container is required")?.to_string();
            let tail = arg_u64(a, "tail").unwrap_or(200).to_string();
            tauri::async_runtime::spawn_blocking(move || exec(&format!("docker logs --tail {tail} {}", shell_quote(&c)), None, 30))
                .await
                .map_err(|e| e.to_string())?
        }
        "ports_list" => Ok(pretty(&info::listening_ports())),
        "brew_search" => {
            let q = arg_str(a, "query").ok_or("query is required")?.to_string();
            let kind = arg_str(a, "kind").map(String::from);
            let app2 = app.clone();
            let res = tauri::async_runtime::spawn_blocking(move || brew::search(&app2, &q, kind.as_deref(), 40))
                .await
                .map_err(|e| e.to_string())??;
            Ok(pretty(&res))
        }
        "brew_installed" => Ok(pretty(&brew::brew_installed().await)),
        "git_status" => {
            let path = arg_str(a, "path").map(String::from).or_else(|| ptys.active().and_then(|id| ptys.cwd(id)));
            let path = path.ok_or("no path given and no active tab")?;
            Ok(pretty(&info::git_status(path)))
        }
        other => Err(format!("unknown tool {other}")),
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn tail_text(app: &AppHandle, id: u32, lines: usize) -> Result<String, String> {
    let out = app.state::<PtyState>().output(id).ok_or(format!("no terminal session {id}"))?;
    let text = crate::pty::strip_ansi(&out.lock().unwrap().data);
    let all: Vec<&str> = text.lines().collect();
    Ok(all[all.len().saturating_sub(lines)..].join("\n"))
}

/// Types the command into the session followed by a unique end marker carrying the exit code,
/// then waits for the marker in the output.
async fn run_in_session(app: &AppHandle, id: u32, command: &str, timeout: u64) -> Result<String, String> {
    let ptys = app.state::<PtyState>();
    let out = ptys.output(id).ok_or(format!("no terminal session {id}"))?;
    let start = out.lock().unwrap().total;
    let nonce = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let tag = format!("__OPENTERM_{nonce}_");
    let line = if cfg!(windows) {
        format!("{command}; Write-Output \"`n{tag}$([int]$LASTEXITCODE)__\"\r")
    } else {
        format!("{command}; printf '\\n{tag}%s__\\n' \"$?\"\r")
    };
    ptys.write(id, &line)?;

    let deadline = Instant::now() + Duration::from_secs(timeout);
    loop {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let text = crate::pty::strip_ansi(out.lock().unwrap().since(start));
        if let Some((pos, code)) = find_marker(&text, &tag) {
            // drop the echoed command line(s): everything up to the newline after the echoed tag
            let echo_end = text.find(&tag).and_then(|i| text[i..].find('\n').map(|j| i + j + 1)).unwrap_or(0);
            let body = if echo_end <= pos { &text[echo_end..pos] } else { &text[..pos] };
            return Ok(format!("exit code: {code}\n{}", body.trim_matches('\n')));
        }
        if Instant::now() > deadline {
            let all: Vec<&str> = text.lines().collect();
            let tail = all[all.len().saturating_sub(60)..].join("\n");
            return Ok(format!(
                "still running after {timeout}s (session {id}); use terminal_read to follow or terminal_send key=ctrl-c to stop.\n{tail}"
            ));
        }
    }
}

/// Position and exit code of `<tag><digits>__` (the echoed command has `%s` there, so it never matches).
fn find_marker(text: &str, tag: &str) -> Option<(usize, String)> {
    let mut from = 0;
    while let Some(i) = text[from..].find(tag) {
        let at = from + i;
        let rest = &text[at + tag.len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
        if !digits.is_empty() && rest[digits.len()..].starts_with("__") {
            return Some((at, digits));
        }
        from = at + tag.len();
    }
    None
}

/// Non-interactive command in a login shell with a timeout.
fn exec(command: &str, cwd: Option<&str>, timeout: u64) -> Result<String, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let shell = crate::pty::default_shell();
    let mut cmd = Command::new(&shell);
    if cfg!(windows) {
        cmd.args(["-NoLogo", "-NoProfile", "-Command", command]);
    } else {
        cmd.args(["-lc", command]);
    }
    if let Some(d) = cwd.filter(|d| std::path::Path::new(d).is_dir()) {
        cmd.current_dir(d);
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut so = child.stdout.take().unwrap();
    let mut se = child.stderr.take().unwrap();
    let t1 = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = so.read_to_end(&mut b);
        b
    });
    let t2 = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = se.read_to_end(&mut b);
        b
    });
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break Some(s);
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let cap = |b: Vec<u8>| {
        let s = String::from_utf8_lossy(&b).to_string();
        if s.len() > 100_000 {
            let mut i = s.len() - 100_000;
            while !s.is_char_boundary(i) {
                i += 1;
            }
            format!("…(truncated)\n{}", &s[i..])
        } else {
            s
        }
    };
    let stdout = cap(t1.join().unwrap_or_default());
    let stderr = cap(t2.join().unwrap_or_default());
    let code = match status {
        Some(s) => s.code().map(|c| c.to_string()).unwrap_or("signal".into()),
        None => format!("killed after {timeout}s timeout"),
    };
    Ok(format!("exit code: {code}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"))
}
