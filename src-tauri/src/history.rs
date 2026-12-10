//! Command history: records finished commands (from shell integration), persists them as JSON lines.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

const MAX_ITEMS: usize = 5000;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct CommandRecord {
    pub id: u64,
    pub session: u32,
    pub command: String,
    pub cwd: Option<String>,
    pub started_ms: u64,
    pub duration_ms: u64,
    pub exit_code: Option<i32>,
    pub output_tail: String,
}

#[derive(Default)]
struct Store {
    loaded: bool,
    items: Vec<CommandRecord>,
    next_id: u64,
    file_lines: usize,
}

static STORE: Mutex<Store> = Mutex::new(Store { loaded: false, items: Vec::new(), next_id: 1, file_lines: 0 });

fn path(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_data_dir().ok()?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("history.jsonl"))
}

impl Store {
    fn load(&mut self, file: Option<&PathBuf>) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let Some(text) = file.and_then(|f| std::fs::read_to_string(f).ok()) else { return };
        self.items = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        self.file_lines = self.items.len();
        if self.items.len() > MAX_ITEMS {
            self.items.drain(..self.items.len() - MAX_ITEMS);
        }
        self.next_id = self.items.iter().map(|r| r.id).max().unwrap_or(0) + 1;
    }

    fn rewrite(&mut self, file: &PathBuf) {
        let mut text = String::new();
        for r in &self.items {
            if let Ok(l) = serde_json::to_string(r) {
                text.push_str(&l);
                text.push('\n');
            }
        }
        if std::fs::write(file, text).is_ok() {
            self.file_lines = self.items.len();
        }
    }

    fn search(&self, query: Option<&str>, failed_only: bool, cwd: Option<&str>, limit: usize) -> Vec<CommandRecord> {
        let q = query.map(str::to_lowercase).filter(|q| !q.is_empty());
        let d = cwd.map(str::to_lowercase).filter(|d| !d.is_empty());
        self.items
            .iter()
            .rev()
            .filter(|r| !failed_only || r.exit_code.is_some_and(|c| c != 0))
            .filter(|r| q.as_ref().is_none_or(|q| r.command.to_lowercase().contains(q)))
            .filter(|r| d.as_ref().is_none_or(|d| r.cwd.as_deref().is_some_and(|c| c.to_lowercase().contains(d))))
            .take(limit)
            .cloned()
            .collect()
    }
}

/// Appends a record (assigning its id), persists it and returns it.
pub fn add(app: &AppHandle, mut rec: CommandRecord) -> CommandRecord {
    let file = path(app);
    let mut st = STORE.lock().unwrap();
    st.load(file.as_ref());
    rec.id = st.next_id;
    st.next_id += 1;
    st.items.push(rec.clone());
    if st.items.len() > MAX_ITEMS {
        st.items.remove(0);
    }
    if let Some(f) = &file {
        if st.file_lines >= MAX_ITEMS + 1000 {
            st.rewrite(f);
        } else if let (Ok(line), Ok(mut h)) = (serde_json::to_string(&rec), std::fs::OpenOptions::new().create(true).append(true).open(f)) {
            if writeln!(h, "{line}").is_ok() {
                st.file_lines += 1;
            }
        }
    }
    rec
}

fn search(app: &AppHandle, query: Option<&str>, failed_only: bool, cwd: Option<&str>, limit: usize) -> Vec<CommandRecord> {
    let file = path(app);
    let mut st = STORE.lock().unwrap();
    st.load(file.as_ref());
    st.search(query, failed_only, cwd, limit)
}

/// Newest first.
#[tauri::command]
pub fn history_search(
    app: AppHandle,
    query: Option<String>,
    failed_only: Option<bool>,
    cwd: Option<String>,
    limit: Option<usize>,
) -> Vec<CommandRecord> {
    search(&app, query.as_deref(), failed_only.unwrap_or(false), cwd.as_deref(), limit.unwrap_or(200).min(MAX_ITEMS))
}

#[tauri::command]
pub fn history_clear(app: AppHandle) {
    let file = path(&app);
    let mut st = STORE.lock().unwrap();
    st.load(file.as_ref());
    st.items.clear();
    if let Some(f) = &file {
        st.rewrite(f);
    }
}

pub fn mcp_tools() -> Vec<Value> {
    vec![json!({
        "name": "history_search",
        "description": "Search the commands the user ran in OpenTerm terminals (newest first): command, cwd, exit code, duration and the tail of the output. Use failed_only to see what failed.",
        "inputSchema": {"type": "object", "properties": {
            "query": {"type": "string", "description": "substring of the command (case-insensitive)"},
            "failed_only": {"type": "boolean", "description": "only commands with a non-zero exit code"},
            "cwd": {"type": "string", "description": "substring of the working directory"},
            "limit": {"type": "integer", "description": "max results (default 20)"}
        }}
    })]
}

pub async fn mcp_call(app: &AppHandle, name: &str, args: &Value) -> Option<Result<String, String>> {
    if name != "history_search" {
        return None;
    }
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
    let recs = search(
        app,
        args.get("query").and_then(Value::as_str),
        args.get("failed_only").and_then(Value::as_bool).unwrap_or(false),
        args.get("cwd").and_then(Value::as_str),
        limit.min(200),
    );
    Some(serde_json::to_string_pretty(&recs).map_err(|e| e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(cmd: &str, cwd: &str, code: i32) -> CommandRecord {
        CommandRecord { id: 0, session: 1, command: cmd.into(), cwd: Some(cwd.into()), started_ms: 0, duration_ms: 1, exit_code: Some(code), output_tail: String::new() }
    }

    #[test]
    fn search_filters_newest_first() {
        let st = Store {
            loaded: true,
            items: vec![rec("ls", "/a", 0), rec("git push", "/b/repo", 1), rec("LS -la", "/b/repo", 0)],
            next_id: 4,
            file_lines: 3,
        };
        let all = st.search(None, false, None, 10);
        assert_eq!(all[0].command, "LS -la");
        assert_eq!(st.search(Some("ls"), false, None, 10).len(), 2);
        assert_eq!(st.search(None, true, None, 10)[0].command, "git push");
        assert_eq!(st.search(None, false, Some("REPO"), 10).len(), 2);
        assert_eq!(st.search(None, false, None, 1).len(), 1);
    }
}
