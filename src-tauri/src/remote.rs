//! Non-interactive commands on saved SSH hosts through the system `ssh`/`scp`
//! (reuses ~/.ssh/config, ssh-agent and known_hosts; keys only, never passwords).

use crate::ssh::{self, SshConn};
use serde::Serialize;
use std::process::Stdio;
use std::time::Duration;
use tauri::AppHandle;
use tokio::process::Command;

#[derive(Serialize, Clone)]
pub struct ExecResult {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

/// Finds a saved connection by id or name (case-insensitive).
pub fn find(app: &AppHandle, id_or_name: &str) -> Option<SshConn> {
    ssh::load(app)
        .into_iter()
        .find(|c| c.id == id_or_name || c.name.eq_ignore_ascii_case(id_or_name))
}

/// `user@host` for the connection.
pub fn target(c: &SshConn) -> String {
    match c.user.as_deref().filter(|s| !s.is_empty()) {
        Some(u) => format!("{u}@{}", c.host),
        None => c.host.clone(),
    }
}

/// Options shared by ssh and scp. `port_flag` is "-p" for ssh, "-P" for scp.
pub fn base_args(c: &SshConn, port_flag: &str) -> Vec<String> {
    let mut a: Vec<String> = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=8", "-o", "ServerAliveInterval=10"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if let Some(p) = c.port.filter(|p| *p != 22) {
        a.push(port_flag.into());
        a.push(p.to_string());
    }
    if let Some(i) = c.identity.as_deref().filter(|s| !s.is_empty()) {
        let i = i.strip_prefix("~/").map(|r| format!("{}/{r}", dirs::home_dir().unwrap_or_default().display())).unwrap_or(i.to_string());
        a.push("-i".into());
        a.push(i);
    }
    a
}

/// Quotes one argument for a POSIX shell on the remote side.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

async fn run_with_timeout(mut cmd: Command, timeout: Duration) -> Result<ExecResult, String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let child = cmd.spawn().map_err(|e| crate::t!("cannot start: {e}", "nie można uruchomić: {e}"))?;
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| crate::t!("timed out ({} s)", "przekroczono limit czasu ({} s)", timeout.as_secs()))?
        .map_err(|e| e.to_string())?;
    Ok(ExecResult {
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        code: out.status.code().unwrap_or(-1),
    })
}

/// Runs `command` (a remote shell string) on the host. Fails fast when the host needs a password.
pub async fn exec(c: &SshConn, command: &str, timeout: Duration) -> Result<ExecResult, String> {
    let mut cmd = Command::new("ssh");
    cmd.args(base_args(c, "-p"));
    if let Some(e) = c.extra.as_deref().filter(|s| !s.is_empty()) {
        cmd.args(e.split_whitespace());
    }
    cmd.arg(target(c)).arg("--").arg(command);
    run_with_timeout(cmd, timeout).await
}

/// Copies a local file to `remote_path` on the host.
pub async fn upload(c: &SshConn, local: &str, remote_path: &str, timeout: Duration) -> Result<ExecResult, String> {
    let mut cmd = Command::new("scp");
    cmd.args(base_args(c, "-P")).arg("-q").arg("--").arg(local).arg(format!("{}:{}", target(c), remote_path));
    run_with_timeout(cmd, timeout).await
}

/// Copies `remote_path` from the host to a local file.
pub async fn download(c: &SshConn, remote_path: &str, local: &str, timeout: Duration) -> Result<ExecResult, String> {
    let mut cmd = Command::new("scp");
    cmd.args(base_args(c, "-P")).arg("-q").arg("--").arg(format!("{}:{}", target(c), remote_path)).arg(local);
    run_with_timeout(cmd, timeout).await
}

#[tauri::command]
pub async fn remote_exec(app: AppHandle, conn: String, command: String, timeout_secs: Option<u64>) -> Result<ExecResult, String> {
    let c = find(&app, &conn).ok_or_else(|| crate::t!("no saved connection \"{conn}\"", "nie ma zapisanego połączenia „{conn}”"))?;
    exec(&c, &command, Duration::from_secs(timeout_secs.unwrap_or(30).min(600))).await
}
