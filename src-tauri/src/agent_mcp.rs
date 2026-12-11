// MCP servers for agents. OpenTerm keeps a list of servers (a local command, or a remote URL) in
// its config folder; secret values (tokens, API keys) go to the keychain and never come back to
// the UI. An agent turn gets the servers attached to the agent: Claude through a temporary
// --mcp-config file that only the user can read and that is removed when the turn ends, Codex
// through -c overrides whose secrets are passed as environment variables, never as arguments.
use crate::secrets;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Stdio,
    Http,
}

/// An environment variable (local server) or a header (remote server).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Var {
    pub name: String,
    pub secret: bool,
    /// Plain values only; a secret's value is in the keychain.
    #[serde(default)]
    pub value: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub transport: Transport,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub vars: Vec<Var>,
    /// A remote server sends `Authorization: Bearer <token>`; the token is in the keychain.
    #[serde(default)]
    pub bearer: bool,
}

/// What the UI sees: secrets only as "set" or not.
#[derive(Serialize)]
pub struct View {
    #[serde(flatten)]
    server: Server,
    /// Names of secret vars that have a value.
    set: Vec<String>,
    token_set: bool,
}

#[derive(Deserialize)]
pub struct VarIn {
    name: String,
    secret: bool,
    /// For a secret: None keeps the stored value.
    value: Option<String>,
}

#[derive(Deserialize)]
pub struct Input {
    id: Option<String>,
    name: String,
    transport: Transport,
    #[serde(default)]
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    url: String,
    #[serde(default)]
    vars: Vec<VarIn>,
    #[serde(default)]
    bearer: bool,
    /// None keeps the stored token, "" removes it.
    token: Option<String>,
}

const TOKEN: &str = "__token";

fn key(id: &str, name: &str) -> String {
    format!("mcp:{id}:{name}")
}

fn store(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("agent-mcp.json"))
}

fn load(path: &Path) -> Vec<Server> {
    fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save_all(path: &Path, list: &[Server]) -> Result<(), String> {
    fs::write(path, serde_json::to_string_pretty(list).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.trim_matches('-').chars().take(40).collect();
    if out.is_empty() { "server".into() } else { out }
}

/// Env var names and header names: letters, digits, `_` and `-`.
fn valid_var(n: &str) -> bool {
    !n.is_empty() && n.len() <= 128 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Checks and normalizes a server; the id is kept or made unique.
fn validate(mut s: Server, taken: &[Server]) -> Result<Server, String> {
    s.name = s.name.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.name.is_empty() {
        return Err("A server needs a name".into());
    }
    match s.transport {
        Transport::Stdio => {
            s.command = s.command.trim().to_string();
            if s.command.is_empty() {
                return Err("A local server needs a command".into());
            }
            s.url.clear();
            s.bearer = false;
        }
        Transport::Http => {
            s.url = s.url.trim().to_string();
            if !(s.url.starts_with("https://") || s.url.starts_with("http://localhost") || s.url.starts_with("http://127.0.0.1")) {
                return Err("A remote server needs an https:// URL".into());
            }
            s.command.clear();
            s.args.clear();
        }
    }
    s.args.retain(|a| !a.trim().is_empty());
    for v in &mut s.vars {
        v.name = v.name.trim().to_string();
        if !valid_var(&v.name) {
            return Err(format!("Invalid name: {}", v.name));
        }
        if v.secret {
            v.value.clear();
        }
    }
    if s.id.is_empty() {
        let base = slugify(&s.name);
        s.id = if taken.iter().any(|t| t.id == base) {
            (2..).map(|n| format!("{base}-{n}")).find(|c| !taken.iter().any(|t| &t.id == c)).unwrap()
        } else {
            base
        };
    }
    Ok(s)
}

fn view(s: Server) -> View {
    let set = s.vars.iter().filter(|v| v.secret && secrets::get(&key(&s.id, &v.name)).is_some()).map(|v| v.name.clone()).collect();
    let token_set = s.bearer && secrets::get(&key(&s.id, TOKEN)).is_some();
    View { server: s, set, token_set }
}

#[tauri::command]
pub fn agent_mcp_list(app: AppHandle) -> Result<Vec<View>, String> {
    Ok(load(&store(&app)?).into_iter().map(view).collect())
}

#[tauri::command]
pub fn agent_mcp_save(app: AppHandle, server: Input) -> Result<View, String> {
    let path = store(&app)?;
    let mut list = load(&path);
    let old = server.id.as_ref().and_then(|id| list.iter().find(|s| &s.id == id).cloned());
    if server.id.is_some() && old.is_none() {
        return Err("unknown server".into());
    }
    let s = Server {
        id: server.id.clone().unwrap_or_default(),
        name: server.name,
        transport: server.transport,
        command: server.command,
        args: server.args,
        url: server.url,
        vars: server.vars.iter().map(|v| Var { name: v.name.clone(), secret: v.secret, value: if v.secret { String::new() } else { v.value.clone().unwrap_or_default() } }).collect(),
        bearer: server.bearer,
    };
    let others: Vec<Server> = list.iter().filter(|x| Some(&x.id) != server.id.as_ref()).cloned().collect();
    let s = validate(s, &others)?;
    // secrets: store the new ones, drop the ones no longer used
    for v in server.vars.iter().filter(|v| v.secret) {
        if let Some(val) = v.value.as_deref().filter(|x| !x.is_empty()) {
            secrets::set(&key(&s.id, v.name.trim()), val)?;
        }
    }
    if let Some(o) = &old {
        for v in o.vars.iter().filter(|v| v.secret && !s.vars.iter().any(|n| n.secret && n.name == v.name)) {
            secrets::delete(&key(&s.id, &v.name))?;
        }
    }
    match (&server.token, s.bearer) {
        (_, false) => secrets::delete(&key(&s.id, TOKEN))?,
        (Some(t), true) if t.is_empty() => secrets::delete(&key(&s.id, TOKEN))?,
        (Some(t), true) => secrets::set(&key(&s.id, TOKEN), t.trim())?,
        (None, true) => {}
    }
    match list.iter_mut().find(|x| x.id == s.id) {
        Some(x) => *x = s.clone(),
        None => list.push(s.clone()),
    }
    save_all(&path, &list)?;
    Ok(view(s))
}

#[tauri::command]
pub fn agent_mcp_delete(app: AppHandle, id: String) -> Result<(), String> {
    let path = store(&app)?;
    let mut list = load(&path);
    if let Some(s) = list.iter().find(|s| s.id == id) {
        for v in s.vars.iter().filter(|v| v.secret) {
            secrets::delete(&key(&s.id, &v.name))?;
        }
        secrets::delete(&key(&s.id, TOKEN))?;
    }
    list.retain(|s| s.id != id);
    save_all(&path, &list)
}

/// The servers with these ids, in the order given.
pub(crate) fn resolve(app: &AppHandle, ids: &[String]) -> Result<Vec<Server>, String> {
    let all = load(&store(app)?);
    Ok(ids.iter().filter_map(|id| all.iter().find(|s| &s.id == id).cloned()).collect())
}

fn secret(s: &Server, name: &str) -> String {
    secrets::get(&key(&s.id, name)).unwrap_or_default()
}

/// Claude's --mcp-config document, secrets included: it goes to a private temporary file.
/// `board`: the board tools' URL and this turn's token, added as one more HTTP server.
pub(crate) fn claude_config(servers: &[Server], board: Option<&(String, String)>) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for s in servers {
        let vars: serde_json::Map<String, serde_json::Value> = s
            .vars
            .iter()
            .map(|v| (v.name.clone(), serde_json::Value::String(if v.secret { secret(s, &v.name) } else { v.value.clone() })))
            .collect();
        let entry = match s.transport {
            Transport::Stdio => serde_json::json!({ "type": "stdio", "command": s.command, "args": s.args, "env": vars }),
            Transport::Http => {
                let mut headers = vars;
                if s.bearer {
                    headers.insert("Authorization".into(), format!("Bearer {}", secret(s, TOKEN)).into());
                }
                // no headers key when there are none: the entry then matches what `claude mcp add` writes,
                // so a server signed in to with OAuth in the CLI (Figma) is recognised as the same server
                if headers.is_empty() {
                    serde_json::json!({ "type": "http", "url": s.url })
                } else {
                    serde_json::json!({ "type": "http", "url": s.url, "headers": headers })
                }
            }
        };
        map.insert(s.id.clone(), entry);
    }
    if let Some((url, token)) = board {
        // the CLI drops an HTTP call after 60 s unless the server sets its own limit, and an approval
        // waits for the user: give it a day
        map.insert(crate::board_mcp::NAME.into(), serde_json::json!({ "type": "http", "url": url, "headers": { "Authorization": format!("Bearer {token}") }, "timeout": 86_400_000 }));
    }
    serde_json::json!({ "mcpServers": map })
}

/// Codex `-c` overrides (no secrets in them) and the environment that carries the secrets.
pub(crate) fn codex_overrides(servers: &[Server]) -> (Vec<String>, Vec<(String, String)>) {
    let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
    let mut args = vec![];
    let mut env = vec![];
    for (i, s) in servers.iter().enumerate() {
        let p = format!("mcp_servers.{}", s.id);
        match s.transport {
            Transport::Stdio => {
                args.push(format!("{p}.command={}", q(&s.command)));
                args.push(format!("{p}.args=[{}]", s.args.iter().map(|a| q(a)).collect::<Vec<_>>().join(",")));
                let plain: Vec<String> = s.vars.iter().filter(|v| !v.secret).map(|v| format!("{}={}", q(&v.name), q(&v.value))).collect();
                if !plain.is_empty() {
                    args.push(format!("{p}.env={{{}}}", plain.join(",")));
                }
                let passed: Vec<&Var> = s.vars.iter().filter(|v| v.secret).collect();
                if !passed.is_empty() {
                    args.push(format!("{p}.env_vars=[{}]", passed.iter().map(|v| q(&v.name)).collect::<Vec<_>>().join(",")));
                    env.extend(passed.iter().map(|v| (v.name.clone(), secret(s, &v.name))));
                }
            }
            Transport::Http => {
                args.push(format!("{p}.url={}", q(&s.url)));
                let plain: Vec<String> = s.vars.iter().filter(|v| !v.secret).map(|v| format!("{}={}", q(&v.name), q(&v.value))).collect();
                if !plain.is_empty() {
                    args.push(format!("{p}.http_headers={{{}}}", plain.join(",")));
                }
                let hidden: Vec<(String, String)> = s.vars.iter().enumerate().filter(|(_, v)| v.secret)
                    .map(|(j, v)| (v.name.clone(), format!("OPENTERM_MCP_{i}_{j}_SECRET"))).collect();
                if !hidden.is_empty() {
                    args.push(format!("{p}.env_http_headers={{{}}}", hidden.iter().map(|(h, e)| format!("{}={}", q(h), q(e))).collect::<Vec<_>>().join(",")));
                    env.extend(hidden.iter().map(|(h, e)| (e.clone(), secret(s, h))));
                }
                if s.bearer {
                    let e = format!("OPENTERM_MCP_{i}_TOKEN");
                    args.push(format!("{p}.bearer_token_env_var={}", q(&e)));
                    env.push((e, secret(s, TOKEN)));
                }
            }
        }
    }
    (args, env)
}

/// A file that is removed when this is dropped.
pub(crate) struct TempFile(pub PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Writes Claude's MCP config to a file only the user can read.
pub(crate) fn write_claude_config(app: &AppHandle, servers: &[Server], board: Option<&(String, String)>) -> Result<TempFile, String> {
    use std::io::Write;
    let dir = app.path().app_cache_dir().map_err(|e| e.to_string())?.join("agent-mcp");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{}.json", uuid::Uuid::new_v4()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = TempFile(path);
    let mut f = opts.open(&file.0).map_err(|e| e.to_string())?;
    f.write_all(claude_config(servers, board).to_string().as_bytes()).map_err(|e| e.to_string())?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdio() -> Server {
        Server {
            id: String::new(),
            name: "  My  GitHub ".into(),
            transport: Transport::Stdio,
            command: " npx ".into(),
            args: vec!["-y".into(), "".into(), "pkg".into()],
            url: "x".into(),
            vars: vec![Var { name: "TOKEN".into(), secret: true, value: "leak".into() }, Var { name: "MODE".into(), secret: false, value: "ro".into() }],
            bearer: true,
        }
    }

    #[test]
    fn board_server_waits_for_slow_answers() {
        let board = ("http://127.0.0.1:1/board".to_string(), "t".to_string());
        let c = claude_config(&[], Some(&board));
        let t = c["mcpServers"][crate::board_mcp::NAME]["timeout"].as_u64().unwrap_or(0);
        assert!(t >= 6 * 3_600_000, "a question may wait for the user for hours; got {t}");
    }

    #[test]
    fn validates_and_names_servers() {
        let s = validate(stdio(), &[]).unwrap();
        assert_eq!((s.id.as_str(), s.name.as_str(), s.command.as_str()), ("my-github", "My GitHub", "npx"));
        assert_eq!(s.args, vec!["-y", "pkg"]);
        assert_eq!(s.vars[0].value, "", "a secret value is never stored in the file");
        assert!(!s.bearer && s.url.is_empty());
        let again = validate(stdio(), &[s.clone()]).unwrap();
        assert_eq!(again.id, "my-github-2");
        let mut bad = stdio();
        bad.vars[0].name = "A B".into();
        assert!(validate(bad, &[]).is_err());
        let mut http = stdio();
        http.transport = Transport::Http;
        http.url = "http://example.com/mcp".into();
        assert!(validate(http, &[]).is_err(), "plain http only to this Mac");
    }

    #[test]
    fn codex_overrides_keep_secrets_out_of_arguments() {
        let mut s = validate(stdio(), &[]).unwrap();
        s.id = "gh".into();
        let mut r = s.clone();
        r.id = "remote".into();
        r.transport = Transport::Http;
        r.url = "https://example.com/mcp".into();
        r.bearer = true;
        r.vars = vec![Var { name: "X-Key".into(), secret: true, value: String::new() }];
        let (args, env) = codex_overrides(&[s, r]);
        assert!(args.contains(&r#"mcp_servers.gh.command="npx""#.to_string()));
        assert!(args.contains(&r#"mcp_servers.gh.args=["-y","pkg"]"#.to_string()));
        assert!(args.contains(&r#"mcp_servers.gh.env={"MODE"="ro"}"#.to_string()));
        assert!(args.contains(&r#"mcp_servers.gh.env_vars=["TOKEN"]"#.to_string()));
        assert!(args.contains(&r#"mcp_servers.remote.env_http_headers={"X-Key"="OPENTERM_MCP_1_0_SECRET"}"#.to_string()));
        assert!(args.contains(&r#"mcp_servers.remote.bearer_token_env_var="OPENTERM_MCP_1_TOKEN""#.to_string()));
        let names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, vec!["TOKEN", "OPENTERM_MCP_1_0_SECRET", "OPENTERM_MCP_1_TOKEN"]);
    }
}
