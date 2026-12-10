use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tauri::ipc::{Channel, Response};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::oneshot;

use crate::history::CommandRecord;

/// Keep the last 512 KiB of each session's output for MCP reads.
const OUT_LIMIT: usize = 512 * 1024;

#[derive(Default)]
pub struct OutBuf {
    pub data: Vec<u8>,
    /// total bytes ever written; `total - data.len()` is the offset of `data[0]`
    pub total: u64,
}

impl OutBuf {
    fn push(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
        self.total += bytes.len() as u64;
        if self.data.len() > OUT_LIMIT {
            let cut = self.data.len() - OUT_LIMIT;
            self.data.drain(..cut);
        }
    }
    /// Bytes written since absolute offset `from` (clamped to what is still buffered).
    pub fn since(&self, from: u64) -> &[u8] {
        let start = self.total - self.data.len() as u64;
        let i = from.saturating_sub(start).min(self.data.len() as u64) as usize;
        &self.data[i..]
    }
    /// Bytes between absolute offsets `from..to` (clamped to what is still buffered).
    pub fn range(&self, from: u64, to: u64) -> &[u8] {
        let start = self.total - self.data.len() as u64;
        let a = from.saturating_sub(start).min(self.data.len() as u64) as usize;
        let b = to.saturating_sub(start).min(self.data.len() as u64) as usize;
        &self.data[a..b.max(a)]
    }
}

struct Session {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    title: String,
    output: Arc<Mutex<OutBuf>>,
}

#[derive(Default)]
pub struct PtyState {
    sessions: Mutex<HashMap<u32, Session>>,
    next_id: AtomicU32,
    active: Mutex<Option<u32>>,
    /// MCP `terminal_open` requests waiting for the UI to spawn their PTY
    pub pending: Mutex<HashMap<String, oneshot::Sender<u32>>>,
}

#[derive(Serialize)]
pub struct SessionInfo {
    pub id: u32,
    pub title: String,
    pub cwd: Option<String>,
    pub active: bool,
}

pub fn default_shell() -> String {
    #[cfg(windows)]
    {
        "powershell.exe".to_string()
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string())
    }
}

#[tauri::command]
pub fn shell_name() -> String {
    let shell = default_shell();
    let base = std::path::Path::new(&shell)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or(shell);
    let mut c = base.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => base,
    }
}

/// Spawns a shell (or `command` run through the shell) in a new PTY.
/// Output is streamed as raw bytes through `on_data`; `on_exit` fires once when the process ends.
/// `mcp_request` links the new session to a pending MCP `terminal_open` call.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn pty_spawn(
    app: AppHandle,
    state: State<'_, PtyState>,
    cwd: Option<String>,
    command: Option<String>,
    title: Option<String>,
    mcp_request: Option<String>,
    integration: Option<bool>,
    cols: u16,
    rows: u16,
    on_data: Channel<Response>,
    on_exit: Channel<i32>,
) -> Result<u32, String> {
    let pty = native_pty_system();
    let pair = pty
        .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
        .map_err(|e| e.to_string())?;

    let shell = default_shell();
    let mut cmd = CommandBuilder::new(&shell);
    #[cfg(not(windows))]
    {
        let integrated = if integration.unwrap_or(true) { setup_integration(&app, &shell, &mut cmd, command.as_deref()) } else { false };
        if !integrated {
            cmd.arg("-l");
            if let Some(c) = &command {
                cmd.arg("-c");
                // keep an interactive shell open after the command finishes
                cmd.arg(format!("{c}; exec {shell} -l"));
            }
        }
    }
    #[cfg(windows)]
    {
        let _ = &integration;
        cmd.arg("-NoLogo");
        if let Some(c) = &command {
            cmd.arg("-NoExit");
            cmd.arg("-Command");
            cmd.arg(c);
        }
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "OpenTerm");
    let dir = cwd
        .filter(|d| std::path::Path::new(d).is_dir())
        .or_else(|| dirs::home_dir().map(|h| h.to_string_lossy().to_string()));
    if let Some(d) = &dir {
        cmd.cwd(d);
    }

    let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;

    let id = state.next_id.fetch_add(1, Ordering::SeqCst) + 1;
    let output = Arc::new(Mutex::new(OutBuf::default()));
    let out = output.clone();
    let mut tracker = Tracker::new(id, dir);
    std::thread::spawn(move || {
        let mut buf = [0u8; 16384];
        let mut parser = OscParser::default();
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let chunk = &buf[..n];
                    let mut finished = Vec::new();
                    {
                        let mut o = out.lock().unwrap();
                        let before = o.total;
                        o.push(chunk);
                        for (end, mark) in parser.feed(chunk) {
                            finished.extend(tracker.on_mark(mark, before + end as u64, &o));
                        }
                    }
                    if on_data.send(Response::new(chunk.to_vec())).is_err() {
                        break;
                    }
                    for rec in finished {
                        let rec = crate::history::add(&app, rec);
                        let _ = app.emit("command-finished", &rec);
                    }
                }
            }
        }
        let _ = on_exit.send(0);
    });

    let title = title.or(command).unwrap_or_else(|| shell_name());
    state
        .sessions
        .lock()
        .unwrap()
        .insert(id, Session { master: pair.master, writer, child, title, output });

    if let Some(req) = mcp_request {
        if let Some(tx) = state.pending.lock().unwrap().remove(&req) {
            let _ = tx.send(id);
        }
    }
    Ok(id)
}

#[tauri::command]
pub fn pty_write(state: State<'_, PtyState>, id: u32, data: String) -> Result<(), String> {
    state.write(id, &data)
}

#[tauri::command]
pub fn pty_resize(state: State<'_, PtyState>, id: u32, cols: u16, rows: u16) -> Result<(), String> {
    let map = state.sessions.lock().unwrap();
    let s = map.get(&id).ok_or("no session")?;
    s.master
        .resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn pty_kill(state: State<'_, PtyState>, id: u32) {
    state.kill(id);
}

/// Current working directory of the shell running in the session.
#[tauri::command]
pub fn pty_cwd(state: State<'_, PtyState>, id: u32) -> Option<String> {
    state.cwd(id)
}

/// The UI reports which session has focus, so MCP tools can default to it.
#[tauri::command]
pub fn pty_set_active(state: State<'_, PtyState>, id: u32, title: Option<String>) {
    *state.active.lock().unwrap() = Some(id);
    if let (Some(t), Some(s)) = (title, state.sessions.lock().unwrap().get_mut(&id)) {
        s.title = t;
    }
}

impl PtyState {
    pub fn write(&self, id: u32, data: &str) -> Result<(), String> {
        let mut map = self.sessions.lock().unwrap();
        let s = map.get_mut(&id).ok_or(format!("no terminal session {id}"))?;
        s.writer.write_all(data.as_bytes()).map_err(|e| e.to_string())?;
        s.writer.flush().map_err(|e| e.to_string())
    }

    pub fn kill(&self, id: u32) -> bool {
        match self.sessions.lock().unwrap().remove(&id) {
            Some(mut s) => {
                let _ = s.child.kill();
                true
            }
            None => false,
        }
    }

    pub fn cwd(&self, id: u32) -> Option<String> {
        let pid = self.sessions.lock().unwrap().get(&id)?.child.process_id()?;
        process_cwd(pid)
    }

    pub fn output(&self, id: u32) -> Option<Arc<Mutex<OutBuf>>> {
        self.sessions.lock().unwrap().get(&id).map(|s| s.output.clone())
    }

    pub fn active(&self) -> Option<u32> {
        let a = *self.active.lock().unwrap();
        let map = self.sessions.lock().unwrap();
        a.filter(|id| map.contains_key(id)).or_else(|| map.keys().max().copied())
    }

    pub fn list(&self) -> Vec<SessionInfo> {
        let active = self.active();
        let entries: Vec<(u32, String)> = {
            let map = self.sessions.lock().unwrap();
            map.iter().map(|(id, s)| (*id, s.title.clone())).collect()
        };
        let mut v: Vec<SessionInfo> = entries
            .into_iter()
            .map(|(id, title)| SessionInfo { id, title, cwd: self.cwd(id), active: Some(id) == active })
            .collect();
        v.sort_by_key(|s| s.id);
        v
    }
}

#[cfg(target_os = "linux")]
fn process_cwd(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()
        .map(|p| p.to_string_lossy().to_string())
}

#[cfg(target_os = "macos")]
fn process_cwd(pid: u32) -> Option<String> {
    let out = crate::util::run("lsof", &["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"], None)?;
    out.lines()
        .find_map(|l| l.strip_prefix('n'))
        .map(|s| s.to_string())
}

#[cfg(windows)]
fn process_cwd(_pid: u32) -> Option<String> {
    None
}

// ---------------------------------------------------------------------------------------------
// Shell integration: scripts injected at spawn time, OSC 133/633/7 parsing, command tracking.
// ---------------------------------------------------------------------------------------------

#[cfg(not(windows))]
mod scripts {
    pub const ZSHENV: &str = include_str!("../shell/zshenv");
    pub const ZPROFILE: &str = include_str!("../shell/zprofile");
    pub const ZSHRC: &str = include_str!("../shell/zshrc");
    pub const ZLOGIN: &str = include_str!("../shell/zlogin");
    pub const OPENTERM_ZSH: &str = include_str!("../shell/openterm.zsh");
    pub const OPENTERM_BASH: &str = include_str!("../shell/openterm.bash");
}

#[cfg(not(windows))]
fn sh_quote(p: &std::path::Path) -> String {
    format!("'{}'", p.to_string_lossy().replace('\'', "'\\''"))
}

/// Writes the integration scripts to `<app cache>/shell/` (only when changed) and returns that directory.
#[cfg(not(windows))]
fn install_scripts(app: &AppHandle) -> Option<std::path::PathBuf> {
    use tauri::Manager;
    let dir = app.path().app_cache_dir().ok()?.join("shell");
    install_scripts_to(&dir).ok()?;
    Some(dir)
}

#[cfg(not(windows))]
fn install_scripts_to(dir: &std::path::Path) -> std::io::Result<()> {
    use scripts::*;
    let zsh = dir.join("zsh");
    std::fs::create_dir_all(&zsh)?;
    let files = [
        (zsh.join(".zshenv"), ZSHENV),
        (zsh.join(".zprofile"), ZPROFILE),
        (zsh.join(".zshrc"), ZSHRC),
        (zsh.join(".zlogin"), ZLOGIN),
        (zsh.join("openterm.zsh"), OPENTERM_ZSH),
        (dir.join("openterm.bash"), OPENTERM_BASH),
    ];
    for (path, content) in files {
        if std::fs::read_to_string(&path).ok().as_deref() != Some(content) {
            std::fs::write(&path, content)?;
        }
    }
    Ok(())
}

/// Configures `cmd` so a zsh/bash login shell loads the integration without touching the user's dotfiles.
/// Returns false (leaving `cmd` untouched) for other shells or when the scripts cannot be written.
#[cfg(not(windows))]
fn setup_integration(app: &AppHandle, shell: &str, cmd: &mut CommandBuilder, command: Option<&str>) -> bool {
    let name = std::path::Path::new(shell).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    if name != "zsh" && name != "bash" {
        return false;
    }
    let Some(dir) = install_scripts(app) else { return false };
    if name == "zsh" {
        let zd = dir.join("zsh");
        let user = std::env::var("ZDOTDIR")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| dirs::home_dir().map(|h| h.to_string_lossy().to_string()))
            .unwrap_or_default();
        cmd.env("OPENTERM_ZDOTDIR", &zd);
        cmd.env("OPENTERM_USER_ZDOTDIR", user);
        cmd.arg("-l");
        match command {
            // the user's command runs in a plain login shell; only the shell exec'd afterwards is integrated
            Some(c) => {
                cmd.arg("-c");
                cmd.arg(format!("{c}; ZDOTDIR={} exec {shell} -l", sh_quote(&zd)));
            }
            None => cmd.env("ZDOTDIR", &zd),
        }
    } else {
        // bash ignores --rcfile for login shells, so openterm.bash replicates the login startup itself
        cmd.env("OPENTERM_LOGIN", "1");
        let rc = dir.join("openterm.bash");
        match command {
            Some(c) => {
                cmd.arg("-l");
                cmd.arg("-c");
                cmd.arg(format!("{c}; exec {shell} --rcfile {}", sh_quote(&rc)));
            }
            None => {
                cmd.arg("--rcfile");
                cmd.arg(rc);
            }
        }
    }
    true
}

#[derive(Debug, PartialEq)]
pub enum Mark {
    PromptStart,
    PromptEnd,
    CommandStart,
    CommandEnd(Option<i32>),
    CommandLine(String),
    Cwd(String),
}

#[derive(Default, PartialEq, Clone, Copy)]
enum PState {
    #[default]
    Ground,
    Esc,
    Osc,
    OscEsc,
}

/// Incremental scanner for OSC 133 / 633;E / 7 in the PTY byte stream (sequences may span reads).
/// It only observes: the caller still forwards every byte unchanged.
#[derive(Default)]
pub struct OscParser {
    state: PState,
    buf: Vec<u8>,
}

const OSC_MAX: usize = 8192;

impl OscParser {
    /// Returns the marks found in `chunk` with the index just past each sequence's terminator.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<(usize, Mark)> {
        let mut out = Vec::new();
        for (i, &b) in chunk.iter().enumerate() {
            match self.state {
                PState::Ground => {
                    if b == 0x1b {
                        self.state = PState::Esc;
                    }
                }
                PState::Esc => {
                    self.state = match b {
                        b']' => {
                            self.buf.clear();
                            PState::Osc
                        }
                        0x1b => PState::Esc,
                        _ => PState::Ground,
                    }
                }
                PState::Osc => match b {
                    0x07 => self.finish(i + 1, &mut out),
                    0x1b => self.state = PState::OscEsc,
                    _ if self.buf.len() >= OSC_MAX => self.state = PState::Ground,
                    _ => self.buf.push(b),
                },
                PState::OscEsc => match b {
                    b'\\' => self.finish(i + 1, &mut out),
                    b']' => {
                        self.buf.clear();
                        self.state = PState::Osc;
                    }
                    _ => self.state = PState::Ground,
                },
            }
        }
        out
    }

    fn finish(&mut self, end: usize, out: &mut Vec<(usize, Mark)>) {
        self.state = PState::Ground;
        if let Some(m) = parse_osc(&self.buf) {
            out.push((end, m));
        }
    }
}

fn parse_osc(payload: &[u8]) -> Option<Mark> {
    let s = String::from_utf8_lossy(payload);
    let (num, rest) = s.split_once(';')?;
    match num {
        "133" => {
            let mut p = rest.split(';');
            match p.next()? {
                "A" => Some(Mark::PromptStart),
                "B" => Some(Mark::PromptEnd),
                "C" => Some(Mark::CommandStart),
                "D" => Some(Mark::CommandEnd(p.next().and_then(|c| c.trim().parse().ok()))),
                _ => None,
            }
        }
        "633" => rest.strip_prefix("E;").map(|c| Mark::CommandLine(unescape_command(c))),
        "7" => {
            let path = rest.strip_prefix("file://")?;
            let path = &path[path.find('/')?..];
            Some(Mark::Cwd(percent_decode(path)))
        }
        _ => None,
    }
}

/// Reverses VS Code style escaping: `\\` -> `\`, `\xNN` -> byte.
fn unescape_command(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            if b[i + 1] == b'\\' {
                out.push(b'\\');
                i += 2;
                continue;
            }
            if b[i + 1] == b'x' {
                if let Some(v) = s.get(i + 2..i + 4).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    out.push(v);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Per-session state turning marks into finished-command records.
struct Tracker {
    session: u32,
    cwd: Option<String>,
    command: String,
    /// (started_ms, instant, cwd at start, absolute output offset)
    running: Option<(u64, std::time::Instant, Option<String>, u64)>,
}

const TAIL_BYTES: usize = 4096;

/// MCP `terminal_run` appends `; printf '\n__OPENTERM_<nonce>_%s__\n' "$?"` to find the end of a command.
/// History should show the user's command, its real exit code and output without that marker.
fn unwrap_mcp_marker(command: String, text: &mut String, code: Option<i32>) -> (String, Option<i32>) {
    const MARK: &str = "__OPENTERM_";
    let Some(pos) = command.find(&format!("; printf '\\n{MARK}")) else { return (command, code) };
    let mut real = code;
    if let Some(start) = text.find(MARK) {
        let rest = &text[start + MARK.len()..];
        if let Some(n) = rest.split('_').nth(1).and_then(|c| c.trim_end_matches("__").parse::<i32>().ok()) {
            real = Some(n);
        }
        let line_start = text[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let line_end = text[start..].find('\n').map(|i| start + i + 1).unwrap_or(text.len());
        text.replace_range(line_start..line_end, "");
    }
    (command[..pos].trim().to_string(), real)
}

impl Tracker {
    fn new(session: u32, cwd: Option<String>) -> Self {
        Tracker { session, cwd, command: String::new(), running: None }
    }

    /// `end` is the absolute output offset just past the sequence that produced `mark`.
    fn on_mark(&mut self, mark: Mark, end: u64, out: &OutBuf) -> Option<CommandRecord> {
        match mark {
            Mark::Cwd(c) => self.cwd = Some(c),
            Mark::CommandLine(c) => self.command = c,
            Mark::CommandStart => self.running = Some((now_ms(), std::time::Instant::now(), self.cwd.clone(), end)),
            Mark::CommandEnd(code) => {
                let (started_ms, t0, cwd, off) = self.running.take()?;
                let command = std::mem::take(&mut self.command).trim().to_string();
                if command.is_empty() {
                    return None;
                }
                let raw = out.range(off, end);
                let raw = &raw[raw.len().saturating_sub(4 * TAIL_BYTES)..];
                let mut text = strip_ansi(raw);
                let (command, code) = unwrap_mcp_marker(command, &mut text, code);
                // zsh PROMPT_SP: a lone "%" padded with spaces after output without a trailing newline
                let trimmed = text.trim_end_matches(' ');
                if trimmed.ends_with('%') && trimmed[..trimmed.len() - 1].ends_with('\n') {
                    text.truncate(trimmed.len() - 1);
                }
                let mut cut = text.len().saturating_sub(TAIL_BYTES);
                while !text.is_char_boundary(cut) {
                    cut += 1;
                }
                return Some(CommandRecord {
                    id: 0,
                    session: self.session,
                    command,
                    cwd,
                    started_ms,
                    duration_ms: t0.elapsed().as_millis() as u64,
                    exit_code: code,
                    output_tail: text[cut..].trim_matches('\n').to_string(),
                });
            }
            Mark::PromptStart | Mark::PromptEnd => {}
        }
        None
    }
}

/// Removes ANSI escape sequences and carriage returns so MCP clients get plain text.
pub fn strip_ansi(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\x1b' => match it.next() {
                Some('[') => {
                    // CSI: parameters until a final byte in @..~
                    for n in it.by_ref() {
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']') | Some('P') | Some('_') | Some('^') => {
                    // OSC/DCS/etc: until BEL or ESC \
                    while let Some(n) = it.next() {
                        if n == '\x07' {
                            break;
                        }
                        if n == '\x1b' && it.peek() == Some(&'\\') {
                            it.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => {}
            '\x07' | '\x08' => {}
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn mcp_marker_is_removed_from_history() {
        let mut out = "integration-ok\n\n__OPENTERM_ff624aa0_1__\n".to_string();
        let (cmd, code) = super::unwrap_mcp_marker("echo integration-ok && false; printf '\\n__OPENTERM_ff624aa0_%s__\\n' \"$?\"".into(), &mut out, Some(0));
        assert_eq!(cmd, "echo integration-ok && false");
        assert_eq!(code, Some(1));
        assert_eq!(out.trim(), "integration-ok");
    }

    use super::*;

    fn marks(chunks: &[&[u8]]) -> Vec<Mark> {
        let mut p = OscParser::default();
        chunks.iter().flat_map(|c| p.feed(c)).map(|(_, m)| m).collect()
    }

    #[test]
    fn parses_133_marks() {
        let m = marks(&[b"\x1b]133;A\x07$ \x1b]133;B\x07\x1b]133;C\x07out\x1b]133;D;3\x1b\\\x1b]133;D\x07"]);
        assert_eq!(
            m,
            vec![Mark::PromptStart, Mark::PromptEnd, Mark::CommandStart, Mark::CommandEnd(Some(3)), Mark::CommandEnd(None)]
        );
    }

    #[test]
    fn handles_sequences_split_across_reads() {
        let m = marks(&[b"x\x1b", b"]13", b"3;D;", b"127\x1b", b"\\ok\x1b]633;E;ec", b"ho hi\x07"]);
        assert_eq!(m, vec![Mark::CommandEnd(Some(127)), Mark::CommandLine("echo hi".into())]);
    }

    #[test]
    fn reports_end_offset() {
        let mut p = OscParser::default();
        let r = p.feed(b"ab\x1b]133;C\x07cd");
        assert_eq!(r, vec![(10, Mark::CommandStart)]);
    }

    #[test]
    fn unescapes_command_line() {
        let m = marks(&[b"\x1b]633;E;echo a\\x3bb \\\\ \\x0a end\x07"]);
        assert_eq!(m, vec![Mark::CommandLine("echo a;b \\ \n end".into())]);
    }

    #[test]
    fn parses_osc7_cwd_and_ignores_others() {
        let m = marks(&[b"\x1b]0;title\x07\x1b]7;file://host/Users/me/My%20Dir\x07\x1b[31m\x1b]633;A\x07"]);
        assert_eq!(m, vec![Mark::Cwd("/Users/me/My Dir".into())]);
    }

    #[test]
    fn tracker_builds_record() {
        let mut out = OutBuf::default();
        let mut t = Tracker::new(7, Some("/tmp".into()));
        let mut p = OscParser::default();
        let mut rec = None;
        for chunk in [&b"\x1b]633;E;echo hi\x07\x1b]133;C\x07"[..], b"\x1b[32mhi\x1b[0m\r\n", b"\x1b]133;D;1\x07"] {
            let before = out.total;
            out.push(chunk);
            for (end, m) in p.feed(chunk) {
                if let Some(r) = t.on_mark(m, before + end as u64, &out) {
                    rec = Some(r);
                }
            }
        }
        let r = rec.unwrap();
        assert_eq!((r.session, r.command.as_str(), r.exit_code, r.cwd.as_deref()), (7, "echo hi", Some(1), Some("/tmp")));
        assert_eq!(r.output_tail, "hi");
    }

    #[test]
    fn tracker_skips_empty_commands() {
        let mut out = OutBuf::default();
        let mut t = Tracker::new(1, None);
        out.push(b"");
        t.on_mark(Mark::CommandStart, 0, &out);
        assert!(t.on_mark(Mark::CommandEnd(Some(0)), 0, &out).is_none());
    }
}

/// Spawns real shells in a PTY with the integration scripts (macOS/Linux, needs zsh/bash installed).
#[cfg(all(test, unix))]
mod e2e {
    use super::*;
    use std::time::{Duration, Instant};

    fn run_shell(shell: &str, integrated: bool, script: &str) -> Option<String> {
        if !std::path::Path::new(shell).exists() {
            return None;
        }
        let dir = std::env::temp_dir().join(format!("openterm-e2e-{}-{}", std::process::id(), shell.replace('/', "_")));
        install_scripts_to(&dir).unwrap();
        let pair = native_pty_system().openpty(PtySize { rows: 30, cols: 120, pixel_width: 0, pixel_height: 0 }).unwrap();
        let mut cmd = CommandBuilder::new(shell);
        let zsh = shell.ends_with("zsh");
        if integrated && zsh {
            cmd.env("OPENTERM_ZDOTDIR", dir.join("zsh"));
            cmd.env("OPENTERM_USER_ZDOTDIR", dirs::home_dir().unwrap());
            cmd.env("ZDOTDIR", dir.join("zsh"));
            cmd.arg("-l");
        } else if integrated {
            cmd.env("OPENTERM_LOGIN", "1");
            cmd.arg("--rcfile");
            cmd.arg(dir.join("openterm.bash"));
        } else if zsh {
            cmd.arg("-l");
        } else {
            cmd.arg("-l");
        }
        cmd.env("TERM", "xterm-256color");
        cmd.cwd(dirs::home_dir().unwrap());
        let mut child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let mut writer = pair.master.take_writer().unwrap();
        let data = Arc::new(Mutex::new((Vec::<u8>::new(), Instant::now())));
        let d2 = data.clone();
        let t = std::thread::spawn(move || {
            let mut b = [0u8; 4096];
            while let Ok(n) = reader.read(&mut b) {
                if n == 0 {
                    break;
                }
                let mut g = d2.lock().unwrap();
                g.0.extend_from_slice(&b[..n]);
                g.1 = Instant::now();
            }
        });
        // wait until the startup output went quiet, then type the script
        let start = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let g = data.lock().unwrap();
            if (!g.0.is_empty() && g.1.elapsed() > Duration::from_millis(1200)) || start.elapsed() > Duration::from_secs(25) {
                break;
            }
        }
        writer.write_all(script.as_bytes()).unwrap();
        writer.write_all(b"\rexit\r").unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = child.kill();
        drop(writer);
        drop(pair.master);
        let _ = t.join();
        let out = String::from_utf8_lossy(&data.lock().unwrap().0).to_string();
        let _ = std::fs::remove_dir_all(&dir);
        Some(out)
    }

    /// The expanded probe output: the typed (echoed) probe still contains `$`, the real one does not.
    fn env_line(out: &str) -> String {
        out.split("ENV[").skip(1).filter_map(|s| s.split("]ENV").next()).find(|s| !s.contains('$')).unwrap_or("").to_string()
    }

    fn check(shell: &str, script: &str, probe: &str) {
        let Some(out) = run_shell(shell, true, script) else { return };
        println!("--- {shell} integrated ---\n{out:?}");
        let marks: Vec<Mark> = OscParser::default().feed(out.as_bytes()).into_iter().map(|(_, m)| m).collect();
        assert!(marks.contains(&Mark::PromptStart), "no 133;A");
        assert!(marks.contains(&Mark::PromptEnd), "no 133;B");
        assert!(marks.contains(&Mark::CommandStart), "no 133;C");
        assert!(marks.contains(&Mark::CommandLine("echo hi; false".into())), "no 633;E: {marks:?}");
        assert!(marks.contains(&Mark::CommandEnd(Some(1))), "no 133;D;1");
        assert!(marks.iter().any(|m| matches!(m, Mark::Cwd(c) if c.starts_with('/'))), "no OSC 7");
        let plain = run_shell(shell, false, probe).unwrap();
        let integ = run_shell(shell, true, probe).unwrap();
        println!("plain env:  {}\nintegr env: {}", env_line(&plain), env_line(&integ));
        assert!(!env_line(&integ).is_empty());
        assert_eq!(env_line(&plain), env_line(&integ), "user's rc files must behave the same");
    }

    const PROBE_ZSH: &str = r#"echo "ENV[ZSH=$ZSH ALIASES=${#aliases} PATH=$PATH ZDOTDIR=${ZDOTDIR-unset} HIST=$HISTFILE]ENV""#;
    const PROBE_BASH: &str = r#"echo "ENV[ALIASES=$(alias | wc -l) PATH=$PATH]ENV""#;

    #[test]
    fn zsh_integration_end_to_end() {
        check("/bin/zsh", "echo hi; false", PROBE_ZSH);
    }

    #[test]
    fn bash_integration_end_to_end() {
        check("/bin/bash", "echo hi; false", PROBE_BASH);
    }
}
