//! AI providers: each one is a separate Claude Code CLI account.
//!
//! A provider owns its own `CLAUDE_CONFIG_DIR`, so every account signs in on its own.
//! The user signs in through `claude auth login` in a terminal tab; OpenTerm never sees
//! or stores the credentials, it only runs the installed CLI with that directory.
//! Agents run `claude -p --output-format stream-json`; the stream's `rate_limit_event`
//! gives the 5-hour and 7-day usage shown per provider.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use tauri::{ipc::Channel, AppHandle, Manager};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::watch;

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

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    id: String,
    name: String,
    #[serde(default)]
    usage: Option<Usage>,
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
    usage: Option<Usage>,
    auth: AuthStatus,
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

fn load(app: &AppHandle) -> Vec<Entry> {
    store_path(app)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save(app: &AppHandle, list: &[Entry]) -> Result<(), String> {
    let p = store_path(app)?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let s = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    std::fs::write(p, s).map_err(|e| e.to_string())
}

/// GUI apps get a minimal PATH, so look in the usual install places too.
fn claude_path() -> Option<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    dirs.extend([
        home.join(".local/bin"),
        home.join(".claude/local"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    dirs.into_iter().map(|d| d.join("claude")).find(|p| p.is_file())
}

fn cli() -> Result<PathBuf, String> {
    claude_path().ok_or_else(|| "Claude Code CLI not found. Install it from claude.com/claude-code.".into())
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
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

async fn auth_status(dir: &Path) -> AuthStatus {
    let Ok(bin) = cli() else { return AuthStatus::default() };
    let out = tokio::process::Command::new(bin)
        .args(["auth", "status", "--json"])
        .env("CLAUDE_CONFIG_DIR", dir)
        .stdin(Stdio::null())
        .output()
        .await;
    match out {
        Ok(o) => serde_json::from_slice::<Value>(&o.stdout).map(|v| parse_auth(&v)).unwrap_or_default(),
        Err(_) => AuthStatus::default(),
    }
}

#[tauri::command]
pub fn claude_cli_path() -> Option<String> {
    claude_path().map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn providers_list(app: AppHandle) -> Result<Vec<ProviderView>, String> {
    let list = load(&app);
    let mut out = Vec::with_capacity(list.len());
    for e in list {
        let dir = config_dir(&app, &e.id)?;
        let auth = auth_status(&dir).await;
        out.push(ProviderView { id: e.id, name: e.name, usage: e.usage, auth });
    }
    Ok(out)
}

#[tauri::command]
pub fn provider_add(app: AppHandle, name: String) -> Result<String, String> {
    let _g = lock().lock().map_err(|e| e.to_string())?;
    let mut list = load(&app);
    let id = uuid::Uuid::new_v4().to_string();
    std::fs::create_dir_all(config_dir(&app, &id)?).map_err(|e| e.to_string())?;
    let name = if name.trim().is_empty() { format!("Claude {}", list.len() + 1) } else { name.trim().to_string() };
    list.push(Entry { id: id.clone(), name, usage: None });
    save(&app, &list)?;
    Ok(id)
}

#[tauri::command]
pub fn provider_rename(app: AppHandle, id: String, name: String) -> Result<(), String> {
    let _g = lock().lock().map_err(|e| e.to_string())?;
    let mut list = load(&app);
    let e = list.iter_mut().find(|e| e.id == id).ok_or("unknown provider")?;
    e.name = name.trim().to_string();
    save(&app, &list)
}

/// Signs the account out (the CLI keeps its login outside the folder too), then forgets it.
#[tauri::command]
pub async fn provider_remove(app: AppHandle, id: String) -> Result<(), String> {
    let dir = config_dir(&app, &id)?;
    if let Ok(bin) = cli() {
        let _ = tokio::process::Command::new(bin)
            .args(["auth", "logout"])
            .env("CLAUDE_CONFIG_DIR", &dir)
            .stdin(Stdio::null())
            .output()
            .await;
    }
    let _g = lock().lock().map_err(|e| e.to_string())?;
    let mut list = load(&app);
    list.retain(|e| e.id != id);
    save(&app, &list)?;
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

/// Shell command that signs this provider in; the UI runs it in a terminal tab.
#[tauri::command]
pub fn provider_login_command(app: AppHandle, id: String) -> Result<String, String> {
    let dir = config_dir(&app, &id)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let bin = cli()?;
    Ok(format!(
        "CLAUDE_CONFIG_DIR={} {} auth login",
        sh_quote(&dir.to_string_lossy()),
        sh_quote(&bin.to_string_lossy())
    ))
}

// ---------- agent runs ----------

#[derive(Clone, Serialize, PartialEq, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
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

/// Maps one line of `claude -p --output-format stream-json` to UI events.
fn parse_line(line: &str) -> Vec<AgentEvent> {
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
                updated: chrono_now(),
            };
            if usage.five_hour.is_none() && usage.seven_day.is_none() {
                vec![]
            } else {
                vec![AgentEvent::Usage { usage }]
            }
        }
        Some("result") => vec![AgentEvent::Done {
            result: v.get("result").and_then(Value::as_str).unwrap_or_default().into(),
            is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            cost_usd: v.get("total_cost_usd").and_then(Value::as_f64).unwrap_or(0.0),
            duration_ms: v.get("duration_ms").and_then(Value::as_u64).unwrap_or(0),
        }],
        _ => vec![],
    }
}

fn chrono_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn record_usage(app: &AppHandle, id: &str, usage: &Usage) {
    let Ok(_g) = lock().lock() else { return };
    let mut list = load(app);
    if let Some(e) = list.iter_mut().find(|e| e.id == id) {
        e.usage = Some(usage.clone());
        let _ = save(app, &list);
    }
}

fn runs() -> &'static Mutex<HashMap<String, watch::Sender<bool>>> {
    static R: OnceLock<Mutex<HashMap<String, watch::Sender<bool>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

const PERMISSION_MODES: [&str; 4] = ["default", "acceptEdits", "plan", "bypassPermissions"];

/// Runs one agent turn on a provider's account and streams its events.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn agent_run(
    app: AppHandle,
    run_id: String,
    provider_id: String,
    prompt: String,
    model: Option<String>,
    cwd: Option<String>,
    permission_mode: Option<String>,
    on_event: Channel<AgentEvent>,
) -> Result<(), String> {
    let dir = config_dir(&app, &provider_id)?;
    if !load(&app).iter().any(|e| e.id == provider_id) {
        return Err("unknown provider".into());
    }
    let mode = permission_mode.unwrap_or_else(|| "default".into());
    if !PERMISSION_MODES.contains(&mode.as_str()) {
        return Err(format!("unknown permission mode: {mode}"));
    }
    let mut cmd = tokio::process::Command::new(cli()?);
    cmd.args(["-p", "--output-format", "stream-json", "--verbose", "--permission-mode", &mode])
        .env("CLAUDE_CONFIG_DIR", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(m) = model.filter(|m| !m.trim().is_empty()) {
        cmd.args(["--model", m.trim()]);
    }
    match cwd.filter(|c| !c.trim().is_empty()) {
        Some(c) => cmd.current_dir(c),
        None => cmd.current_dir(dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))),
    };
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    // the prompt goes through stdin, so its length and contents never touch argv
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(prompt.as_bytes()).await.map_err(|e| e.to_string())?;
    }
    let (tx, mut rx) = watch::channel(false);
    runs().lock().map_err(|e| e.to_string())?.insert(run_id.clone(), tx);

    let stdout = child.stdout.take().ok_or("no stdout")?;
    let mut stderr = child.stderr.take().ok_or("no stderr")?;
    let mut lines = BufReader::new(stdout).lines();
    let mut finished = false;
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(l)) => for ev in parse_line(&l) {
                    if let AgentEvent::Usage { usage } = &ev { record_usage(&app, &provider_id, usage); }
                    if matches!(ev, AgentEvent::Done { .. }) { finished = true; }
                    let _ = on_event.send(ev);
                },
                _ => break,
            },
            _ = rx.changed() => {
                let _ = child.kill().await;
                let _ = on_event.send(AgentEvent::Error { message: "Stopped".into() });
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
            "" => format!("claude exited with {}", status.map(|s| s.to_string()).unwrap_or_default()),
            e => e.chars().take(2000).collect(),
        };
        let _ = on_event.send(AgentEvent::Error { message });
    }
    if let Ok(mut r) = runs().lock() {
        r.remove(&run_id);
    }
    Ok(())
}

#[tauri::command]
pub fn agent_cancel(run_id: String) -> Result<(), String> {
    if let Some(tx) = runs().lock().map_err(|e| e.to_string())?.get(&run_id) {
        let _ = tx.send(true);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_text_and_tools() {
        let l = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"},{"type":"tool_use","name":"Bash","input":{}}]}}"#;
        assert_eq!(parse_line(l), vec![AgentEvent::Text { text: "hi".into() }, AgentEvent::Tool { name: "Bash".into() }]);
    }

    #[test]
    fn parses_usage_windows() {
        let l = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","unifiedWindows":{"five_hour":{"utilization":0,"resetsAt":10},"seven_day":{"utilization":0.15,"resetsAt":20}}}}"#;
        match &parse_line(l)[..] {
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
        assert_eq!(parse_line(l), vec![AgentEvent::Done { result: "ok".into(), is_error: false, cost_usd: 0.01, duration_ms: 5 }]);
        assert!(parse_line(r#"{"type":"system","subtype":"init"}"#).is_empty());
        assert!(parse_line("not json").is_empty());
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
    fn quotes_paths() {
        assert_eq!(sh_quote("/a b/it's"), r#"'/a b/it'\''s'"#);
    }
}
