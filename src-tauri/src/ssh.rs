use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager};

/// A saved SSH connection. Stored in `<app config dir>/ssh.json`, shared by the UI and MCP.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct SshConn {
    pub id: String,
    pub name: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<String>,
}

fn file(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_config_dir().ok()?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("ssh.json"))
}

pub fn load(app: &AppHandle) -> Vec<SshConn> {
    file(app)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn store(app: &AppHandle, conns: &[SshConn]) -> Result<(), String> {
    let p = file(app).ok_or("no config dir")?;
    let json = serde_json::to_string_pretty(conns).map_err(|e| e.to_string())?;
    std::fs::write(p, json).map_err(|e| e.to_string())
}

/// Saves and tells the UI to reload (used when MCP changes the list).
pub fn store_and_notify(app: &AppHandle, conns: &[SshConn]) -> Result<(), String> {
    store(app, conns)?;
    let _ = app.emit("ssh-conns-changed", ());
    Ok(())
}

fn quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "@%+=:,./~-_".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

pub fn command(c: &SshConn) -> String {
    let mut parts = vec!["ssh".to_string()];
    if let Some(p) = c.port.filter(|p| *p != 22) {
        parts.push(format!("-p {p}"));
    }
    if let Some(i) = c.identity.as_deref().filter(|s| !s.is_empty()) {
        parts.push(format!("-i {}", quote(i)));
    }
    if let Some(e) = c.extra.as_deref().filter(|s| !s.is_empty()) {
        parts.push(e.to_string());
    }
    let target = match c.user.as_deref().filter(|s| !s.is_empty()) {
        Some(u) => format!("{u}@{}", c.host),
        None => c.host.clone(),
    };
    parts.push(quote(&target));
    parts.join(" ")
}

#[tauri::command]
pub fn ssh_conns_get(app: AppHandle) -> Vec<SshConn> {
    load(&app)
}

#[tauri::command]
pub fn ssh_conns_set(app: AppHandle, conns: Vec<SshConn>) -> Result<(), String> {
    store(&app, &conns)
}
