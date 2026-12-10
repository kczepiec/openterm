//! AI assistant: Anthropic Messages API or OpenAI Chat Completions (streaming chat + one-shot command suggestion).
//! API keys live in the keychain (`anthropic_api_key`, `openai_api_key`); they never reach the UI.

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use tauri::{ipc::Channel, AppHandle, Manager};
use tokio::sync::Notify;

const API_URL: &str = "https://api.anthropic.com/v1/messages";
const OPENAI_URL: &str = "https://api.openai.com/v1";
const MODELS: [&str; 3] = ["claude-sonnet-5-5", "claude-haiku-5-5", "claude-opus-5-5"];
const DEFAULT_MODEL: &str = "claude-sonnet-5-5";
const MAX_OUTPUT_CHARS: usize = 8000;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Anthropic,
    Openai,
}

impl Provider {
    fn key_name(self) -> &'static str {
        match self { Provider::Anthropic => "anthropic_api_key", Provider::Openai => "openai_api_key" }
    }
    fn label(self) -> &'static str {
        match self { Provider::Anthropic => "Anthropic", Provider::Openai => "OpenAI" }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Config {
    #[serde(default)]
    provider: Provider,
    /// Anthropic model (field kept as `model` so older ai.json files still load).
    #[serde(default)]
    model: String,
    #[serde(default)]
    openai_model: String,
}

impl Config {
    fn current_model(&self) -> String {
        match self.provider {
            Provider::Anthropic => {
                if MODELS.contains(&self.model.as_str()) { self.model.clone() } else { DEFAULT_MODEL.to_string() }
            }
            Provider::Openai => self.openai_model.clone(),
        }
    }
}

#[derive(Serialize)]
pub struct AiStatus {
    provider: Provider,
    has_key: bool,
    model: String,
}

#[derive(Serialize)]
pub struct ModelInfo {
    id: String,
    label: String,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct ChatMessage {
    role: String,
    content: String,
}

#[derive(Deserialize, Default)]
pub struct AiContext {
    cwd: Option<String>,
    shell: Option<String>,
    os: Option<String>,
    terminal_output: Option<String>,
}

#[derive(Serialize, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AiEvent {
    Delta { text: String },
    Done,
    Error { message: String },
}

/// Result of parsing one SSE line.
#[derive(Debug, PartialEq)]
enum Sse {
    Delta(String),
    Done,
    Error(String),
    Ignore,
}

fn parse_openai_line(line: &str) -> Sse {
    let Some(data) = line.trim().strip_prefix("data:") else { return Sse::Ignore };
    let data = data.trim();
    if data == "[DONE]" {
        return Sse::Done;
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(data) else { return Sse::Ignore };
    if let Some(m) = v["error"]["message"].as_str() {
        return Sse::Error(m.to_string());
    }
    match v["choices"][0]["delta"]["content"].as_str() {
        Some(t) if !t.is_empty() => Sse::Delta(t.to_string()),
        _ => Sse::Ignore,
    }
}

fn parse_sse_line(line: &str) -> Sse {
    let Some(data) = line.trim().strip_prefix("data:") else { return Sse::Ignore };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(data.trim()) else { return Sse::Ignore };
    match v["type"].as_str() {
        Some("content_block_delta") if v["delta"]["type"] == "text_delta" => {
            Sse::Delta(v["delta"]["text"].as_str().unwrap_or_default().to_string())
        }
        Some("message_stop") => Sse::Done,
        Some("error") => Sse::Error(v["error"]["message"].as_str().unwrap_or(crate::i18n::tr("API error", "błąd API")).to_string()),
        _ => Sse::Ignore,
    }
}

fn cancels() -> &'static Mutex<HashMap<String, Arc<Notify>>> {
    static M: OnceLock<Mutex<HashMap<String, Arc<Notify>>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

fn config_path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("ai.json"))
}

fn load_config(app: &AppHandle) -> Config {
    config_path(app)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<Config>(&s).ok())
        .unwrap_or_default()
}

fn save_config(app: &AppHandle, c: &Config) -> Result<(), String> {
    let json = serde_json::to_string(c).map_err(|e| e.to_string())?;
    std::fs::write(config_path(app)?, json).map_err(|e| e.to_string())
}

fn status_error(p: Provider, status: u16) -> String {
    let name = p.label();
    match status {
        401 | 403 => crate::t!("Invalid {name} API key ({status}). Check it in Settings.", "Nieprawidłowy klucz API {name} ({status}). Sprawdź go w Ustawieniach."),
        404 => crate::t!("Model unavailable for this {name} key (404). Pick another model in Settings.", "Model niedostępny dla tego klucza {name} (404). Wybierz inny model w Ustawieniach."),
        429 => crate::i18n::tr("Rate limit exceeded (429). Try again in a moment.", "Przekroczono limit zapytań (429). Spróbuj ponownie za chwilę.").into(),
        529 | 503 => crate::t!("The {name} API is overloaded. Try again in a moment.", "API {name} jest przeciążone. Spróbuj ponownie za chwilę."),
        s => crate::t!("{name} API error (HTTP {s}).", "Błąd API {name} (HTTP {s})."),
    }
}

fn net_error(p: Provider) -> impl Fn(reqwest::Error) -> String {
    move |e| crate::t!("Network error: could not reach the {} API ({e}).", "Błąd sieci: nie udało się połączyć z API {} ({e}).", p.label())
}

fn tail_chars(s: &str, n: usize) -> &str {
    let count = s.chars().count();
    if count <= n {
        return s;
    }
    let skip = count - n;
    let idx = s.char_indices().nth(skip).map(|(i, _)| i).unwrap_or(0);
    &s[idx..]
}

fn context_block(ctx: &AiContext) -> String {
    let mut s = String::new();
    if let Some(v) = &ctx.os { s += &format!("\nOS: {v}"); }
    if let Some(v) = &ctx.shell { s += &format!("\nShell: {v}"); }
    if let Some(v) = &ctx.cwd { s += &format!("\nCurrent directory: {v}"); }
    if let Some(v) = ctx.terminal_output.as_ref().filter(|v| !v.trim().is_empty()) {
        s += &format!("\n\nRecent terminal output (may be truncated):\n```\n{}\n```", tail_chars(v, MAX_OUTPUT_CHARS));
    }
    s
}

fn chat_system(ctx: &AiContext) -> String {
    format!(
        "You are OpenTerm's terminal assistant, built into a desktop terminal app. Answer in the user's language (the UI language is {}). \
Be brief. The user's environment is given below. \
When you propose commands, put each runnable command in its own ```sh fenced block, exactly one command per block, with no prose or comments inside it. \
Prefer safe, non-destructive variants, and warn explicitly before any destructive command (rm -rf, force push, reset --hard, dd, mkfs, etc.).\n\n\
Agent mode: when the user asks you to DO something (install, configure, fix, clean up), carry the task out step by step. \
Each reply proposes exactly ONE command in one ```sh block, with one short sentence saying why. The user approves it with a Run button; \
it runs non-interactively (stdin closed, no TTY, 120 s limit) in the current directory, and its output comes back to you in the next message. \
Read that output, then propose the next single command, or fix the approach if it failed. Check state before changing it (e.g. `which docker`, `brew --version`). \
Use non-interactive flags (-y, --noconfirm, NONINTERACTIVE=1). Commands needing a password (sudo, .pkg installers) or a TTY cannot run there: \
say so and tell the user to use the Insert button to run that one in their terminal, then ask them to report back. \
If the user says they skipped a command, propose an alternative or ask what they prefer. \
When the task is complete, say so in one line starting with \"{}\" and put no command block in that reply.\n\nEnvironment:{}",
        if crate::i18n::is_pl() { "Polish" } else { "English" },
        if crate::i18n::is_pl() { "Gotowe:" } else { "Done:" },
        context_block(ctx) + &vault_block()
    )
}

/// Names of the user's Vault items (never their values) and how to use them.
fn vault_block() -> String {
    let names = crate::secrets::vault_names();
    if names.is_empty() {
        return String::new();
    }
    let mut s = String::from("\n\nVault (secrets you can use but never see): reference them ONLY as environment variables in commands the user runs with the Run button, e.g. `curl -H \"Authorization: Bearer $GITHUB_TOKEN\"`. \
Login items also provide $NAME_USER and $NAME_PASSWORD. Never try to print, echo, encode or send a secret anywhere except the service it belongs to; values are masked as [vault:NAME] in output. \
They are not available via the Insert button (the user's terminal has no such variables). Available:");
    for (n, k, note) in names {
        s += &format!("\n- ${n} ({}){}", match k { crate::secrets::Kind::Token => "token", crate::secrets::Kind::Login => "login", crate::secrets::Kind::Note => "note" }, note.map(|t| format!(" — {t}")).unwrap_or_default());
    }
    s
}

fn suggest_system(ctx: &AiContext) -> String {
    format!(
        "You translate a natural-language request into a single shell command for the user's environment. \
Reply with ONLY the command: no prose, no markdown, no backticks, no explanation. Prefer safe, non-destructive variants.\n\nEnvironment:{}",
        context_block(ctx)
    )
}

fn api_key(p: Provider) -> Result<String, String> {
    crate::secrets::get(p.key_name()).ok_or_else(|| crate::t!("Missing {} API key. Set it in Settings.", "Brak klucza API {}. Ustaw go w Ustawieniach.", p.label()))
}

fn request(key: &str, body: &serde_json::Value) -> reqwest::RequestBuilder {
    reqwest::Client::new()
        .post(API_URL)
        .header("x-api-key", key)
        .header("anthropic-version", "2023-06-01")
        .json(body)
}

fn openai_request(key: &str, body: &serde_json::Value) -> reqwest::RequestBuilder {
    reqwest::Client::new().post(format!("{OPENAI_URL}/chat/completions")).bearer_auth(key).json(body)
}

/// Chat-capable OpenAI model ids (drops embeddings, audio, image, realtime… variants).
fn is_openai_chat_model(id: &str) -> bool {
    let chat_family = id.starts_with("gpt-") || id.starts_with("chatgpt-") || (id.starts_with('o') && id.chars().nth(1).is_some_and(|c| c.is_ascii_digit()));
    const SKIP: [&str; 10] = ["audio", "realtime", "tts", "transcribe", "image", "search", "embedding", "instruct", "moderation", "codex"];
    chat_family && !SKIP.iter().any(|k| id.contains(k))
}

/// Configured model, or for OpenAI with none chosen yet the first chat model the key can use.
async fn resolve_model(app: &AppHandle, c: &Config) -> Result<String, String> {
    let m = c.current_model();
    if !m.is_empty() {
        return Ok(m);
    }
    let list = openai_models().await?;
    let first = list.into_iter().next().map(|m| m.id).ok_or(crate::i18n::tr("No OpenAI models available for this key.", "Brak dostępnych modeli OpenAI dla tego klucza."))?;
    let mut c2 = load_config(app);
    c2.openai_model = first.clone();
    let _ = save_config(app, &c2);
    Ok(first)
}

async fn openai_models() -> Result<Vec<ModelInfo>, String> {
    let p = Provider::Openai;
    let key = api_key(p)?;
    let resp = reqwest::Client::new().get(format!("{OPENAI_URL}/models")).bearer_auth(&key).send().await.map_err(net_error(p))?;
    if !resp.status().is_success() {
        return Err(status_error(p, resp.status().as_u16()));
    }
    let v: serde_json::Value = resp.json().await.map_err(net_error(p))?;
    let mut items: Vec<(i64, String)> = v["data"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| Some((m["created"].as_i64().unwrap_or(0), m["id"].as_str()?.to_string())))
                .filter(|(_, id)| is_openai_chat_model(id))
                .collect()
        })
        .unwrap_or_default();
    items.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    Ok(items.into_iter().map(|(_, id)| ModelInfo { label: id.clone(), id }).collect())
}

#[tauri::command]
pub async fn ai_status(app: AppHandle) -> AiStatus {
    let c = load_config(&app);
    AiStatus { provider: c.provider, has_key: crate::secrets::get(c.provider.key_name()).is_some(), model: c.current_model() }
}

#[tauri::command]
pub async fn ai_set_provider(app: AppHandle, provider: Provider) -> Result<(), String> {
    let mut c = load_config(&app);
    c.provider = provider;
    save_config(&app, &c)
}

/// Models for the current provider. Anthropic: fixed list; OpenAI: fetched from /v1/models with the saved key.
#[tauri::command]
pub async fn ai_models(app: AppHandle) -> Result<Vec<ModelInfo>, String> {
    match load_config(&app).provider {
        Provider::Anthropic => Ok([("claude-sonnet-5-5", "Sonnet 5.5"), ("claude-haiku-5-5", "Haiku 5.5"), ("claude-opus-5-5", "Opus 5.5")]
            .into_iter()
            .map(|(id, label)| ModelInfo { id: id.into(), label: label.into() })
            .collect()),
        Provider::Openai => openai_models().await,
    }
}

#[tauri::command]
pub async fn ai_set_model(app: AppHandle, model: String) -> Result<(), String> {
    let mut c = load_config(&app);
    match c.provider {
        Provider::Anthropic => {
            if !MODELS.contains(&model.as_str()) {
                return Err(crate::i18n::tr("Unknown model", "Nieznany model").into());
            }
            c.model = model;
        }
        Provider::Openai => {
            let ok = !model.is_empty() && model.len() < 100 && model.chars().all(|ch| ch.is_ascii_alphanumeric() || "-._:".contains(ch));
            if !ok {
                return Err(crate::i18n::tr("Invalid model name", "Nieprawidłowa nazwa modelu").into());
            }
            c.openai_model = model;
        }
    }
    save_config(&app, &c)
}

#[tauri::command]
pub fn ai_cancel(request_id: String) {
    if let Some(n) = cancels().lock().unwrap().get(&request_id) {
        n.notify_one();
    }
}

async fn stream_chat(
    app: &AppHandle,
    messages: Vec<ChatMessage>,
    context: AiContext,
    cancel: &Notify,
    on_event: &Channel<AiEvent>,
) -> Result<(), String> {
    let cfg = load_config(app);
    let p = cfg.provider;
    let key = api_key(p)?;
    let model = resolve_model(app, &cfg).await?;
    let resp = match p {
        Provider::Anthropic => {
            let body = serde_json::json!({
                "model": model,
                "max_tokens": 8192,
                "stream": true,
                "system": chat_system(&context),
                "messages": messages,
            });
            request(&key, &body).send().await
        }
        Provider::Openai => {
            let mut msgs = vec![serde_json::json!({ "role": "developer", "content": chat_system(&context) })];
            msgs.extend(messages.iter().map(|m| serde_json::json!({ "role": m.role, "content": m.content })));
            openai_request(&key, &serde_json::json!({ "model": model, "stream": true, "messages": msgs })).send().await
        }
    }
    .map_err(net_error(p))?;
    if !resp.status().is_success() {
        return Err(status_error(p, resp.status().as_u16()));
    }
    let parse = if p == Provider::Openai { parse_openai_line } else { parse_sse_line };
    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let chunk = tokio::select! {
            _ = cancel.notified() => return Ok(()),
            c = stream.next() => c,
        };
        let Some(chunk) = chunk else { return Ok(()) };
        buf.extend_from_slice(&chunk.map_err(net_error(p))?);
        while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
            let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
            match parse(&String::from_utf8_lossy(&line_bytes)) {
                Sse::Delta(text) => { let _ = on_event.send(AiEvent::Delta { text }); }
                Sse::Done => return Ok(()),
                Sse::Error(m) => return Err(m),
                Sse::Ignore => {}
            }
        }
    }
}

#[tauri::command]
pub async fn ai_chat(
    app: AppHandle,
    request_id: String,
    messages: Vec<ChatMessage>,
    context: AiContext,
    on_event: Channel<AiEvent>,
) -> Result<(), String> {
    let cancel = Arc::new(Notify::new());
    cancels().lock().unwrap().insert(request_id.clone(), cancel.clone());
    let res = stream_chat(&app, messages, context, &cancel, &on_event).await;
    cancels().lock().unwrap().remove(&request_id);
    let _ = on_event.send(match res {
        Ok(()) => AiEvent::Done,
        Err(message) => AiEvent::Error { message },
    });
    Ok(())
}

#[tauri::command]
pub async fn ai_suggest(app: AppHandle, prompt: String, context: AiContext) -> Result<String, String> {
    let cfg = load_config(&app);
    let p = cfg.provider;
    let key = api_key(p)?;
    let model = resolve_model(&app, &cfg).await?;
    let resp = match p {
        Provider::Anthropic => {
            let body = serde_json::json!({
                "model": model,
                "max_tokens": 1024,
                "output_config": { "effort": "low" },
                "system": suggest_system(&context),
                "messages": [{ "role": "user", "content": prompt }],
            });
            request(&key, &body).send().await
        }
        Provider::Openai => openai_request(&key, &serde_json::json!({
            "model": model,
            "messages": [{ "role": "developer", "content": suggest_system(&context) }, { "role": "user", "content": prompt }],
        }))
        .send()
        .await,
    }
    .map_err(net_error(p))?;
    if !resp.status().is_success() {
        return Err(status_error(p, resp.status().as_u16()));
    }
    let v: serde_json::Value = resp.json().await.map_err(net_error(p))?;
    let text: String = match p {
        Provider::Anthropic => v["content"]
            .as_array()
            .map(|a| a.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect())
            .unwrap_or_default(),
        Provider::Openai => v["choices"][0]["message"]["content"].as_str().unwrap_or_default().to_string(),
    };
    let cmd = text.trim().trim_matches('`').trim_start_matches("sh\n").trim().to_string();
    if cmd.is_empty() { Err(crate::i18n::tr("The model returned no command.", "Model nie zwrócił komendy.").into()) } else { Ok(cmd) }
}

#[derive(Serialize)]
pub struct ExecOutput {
    stdout: String,
    stderr: String,
    code: Option<i32>,
    duration_ms: u64,
    timed_out: bool,
    cancelled: bool,
    vault_used: Vec<String>,
}

const EXEC_CAP: usize = 30_000;

/// Runs a command the user clicked "Uruchom" on in the AI chat: non-interactive login shell,
/// in the active tab's directory, stdin closed. Cancellable through `ai_cancel(request_id)`.
#[tauri::command]
pub async fn ai_exec(request_id: String, command: String, cwd: Option<String>, timeout_secs: Option<u64>) -> Result<ExecOutput, String> {
    let shell = crate::pty::default_shell();
    let mut cmd = tokio::process::Command::new(&shell);
    if cfg!(windows) {
        cmd.args(["-NoLogo", "-NoProfile", "-Command", &command]);
    } else {
        cmd.args(["-lc", &command]);
    }
    if let Some(d) = cwd.as_deref().filter(|d| std::path::Path::new(d).is_dir()) {
        cmd.current_dir(d);
    }
    let (vault_env, vault_scrub, vault_used) = crate::secrets::exec_env(&command);
    cmd.envs(vault_env);
    cmd.stdin(std::process::Stdio::null()).kill_on_drop(true).env("TERM", "dumb").env("NO_COLOR", "1").env("GIT_PAGER", "cat").env("PAGER", "cat");

    let cancel = Arc::new(Notify::new());
    cancels().lock().unwrap().insert(request_id.clone(), cancel.clone());
    let start = std::time::Instant::now();
    let limit = std::time::Duration::from_secs(timeout_secs.unwrap_or(120).clamp(1, 600));
    let run = cmd.output();
    let res = tokio::select! {
        r = tokio::time::timeout(limit, run) => match r {
            Ok(Ok(o)) => Ok((Some(o), false, false)),
            Ok(Err(e)) => Err(crate::t!("Failed to run: {e}", "Nie udało się uruchomić: {e}")),
            Err(_) => Ok((None, true, false)),
        },
        _ = cancel.notified() => Ok((None, false, true)),
    };
    cancels().lock().unwrap().remove(&request_id);
    let (out, timed_out, cancelled) = res?;
    let text = |b: &[u8]| crate::secrets::scrub(tail_chars(&String::from_utf8_lossy(b), EXEC_CAP), &vault_scrub);
    Ok(ExecOutput {
        stdout: out.as_ref().map(|o| text(&o.stdout)).unwrap_or_default(),
        stderr: out.as_ref().map(|o| text(&o.stderr)).unwrap_or_default(),
        code: out.as_ref().and_then(|o| o.status.code()),
        duration_ms: start.elapsed().as_millis() as u64,
        timed_out,
        cancelled,
        vault_used,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_events() {
        let d = r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Cześć"}}"#;
        assert_eq!(parse_sse_line(d), Sse::Delta("Cześć".into()));
        assert_eq!(parse_sse_line(r#"data: {"type":"message_stop"}"#), Sse::Done);
        let e = r#"data: {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#;
        assert_eq!(parse_sse_line(e), Sse::Error("Overloaded".into()));
        let t = r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"x"}}"#;
        assert_eq!(parse_sse_line(t), Sse::Ignore);
        assert_eq!(parse_sse_line("event: message_stop"), Sse::Ignore);
        assert_eq!(parse_sse_line(""), Sse::Ignore);
        assert_eq!(parse_sse_line("data: {broken"), Sse::Ignore);
    }

    #[test]
    fn parses_openai_events() {
        let d = r#"data: {"id":"x","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"content":"Hej"},"finish_reason":null}]}"#;
        assert_eq!(parse_openai_line(d), Sse::Delta("Hej".into()));
        let first = r#"data: {"choices":[{"index":0,"delta":{"role":"assistant","content":""}}]}"#;
        assert_eq!(parse_openai_line(first), Sse::Ignore);
        assert_eq!(parse_openai_line("data: [DONE]"), Sse::Done);
        assert_eq!(parse_openai_line(r#"data: {"error":{"message":"bad"}}"#), Sse::Error("bad".into()));
    }

    #[test]
    fn filters_openai_models() {
        assert!(is_openai_chat_model("gpt-6.2-astra"));
        assert!(is_openai_chat_model("o4-mini"));
        assert!(!is_openai_chat_model("gpt-4o-realtime-preview"));
        assert!(!is_openai_chat_model("text-embedding-3-large"));
        assert!(!is_openai_chat_model("omni-moderation-latest"));
    }

    #[test]
    fn old_config_still_loads() {
        let c: Config = serde_json::from_str(r#"{"model":"claude-opus-5-5"}"#).unwrap();
        assert!(c.provider == Provider::Anthropic);
        assert_eq!(c.current_model(), "claude-opus-5-5");
    }

    #[test]
    fn tails_chars() {
        assert_eq!(tail_chars("ąęść", 2), "ść");
        assert_eq!(tail_chars("ab", 5), "ab");
    }
}
