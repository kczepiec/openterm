//! AI providers: subscription accounts run through their vendor's own CLI.
//!
//! Two kinds: Claude (Claude Code CLI) and ChatGPT (Codex CLI). Every account owns its own
//! config folder (`CLAUDE_CONFIG_DIR` / `CODEX_HOME`), so each one signs in on its own.
//! The user signs in through the CLI's login command in a terminal tab; OpenTerm never sees
//! or stores the credentials, it only runs the installed CLI with that folder.
//! Agents run the CLI non-interactively and stream JSON; Claude's stream carries the
//! 5-hour and 7-day usage, which also drives the account pool.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use tauri::{ipc::Channel, AppHandle, Emitter, Manager};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::watch;

#[derive(Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq, Hash, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Claude,
    Codex,
}

impl Kind {
    fn bin(self) -> &'static str {
        match self { Kind::Claude => "claude", Kind::Codex => "codex" }
    }
    fn env(self) -> &'static str {
        match self { Kind::Claude => "CLAUDE_CONFIG_DIR", Kind::Codex => "CODEX_HOME" }
    }
    fn login_args(self) -> &'static [&'static str] {
        match self { Kind::Claude => &["auth", "login"], Kind::Codex => &["login"] }
    }
    fn logout_args(self) -> &'static [&'static str] {
        match self { Kind::Claude => &["auth", "logout"], Kind::Codex => &["logout"] }
    }
    fn label(self) -> &'static str {
        match self { Kind::Claude => "Claude", Kind::Codex => "ChatGPT" }
    }
}

#[derive(Clone, Serialize, Deserialize, Default, PartialEq, Debug)]
pub struct Window {
    pub utilization: f64,
    pub resets_at: i64,
}

#[derive(Clone, Serialize, Deserialize, Default, PartialEq, Debug)]
pub struct Usage {
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
    /// Unix seconds when this was read from a run.
    pub updated: i64,
}

impl Usage {
    /// Share of the tighter window still left, 0..1. Unknown usage counts as fully free.
    fn headroom(u: Option<&Usage>) -> f64 {
        let used = |w: &Option<Window>| w.as_ref().map(|w| w.utilization).unwrap_or(0.0);
        u.map(|u| 1.0 - used(&u.five_hour).max(used(&u.seven_day))).unwrap_or(1.0).clamp(0.0, 1.0)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    id: String,
    name: String,
    #[serde(default)]
    kind: Kind,
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Settings {
    #[serde(default)]
    default_kind: Kind,
    /// Kinds whose accounts form a pool: agents take the account with the most headroom.
    #[serde(default)]
    pooled: Vec<Kind>,
}

#[derive(Serialize, Deserialize, Default)]
struct Store {
    #[serde(default)]
    settings: Settings,
    #[serde(default)]
    accounts: Vec<Entry>,
    /// The "Always ask" list; None until the user changes it, then `approval::ASK_DEFAULTS` apply.
    #[serde(default)]
    ask_always: Option<Vec<String>>,
}

impl Store {
    fn has_codex(&self) -> bool {
        self.accounts.iter().any(|e| e.kind == Kind::Codex)
    }
}

#[derive(Serialize, Default)]
pub struct AuthStatus {
    logged_in: bool,
    email: Option<String>,
    subscription: Option<String>,
    method: Option<String>,
    org: Option<String>,
}

#[derive(Serialize)]
pub struct ProviderView {
    id: String,
    name: String,
    kind: Kind,
    usage: Option<Usage>,
    auth: AuthStatus,
    /// Agent runs on this account right now.
    running: u32,
}

#[derive(Serialize)]
pub struct Runtime {
    kind: Kind,
    path: Option<String>,
    version: Option<String>,
    /// OpenTerm's own copy of Codex.
    managed: bool,
}

fn lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

fn base_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_config_dir().map_err(|e| e.to_string())
}

fn store_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(base_dir(app)?.join("providers.json"))
}

fn config_dir(app: &AppHandle, id: &str) -> Result<PathBuf, String> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("invalid provider id".into());
    }
    Ok(base_dir(app)?.join("providers").join(id))
}

/// The config folders of the Claude accounts.
pub(crate) fn claude_dirs(app: &AppHandle) -> Result<Vec<PathBuf>, String> {
    load(app).accounts.iter().filter(|e| e.kind == Kind::Claude).map(|e| config_dir(app, &e.id)).collect()
}

/// Reads the store; the first version saved a bare list of Claude accounts.
fn parse_store(s: &str) -> Store {
    if s.trim_start().starts_with('[') {
        let accounts = serde_json::from_str::<Vec<Entry>>(s).unwrap_or_default();
        return Store { accounts, ..Default::default() };
    }
    serde_json::from_str::<Store>(s).unwrap_or_default()
}

fn load(app: &AppHandle) -> Store {
    store_path(app).map(|p| load_from(&p)).unwrap_or_default()
}

fn load_from(p: &Path) -> Store {
    std::fs::read_to_string(p).map(|s| parse_store(&s)).unwrap_or_default()
}

fn save(app: &AppHandle, st: &Store) -> Result<(), String> {
    let p = store_path(app)?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let s = serde_json::to_string_pretty(st).map_err(|e| e.to_string())?;
    std::fs::write(p, s).map_err(|e| e.to_string())
}

/// A CLI the user installed. GUI apps get a minimal PATH, so look in the usual install places too.
fn own_bin(kind: Kind) -> Option<PathBuf> {
    bin_in(kind, &cli_dirs())
}

fn bin_in(kind: Kind, dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().map(|d| d.join(kind.bin())).find(|p| p.is_file())
}

fn cli_dirs() -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut dirs: Vec<PathBuf> =
        std::env::var("PATH").unwrap_or_default().split(':').filter(|s| !s.is_empty()).map(PathBuf::from).collect();
    dirs.extend([
        home.join(".local/bin"),
        home.join(".claude/local"),
        home.join(".npm-global/bin"),
        home.join(".bun/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    dirs
}

/// The user's own CLI, else the Codex that OpenTerm installed.
fn find_bin(kind: Kind) -> Option<PathBuf> {
    own_bin(kind).or_else(|| crate::codex_install::binary().filter(|_| kind == Kind::Codex))
}

pub(crate) fn own_codex() -> Option<PathBuf> {
    own_bin(Kind::Codex)
}

/// Whether a ChatGPT (Codex) account is saved.
pub(crate) fn has_codex(app: &AppHandle) -> bool {
    load(app).has_codex()
}

/// Whether OpenTerm should keep a Codex of its own: for a saved ChatGPT account, and only when the
/// user has no Codex themselves.
pub(crate) fn codex_wanted(app: &AppHandle) -> bool {
    store_path(app).is_ok_and(|p| codex_wanted_in(&p, &cli_dirs()))
}

pub(crate) fn codex_wanted_in(store: &Path, dirs: &[PathBuf]) -> bool {
    load_from(store).has_codex() && bin_in(Kind::Codex, dirs).is_none()
}

fn cli(kind: Kind) -> Result<PathBuf, String> {
    find_bin(kind).ok_or_else(|| format!("{} CLI not found", kind.label()))
}

/// `--help` of each CLI binary, read once: which flags this install knows.
fn helps() -> &'static Mutex<HashMap<PathBuf, String>> {
    static H: OnceLock<Mutex<HashMap<PathBuf, String>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn cli_help(bin: &Path) -> String {
    if let Some(h) = helps().lock().ok().and_then(|m| m.get(bin).cloned()) {
        return h;
    }
    let run = tokio::process::Command::new(bin).arg("--help").stdin(Stdio::null()).kill_on_drop(true).output();
    let help = match tokio::time::timeout(std::time::Duration::from_secs(10), run).await {
        Ok(Ok(o)) => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => return String::new(),
    };
    if let Ok(mut m) = helps().lock() {
        m.insert(bin.to_path_buf(), help.clone());
    }
    help
}

/// Claude flags for cost and safety that only newer CLIs know; `help` is the CLI's `--help`, so an
/// older CLI gets none of them instead of failing. `appended`: the turn appends OpenTerm's system
/// prompt, which changes when memories change. The CLI otherwise freezes the system prompt for the
/// whole conversation, and moving the per-machine sections (git status, cwd) out of it keeps the
/// prompt cache valid across turns.
fn claude_turn_flags(help: &str, appended: bool, schema: Option<&str>, restricted: bool, fallback: Option<&str>) -> Vec<String> {
    let has = |f: &str| help.split(|c: char| c.is_whitespace() || c == ',').any(|w| w == f);
    let mut out: Vec<String> = vec![];
    if appended && has("--system-prompt-snapshot") {
        out.extend(["--system-prompt-snapshot".into(), "off".into()]);
    }
    if appended && has("--exclude-dynamic-system-prompt-sections") {
        out.push("--exclude-dynamic-system-prompt-sections".into());
    }
    if let Some(s) = schema.filter(|_| has("--json-schema")) {
        out.extend(["--json-schema".into(), s.into()]);
    }
    if restricted && has("--restricted") {
        out.push("--restricted".into());
        if has("--strict-mcp-config") {
            out.push("--strict-mcp-config".into());
        }
        // only the read tools: every other tool's definition costs tokens on each request
        if has("--tools") {
            out.extend(["--tools".into(), "Read,Glob,Grep".into()]);
        }
    }
    if let Some(m) = fallback.filter(|m| !m.trim().is_empty() && has("--fallback-model")) {
        out.extend(["--fallback-model".into(), m.trim().into()]);
    }
    out
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn command(kind: Kind, dir: &Path) -> Result<tokio::process::Command, String> {
    let bin = cli(kind)?;
    let mut c = tokio::process::Command::new(&bin);
    c.args(crate::codex_install::args(&bin)).env(kind.env(), dir).stdin(Stdio::null());
    Ok(c)
}

fn parse_auth(v: &Value) -> AuthStatus {
    let s = |k: &str| v.get(k).and_then(Value::as_str).filter(|x| !x.is_empty()).map(String::from);
    AuthStatus {
        logged_in: v.get("loggedIn").and_then(Value::as_bool).unwrap_or(false),
        email: s("email"),
        subscription: s("subscriptionType"),
        method: s("authMethod"),
        org: s("orgName"),
    }
}

/// `codex login status` prints one line and exits 0 only when signed in.
fn parse_codex_status(ok: bool, text: &str) -> AuthStatus {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    let logged_in = ok && !line.to_ascii_lowercase().starts_with("not logged in");
    let lower = line.to_ascii_lowercase();
    let method = if lower.contains("chatgpt") { Some("chatgpt".into()) } else if lower.contains("api key") { Some("api_key".into()) } else { None };
    AuthStatus { logged_in, method, ..Default::default() }
}

async fn auth_status(kind: Kind, dir: &Path) -> AuthStatus {
    let Ok(mut c) = command(kind, dir) else { return AuthStatus::default() };
    match kind {
        Kind::Claude => match c.args(["auth", "status", "--json"]).output().await {
            Ok(o) => serde_json::from_slice::<Value>(&o.stdout).map(|v| parse_auth(&v)).unwrap_or_default(),
            Err(_) => AuthStatus::default(),
        },
        Kind::Codex => match c.args(["login", "status"]).output().await {
            Ok(o) => {
                let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
                parse_codex_status(o.status.success(), &text)
            }
            Err(_) => AuthStatus::default(),
        },
    }
}

fn running() -> &'static Mutex<HashMap<String, u32>> {
    static R: OnceLock<Mutex<HashMap<String, u32>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn running_on(id: &str) -> u32 {
    running().lock().ok().and_then(|r| r.get(id).copied()).unwrap_or(0)
}

#[tauri::command]
pub async fn provider_runtimes() -> Vec<Runtime> {
    let mut out = vec![];
    for kind in [Kind::Claude, Kind::Codex] {
        let own = own_bin(kind);
        let path = own.clone().or_else(|| find_bin(kind));
        let managed = own.is_none() && path.is_some();
        let version = match &path {
            Some(_) if managed => crate::codex_install::version(),
            Some(p) => tokio::process::Command::new(p)
                .arg("--version")
                .stdin(Stdio::null())
                .output()
                .await
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|v| !v.is_empty()),
            None => None,
        };
        out.push(Runtime { kind, path: path.map(|p| p.to_string_lossy().into_owned()), version, managed });
    }
    out
}

#[tauri::command]
pub async fn providers_list(app: AppHandle) -> Result<Vec<ProviderView>, String> {
    let st = load(&app);
    let mut out = Vec::with_capacity(st.accounts.len());
    for e in st.accounts {
        let dir = config_dir(&app, &e.id)?;
        let auth = auth_status(e.kind, &dir).await;
        let running = running_on(&e.id);
        out.push(ProviderView { id: e.id, name: e.name, kind: e.kind, usage: e.usage, auth, running });
    }
    Ok(out)
}

#[tauri::command]
pub fn providers_settings(app: AppHandle) -> Settings {
    load(&app).settings
}

#[tauri::command]
pub fn providers_set_settings(app: AppHandle, settings: Settings) -> Result<(), String> {
    let _g = lock().lock().map_err(|e| e.to_string())?;
    let mut st = load(&app);
    st.settings = settings;
    save(&app, &st)
}

/// The "Always ask" list: the user's, or the defaults.
fn ask_always(st: &Store) -> Vec<String> {
    st.ask_always.clone().unwrap_or_else(|| crate::approval::ASK_DEFAULTS.iter().map(|s| s.to_string()).collect())
}

#[tauri::command]
pub fn agent_ask_get(app: AppHandle) -> Vec<String> {
    ask_always(&load(&app))
}

/// Saves the "Always ask" list; refuses it whole when one pattern is not valid. `None` restores the defaults.
#[tauri::command]
pub fn agent_ask_set(app: AppHandle, list: Option<Vec<String>>) -> Result<Vec<String>, String> {
    if let Some(bad) = list.iter().flatten().find(|p| !crate::approval::valid_ask_pattern(p)) {
        return Err(format!("not a valid pattern: {}", bad.chars().take(80).collect::<String>()));
    }
    let _g = lock().lock().map_err(|e| e.to_string())?;
    let mut st = load(&app);
    st.ask_always = list.map(|l| l.into_iter().fold(vec![], |mut v: Vec<String>, p| { if !v.contains(&p) { v.push(p); } v }));
    save(&app, &st)?;
    Ok(ask_always(&st))
}

#[tauri::command]
pub fn provider_add(app: AppHandle, kind: Option<Kind>, name: String) -> Result<String, String> {
    let kind = kind.unwrap_or_default();
    let _g = lock().lock().map_err(|e| e.to_string())?;
    let mut st = load(&app);
    let id = uuid::Uuid::new_v4().to_string();
    std::fs::create_dir_all(config_dir(&app, &id)?).map_err(|e| e.to_string())?;
    let n = st.accounts.iter().filter(|e| e.kind == kind).count() + 1;
    let name = if name.trim().is_empty() { format!("{} {n}", kind.label()) } else { name.trim().to_string() };
    st.accounts.push(Entry { id: id.clone(), name, kind, usage: None });
    save(&app, &st)?;
    Ok(id)
}

#[tauri::command]
pub fn provider_rename(app: AppHandle, id: String, name: String) -> Result<(), String> {
    let _g = lock().lock().map_err(|e| e.to_string())?;
    let mut st = load(&app);
    let e = st.accounts.iter_mut().find(|e| e.id == id).ok_or("unknown provider")?;
    e.name = name.trim().to_string();
    save(&app, &st)
}

fn kind_of(app: &AppHandle, id: &str) -> Result<Kind, String> {
    load(app).accounts.iter().find(|e| e.id == id).map(|e| e.kind).ok_or_else(|| "unknown provider".into())
}

/// Signs the account out (the CLI may keep its login outside the folder too), then forgets it.
#[tauri::command]
pub async fn provider_remove(app: AppHandle, id: String) -> Result<(), String> {
    let dir = config_dir(&app, &id)?;
    let kind = kind_of(&app, &id)?;
    if let Ok(mut c) = command(kind, &dir) {
        let _ = c.args(kind.logout_args()).output().await;
    }
    let _g = lock().lock().map_err(|e| e.to_string())?;
    let mut st = load(&app);
    st.accounts.retain(|e| e.id != id);
    save(&app, &st)?;
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

/// Shell command that signs this account in; the UI runs it in a terminal tab.
#[tauri::command]
pub fn provider_login_command(app: AppHandle, id: String) -> Result<String, String> {
    let dir = config_dir(&app, &id)?;
    let kind = kind_of(&app, &id)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let bin = cli(kind)?;
    Ok(format!(
        "{}={} {} {}",
        kind.env(),
        sh_quote(&dir.to_string_lossy()),
        sh_quote(&bin.to_string_lossy()),
        [crate::codex_install::args(&bin), kind.login_args()].concat().join(" ")
    ))
}

// ---------- agent runs ----------

#[derive(Clone, Serialize, PartialEq, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    /// Which account the run uses (sent first; matters when the pool picked it).
    Account { id: String, name: String },
    /// The CLI's own conversation id (Codex reports it; Claude uses the one we pass).
    Session { id: String },
    Text { text: String },
    Tool { name: String },
    Usage { usage: Usage },
    Done { result: String, is_error: bool, cost_usd: f64, duration_ms: u64 },
    Error { message: String },
}

fn window(v: Option<&Value>) -> Option<Window> {
    let v = v?;
    Some(Window {
        utilization: v.get("utilization")?.as_f64()?,
        resets_at: v.get("resetsAt").and_then(Value::as_i64).unwrap_or(0),
    })
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Maps one line of `claude -p --output-format stream-json` to UI events.
fn parse_claude(line: &str) -> Vec<AgentEvent> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
    match v.get("type").and_then(Value::as_str) {
        Some("assistant") => v
            .pointer("/message/content")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|c| match c.get("type").and_then(Value::as_str) {
                        Some("text") => c.get("text").and_then(Value::as_str).map(|t| AgentEvent::Text { text: t.into() }),
                        Some("tool_use") => c.get("name").and_then(Value::as_str).map(|n| AgentEvent::Tool { name: n.into() }),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        Some("rate_limit_event") => {
            let w = v.pointer("/rate_limit_info/unifiedWindows");
            let usage = Usage {
                five_hour: window(w.and_then(|w| w.get("five_hour"))),
                seven_day: window(w.and_then(|w| w.get("seven_day"))),
                updated: now(),
            };
            if usage.five_hour.is_none() && usage.seven_day.is_none() {
                vec![]
            } else {
                vec![AgentEvent::Usage { usage }]
            }
        }
        Some("result") => vec![AgentEvent::Done {
            // a run that failed to start has no result, only its errors
            // a `--json-schema` turn: its validated answer
            result: match v.get("structured_output").filter(|s| !s.is_null()).map(Value::to_string).or_else(|| v.get("result").and_then(Value::as_str).map(String::from)) {
                Some(r) => r,
                None => v.get("errors").and_then(Value::as_array).map(|e| e.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")).unwrap_or_default(),
            },
            is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            cost_usd: v.get("total_cost_usd").and_then(Value::as_f64).unwrap_or(0.0),
            duration_ms: v.get("duration_ms").and_then(Value::as_u64).unwrap_or(0),
        }],
        _ => vec![],
    }
}

/// Codex rate-limit snapshot (`primary` = 5-hour window, `secondary` = weekly), if a line has one.
fn codex_usage(v: &Value) -> Option<Usage> {
    let rl = v.get("rate_limits").or_else(|| v.pointer("/msg/rate_limits"))?;
    let w = |k: &str| -> Option<Window> {
        let x = rl.get(k)?;
        let used = x.get("used_percent")?.as_f64()? / 100.0;
        let resets_at = x
            .get("resets_at")
            .and_then(Value::as_i64)
            .or_else(|| x.get("resets_in_seconds").and_then(Value::as_i64).map(|s| now() + s))
            .unwrap_or(0);
        Some(Window { utilization: used, resets_at })
    };
    let u = Usage { five_hour: w("primary"), seven_day: w("secondary"), updated: now() };
    (u.five_hour.is_some() || u.seven_day.is_some()).then_some(u)
}

/// Maps one line of `codex exec --json` to UI events. `last` keeps the latest agent message,
/// which becomes the result when the turn completes.
fn parse_codex(line: &str, last: &mut String) -> Vec<AgentEvent> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
    let mut out = vec![];
    if let Some(u) = codex_usage(&v) {
        out.push(AgentEvent::Usage { usage: u });
    }
    match v.get("type").and_then(Value::as_str) {
        Some("thread.started") => {
            if let Some(id) = v.get("thread_id").and_then(Value::as_str) {
                out.push(AgentEvent::Session { id: id.into() });
            }
        }
        Some("item.completed") | Some("item.started") => {
            let started = v.get("type").and_then(Value::as_str) == Some("item.started");
            let item = v.get("item");
            match item.and_then(|i| i.get("type")).and_then(Value::as_str) {
                Some("agent_message") if !started => {
                    if let Some(t) = item.and_then(|i| i.get("text")).and_then(Value::as_str) {
                        *last = t.to_string();
                        out.push(AgentEvent::Text { text: t.into() });
                    }
                }
                Some("command_execution") if started => out.push(AgentEvent::Tool { name: "shell".into() }),
                Some("file_change") if started => out.push(AgentEvent::Tool { name: "edit".into() }),
                Some("mcp_tool_call") if started => {
                    let n = item.and_then(|i| i.get("tool")).and_then(Value::as_str).unwrap_or("mcp");
                    out.push(AgentEvent::Tool { name: n.into() });
                }
                Some("web_search") if started => out.push(AgentEvent::Tool { name: "web_search".into() }),
                _ => {}
            }
        }
        Some("turn.completed") => {
            out.push(AgentEvent::Done { result: last.clone(), is_error: false, cost_usd: 0.0, duration_ms: 0 })
        }
        Some("turn.failed") | Some("error") => {
            let m = v
                .pointer("/error/message")
                .or_else(|| v.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("Codex failed");
            out.push(AgentEvent::Error { message: m.into() });
        }
        _ => {}
    }
    out
}

fn record_usage(app: &AppHandle, id: &str, usage: &Usage) {
    let Ok(_g) = lock().lock() else { return };
    let mut st = load(app);
    if let Some(e) = st.accounts.iter_mut().find(|e| e.id == id) {
        e.usage = Some(usage.clone());
        if save(app, &st).is_ok() {
            let _ = app.emit("providers-changed", ());
        }
    }
}

/// A running `agent_run` turn: its cancel switch, and whether it is a group (team) turn.
struct Run {
    cancel: watch::Sender<bool>,
    team: bool,
}

type Runs = HashMap<String, Run>;

fn runs() -> &'static Mutex<Runs> {
    static R: OnceLock<Mutex<Runs>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Cancels the team turns in `map`; returns how many.
fn cancel_team(map: &Runs) -> usize {
    let mut n = 0;
    for r in map.values().filter(|r| r.team) {
        let _ = r.cancel.send(true);
        n += 1;
    }
    n
}

/// Stops every running team turn. A reload loses the page that tracked them, and an editor left
/// running could edit beside the next one.
pub fn cancel_team_runs() {
    if let Ok(r) = runs().lock() {
        cancel_team(&r);
    }
}

/// Picks the account for a run: the most headroom when the kind is pooled (fewer running
/// agents breaks ties), otherwise the first signed-in one.
fn pick<'a>(candidates: &'a [(Entry, u32)], pooled: bool) -> Option<&'a Entry> {
    if !pooled {
        return candidates.first().map(|(e, _)| e);
    }
    candidates
        .iter()
        .max_by(|(a, ra), (b, rb)| {
            Usage::headroom(a.usage.as_ref())
                .partial_cmp(&Usage::headroom(b.usage.as_ref()))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(rb.cmp(ra))
        })
        .map(|(e, _)| e)
}

async fn choose(app: &AppHandle, provider_id: Option<String>, kind: Option<Kind>) -> Result<Entry, String> {
    let st = load(app);
    if let Some(id) = provider_id.filter(|s| !s.is_empty()) {
        return st.accounts.into_iter().find(|e| e.id == id).ok_or_else(|| "unknown provider".into());
    }
    let kind = kind.unwrap_or(st.settings.default_kind);
    let mut candidates = vec![];
    for e in st.accounts.into_iter().filter(|e| e.kind == kind) {
        if auth_status(kind, &config_dir(app, &e.id)?).await.logged_in {
            let r = running_on(&e.id);
            candidates.push((e, r));
        }
    }
    pick(&candidates, st.settings.pooled.contains(&kind))
        .cloned()
        .ok_or_else(|| format!("No signed-in {} account", kind.label()))
}

/// Every saved account's kind, and the kind used when none is named (for the automation runner).
pub(crate) fn account_kinds(app: &AppHandle) -> (std::collections::HashMap<String, Kind>, Kind) {
    let st = load(app);
    (st.accounts.into_iter().map(|e| (e.id, e.kind)).collect(), st.settings.default_kind)
}

/// For the background task queue: a signed-in account that runs nothing right now and isn't in
/// `reserved`. `Ok(None)` means every matching account is busy; `Err` means none is signed in.
pub(crate) async fn free_account(
    app: &AppHandle,
    provider_id: Option<&str>,
    kind: Option<Kind>,
    reserved: &std::collections::HashSet<String>,
) -> Result<Option<(String, String)>, String> {
    let st = load(app);
    let busy = |id: &str| reserved.contains(id) || running_on(id) > 0;
    if let Some(id) = provider_id.filter(|s| !s.is_empty()) {
        let e = st.accounts.into_iter().find(|e| e.id == id).ok_or("unknown provider")?;
        if !auth_status(e.kind, &config_dir(app, &e.id)?).await.logged_in {
            return Err(format!("{} is not signed in", e.name));
        }
        return Ok((!busy(&e.id)).then(|| (e.id.clone(), e.name.clone())));
    }
    let kind = kind.unwrap_or(st.settings.default_kind);
    let mut signed = 0;
    let mut free = vec![];
    for e in st.accounts.into_iter().filter(|e| e.kind == kind) {
        if auth_status(kind, &config_dir(app, &e.id)?).await.logged_in {
            signed += 1;
            if !busy(&e.id) {
                free.push((e, 0));
            }
        }
    }
    if signed == 0 {
        return Err(format!("No signed-in {} account", kind.label()));
    }
    Ok(pick(&free, st.settings.pooled.contains(&kind)).map(|e| (e.id.clone(), e.name.clone())))
}

/// `auto`: Claude's own classifier allows what it judges safe and asks the rest (Codex: as default).
const PERMISSION_MODES: [&str; 5] = ["default", "acceptEdits", "auto", "plan", "bypassPermissions"];

/// Codex has no "default with prompts", so a group reader gets the read-only sandbox explicitly.
fn codex_sandbox(mode: &str, team_role: Option<&str>) -> &'static str {
    if matches!(team_role, Some("reader" | "orchestrator")) {
        return "read-only";
    }
    match mode {
        "plan" => "read-only",
        "bypassPermissions" => "danger-full-access",
        _ => "workspace-write",
    }
}

/// The effective permission mode of a group member: an editor edits but asks for the rest, a
/// reader asks and cannot edit, the orchestrator runs like a reader and may call `team_ask`.
fn group_mode(mode: &str, team_role: Option<&str>) -> String {
    match team_role {
        Some("editor") => "acceptEdits",
        Some("reader") => "default",
        Some("orchestrator") => "default",
        _ => mode,
    }
    .to_string()
}

struct Running(String);
impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(mut r) = running().lock() {
            if let Some(n) = r.get_mut(&self.0) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    r.remove(&self.0);
                }
            }
        }
    }
}

/// One agent turn, as `agent_run` and the automation runner start it.
#[derive(Clone)]
pub(crate) struct AgentReq {
    pub provider_id: Option<String>,
    pub kind: Option<Kind>,
    pub prompt: String,
    pub model: Option<String>,
    pub cwd: Option<String>,
    pub permission_mode: Option<String>,
    /// Conversation id: Claude starts it with this id, or resumes it; Codex resumes it.
    pub session_id: Option<String>,
    pub resume: bool,
    /// Extra system instructions (an agent's role and memory). Claude gets them on every turn as an
    /// appended system prompt; Codex has no such flag, so they lead the prompt of the first turn.
    pub system: Option<String>,
    /// The agent has skills attached: give Claude read access to the skill library.
    pub skills: bool,
    /// Ids of OpenTerm MCP servers to give this turn.
    pub mcp: Vec<String>,
    /// Attached files; Claude gets read access to the folders they are in.
    pub files: Vec<String>,
    /// An agent's chat turn: it gets the board tools, speaking for this agent and chat.
    pub board: Option<crate::board_mcp::BoardRun>,
    /// Patterns the user saved with "Always allow" for this agent or chat.
    pub allow: Vec<String>,
    /// Role in a group chat: "orchestrator", "reader" or "editor". Sets the turn's mode and tools.
    pub team_role: Option<String>,
    /// A turn that may not take board cards (a flow run from a thread), as in a group turn.
    pub no_cards: bool,
    /// JSON Schema the final answer must follow (Claude's `--json-schema`; Codex ignores it). The
    /// validated answer comes back as the result, serialized.
    pub schema: Option<String>,
    /// A read-only judgement (an agent Condition): Claude runs `--restricted` with only the MCP
    /// servers OpenTerm gives it, so no shell, and no settings, hooks or servers from the repo.
    pub restricted: bool,
    /// Claude model to fall back to when the main one is busy.
    pub fallback_model: Option<String>,
}

/// Claude's permission flags for a turn. In `default`, `acceptEdits` and `auto` a turn with the board
/// server asks the user (through its `approve` tool) for anything not on the base list or the saved
/// patterns, in `auto` only what Claude's classifier doesn't allow itself; attached servers are no
/// longer allowed wholesale. `plan` stays read-only and `bypassPermissions` allows everything but
/// the "Always ask" list (`ask`), which every mode gets as ask rules: those go to the user even
/// when an allow rule matches. The board tools are always allowed, since they only propose cards or
/// start the agent's own tasks. `servers`: each attached server's id and URL.
pub(crate) fn claude_permission_args(mode: &str, board: bool, servers: &[(String, String)], allow: &[String], team_role: Option<&str>, ask: &[String]) -> Vec<String> {
    let asks = board && matches!(mode, "default" | "acceptEdits" | "auto");
    // bypass asks only for the "Always ask" list; plan never runs anything to ask about
    let prompts = asks || (board && mode == "bypassPermissions");
    let mut allowed: Vec<String> = if asks {
        let mut v = crate::approval::base_allow(servers);
        v.extend(allow.iter().filter(|p| crate::approval::valid_pattern(p)).cloned());
        v
    } else if mode != "plan" {
        servers.iter().map(|(id, _)| format!("mcp__{id}")).collect()
    } else {
        vec![]
    };
    if board {
        allowed.extend(crate::board_mcp::allowed_tools());
        if team_role == Some("orchestrator") {
            allowed.push(format!("mcp__{}__team_ask", crate::board_mcp::NAME));
        }
    }
    let mut out = vec![];
    if prompts {
        out.extend(["--permission-prompt-tool".to_string(), format!("mcp__{}__approve", crate::board_mcp::NAME)]);
    }
    // writing forms of allowed commands, and the user's "Always ask" list, go to the user
    // The browser actions ask in every running mode, also in bypassPermissions, and no user list
    // can remove them: `ask_settings` puts the fixed rules first.
    let mut fixed: Vec<&str> = if asks { crate::approval::ASK_ALWAYS.to_vec() } else { vec![] };
    if prompts {
        fixed.extend(crate::approval::BROWSER_ACTIONS);
    }
    if let Some(s) = crate::approval::ask_settings(&fixed, ask) {
        out.extend(["--settings".to_string(), s]);
    }
    if !allowed.is_empty() {
        out.push("--allowedTools".into());
        out.extend(allowed);
    }
    if matches!(team_role, Some("reader" | "orchestrator")) {
        out.push("--disallowedTools".into());
        out.extend(["Edit", "Write", "MultiEdit", "NotebookEdit"].map(String::from));
    }
    out
}

/// Runs one agent turn and streams its events. Give `provider_id` for a fixed account, or
/// leave it out to use `kind` (or the default kind), pooled if that kind is pooled.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn agent_run(
    app: AppHandle,
    run_id: String,
    provider_id: Option<String>,
    kind: Option<Kind>,
    prompt: String,
    model: Option<String>,
    cwd: Option<String>,
    permission_mode: Option<String>,
    session_id: Option<String>,
    resume: Option<bool>,
    system: Option<String>,
    skills: Option<bool>,
    mcp: Option<Vec<String>>,
    files: Option<Vec<String>>,
    board: Option<crate::board_mcp::BoardRun>,
    allow: Option<Vec<String>>,
    team_role: Option<String>,
    on_event: Channel<AgentEvent>,
) -> Result<(), String> {
    let (tx, rx) = watch::channel(false);
    runs().lock().map_err(|e| e.to_string())?.insert(run_id.clone(), Run { cancel: tx, team: team_role.is_some() });
    let req = AgentReq { provider_id, kind, prompt, model, cwd, permission_mode, session_id, resume: resume.unwrap_or(false), system, skills: skills.unwrap_or(false), mcp: mcp.unwrap_or_default(), files: files.unwrap_or_default(), board, allow: allow.unwrap_or_default(), team_role, no_cards: false, schema: None, restricted: false, fallback_model: None };
    let res = run_turn(&app, req, rx, &mut |ev| {
        let _ = on_event.send(ev);
    })
    .await;
    if let Ok(mut r) = runs().lock() {
        r.remove(&run_id);
    }
    res
}

/// The board identity a turn registers: group turns and `no_cards` turns cannot take cards.
/// `claude` says the turn may be given the browser tools (see `browser_turn`).
fn board_run(b: crate::board_mcp::BoardRun, team_role: Option<&str>, no_cards: bool, claude: bool) -> crate::board_mcp::BoardRun {
    crate::board_mcp::BoardRun { group: team_role.is_some() || no_cards, claude, ..b }
}

/// Whether a turn may be given the browser tools: Claude only (the approval rules that make each
/// action ask are Claude's), and not a read-only judgement, which takes no settings, nor a turn
/// in `plan`, which has no prompt to ask with.
fn browser_turn(kind: Kind, restricted: bool, mode: &str) -> bool {
    kind == Kind::Claude && !restricted && mode != "plan"
}

/// Runs one agent turn; `emit` gets every event. Setting `cancel` to true stops it.
pub(crate) async fn run_turn(
    app: &AppHandle,
    req: AgentReq,
    mut cancel: watch::Receiver<bool>,
    emit: &mut (dyn FnMut(AgentEvent) + Send),
) -> Result<(), String> {
    let AgentReq { provider_id, kind, prompt, model, cwd, permission_mode, session_id, resume, system, skills, mcp, files, board, allow, team_role, no_cards, schema, restricted, fallback_model } = req;
    let servers = crate::agent_mcp::resolve(app, &mcp)?;
    // removed when the turn ends
    let mut _mcp_file = None;
    let system = system.filter(|s| !s.trim().is_empty());
    let mut prompt = prompt;
    let mode = permission_mode.unwrap_or_else(|| "default".into());
    if !PERMISSION_MODES.contains(&mode.as_str()) {
        return Err(format!("unknown permission mode: {mode}"));
    }
    let mode = group_mode(&mode, team_role.as_deref());
    let session = session_id.filter(|s| !s.is_empty());
    if let Some(s) = &session {
        // passed as a CLI argument: never let it read as a flag
        if s.starts_with('-') || !s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err("invalid session id".into());
        }
    }
    let acc = choose(app, provider_id, kind).await?;
    // the board tools, for this turn only; the token is dropped with `_board`
    let claude = browser_turn(acc.kind, restricted, &mode);
    let _board = board.and_then(|b| crate::board_mcp::register(app, board_run(b, team_role.as_deref(), no_cards, claude)));
    let board_ep = _board.as_ref().map(|a| (a.url.clone(), a.token.clone()));
    let dir = config_dir(app, &acc.id)?;
    let bin = cli(acc.kind)?;
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.args(crate::codex_install::args(&bin)).env(acc.kind.env(), &dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let model = model.filter(|m| !m.trim().is_empty());
    match acc.kind {
        Kind::Claude => {
            cmd.args(["-p", "--output-format", "stream-json", "--verbose", "--permission-mode", &mode]);
            if let Some(m) = &model {
                cmd.args(["--model", m.trim()]);
            }
            if let Some(s) = &session {
                cmd.args([if resume { "--resume" } else { "--session-id" }, s.as_str()]);
            }
            if let Some(sys) = &system {
                cmd.args(["--append-system-prompt", sys.as_str()]);
            }
            let help = cli_help(&cli(acc.kind)?).await;
            cmd.args(claude_turn_flags(&help, system.is_some(), schema.as_deref(), restricted, fallback_model.as_deref()));
            if skills {
                cmd.arg("--add-dir").arg(crate::skills::root(app)?);
            }
            let mut dirs: Vec<PathBuf> = files.iter().filter_map(|f| PathBuf::from(f).parent().map(|p| p.to_path_buf())).filter(|p| p.is_absolute() && p.is_dir()).collect();
            dirs.sort();
            dirs.dedup();
            for d in dirs {
                cmd.arg("--add-dir").arg(d);
            }
            if !servers.is_empty() || board_ep.is_some() {
                let f = crate::agent_mcp::write_claude_config(app, &servers, board_ep.as_ref())?;
                cmd.arg("--mcp-config").arg(&f.0);
                _mcp_file = Some(f);
            }
            // outside the MCP block: a reader's edit ban must hold even when the board failed to start
            let ids: Vec<(String, String)> = servers.iter().map(|s| (s.id.clone(), s.url.clone())).collect();
            // a restricted judgement turn has no shell to ask about and takes no extra settings
            let ask = if restricted { vec![] } else { ask_always(&load(app)) };
            cmd.args(claude_permission_args(&mode, board_ep.is_some(), &ids, &allow, team_role.as_deref(), &ask));
        }
        Kind::Codex => {
            let (mut overrides, mut env) = crate::agent_mcp::codex_overrides(&servers);
            if let Some((url, token)) = &board_ep {
                let p = format!("mcp_servers.{}", crate::board_mcp::NAME);
                overrides.push(format!("{p}.url={}", serde_json::to_string(url).unwrap_or_default()));
                overrides.push(format!("{p}.bearer_token_env_var=\"OPENTERM_BOARD_TOKEN\""));
                env.push(("OPENTERM_BOARD_TOKEN".into(), token.clone()));
            }
            cmd.envs(env);
            for o in &overrides {
                cmd.args(["-c", o]);
            }
            if let (Some(sys), false) = (&system, resume) {
                prompt = format!("<agent_context>\n{}\n</agent_context>\n\n{prompt}", sys.trim());
            }
            match session.as_deref().filter(|_| resume) {
                // `exec resume` has no --sandbox flag; the same setting goes in as config
                Some(s) => {
                    cmd.args(["exec", "resume", "--json", "--skip-git-repo-check"]);
                    if mode == "bypassPermissions" {
                        cmd.arg("--dangerously-bypass-approvals-and-sandbox");
                    } else {
                        cmd.args(["-c", &format!("sandbox_mode=\"{}\"", codex_sandbox(&mode, team_role.as_deref()))]);
                    }
                    if let Some(m) = &model {
                        cmd.args(["--model", m.trim()]);
                    }
                    cmd.args([s, "-"]);
                }
                None => {
                    cmd.args(["exec", "--json", "--skip-git-repo-check", "--sandbox", codex_sandbox(&mode, team_role.as_deref())]);
                    if let Some(m) = &model {
                        cmd.args(["--model", m.trim()]);
                    }
                    cmd.arg("-");
                }
            }
        }
    }
    match cwd.filter(|c| !c.trim().is_empty()) {
        Some(c) => cmd.current_dir(c),
        None => cmd.current_dir(dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))),
    };
    // declared before the child, so the conversation is free only once the CLI is gone
    let mut turn = match acc.kind {
        Kind::Claude => Some(crate::transcripts::Turn::begin(app, session.as_deref()).await?),
        Kind::Codex => None,
    };
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    // the prompt goes through stdin, so its length and contents never touch argv
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(prompt.as_bytes()).await.map_err(|e| e.to_string())?;
    }
    *running().lock().map_err(|e| e.to_string())?.entry(acc.id.clone()).or_insert(0) += 1;
    let _running = Running(acc.id.clone());
    emit(AgentEvent::Account { id: acc.id.clone(), name: acc.name.clone() });

    let stdout = child.stdout.take().ok_or("no stdout")?;
    let mut stderr = child.stderr.take().ok_or("no stderr")?;
    let mut lines = BufReader::new(stdout).lines();
    let mut finished = false;
    let mut last = String::new();
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(l)) => {
                    if let Some(turn) = &mut turn { turn.saw(&l).await; }
                    let events = match acc.kind { Kind::Claude => parse_claude(&l), Kind::Codex => parse_codex(&l, &mut last) };
                    for ev in events {
                        if let AgentEvent::Usage { usage } = &ev { record_usage(app, &acc.id, usage); }
                        if matches!(ev, AgentEvent::Done { .. } | AgentEvent::Error { .. }) { finished = true; }
                        emit(ev);
                    }
                }
                _ => break,
            },
            // a dropped sender is not a stop
            _ = async { while !*cancel.borrow() { if cancel.changed().await.is_err() { std::future::pending::<()>().await } } } => {
                let _ = child.kill().await;
                emit(AgentEvent::Error { message: "Stopped".into() });
                finished = true;
                break;
            }
        }
    }
    let status = child.wait().await.ok();
    if !finished {
        let mut err = String::new();
        let _ = tokio::io::AsyncReadExt::read_to_string(&mut stderr, &mut err).await;
        let message = match err.trim() {
            "" => format!("{} exited with {}", acc.kind.bin(), status.map(|s| s.to_string()).unwrap_or_default()),
            e => e.chars().take(2000).collect(),
        };
        emit(AgentEvent::Error { message });
    }
    Ok(())
}

#[tauri::command]
pub fn agent_cancel(run_id: String) -> Result<(), String> {
    if let Some(r) = runs().lock().map_err(|e| e.to_string())?.get(&run_id) {
        let _ = r.cancel.send(true);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(mode: &str, board: bool, allow: &[&str]) -> Vec<String> {
        let servers = vec![("figma".to_string(), "https://mcp.figma.com/mcp".to_string())];
        claude_permission_args(mode, board, &servers, &allow.iter().map(|s| s.to_string()).collect::<Vec<_>>(), None, &[])
    }
    fn allowed(a: &[String]) -> Vec<String> {
        a.iter().skip_while(|x| *x != "--allowedTools").skip(1).take_while(|x| !x.starts_with("--")).cloned().collect()
    }

    #[test]
    fn turn_flags_follow_the_cli() {
        let new = "  --json-schema <schema>  x\n  --restricted  r\n  --strict-mcp-config  s\n  --tools <tools...>  t\n  --system-prompt-snapshot <on|off>  p\n  --exclude-dynamic-system-prompt-sections\n  --fallback-model <model>  f";
        let all = claude_turn_flags(new, true, Some("{}"), true, Some("sonnet"));
        assert_eq!(
            all,
            ["--system-prompt-snapshot", "off", "--exclude-dynamic-system-prompt-sections", "--json-schema", "{}", "--restricted", "--strict-mcp-config", "--tools", "Read,Glob,Grep", "--fallback-model", "sonnet"]
        );
        // a plain turn with no appended prompt changes nothing
        assert!(claude_turn_flags(new, false, None, false, None).is_empty());
        // an older CLI gets none of them, rather than failing on an unknown flag
        assert!(claude_turn_flags("  --model <m>\n  --resume", true, Some("{}"), true, Some("sonnet")).is_empty());
        // a flag is a whole word, not a prefix of another
        assert!(claude_turn_flags("  --restricted-mode", false, None, true, None).is_empty());
    }

    #[test]
    fn no_cards_turns_refuse_cards() {
        let b = || crate::board_mcp::BoardRun { agent_id: "a".into(), chat_id: "c".into(), agent_name: "A".into(), cwd: None, team: None, group: false, claude: false };
        assert!(board_run(b(), None, true, false).group);
        assert!(board_run(b(), Some("editor"), false, false).group);
        assert!(!board_run(b(), None, false, false).group);
        assert!(board_run(b(), None, false, true).claude);
    }

    #[test]
    fn auto_is_a_mode() {
        assert!(PERMISSION_MODES.contains(&"auto"));
        assert_eq!(codex_sandbox("auto", None), codex_sandbox("default", None));
        assert_eq!(group_mode("auto", Some("reader")), "default");
        assert_eq!(group_mode("auto", None), "auto");
    }

    fn ask_rules(a: &[String]) -> Vec<String> {
        let i = a.iter().position(|x| x == "--settings").expect("ask rules");
        assert_eq!(a.iter().filter(|x| *x == "--settings").count(), 1, "one --settings");
        let v: Value = serde_json::from_str(&a[i + 1]).unwrap();
        v.pointer("/permissions/ask").and_then(Value::as_array).unwrap().iter().map(|r| r.as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn every_mode_gets_the_always_ask_list() {
        let user: Vec<String> = vec!["Bash(rm:*)".into(), "Bash(git push:*)".into(), "Bash(x\"}:*)".into()];
        for mode in ["default", "acceptEdits", "auto", "plan", "bypassPermissions"] {
            let a = claude_permission_args(mode, true, &[], &["Bash(git push:*)".into()], None, &user);
            let rules = ask_rules(&a);
            assert!(rules.contains(&"Bash(rm:*)".into()) && rules.contains(&"Bash(git push:*)".into()), "{mode}");
            assert!(!rules.iter().any(|r| r.contains('"')), "{mode}");
            assert_eq!(a.contains(&"--permission-prompt-tool".to_string()), mode != "plan", "{mode}");
        }
        // no board server: the rules still hold (Claude denies what it can't ask)
        assert!(ask_rules(&claude_permission_args("default", false, &[], &[], None, &user)).contains(&"Bash(rm:*)".into()));
        assert!(claude_permission_args("default", false, &[], &[], None, &[]).is_empty());
    }

    #[test]
    fn unattended_runs_deny_rather_than_wait() {
        // an automation run outside a thread has no board server: no prompt tool, so an Always ask
        // command is denied at once instead of waiting for a click that never comes
        let ask: Vec<String> = vec!["Bash(rm:*)".into(), "Bash(git push:*)".into()];
        for mode in ["default", "acceptEdits", "auto", "bypassPermissions"] {
            let a = claude_permission_args(mode, false, &[], &[], None, &ask);
            assert!(!a.contains(&"--permission-prompt-tool".to_string()), "{mode}");
            assert!(ask_rules(&a).contains(&"Bash(rm:*)".to_string()), "{mode}");
        }
        // a thread run or a plain agent turn has it, and gets asked
        assert!(claude_permission_args("bypassPermissions", true, &[], &[], None, &ask).contains(&"--permission-prompt-tool".to_string()));
    }

    #[test]
    fn asking_modes_use_the_prompt_tool() {
        for mode in ["default", "acceptEdits", "auto"] {
            let a = args(mode, true, &["Bash(git push:*)", "Bash(rm:*)"]);
            let i = a.iter().position(|x| x == "--permission-prompt-tool").expect(mode);
            assert_eq!(a[i + 1], "mcp__openterm_board__approve");
            let al = allowed(&a);
            assert!(al.contains(&"mcp__openterm_board__board_add_card".to_string()));
            assert!(!al.iter().any(|x| x == "mcp__openterm_board" || x.ends_with("__approve")));
            assert!(al.contains(&"Bash(git push:*)".to_string()));
            assert!(!al.contains(&"Bash(rm:*)".to_string()));
            assert!(!al.contains(&"mcp__figma".to_string()));
            for b in crate::approval::base_allow(&[]) {
                assert!(al.contains(&b), "{b}");
            }
            let i = a.iter().position(|x| x == "--settings").expect("ask rules");
            let v: Value = serde_json::from_str(&a[i + 1]).unwrap();
            assert!(v.pointer("/permissions/ask").and_then(Value::as_array).unwrap().iter().any(|r| r == "Bash(git diff *--output*)"));
        }
    }

    #[test]
    fn browser_actions_ask_in_every_running_mode() {
        for mode in ["default", "acceptEdits", "auto", "bypassPermissions"] {
            let a = args(mode, true, &[]);
            let rules = ask_rules(&a);
            for b in crate::approval::BROWSER_ACTIONS {
                assert!(rules.contains(&b.to_string()), "{mode} {b}");
                assert!(!allowed(&a).contains(&b.to_string()), "{mode} {b}");
            }
            assert!(a.contains(&"--permission-prompt-tool".to_string()), "{mode}");
            // the user's own list cannot take them out, whatever it holds
            let user: Vec<String> = vec!["Bash(rm:*)".into()];
            let a = claude_permission_args(mode, true, &[], &[], None, &user);
            assert!(crate::approval::BROWSER_ACTIONS.iter().all(|b| ask_rules(&a).contains(&b.to_string())), "{mode}");
        }
        // plan never runs anything to ask about, and offers no browser tools
        let p = args("plan", true, &[]);
        assert!(!p.contains(&"--permission-prompt-tool".to_string()));
        assert!(!browser_turn(Kind::Claude, false, "plan"));
        // only the handoff is allowed in advance; the reads ask like any tool
        for mode in ["default", "acceptEdits", "auto", "bypassPermissions"] {
            assert!(!allowed(&args(mode, true, &[])).iter().any(|t| t.contains("browser_") && !t.ends_with("browser_handoff")), "{mode}");
        }
    }

    #[test]
    fn the_rules_are_there_whenever_the_tools_are_offered() {
        let b = || crate::board_mcp::BoardRun { agent_id: "a".into(), chat_id: "c".into(), agent_name: "A".into(), cwd: None, team: None, group: false, claude: false };
        for kind in [Kind::Claude, Kind::Codex] {
            for restricted in [false, true] {
                for mode in PERMISSION_MODES {
                    for role in [None, Some("reader"), Some("editor"), Some("orchestrator")] {
                        let mode = group_mode(mode, role);
                        let run = board_run(b(), role, false, browser_turn(kind, restricted, &mode));
                        if crate::board_mcp::browser_offered(&run) {
                            assert_eq!(kind, Kind::Claude);
                            let rules = ask_rules(&claude_permission_args(&mode, true, &[], &[], role, &[]));
                            assert!(crate::approval::BROWSER_ACTIONS.iter().all(|a| rules.contains(&a.to_string())), "{mode}");
                        }
                    }
                }
            }
        }
        // a plain agent turn does get them
        assert_eq!(crate::board_mcp::browser_offered(&board_run(b(), None, false, browser_turn(Kind::Claude, false, "default"))), crate::browser::AVAILABLE);
        // a judgement turn, a Codex turn and a plan turn do not
        assert!(!browser_turn(Kind::Claude, true, "default") && !browser_turn(Kind::Codex, false, "default") && !browser_turn(Kind::Claude, false, "plan"));
    }

    #[test]
    fn user_pattern_cannot_allow_browser_action() {
        let click = "mcp__openterm_board__browser_click";
        let a = args("auto", true, &[click, "mcp__openterm_board", "mcp__openterm_board__*"]);
        assert!(ask_rules(&a).contains(&click.to_string()));
        // refused as a pattern too, so nothing allows it, and a saved answer cannot either
        let al = allowed(&a);
        assert!(!al.iter().any(|t| t == click || t == "mcp__openterm_board" || t.ends_with("__*")), "{al:?}");
    }

    #[test]
    fn plan_and_bypass_keep_their_rules() {
        let p = args("plan", true, &["Bash(git push:*)"]);
        assert!(!p.contains(&"--permission-prompt-tool".to_string()));
        assert_eq!(allowed(&p), crate::board_mcp::allowed_tools());
        let b = args("bypassPermissions", true, &[]);
        // the prompt tool is there for the "Always ask" list and the browser actions only; nothing else is asked
        assert!(b.contains(&"--permission-prompt-tool".to_string()));
        assert_eq!(ask_rules(&b), crate::approval::BROWSER_ACTIONS.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let mut al = allowed(&b);
        al.sort();
        let mut want = crate::board_mcp::allowed_tools();
        want.push("mcp__figma".into());
        want.sort();
        assert_eq!(al, want);
    }

    #[test]
    fn group_roles_set_modes_and_tools() {
        assert_eq!(group_mode("bypassPermissions", Some("editor")), "acceptEdits");
        assert_eq!(group_mode("acceptEdits", Some("reader")), "default");
        assert_eq!(group_mode("acceptEdits", Some("orchestrator")), "default");
        assert_eq!(group_mode("bypassPermissions", None), "bypassPermissions");
        let r = claude_permission_args("default", true, &[], &["Bash(npm test:*)".into(), "Bash(rm:*)".into()], Some("reader"), &[]);
        let i = r.iter().position(|x| x == "--disallowedTools").expect("readers can't edit");
        assert_eq!(&r[i + 1..i + 5], ["Edit", "Write", "MultiEdit", "NotebookEdit"]);
        assert!(r.contains(&"Bash(npm test:*)".to_string()) && !r.contains(&"Bash(rm:*)".to_string()));
        assert!(r.contains(&"--permission-prompt-tool".to_string()));
        let o = claude_permission_args("default", true, &[], &["Bash(npm test:*)".into()], Some("orchestrator"), &[]);
        assert!(o.contains(&"mcp__openterm_board__team_ask".to_string()));
        assert!(!allowed(&o).contains(&"mcp__openterm_board__approve".to_string()), "approve is the prompt tool, never allowed outright");
        assert!(o.contains(&"--permission-prompt-tool".to_string()) && o.contains(&"Bash(npm test:*)".to_string()));
        let i = o.iter().position(|x| x == "--disallowedTools").expect("orchestrators can't edit");
        assert_eq!(&o[i + 1..i + 5], ["Edit", "Write", "MultiEdit", "NotebookEdit"]);
        assert_eq!(codex_sandbox("default", Some("orchestrator")), "read-only");
        assert!(!claude_permission_args("default", true, &[], &[], Some("reader"), &[]).iter().any(|x| x.ends_with("team_ask")));
    }

    #[test]
    fn reset_cancels_only_team_runs() {
        let mut map = Runs::new();
        let (team_tx, team_rx) = watch::channel(false);
        let (solo_tx, solo_rx) = watch::channel(false);
        let (done_tx, done_rx) = watch::channel(false);
        map.insert("team".into(), Run { cancel: team_tx, team: true });
        map.insert("solo".into(), Run { cancel: solo_tx, team: false });
        map.insert("done".into(), Run { cancel: done_tx, team: true });
        // a run that ended is gone from the registry, so reset can't reach it
        map.remove("done");
        assert_eq!(cancel_team(&map), 1);
        assert!(*team_rx.borrow());
        assert!(!*solo_rx.borrow());
        assert!(!*done_rx.borrow());
    }

    #[test]
    fn readers_cannot_edit_without_board_or_servers() {
        let r = claude_permission_args("default", false, &[], &[], Some("reader"), &[]);
        assert_eq!(r, ["--disallowedTools", "Edit", "Write", "MultiEdit", "NotebookEdit"]);
        assert!(claude_permission_args("default", false, &[], &[], None, &[]).is_empty());
    }

    #[test]
    fn codex_readers_are_read_only() {
        assert_eq!(codex_sandbox(&group_mode("acceptEdits", Some("reader")), Some("reader")), "read-only");
        assert_eq!(codex_sandbox(&group_mode("bypassPermissions", Some("editor")), Some("editor")), "workspace-write");
    }

    #[test]
    fn no_board_no_prompt_tool() {
        let a = args("default", false, &[]);
        assert!(!a.contains(&"--permission-prompt-tool".to_string()));
        assert_eq!(allowed(&a), vec!["mcp__figma".to_string()]);
    }

    fn entry(id: &str, five: Option<f64>, seven: Option<f64>) -> Entry {
        let w = |u: Option<f64>| u.map(|utilization| Window { utilization, resets_at: 0 });
        let usage = (five.is_some() || seven.is_some()).then(|| Usage { five_hour: w(five), seven_day: w(seven), updated: 0 });
        Entry { id: id.into(), name: id.into(), kind: Kind::Claude, usage }
    }

    #[test]
    fn codex_reports_its_thread_id() {
        let mut last = String::new();
        let ev = parse_codex(r#"{"type":"thread.started","thread_id":"0199a-b2"}"#, &mut last);
        assert_eq!(ev, vec![AgentEvent::Session { id: "0199a-b2".into() }]);
    }

    #[test]
    fn parses_text_and_tools() {
        let l = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"},{"type":"tool_use","name":"Bash","input":{}}]}}"#;
        assert_eq!(parse_claude(l), vec![AgentEvent::Text { text: "hi".into() }, AgentEvent::Tool { name: "Bash".into() }]);
        // a tool item keeps the name only: typed text never reaches the thread through it
        let l = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__openterm_board__browser_type","input":{"text":"hunter2"}}]}}"#;
        assert_eq!(parse_claude(l), vec![AgentEvent::Tool { name: "mcp__openterm_board__browser_type".into() }]);
    }

    #[test]
    fn parses_usage_windows() {
        let l = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","unifiedWindows":{"five_hour":{"utilization":0,"resetsAt":10},"seven_day":{"utilization":0.15,"resetsAt":20}}}}"#;
        match &parse_claude(l)[..] {
            [AgentEvent::Usage { usage }] => {
                assert_eq!(usage.five_hour, Some(Window { utilization: 0.0, resets_at: 10 }));
                assert_eq!(usage.seven_day, Some(Window { utilization: 0.15, resets_at: 20 }));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn parses_result_and_ignores_noise() {
        let l = r#"{"type":"result","subtype":"success","result":"ok","is_error":false,"total_cost_usd":0.01,"duration_ms":5}"#;
        assert_eq!(parse_claude(l), vec![AgentEvent::Done { result: "ok".into(), is_error: false, cost_usd: 0.01, duration_ms: 5 }]);
        let l = r#"{"type":"result","subtype":"success","is_error":false,"result":"","structured_output":{"verdict":true,"reason":"ok"},"total_cost_usd":0,"duration_ms":1}"#;
        assert_eq!(parse_claude(l), vec![AgentEvent::Done { result: r#"{"reason":"ok","verdict":true}"#.into(), is_error: false, cost_usd: 0.0, duration_ms: 1 }]);
        assert!(parse_claude(r#"{"type":"system","subtype":"init"}"#).is_empty());
        assert!(parse_claude("not json").is_empty());
    }

    #[test]
    fn failed_start_reports_its_errors() {
        // what `claude -p --resume <unknown id>` prints
        let l = r#"{"type":"result","subtype":"error_during_execution","duration_ms":0,"is_error":true,"total_cost_usd":0,"errors":["No conversation found with session ID: 00000000-0000-4000-8000-000000000000"],"startup_failure_reason":"resume_target_not_found"}"#;
        let msg = "No conversation found with session ID: 00000000-0000-4000-8000-000000000000";
        assert_eq!(parse_claude(l), vec![AgentEvent::Done { result: msg.into(), is_error: true, cost_usd: 0.0, duration_ms: 0 }]);
    }

    #[test]
    fn parses_codex_turn() {
        let mut last = String::new();
        assert_eq!(
            parse_codex(r#"{"type":"item.started","item":{"id":"1","type":"command_execution","command":"ls"}}"#, &mut last),
            vec![AgentEvent::Tool { name: "shell".into() }]
        );
        assert_eq!(
            parse_codex(r#"{"type":"item.completed","item":{"id":"2","type":"agent_message","text":"done"}}"#, &mut last),
            vec![AgentEvent::Text { text: "done".into() }]
        );
        assert_eq!(
            parse_codex(r#"{"type":"turn.completed","usage":{"input_tokens":1}}"#, &mut last),
            vec![AgentEvent::Done { result: "done".into(), is_error: false, cost_usd: 0.0, duration_ms: 0 }]
        );
        assert_eq!(
            parse_codex(r#"{"type":"turn.failed","error":{"message":"boom"}}"#, &mut last),
            vec![AgentEvent::Error { message: "boom".into() }]
        );
    }

    #[test]
    fn parses_codex_rate_limits() {
        let v: Value = serde_json::from_str(r#"{"rate_limits":{"primary":{"used_percent":40.0,"resets_at":100},"secondary":{"used_percent":10.0,"resets_in_seconds":5}}}"#).unwrap();
        let u = codex_usage(&v).unwrap();
        assert_eq!(u.five_hour, Some(Window { utilization: 0.4, resets_at: 100 }));
        assert_eq!(u.seven_day.unwrap().utilization, 0.1);
    }

    #[test]
    fn codex_status_lines() {
        assert!(!parse_codex_status(false, "Not logged in\n").logged_in);
        let s = parse_codex_status(true, "Logged in using ChatGPT\n");
        assert!(s.logged_in);
        assert_eq!(s.method.as_deref(), Some("chatgpt"));
    }

    #[test]
    fn auth_status_fields() {
        let v: Value = serde_json::from_str(r#"{"loggedIn":true,"email":"a@b.c","subscriptionType":"max","authMethod":"claude.ai","orgName":""}"#).unwrap();
        let a = parse_auth(&v);
        assert!(a.logged_in);
        assert_eq!(a.subscription.as_deref(), Some("max"));
        assert_eq!(a.org, None);
    }

    #[test]
    fn pool_prefers_headroom_then_fewer_runs() {
        let c = vec![(entry("a", Some(0.9), Some(0.2)), 0), (entry("b", Some(0.3), Some(0.5)), 0), (entry("c", Some(0.1), Some(0.5)), 2)];
        assert_eq!(pick(&c, true).unwrap().id, "b");
        assert_eq!(pick(&c, false).unwrap().id, "a");
        let tie = vec![(entry("x", None, None), 3), (entry("y", None, None), 1)];
        assert_eq!(pick(&tie, true).unwrap().id, "y");
    }

    #[test]
    fn reads_old_store_format() {
        let st = parse_store(r#"[{"id":"a","name":"Claude 1"}]"#);
        assert_eq!(st.accounts.len(), 1);
        assert_eq!(st.accounts[0].kind, Kind::Claude);
        assert_eq!(st.settings.default_kind, Kind::Claude);
    }

    #[test]
    fn quotes_paths() {
        assert_eq!(sh_quote("/a b/it's"), r#"'/a b/it'\''s'"#);
    }
}
