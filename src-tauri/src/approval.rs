//! Command approval for agent turns: risk labels for what an agent asks to do, the read-only
//! patterns Claude may run without asking, the patterns a user may save with "Always allow", and
//! the audit log of every decision. Nothing here allows anything: labels are shown, never acted on.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use tauri::{AppHandle, Manager};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Low,
    Medium,
    High,
}

#[derive(Serialize, Clone, Debug)]
pub struct Risk {
    pub level: Level,
    pub reasons: Vec<String>,
    pub host: Option<String>,
}

/// Splits a shell command into its simple commands (on `;`, `&`, `&&`, `||`, `|` and newlines
/// outside quotes) and each into words. The flag says whether the command was piped into.
fn segments(cmd: &str) -> Vec<(Vec<String>, bool)> {
    let mut out = vec![];
    let (mut words, mut word, mut piped) = (vec![], String::new(), false);
    let mut quote: Option<char> = None;
    let mut chars = cmd.chars().peekable();
    let end_word = |words: &mut Vec<String>, word: &mut String| {
        if !word.is_empty() {
            words.push(std::mem::take(word));
        }
    };
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            // in single quotes bash keeps a backslash as it is; only double quotes escape
            (Some('"'), '\\') => {
                if let Some(n) = chars.next() {
                    word.push(n);
                }
            }
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => quote = Some(c),
            (None, '\\') => {
                if let Some(n) = chars.next() {
                    word.push(n);
                }
            }
            (None, ' ' | '\t') => end_word(&mut words, &mut word),
            // `2>&1`, `>&2` and `&>file` are redirects, not `&`
            (None, '&') if word.ends_with('>') || chars.peek() == Some(&'>') => word.push(c),
            (None, ';' | '\n' | '&' | '|') => {
                end_word(&mut words, &mut word);
                let double = chars.peek() == Some(&c);
                if double {
                    chars.next();
                }
                if !words.is_empty() {
                    out.push((std::mem::take(&mut words), piped));
                }
                piped = c == '|' && !double;
            }
            (None, c) => word.push(c),
        }
    }
    end_word(&mut words, &mut word);
    if !words.is_empty() {
        out.push((words, piped));
    }
    // leading VAR=value assignments are not the command
    for (w, _) in out.iter_mut() {
        while w.len() > 1 && w[0].contains('=') && !w[0].starts_with('-') {
            w.remove(0);
        }
    }
    out
}

fn base_name(w: &str) -> &str {
    w.rsplit('/').next().unwrap_or(w)
}

/// The host of an `ssh`/`scp` command: its first argument that is not a flag (or a flag's value).
fn ssh_host(words: &[String]) -> Option<String> {
    let mut it = words.iter().skip(1);
    while let Some(w) = it.next() {
        if w.starts_with('-') {
            // flags that take a value
            if matches!(w.as_str(), "-p" | "-i" | "-l" | "-o" | "-F" | "-J" | "-P" | "-L" | "-R" | "-D" | "-b" | "-c" | "-E" | "-S" | "-W") {
                it.next();
            }
            continue;
        }
        let host = w.rsplit('@').next().unwrap_or(w);
        let host = host.split(':').next().unwrap_or(host);
        return (!host.is_empty()).then(|| host.to_string());
    }
    None
}

/// True when the command runs commands the segment parser can't see: `$( )`, backticks, `<( )`,
/// `>( )`, or a backslash inside single quotes (where bash and a naive reader disagree on where the
/// quote ends). Such a command gets no "Always allow" pattern and at least Medium risk.
fn hidden_commands(cmd: &str) -> bool {
    if cmd.contains("$(") || cmd.contains('`') || cmd.contains("<(") || cmd.contains(">(") {
        return true;
    }
    let mut single = false;
    let mut double = false;
    let mut chars = cmd.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if single => return true,
            '\\' => {
                chars.next();
            }
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            _ => {}
        }
    }
    false
}

fn bash_risk(cmd: &str) -> Risk {
    let mut level = Level::Low;
    let mut reasons: Vec<String> = vec![];
    let mut host = None;
    let mut add = |l: Level, why: &str, level: &mut Level| {
        if l > *level {
            *level = l;
        }
        if !reasons.iter().any(|r| r == why) {
            reasons.push(why.to_string());
        }
    };
    if hidden_commands(cmd) {
        add(Level::Medium, "hidden commands", &mut level);
    }
    let lower = cmd.to_lowercase();
    if ["drop table", "drop database", "drop schema", "truncate table", "truncate "].iter().any(|k| lower.contains(k)) && !lower.trim_start().starts_with("echo ") {
        add(Level::High, "deletes data", &mut level);
    }
    for (words, piped) in segments(cmd) {
        let first = base_name(&words[0]).to_string();
        let has = |f: &str| words.iter().skip(1).any(|w| w == f);
        let sub = words.get(1).map(|s| s.as_str()).unwrap_or("");
        match first.as_str() {
            "rm" | "rmdir" | "shred" | "unlink" => add(Level::High, "deletes files", &mut level),
            "dd" | "mkfs" | "fdisk" | "diskutil" | "parted" => add(Level::High, "changes disks", &mut level),
            "shutdown" | "reboot" | "halt" | "poweroff" => add(Level::High, "stops the machine", &mut level),
            "kill" | "killall" | "pkill" => add(Level::High, "stops processes", &mut level),
            "sudo" | "doas" | "su" => add(Level::High, "admin rights", &mut level),
            "chmod" | "chown" if has("-R") => add(Level::High, "changes permissions", &mut level),
            "sh" | "bash" | "zsh" | "fish" if piped => add(Level::High, "runs remote script", &mut level),
            "git" => match sub {
                "push" if has("--force") || has("-f") || has("--force-with-lease") => add(Level::High, "force push", &mut level),
                "push" => add(Level::Medium, "pushes code", &mut level),
                "reset" if has("--hard") => add(Level::High, "discards changes", &mut level),
                "clean" => add(Level::High, "discards changes", &mut level),
                "checkout" | "restore" if has("--") || has(".") => add(Level::Medium, "discards changes", &mut level),
                _ => {}
            },
            "systemctl" | "service" | "launchctl" => add(Level::Medium, "restarts service", &mut level),
            "brew" | "apt" | "apt-get" | "dnf" | "yum" | "pacman" | "pip" | "pip3" => add(Level::Medium, "installs packages", &mut level),
            "npm" | "pnpm" | "yarn" if matches!(sub, "i" | "install" | "add" | "remove" | "uninstall" | "publish") => add(Level::Medium, "installs packages", &mut level),
            "docker" | "podman" | "kubectl" | "helm" => add(Level::Medium, "changes containers", &mut level),
            "ssh" | "scp" | "rsync" | "sftp" => {
                add(Level::Medium, "remote host", &mut level);
                if host.is_none() {
                    host = ssh_host(&words);
                }
            }
            _ => {}
        }
        // a redirect into an absolute path writes outside the project
        let mut ws = words.iter().peekable();
        while let Some(w) = ws.next() {
            let target = if w == ">" || w == ">>" || w == "&>" || w == "&>>" { ws.peek().map(|s| s.as_str()) } else {
                w.strip_prefix("&>>").or_else(|| w.strip_prefix("&>")).or_else(|| w.strip_prefix(">>")).or_else(|| w.strip_prefix('>'))
            };
            if let Some(t) = target {
                if t.starts_with('/') && t != "/dev/null" {
                    add(Level::High, "changes files", &mut level);
                }
            }
        }
    }
    Risk { level, reasons, host }
}

/// The browser tools that change what the page shows or does. Every one asks the user each
/// time: they are never allowed (not by the base list, a saved pattern or a mode) and never
/// offered as "Always allow".
pub const BROWSER_ACTIONS: &[&str] = &[
    "mcp__openterm_board__browser_navigate",
    "mcp__openterm_board__browser_click",
    "mcp__openterm_board__browser_type",
    "mcp__openterm_board__browser_key",
    "mcp__openterm_board__browser_scroll",
    "mcp__openterm_board__browser_back",
];

pub fn classify(tool: &str, input: &Value) -> Risk {
    let arg = |k: &str| input.get(k).and_then(|v| v.as_str()).unwrap_or("");
    let plain = |level: Level, why: &str| Risk { level, reasons: if why.is_empty() { vec![] } else { vec![why.to_string()] }, host: None };
    if tool == "Bash" {
        return bash_risk(arg("command"));
    }
    if matches!(tool, "Edit" | "Write" | "MultiEdit" | "NotebookEdit") {
        return plain(Level::Medium, "changes files");
    }
    if BROWSER_ACTIONS.contains(&tool) {
        return plain(Level::Medium, "acts in the browser");
    }
    if let Some(rest) = tool.strip_prefix("mcp__") {
        let name = rest.rsplit("__").next().unwrap_or(rest);
        return match name {
            "browser_snapshot" | "browser_screenshot" if tool.starts_with("mcp__openterm_board__") => plain(Level::Low, "reads the browser page"),
            "exec" | "terminal_run" => bash_risk(arg("command")),
            "terminal_send" => bash_risk(arg("text")),
            "files_write" => plain(Level::Medium, "changes files"),
            "proxmox_guest_action" | "proxmox_snapshot" | "proxmox_backup" | "docker_action" => plain(Level::Medium, "changes server"),
            n if n.starts_with("ssh_") => Risk { level: Level::Medium, reasons: vec!["remote host".into()], host: input.get("name").or(input.get("host")).and_then(|v| v.as_str()).map(String::from) },
            _ => plain(Level::Low, ""),
        };
    }
    plain(Level::Low, "")
}

/// Commands whose first two words make the pattern (`git push`, `npm run`).
const TWO_WORD: &[&str] = &["git", "docker", "podman", "systemctl", "npm", "pnpm", "yarn", "kubectl", "cargo", "brew", "go", "make"];
/// Never saved as "Always allow": they would allow anything.
const REFUSED: &[&str] = &[
    "rm", "sudo", "doas", "su", "ssh", "scp", "sh", "bash", "zsh", "eval", "xargs", "env", "dd",
    // wrappers run whatever follows them
    "nohup", "timeout", "nice", "time", "command", "exec", "find", "stdbuf", "watch",
];
/// OpenTerm MCP tools that run or write anything: "always" for them would equal `Bash(*)`.
const SHELL_LIKE: &[&str] = &["exec", "terminal_run", "terminal_send", "files_write"];

/// Shell words that start a loop or a condition: a pattern for them would allow what follows.
const SHELL_WORDS: &[&str] = &["for", "while", "until", "if", "then", "else", "elif", "fi", "do", "done", "case", "esac", "select", "function", "coproc", "{", "}", "!", "[[", "[", "test"];

/// The pattern for one simple command: its first word, or two for `TWO_WORD` commands. None when no
/// valid pattern fits it.
fn segment_pattern(words: &[String]) -> Option<String> {
    // redirects (`2>&1`, `> out`) are not the command's words
    let mut plain: Vec<String> = vec![];
    let mut it = words.iter();
    while let Some(w) = it.next() {
        if w.trim_start_matches(|c: char| c.is_ascii_digit() || c == '&').trim_end_matches(['>', '<']).is_empty() && w.contains(['>', '<']) {
            it.next();
        } else if !w.contains(['>', '<']) {
            plain.push(w.clone());
        }
    }
    let words = plain;
    if words.is_empty() {
        return None;
    }
    let first = base_name(&words[0]);
    if SHELL_WORDS.contains(&first) {
        return None;
    }
    let head = match words.get(1) {
        // `git -C repo push` would become `Bash(git:*)`, which allows every git command
        Some(second) if TWO_WORD.contains(&first) && second.starts_with('-') => return None,
        Some(second) if TWO_WORD.contains(&first) => format!("{first} {second}"),
        _ => first.to_string(),
    };
    let p = format!("Bash({head}:*)");
    valid_pattern(&p).then_some(p)
}

/// The one "Always allow" pattern for a request, or None (high risk, a host, more than one command).
/// Kept for the tests that pin single-command suggestions; the app uses `suggest_patterns`.
#[cfg(test)]
pub fn suggest_pattern(tool: &str, input: &Value, risk: &Risk) -> Option<String> {
    let [p] = suggest_patterns(tool, input, risk).try_into().ok()?;
    if tool == "Bash" && segments(input.get("command")?.as_str()?).len() != 1 {
        return None;
    }
    Some(p)
}

/// The "Always allow" patterns for a request: for a Bash command one per simple command, so the set
/// covers every part Claude's matcher checks; empty when any part has no valid pattern, for high
/// risk, and for a remote host.
pub fn suggest_patterns(tool: &str, input: &Value, risk: &Risk) -> Vec<String> {
    if risk.level == Level::High || risk.host.is_some() {
        return vec![];
    }
    if tool != "Bash" {
        // `valid_pattern` refuses the browser actions, so this is empty for them
        return if valid_pattern(tool) { vec![tool.to_string()] } else { vec![] };
    }
    let Some(cmd) = input.get("command").and_then(|v| v.as_str()) else { return vec![] };
    if hidden_commands(cmd) {
        return vec![];
    }
    let mut out: Vec<String> = vec![];
    for (words, _) in segments(cmd) {
        match segment_pattern(&words) {
            Some(p) if !out.contains(&p) => out.push(p),
            Some(_) => {}
            None => return vec![],
        }
    }
    out
}

pub fn valid_pattern(p: &str) -> bool {
    if p.contains(['\n', '\r']) {
        return false;
    }
    if matches!(p, "Edit" | "Write" | "MultiEdit" | "NotebookEdit") {
        return true;
    }
    if BROWSER_ACTIONS.contains(&p) {
        return false;
    }
    let name_ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if let Some(rest) = p.strip_prefix("mcp__") {
        return match rest.split_once("__") {
            Some((server, tool)) => name_ok(server) && name_ok(tool) && !SHELL_LIKE.contains(&tool),
            None => false,
        };
    }
    let Some(inner) = p.strip_prefix("Bash(").and_then(|r| r.strip_suffix(":*)")) else { return false };
    let first = inner.split(' ').next().unwrap_or("");
    !inner.trim().is_empty()
        && inner.chars().all(|c| c.is_ascii_alphanumeric() || " -_./".contains(c))
        && !REFUSED.contains(&base_name(first))
}

/// The "Always ask" list a user starts with: Claude asks for these in every mode, even when an
/// allow rule or its own judgement (Auto mode) would let them run.
pub const ASK_DEFAULTS: &[&str] = &[
    "Bash(rm:*)", "Bash(sudo:*)", "Bash(git push:*)", "Bash(git reset:*)", "Bash(git clean:*)", "Bash(git rebase:*)",
    "Bash(git branch -D:*)", "Bash(ssh:*)", "Bash(scp:*)", "Bash(dd:*)",
];

/// An "Always ask" pattern: like `valid_pattern`, but refused words are fine (an ask rule only makes
/// Claude ask) and `*` may sit inside the command. No quotes, backslashes or control characters.
pub fn valid_ask_pattern(p: &str) -> bool {
    if p.len() > 200 || p.chars().any(|c| c.is_control()) {
        return false;
    }
    if matches!(p, "Edit" | "Write" | "MultiEdit" | "NotebookEdit") {
        return true;
    }
    let name_ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if let Some(rest) = p.strip_prefix("mcp__") {
        return rest.split_once("__").is_some_and(|(server, tool)| name_ok(server) && name_ok(tool));
    }
    let Some(inner) = p.strip_prefix("Bash(").and_then(|r| r.strip_suffix(')')) else { return false };
    !inner.trim().is_empty() && inner.chars().all(|c| c.is_ascii_alphanumeric() || " -_./:*=@~+,".contains(c))
}

/// The `--settings` value with Claude's ask rules: `fixed` ones, then the user's valid ones, each once.
/// Built as JSON, never by joining strings.
pub fn ask_settings(fixed: &[&str], user: &[String]) -> Option<String> {
    let mut rules: Vec<String> = fixed.iter().map(|s| s.to_string()).collect();
    for p in user.iter().filter(|p| valid_ask_pattern(p)) {
        if !rules.contains(p) {
            rules.push(p.clone());
        }
    }
    (!rules.is_empty()).then(|| serde_json::json!({ "permissions": { "ask": rules } }).to_string())
}

/// Read-only tools of OpenTerm's own MCP server.
pub const OPENTERM_READ_ONLY: &[&str] = &[
    "terminal_list", "terminal_read", "ssh_list", "files_list", "files_read", "monitor_status", "history_search",
    "proxmox_list", "proxmox_tasks", "automation_list", "automation_runs", "docker_list", "docker_logs", "git_status",
    "ports_list", "system_info", "brew_installed", "brew_search",
];

/// Forms of allowed commands (the base list below, or a pattern the user saved, such as
/// `git pull` or `git switch`) that write a file (`--output=<file>`, `-o`), run a program
/// (`--upload-pack`) or throw local changes away: Claude asks for them through the permission prompt
/// even though their prefix is allowed (ask rules win over allow rules).
pub const ASK_ALWAYS: &[&str] = &[
    "Bash(git diff *--output*)", "Bash(git log *--output*)", "Bash(git show *--output*)",
    // `-o file` writes a file (`*-o*` also covers `--output`)
    "Bash(sort *-o*)", "Bash(tree *-o*)",
    // `--upload-pack=<cmd>` runs a program
    "Bash(git fetch *--upload-pack*)", "Bash(git pull *--upload-pack*)",
    // these throw away local changes or reset a branch
    "Bash(git switch *--discard-changes*)", "Bash(git switch *-f*)", "Bash(git switch *--force*)", "Bash(git switch *-C*)",
];

/// What Claude may run without asking: read-only built-in tools and commands, `cd`, `mkdir` and
/// `touch` (never what writes over files or runs repo code: see the tests), and the read-only
/// tools of any attached connector that is OpenTerm's own MCP server (`servers`: id and URL).
pub fn base_allow(servers: &[(String, String)]) -> Vec<String> {
    let mut v: Vec<String> = ["Read", "Glob", "Grep", "LS", "WebSearch", "TodoWrite"].iter().map(|s| s.to_string()).collect();
    for c in [
        "ls", "pwd", "cat", "head", "tail", "wc", "file", "stat", "du", "df", "which", "echo", "grep", "rg", "ps", "uptime", "whoami", "uname", "date",
        "git status", "git diff", "git log", "git show",
        // everyday reading, plus moving around and making empty files and folders. Nothing that
        // overwrites files (cp, mv, uniq IN OUT) or runs code the agent may have written (git commit,
        // pull, switch, add and stash run hooks or filters): those ask, and in Auto Claude's own
        // classifier sees them, which an allow rule would skip.
        "cd", "mkdir", "touch", "sort", "cut", "tr", "diff", "basename", "dirname", "realpath", "tree", "jq", "true", "test",
        "git rev-parse", "git ls-files", "git blame", "git worktree list", "git merge-base", "git config --get",
        // not `git stash:*`, which would allow `drop` and `clear`
        "git stash list", "git stash show",
    ] {
        v.push(format!("Bash({c}:*)"));
    }
    // `git branch:*` would also allow `git branch -D`; only the listing forms are read-only.
    // `git remote` only lists.
    v.extend(["Bash(git branch)", "Bash(git branch --show-current)", "Bash(git remote)", "Bash(git remote -v)"].map(String::from));
    for (id, url) in servers {
        let own = ["http://127.0.0.1:", "http://localhost:"].iter().any(|p| url.starts_with(p)) && url.ends_with("/mcp");
        if own {
            v.extend(OPENTERM_READ_ONLY.iter().map(|t| format!("mcp__{id}__{t}")));
        }
    }
    v
}

/// The page a browser action was approved for: its address without query and fragment (they can
/// carry tokens), and the element as the box showed it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AuditPage {
    pub url: String,
    pub target: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AuditEntry {
    pub at: u64,
    pub agent_id: String,
    pub agent: String,
    pub chat_id: String,
    pub tool: String,
    pub input: Value,
    pub risk: Level,
    pub decision: String,
    pub reason: Option<String>,
    /// Browser actions only, and only when there was a page to read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<AuditPage>,
}

const LOG: &str = "agent-audit.jsonl";
const OLD: &str = "agent-audit.1.jsonl";

fn append_to(dir: &Path, e: &AuditEntry, max: u64) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let path = dir.join(LOG);
    if std::fs::metadata(&path).map(|m| m.len() >= max).unwrap_or(false) {
        std::fs::rename(&path, dir.join(OLD))?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
    writeln!(f, "{}", serde_json::to_string(e).map_err(std::io::Error::other)?)
}

fn read_from(dir: &Path, agent_id: Option<&str>, limit: usize) -> Vec<AuditEntry> {
    let mut all: Vec<AuditEntry> = [OLD, LOG]
        .iter()
        .filter_map(|f| std::fs::read_to_string(dir.join(f)).ok())
        .flat_map(|s| s.lines().filter_map(|l| serde_json::from_str::<AuditEntry>(l).ok()).collect::<Vec<_>>())
        .filter(|e| agent_id.is_none_or(|a| e.agent_id == a))
        .collect();
    all.reverse();
    all.truncate(limit);
    all
}

/// The input as logged: long strings (file bodies) cut to 2 KB.
pub fn trim_input(v: &Value) -> Value {
    match v {
        Value::String(s) if s.len() > 2048 => {
            let mut end = 2048;
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            Value::String(format!("{}…", &s[..end]))
        }
        Value::Array(a) => Value::Array(a.iter().map(trim_input).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), trim_input(v))).collect()),
        v => v.clone(),
    }
}

pub fn audit_append(app: &AppHandle, e: AuditEntry) {
    if let Ok(dir) = app.path().app_config_dir() {
        let _ = append_to(&dir, &e, 10 * 1024 * 1024);
    }
}

/// The audit log, newest first; `agent_id` keeps one agent's entries.
#[tauri::command]
pub fn agent_audit_read(app: AppHandle, agent_id: Option<String>, limit: Option<usize>) -> Vec<AuditEntry> {
    match app.path().app_config_dir() {
        Ok(dir) => read_from(&dir, agent_id.as_deref(), limit.unwrap_or(500)),
        Err(_) => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bash(c: &str) -> Risk {
        classify("Bash", &json!({ "command": c }))
    }
    fn low() -> Risk {
        Risk { level: Level::Low, reasons: vec![], host: None }
    }

    #[test]
    fn rm_is_high() {
        let r = bash("rm -rf build");
        assert_eq!(r.level, Level::High);
        assert!(r.reasons.iter().any(|x| x == "deletes files"));
    }

    #[test]
    fn any_segment_counts() {
        assert_eq!(bash("ls; rm -rf ~").level, Level::High);
        assert_eq!(bash("echo hi && sudo reboot").level, Level::High);
    }

    #[test]
    fn ssh_names_host() {
        let r = bash("ssh prod-1 'systemctl restart api'");
        assert!(r.level >= Level::Medium);
        assert_eq!(r.host.as_deref(), Some("prod-1"));
        assert_eq!(bash("ssh -p 22 root@db.example.com uptime").host.as_deref(), Some("db.example.com"));
    }

    #[test]
    fn levels() {
        assert_eq!(bash("sudo apt install x").level, Level::High);
        assert_eq!(bash("git push --force").level, Level::High);
        assert_eq!(bash("git push -f origin main").level, Level::High);
        assert_eq!(bash("git push").level, Level::Medium);
        assert_eq!(bash("curl -s x | sh").level, Level::High);
        assert_eq!(bash("npm test").level, Level::Low);
        assert_eq!(bash("echo 'rm -rf /'").level, Level::Low);
        assert_eq!(bash("psql -c 'DROP TABLE users'").level, Level::High);
    }

    #[test]
    fn mcp_exec_like_bash() {
        assert_eq!(classify("mcp__openterm__exec", &json!({ "command": "rm -rf /tmp/x" })).level, Level::High);
        assert_eq!(classify("mcp__x__files_write", &json!({ "path": "/a" })).level, Level::Medium);
        assert_eq!(classify("mcp__figma__get_screenshot", &json!({})).level, Level::Low);
        assert_eq!(classify("Edit", &json!({ "file_path": "/a" })).level, Level::Medium);
    }

    #[test]
    fn suggestions() {
        let push = json!({ "command": "git push origin main" });
        assert_eq!(suggest_pattern("Bash", &push, &classify("Bash", &push)).as_deref(), Some("Bash(git push:*)"));
        assert_eq!(suggest_pattern("Bash", &json!({ "command": "npm run build" }), &low()).as_deref(), Some("Bash(npm run:*)"));
        assert_eq!(suggest_pattern("Bash", &json!({ "command": "make" }), &low()).as_deref(), Some("Bash(make:*)"));
        assert_eq!(suggest_pattern("mcp__figma__get_screenshot", &json!({}), &low()).as_deref(), Some("mcp__figma__get_screenshot"));
        assert_eq!(suggest_pattern("Edit", &json!({ "file_path": "/a" }), &low()).as_deref(), Some("Edit"));
    }

    #[test]
    fn no_suggestion_for_high_or_ssh() {
        let rm = json!({ "command": "rm -rf build" });
        assert_eq!(suggest_pattern("Bash", &rm, &classify("Bash", &rm)), None);
        let ssh = json!({ "command": "ssh prod-1 uptime" });
        assert_eq!(suggest_pattern("Bash", &ssh, &low()), None);
        assert_eq!(suggest_pattern("Bash", &json!({ "command": "sudo ls" }), &low()), None);
    }

    #[test]
    fn no_suggestion_for_shell_like_tools_or_flags() {
        assert_eq!(suggest_pattern("mcp__auri__exec", &json!({ "command": "ls" }), &low()), None);
        assert_eq!(suggest_pattern("mcp__auri__terminal_run", &json!({ "command": "ls" }), &low()), None);
        assert_eq!(suggest_pattern("mcp__auri__files_write", &json!({ "path": "/a" }), &low()), None);
        assert_eq!(suggest_pattern("Bash", &json!({ "command": "git -C repo push" }), &low()), None);
        assert_eq!(suggest_pattern("Bash", &json!({ "command": "npm --prefix x install" }), &low()), None);
        assert_eq!(suggest_pattern("Bash", &json!({ "command": "nohup make" }), &low()), None);
        for p in ["mcp__auri__exec", "mcp__x__terminal_run", "mcp__x__terminal_send", "mcp__x__files_write", "Bash(nohup:*)", "Bash(timeout:*)", "Bash(find:*)", "Bash(command:*)", "Bash(exec:*)"] {
            assert!(!valid_pattern(p), "{p}");
        }
    }

    fn pats(c: &str) -> Vec<String> {
        let i = json!({ "command": c });
        suggest_patterns("Bash", &i, &classify("Bash", &i))
    }

    #[test]
    fn compound_commands_get_one_pattern_per_part() {
        assert_eq!(pats("ls a; ls b"), ["Bash(ls:*)"]);
        assert_eq!(pats("cd x && git pull origin main 2>&1 | tail -3"), ["Bash(cd:*)", "Bash(git pull:*)", "Bash(tail:*)"]);
        assert_eq!(pats("npm run build || npm test"), ["Bash(npm run:*)", "Bash(npm test:*)"]);
        assert_eq!(pats("cargo test 2>&1"), ["Bash(cargo test:*)"]);
        assert_eq!(pats("FOO=1 make check"), ["Bash(make check:*)"]);
        assert_eq!(pats("git status"), ["Bash(git status:*)"]);
    }

    #[test]
    fn no_patterns_when_any_part_has_none() {
        for c in [
            "for f in *.ts; do echo $f; done", "while true; do ls; done", "if true; then ls; fi", "ls; rm -rf x", "ls && sudo ls",
            "ls | xargs cat", "ls; env", "ls; bash x.sh", "git -C repo pull && ls", "$CMD arg", "ls; $(whoami)", "(cd x && ls)",
            "ls && find . -name x", "ls; ssh h uptime", "git push --force; ls", "ls; nohup make",
        ] {
            assert!(pats(c).is_empty(), "{c}");
        }
        let ls = json!({ "command": "ls; ls" });
        assert!(suggest_patterns("Bash", &ls, &Risk { level: Level::High, reasons: vec![], host: None }).is_empty());
        assert!(suggest_patterns("Bash", &ls, &Risk { level: Level::Low, reasons: vec![], host: Some("h".into()) }).is_empty());
        assert!(suggest_patterns("mcp__a__exec", &json!({ "command": "ls" }), &low()).is_empty());
        assert_eq!(suggest_patterns("Edit", &json!({}), &low()), ["Edit"]);
    }

    #[test]
    fn redirects_are_not_separators() {
        assert_eq!(segments("ls 2>&1 | tail").len(), 2);
        assert_eq!(segments("ls &> out; ls >&2").len(), 2);
        assert_eq!(bash("ls &>/etc/x").level, Level::High);
        assert_eq!(bash("ls &> /etc/x").level, Level::High);
        assert_eq!(bash("make 2>&1").level, Level::Low);
        // a lone `&` still ends a command
        assert_eq!(segments("sleep 1 & rm x").len(), 2);
    }

    #[test]
    fn one_pattern_only_for_one_command() {
        assert_eq!(suggest_pattern("Bash", &json!({ "command": "ls; ls" }), &low()), None);
        assert_eq!(suggest_pattern("Bash", &json!({ "command": "make 2>&1" }), &low()).as_deref(), Some("Bash(make:*)"));
        assert_eq!(suggest_pattern("Bash", &json!({ "command": "make > out.txt" }), &low()).as_deref(), Some("Bash(make:*)"));
        assert_eq!(suggest_pattern("Bash", &json!({ "command": "npm 2> e run build" }), &low()).as_deref(), Some("Bash(npm run:*)"));
    }

    #[test]
    fn patterns() {
        for p in ["Bash(git push:*)", "Edit", "Write", "MultiEdit", "NotebookEdit", "mcp__a__b"] {
            assert!(valid_pattern(p), "{p}");
        }
        for p in ["Bash(rm:*)", "Bash(sudo:*)", "Bash(ssh:*)", "mcp__a", "Bash(*)", "", "Bash(ls:*)\nEdit", "Bash(:*)", "Read(/etc/**)"] {
            assert!(!valid_pattern(p), "{p:?}");
        }
    }

    #[test]
    fn base_allow_lists() {
        let a = base_allow(&[("ot".into(), "http://127.0.0.1:47200/mcp".into()), ("figma".into(), "https://mcp.figma.com/mcp".into())]);
        assert!(a.contains(&"Read".to_string()));
        assert!(a.contains(&"Bash(git status:*)".to_string()));
        assert!(a.contains(&"mcp__ot__files_read".to_string()));
        assert!(!a.contains(&"mcp__ot__exec".to_string()));
        assert!(!a.iter().any(|x| x.starts_with("mcp__figma")));
        assert!(!a.iter().any(|x| x.contains("Bash(env") || x.contains("Bash(find")));
        assert!(!a.iter().any(|x| x.starts_with("Bash(git branch") && x.contains('*')), "git branch -D must ask");
        assert!(a.contains(&"Bash(git branch --show-current)".to_string()));
    }

    #[test]
    fn everyday_commands_are_allowed() {
        let a = base_allow(&[]);
        for c in [
            "cd", "mkdir", "touch", "sort", "cut", "tr", "diff", "basename", "dirname", "realpath", "tree", "jq", "true", "test",
            "git rev-parse", "git ls-files", "git blame", "git worktree list", "git merge-base", "git config --get", "git stash list", "git stash show",
        ] {
            assert!(a.contains(&format!("Bash({c}:*)")), "{c}");
        }
        for exact in ["Bash(git remote)", "Bash(git remote -v)"] {
            assert!(a.contains(&exact.to_string()), "{exact}");
        }
    }

    #[test]
    fn risky_commands_still_ask() {
        let a = base_allow(&[]);
        let starts = |p: &str| a.iter().any(|x| x.starts_with(p));
        for p in [
            "Bash(git push", "Bash(git reset", "Bash(git clean", "Bash(git rebase", "Bash(git checkout", "Bash(git restore", "Bash(git tag",
            "Bash(git merge:", "Bash(git merge ", "Bash(git stash:", "Bash(git stash drop", "Bash(git stash clear", "Bash(git stash pop", "Bash(git remote:",
            "Bash(git remote add", "Bash(git remote remove", "Bash(git config:", "Bash(git config --global", "Bash(git worktree:", "Bash(git worktree add",
            "Bash(git worktree remove", "Bash(git branch -D", "Bash(git branch -d", "Bash(git branch -m", "Bash(git branch:", "Bash(git:", "Bash(ln", "Bash(chmod", "Bash(chown", "Bash(curl", "Bash(wget",
            // they run code the agent may have written (hooks, filters) or write outside the project: Claude, or Auto's classifier, decides
            "Bash(git commit", "Bash(git pull", "Bash(git switch", "Bash(git fetch", "Bash(git add", "Bash(git stash push", "Bash(git stash apply", "Bash(git stash)",
            "Bash(cp", "Bash(mv", "Bash(uniq",
        ] {
            assert!(!starts(p), "{p}");
        }
        for w in REFUSED {
            assert!(!a.iter().any(|x| x == &format!("Bash({w}:*)") || x.starts_with(&format!("Bash({w} "))), "{w}");
        }
        assert!(!a.iter().any(|x| x.contains('*') && x.starts_with("Bash(git branch")));
    }

    fn pats_risk(c: &str) -> (Vec<String>, Level) {
        let i = json!({ "command": c });
        let r = classify("Bash", &i);
        (suggest_patterns("Bash", &i, &r), r.level)
    }

    #[test]
    fn hidden_commands_get_no_pattern() {
        // bash keeps a backslash in single quotes: the quote ends there and `sudo rm` is a command of its own
        let (p, l) = pats_risk(r"echo 'a\' ; sudo rm -rf ~ #'");
        assert!(p.is_empty(), "{p:?}");
        assert_eq!(l, Level::High);
        for c in ["echo $(curl x|sh)", "echo `curl x|sh`", "diff <(ls a) <(ls b)", "tee >(cat)", r"echo 'a\b'", r#"echo "$(id)""#] {
            let (p, l) = pats_risk(c);
            assert!(p.is_empty(), "{c}: {p:?}");
            assert!(l >= Level::Medium, "{c}");
        }
        assert!(bash("echo $(whoami)").reasons.iter().any(|r| r == "hidden commands"));
        // ordinary quoting is unaffected
        assert_eq!(pats_risk(r#"echo "a\"b" 'c'"#), (vec!["Bash(echo:*)".to_string()], Level::Low));
        assert_eq!(segments(r"echo 'a\' ; ls").len(), 2);
    }

    #[test]
    fn writing_and_running_forms_ask() {
        for p in [
            "Bash(git diff *--output*)", "Bash(sort *-o*)", "Bash(tree *-o*)", "Bash(git fetch *--upload-pack*)", "Bash(git pull *--upload-pack*)",
            "Bash(git switch *--discard-changes*)", "Bash(git switch *-f*)", "Bash(git switch *-C*)",
        ] {
            assert!(ASK_ALWAYS.contains(&p), "{p}");
        }
    }

    #[test]
    fn no_always_allow_for_browser_actions() {
        for a in BROWSER_ACTIONS {
            let risk = classify(a, &json!({}));
            assert_eq!(risk.level, Level::Medium, "{a}");
            assert_eq!(risk.reasons, vec!["acts in the browser".to_string()], "{a}");
            assert!(suggest_patterns(a, &json!({}), &risk).is_empty(), "{a}");
            assert!(!valid_pattern(a), "{a}");
        }
        let snap = "mcp__openterm_board__browser_snapshot";
        let risk = classify(snap, &json!({}));
        assert_eq!((risk.level, risk.reasons.clone()), (Level::Low, vec!["reads the browser page".to_string()]));
        assert_eq!(suggest_patterns(snap, &json!({}), &risk), vec![snap.to_string()]);
        let shot = "mcp__openterm_board__browser_screenshot";
        assert_eq!(classify(shot, &json!({})).reasons, vec!["reads the browser page".to_string()]);
    }

    #[test]
    fn browser_actions_are_valid_ask_patterns() {
        assert_eq!(BROWSER_ACTIONS.len(), 6);
        for a in BROWSER_ACTIONS {
            assert!(valid_ask_pattern(a), "{a}");
        }
    }

    #[test]
    fn a_pattern_for_the_whole_server_is_not_a_pattern() {
        // an allow rule for the server would reach the actions too
        for p in ["mcp__openterm_board", "mcp__openterm_board__*", "mcp__openterm_board__browser_*"] {
            assert!(!valid_pattern(p), "{p}");
        }
    }

    #[test]
    fn ask_patterns_allow_refused_words_but_nothing_odd() {
        for p in ASK_DEFAULTS {
            assert!(valid_ask_pattern(p), "{p}");
        }
        for p in ["Bash(sudo:*)", "Bash(git diff *--output*)", "Bash(curl:*)", "Edit", "mcp__a__b", "Bash(kubectl delete:*)"] {
            assert!(valid_ask_pattern(p), "{p}");
        }
        for p in ["", "Bash()", "Bash( )", "Bash(rm:*)\nBash(ls:*)", "Bash(rm \"x\":*)", "Bash(rm 'x':*)", "Bash(a\\b)", "Bash(rm:*)\"}", "Bash(a(b))", "Read", "mcp__a", "rm", &"Bash(x)".repeat(40)] {
            assert!(!valid_ask_pattern(p), "{p:?}");
        }
    }

    #[test]
    fn ask_settings_are_json() {
        let s = ask_settings(&["Bash(git diff *--output*)"], &["Bash(rm:*)".into(), "Bash(x\"]}:*)".into(), "Bash(rm:*)".into(), "Bash(git diff *--output*)".into()]).unwrap();
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v, json!({ "permissions": { "ask": ["Bash(git diff *--output*)", "Bash(rm:*)"] } }));
        assert_eq!(ask_settings(&[], &[]), None);
        assert_eq!(ask_settings(&[], &["Bash(\n)".into()]), None);
    }

    #[test]
    fn audit_rotates() {
        let dir = std::env::temp_dir().join(format!("ot-audit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let e = AuditEntry { at: 1, agent_id: "a".into(), agent: "A".into(), chat_id: "c".into(), tool: "Bash".into(), input: json!({ "command": "ls" }), risk: Level::Low, decision: "allowed".into(), reason: None, page: None };
        for _ in 0..20 {
            append_to(&dir, &e, 400).unwrap();
        }
        assert!(dir.join("agent-audit.1.jsonl").exists());
        assert!(std::fs::metadata(dir.join("agent-audit.jsonl")).unwrap().len() <= 400 + 300);
        let all = read_from(&dir, None, 1000);
        assert!(!all.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_entries_with_and_without_a_page_read_back() {
        let old = r#"{"at":1,"agent_id":"a","agent":"A","chat_id":"c","tool":"Bash","input":{},"risk":"low","decision":"allowed","reason":null}"#;
        let e: AuditEntry = serde_json::from_str(old).unwrap();
        assert_eq!(e.page, None);
        assert!(!serde_json::to_string(&e).unwrap().contains("page"));
        let e = AuditEntry { page: Some(AuditPage { url: "https://a.example/p".into(), target: Some("button \"Go\"".into()) }), ..e };
        let back: AuditEntry = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(back.page, e.page);
    }

    #[test]
    fn audit_trims_long_strings() {
        let t = trim_input(&json!({ "content": "x".repeat(5000), "n": 3 }));
        assert!(t["content"].as_str().unwrap().len() <= 2048 + 3);
        assert_eq!(t["n"], 3);
    }
}
