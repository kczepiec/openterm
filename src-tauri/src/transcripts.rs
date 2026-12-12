//! Removes the browser's screenshots from the records Claude Code keeps of OpenTerm's own agents.
//!
//! The CLI writes each conversation to `projects/<folder>/<session>.jsonl` in the account's folder. A
//! screenshot is in it twice, and once more as a file beside it. A conversation is changed only when
//! OpenTerm started it (`SESSIONS` lists them) and no turn runs in it; any other that holds browser
//! screenshots is left alone and counted. The format is the CLI's own, so whatever does not look as
//! expected leaves the whole conversation as it is: all its records are cleaned and its picture files
//! deleted, or none.

use serde::{Deserialize, Serialize};
use serde_json::{value::RawValue, Value};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager};

const TOOL: &str = "mcp__openterm_board__browser_screenshot";
/// What the agent reads in place of the picture. It says that the picture was seen: without that the
/// model takes its own earlier description for made up.
const NOTE: &str = r#"{"type":"text","text":"[You saw this screenshot. The user has since removed it.]"}"#;
/// The file, in the app's config folder, that lists the Claude sessions OpenTerm started, one id a line.
const SESSIONS: &str = "claude-sessions.txt";
/// How the CLI begins and ends the line that names a saved picture.
const SOURCE: (&str, &str) = ("[Image: source: ", "]");
/// How it names the pictures of OpenTerm's own server; the screenshot is the only tool with one.
const BLOB: &str = "mcp-openterm_board-blob-";

/// What a removal did, or would do.
#[derive(Serialize, Default, Debug, PartialEq)]
pub struct Report {
    /// Screenshots removed.
    pub removed: usize,
    /// Conversations left alone because it is not certain that OpenTerm started them.
    pub unsure: usize,
    /// Conversations left alone because an agent is working in them.
    pub busy: usize,
    /// Conversations left alone because something in them could not be read, changed or safely deleted.
    pub failed: usize,
}

// --- the conversations that are OpenTerm's, and the ones a turn runs in ---

/// Held for reading while a turn is noted as running, and for writing while one record is changed, so
/// a turn never starts in a conversation in the middle of a change.
static GATE: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// Sessions with a running turn, and how many turns run in each.
fn busy() -> &'static Mutex<HashMap<String, usize>> {
    static B: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    B.get_or_init(Mutex::default)
}

fn started_here(ledger: &Path) -> HashSet<String> {
    std::fs::read_to_string(ledger).unwrap_or_default().lines().map(String::from).collect()
}

fn remember(ledger: &Path, session: &str) -> std::io::Result<()> {
    if started_here(ledger).contains(session) {
        return Ok(());
    }
    let mut file = std::fs::File::options().create(true).append(true).open(ledger)?;
    file.write_all(format!("{session}\n").as_bytes())
}

/// A running Claude turn: its conversation is not changed until this is dropped.
pub(crate) struct Turn {
    ledger: PathBuf,
    sessions: Vec<String>,
    reported: bool,
}

impl Turn {
    /// `session` is the conversation the turn is given, if any.
    pub async fn begin(app: &AppHandle, session: Option<&str>) -> Result<Turn, String> {
        Ok(Turn::begin_with(ledger_path(app)?, session).await)
    }

    async fn begin_with(ledger: PathBuf, session: Option<&str>) -> Turn {
        let mut turn = Turn { ledger, sessions: vec![], reported: false };
        if let Some(session) = session {
            turn.hold(session).await;
        }
        turn
    }

    async fn hold(&mut self, session: &str) {
        let _gate = GATE.read().await;
        *busy().lock().unwrap().entry(session.to_string()).or_insert(0) += 1;
        self.sessions.push(session.to_string());
    }

    /// Reads the session from the CLI's output, which names it in its first line, and notes it as
    /// started here. One that could not be noted only means that its screenshots are left alone.
    pub async fn saw(&mut self, line: &str) {
        if self.reported {
            return;
        }
        let Some(session) = serde_json::from_str::<Value>(line).ok().and_then(|v| v["session_id"].as_str().map(String::from)) else { return };
        if uuid::Uuid::parse_str(&session).is_err() {
            return;
        }
        self.reported = true;
        if !self.sessions.contains(&session) {
            self.hold(&session).await;
        }
        let _ = remember(&self.ledger, &session);
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut busy = busy().lock().unwrap();
        for session in &self.sessions {
            if let Some(n) = busy.get_mut(session) {
                *n -= 1;
                if *n == 0 {
                    busy.remove(session);
                }
            }
        }
    }
}

// --- one record ---

/// A record without its screenshots.
struct Cleaned {
    text: String,
    /// The calls whose picture was taken out.
    calls: HashSet<String>,
    /// The files the CLI saved them in, as the record names them.
    files: HashSet<PathBuf>,
}

/// Where `part`, a slice of `line`, lies in it.
fn range_in(line: &str, part: &str) -> Range<usize> {
    let start = part.as_ptr() as usize - line.as_ptr() as usize;
    start..start + part.len()
}

/// The parts of one row that can hold a screenshot, as they are written there.
#[derive(Deserialize)]
struct Row<'a> {
    #[serde(borrow, default)]
    message: Option<&'a RawValue>,
    #[serde(borrow, default, rename = "toolUseResult")]
    copy: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Content<'a> {
    #[serde(borrow, default)]
    content: Option<&'a RawValue>,
}

/// The items of a JSON list; None when it is something else.
fn items(raw: Option<&RawValue>) -> Option<Vec<&RawValue>> {
    serde_json::from_str(raw?.get()).ok()
}

fn value(raw: &RawValue) -> Option<Value> {
    serde_json::from_str(raw.get()).ok()
}

/// The content blocks of a row's message, or none.
fn blocks<'a>(row: &Row<'a>) -> Vec<&'a RawValue> {
    let content = row.message.and_then(|m| serde_json::from_str::<Content>(m.get()).ok()).and_then(|m| m.content);
    items(content).unwrap_or_default()
}

/// A tool's answer with one note in place of its picture. `Ok(None)` when it has none, an error when
/// it has a block of a kind this does not know. The pictures and the lines about them go to the lists.
fn without_picture(raw: Option<&RawValue>, pictures: &mut HashSet<String>, files: &mut HashSet<PathBuf>) -> Result<Option<String>, ()> {
    // an error or a refusal is plain text
    let Some(list) = items(raw) else { return Ok(None) };
    let (mut kept, mut note_at) = (Vec::new(), None);
    let mut unknown = false;
    for raw in list {
        let block = value(raw).ok_or(())?;
        match block["type"].as_str() {
            Some("image") => {
                pictures.insert(block["source"]["data"].as_str().ok_or(())?.to_string());
                note_at.get_or_insert(kept.len());
            }
            Some("text") if block["text"].as_str().is_some_and(|t| t.starts_with(SOURCE.0)) => {
                let file = block["text"].as_str().and_then(|t| t.strip_prefix(SOURCE.0)?.strip_suffix(SOURCE.1)).map(PathBuf::from).ok_or(())?;
                // a name that is not found again in other records could not be looked for there
                let name = file.file_name().and_then(|n| n.to_str()).ok_or(())?;
                if names(name) != HashSet::from([name.to_string()]) {
                    return Err(());
                }
                files.insert(file);
            }
            Some("text") => kept.push(raw.get()),
            _ => unknown = true,
        }
    }
    let Some(at) = note_at else { return Ok(None) };
    if unknown {
        return Err(());
    }
    kept.insert(at, NOTE);
    Ok(Some(format!("[{}]", kept.join(","))))
}

/// The names of pictures saved by the CLI that `text` mentions anywhere.
fn names(text: &str) -> HashSet<String> {
    let end = |t: &str| t.find(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c))).unwrap_or(t.len());
    text.match_indices("mcp-").map(|(at, _)| text[at..][..end(&text[at..])].trim_end_matches('.').to_string()).collect()
}

/// Whether the user wrote this row: the CLI gives tool answers the same type.
fn from_user(line: &str) -> bool {
    let Ok(row) = serde_json::from_str::<Value>(line) else { return false };
    row["type"] == "user" && row["toolUseResult"].is_null() && !row["message"]["content"].as_array().is_some_and(|all| all.iter().any(|b| b["type"] == "tool_result"))
}

/// Whether the answer `block` names a picture of our server.
fn names_ours(block: &Value) -> bool {
    block["content"].as_array().is_some_and(|all| all.iter().any(|b| b["text"].as_str().is_some_and(|t| t.starts_with(SOURCE.0) && t.contains(BLOB))))
}

/// The record `text` without the browser's screenshots. Everything else stays byte for byte. An error
/// means that something in it is not as expected, so it must stay as it is.
fn clean(text: &str) -> Result<Cleaned, ()> {
    let mut shots = HashSet::new();
    for line in text.split('\n').filter(|l| !l.trim().is_empty()) {
        let row: Row = serde_json::from_str(line).map_err(|_| ())?;
        if line.contains(TOOL) {
            let calls = blocks(&row).into_iter().filter_map(value).filter(|b| b["type"] == "tool_use" && b["name"] == TOOL);
            shots.extend(calls.filter_map(|b| b["id"].as_str().map(String::from)));
        }
    }
    let mut out = Cleaned { text: String::with_capacity(text.len()), calls: HashSet::new(), files: HashSet::new() };
    let mut pictures = HashSet::new();
    for (n, line) in text.split('\n').enumerate() {
        if n > 0 {
            out.text.push('\n');
        }
        if !line.contains("tool_result") {
            out.text.push_str(line);
            continue;
        }
        let row: Row = serde_json::from_str(line).map_err(|_| ())?;
        let blocks = blocks(&row);
        let mut edits = Vec::new();
        for raw in &blocks {
            let block = value(raw).ok_or(())?;
            let Some(id) = block["tool_use_id"].as_str().filter(|id| block["type"] == "tool_result" && shots.contains(*id)) else {
                // a screenshot whose call is not in this record
                if names_ours(&block) {
                    return Err(());
                }
                continue;
            };
            let content = serde_json::from_str::<Content>(raw.get()).map_err(|_| ())?.content;
            if let (Some(new), Some(old)) = (without_picture(content, &mut pictures, &mut out.files)?, content) {
                edits.push((range_in(line, old.get()), new));
                out.calls.insert(id.to_string());
            }
        }
        if edits.is_empty() {
            out.text.push_str(line);
            continue;
        }
        // the copy names no call, so it must be clear whose it is
        if let Some(new) = without_picture(row.copy, &mut pictures, &mut out.files)? {
            if blocks.len() != 1 {
                return Err(());
            }
            edits.push((range_in(line, row.copy.ok_or(())?.get()), new));
        }
        edits.sort_by_key(|(range, _)| range.start);
        let mut new = line.to_string();
        for (range, with) in edits.into_iter().rev() {
            new.replace_range(range, &with);
        }
        // nor may the row still name a saved picture: its file would stay
        if serde_json::from_str::<Row>(&new).is_err() || new.contains("/tool-results/") {
            return Err(());
        }
        out.text.push_str(&new);
    }
    // no other row may hold one of the pictures, unless the user attached it
    if out.text.split('\n').any(|line| pictures.iter().any(|p| line.contains(p.as_str())) && !from_user(line)) {
        return Err(());
    }
    Ok(out)
}

/// A record and how it was when it was read.
struct Record {
    path: PathBuf,
    before: std::fs::Metadata,
}

impl Record {
    fn changed(&self) -> bool {
        !self.path.symlink_metadata().is_ok_and(|now| now.len() == self.before.len() && now.modified().ok() == self.before.modified().ok())
    }

    /// Writes the cleaned record to a temp file beside it. The date stays, because the CLI deletes old
    /// records by it.
    fn write_temp(&self, temp: &Path) -> std::io::Result<HashSet<String>> {
        let cleaned = clean(&std::fs::read_to_string(&self.path)?).map_err(|()| std::io::ErrorKind::InvalidData)?;
        let mut options = std::fs::File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(temp)?;
        file.write_all(cleaned.text.as_bytes())?;
        file.set_modified(self.before.modified()?)?;
        file.sync_all()?;
        Ok(cleaned.calls)
    }
}

/// Files that are deleted when this is dropped, if they are still there.
struct Temps(Vec<PathBuf>);

impl Drop for Temps {
    fn drop(&mut self) {
        for temp in &self.0 {
            let _ = std::fs::remove_file(temp);
        }
    }
}

/// Cleans all records of one conversation and deletes its picture `files`. Nothing is deleted before
/// every record is ready, and a file that cannot be deleted leaves the records as they are, so the next
/// try still finds it. Returns the calls cleaned, and whether all went well.
fn clean_all(records: &[Record], files: &HashSet<PathBuf>) -> (HashSet<String>, bool) {
    let mut temps = Temps(vec![]);
    let mut ready = vec![];
    for record in records {
        let temp = record.path.with_file_name(format!("{TEMP}{}.tmp", uuid::Uuid::new_v4()));
        temps.0.push(temp.clone());
        let Ok(calls) = record.write_temp(&temp) else { return (HashSet::new(), false) };
        ready.push((record, temp, calls));
    }
    if records.iter().any(Record::changed) || files.iter().any(|file| std::fs::remove_file(file).is_err()) {
        return (HashSet::new(), false);
    }
    let (mut done, mut all) = (HashSet::new(), true);
    for (record, temp, calls) in ready {
        if !record.changed() && std::fs::rename(&temp, &record.path).is_ok() {
            done.extend(calls);
        } else {
            all = false;
        }
    }
    (done, all)
}

// --- all records ---

/// How our temp files begin; a new id and `.tmp` follow.
const TEMP: &str = ".openterm-";

fn is_temp(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()?.strip_prefix(TEMP)?.strip_suffix(".tmp")).is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

/// What lies in the account folders.
#[derive(Default)]
struct Found {
    /// Each record and the session it belongs to.
    records: Vec<(String, PathBuf)>,
    /// Sessions, or folders, that could not be looked into. What is in them may name any picture.
    closed: HashSet<String>,
    /// Temp files a crash left.
    temps: Vec<PathBuf>,
}

impl Found {
    fn in_account(&mut self, account: &Path) {
        for project in self.list(&account.join("projects"), None) {
            for path in self.list(&project, None) {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                // a copy the CLI set aside is named after its session too
                let session = name.split('.').next().unwrap_or("").to_string();
                if name.contains(".jsonl") {
                    self.records.push((session, path));
                } else if uuid::Uuid::parse_str(&name).is_ok() {
                    if is_link(&path) || is_link(&path.join("tool-results")) {
                        self.closed.insert(session.clone());
                    }
                    if !is_link(&path) {
                        self.below(&session, &path.join("subagents"));
                    }
                }
            }
        }
    }

    /// The records of a session's subagents.
    fn below(&mut self, session: &str, dir: &Path) {
        if is_link(dir) {
            self.closed.insert(session.to_string());
            return;
        }
        for path in self.list(dir, Some(session)) {
            if path.extension().is_some_and(|e| e == "jsonl") {
                self.records.push((session.to_string(), path));
            } else if path.is_dir() {
                self.below(session, &path);
            }
        }
    }

    fn list(&mut self, dir: &Path, session: Option<&str>) -> Vec<PathBuf> {
        use std::io::ErrorKind::{NotADirectory, NotFound};
        let entries = std::fs::read_dir(dir).and_then(|all| all.map(|e| e.map(|e| e.path())).collect::<Result<Vec<_>, _>>());
        let (temps, paths) = match entries {
            Ok(paths) => paths.into_iter().partition(|p| is_temp(p)),
            Err(e) if matches!(e.kind(), NotFound | NotADirectory) => (vec![], vec![]),
            Err(_) => {
                self.closed.insert(session.map_or_else(|| dir.display().to_string(), String::from));
                (vec![], vec![])
            }
        };
        self.temps.extend(temps);
        paths
    }
}

fn is_link(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| meta.is_symlink())
}

/// Where the picture files `named` by a conversation lie: in the session's `tool-results`, under any
/// project folder, as the CLI may move a record and not its files. None when one is anywhere else or is
/// no regular file, so it would stay behind.
fn locate(dirs: &[PathBuf], session: &str, named: &HashSet<PathBuf>) -> Option<HashSet<PathBuf>> {
    let mut found = HashSet::new();
    let mut add = |path: PathBuf| match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Ok(meta) if meta.is_file() => path.canonicalize().is_ok_and(|real| { found.insert(real); true }),
        _ => false,
    };
    let projects: Vec<PathBuf> = dirs.iter().flat_map(|dir| std::fs::read_dir(dir.join("projects")).into_iter().flatten().flatten().map(|e| e.path())).filter(|p| p.is_dir()).collect();
    for file in named {
        let name = file.file_name()?;
        if !projects.iter().all(|project| add(project.join(session).join("tool-results").join(name))) {
            return None;
        }
    }
    let elsewhere = named.iter().any(|file| match file.symlink_metadata() {
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        Ok(_) => !file.canonicalize().is_ok_and(|real| found.contains(&real)),
    });
    (!elsewhere).then_some(found)
}

/// What the records of one conversation hold.
#[derive(Default)]
struct Conversation {
    records: Vec<Record>,
    calls: HashSet<String>,
    files: HashSet<PathBuf>,
    /// One of its records is not as expected.
    odd: bool,
}

/// Goes through the records in the account folders `dirs`. Without `apply` nothing is changed.
fn run(dirs: &[PathBuf], ledger: &Path, apply: bool) -> Report {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ours = started_here(ledger);
    let mut found = Found::default();
    dirs.iter().for_each(|dir| found.in_account(dir));
    if apply {
        for temp in found.temps.iter().filter(|t| t.symlink_metadata().is_ok_and(|m| m.is_file())) {
            let _ = std::fs::remove_file(temp);
        }
    }

    // First read everything: whether a picture file may go depends on every other conversation.
    let mut seen = HashSet::new();
    let mut conversations: HashMap<String, Conversation> = HashMap::new();
    let mut named_by: HashMap<String, HashSet<String>> = HashMap::new();
    let mut closed = found.closed;
    for (session, path) in found.records {
        let Ok(before) = path.symlink_metadata() else { continue };
        // two accounts can share one folder
        if before.is_dir() || (before.is_file() && !path.canonicalize().is_ok_and(|real| seen.insert(real))) {
            continue;
        }
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                closed.insert(session);
                continue;
            }
        };
        let text = String::from_utf8_lossy(&bytes);
        let shots = text.contains(TOOL) || text.contains(BLOB);
        let cleaned = shots.then(|| std::str::from_utf8(&bytes).map_err(|_| ()).and_then(clean)).filter(|c| !c.as_ref().is_ok_and(|c| c.calls.is_empty()));
        // a record that stays as it is keeps what it names, also in the same conversation
        let holder = if cleaned.is_some() { session.clone() } else { path.display().to_string() };
        for name in names(&text) {
            named_by.entry(name).or_default().insert(holder.clone());
        }
        let Some(cleaned) = cleaned else { continue };
        let all = conversations.entry(session).or_default();
        match cleaned {
            Ok(new) if before.is_file() => {
                all.calls.extend(new.calls);
                all.files.extend(new.files);
                all.records.push(Record { path, before });
            }
            _ => all.odd = true,
        }
    }

    let (mut removed, mut unsure, mut working) = (0, 0, 0);
    let mut failed = closed.clone();
    for (session, all) in conversations {
        if !ours.contains(&session) {
            unsure += 1;
            continue;
        }
        let _gate = apply.then(|| GATE.blocking_write());
        if busy().lock().unwrap().contains_key(&session) {
            working += 1;
            continue;
        }
        let name = |file: &PathBuf| file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        // with something closed it is not known who else names the files
        let free = all.files.is_empty() || (closed.is_empty() && all.files.iter().all(|f| named_by.get(&name(f)).is_some_and(|by| by.len() == 1)));
        let files = if all.odd || !free || closed.contains(&session) { None } else { locate(dirs, &session, &all.files) };
        let (done, ok) = match files {
            Some(files) if apply => clean_all(&all.records, &files),
            Some(_) => (all.calls, true),
            None => (HashSet::new(), false),
        };
        removed += done.len();
        if !ok {
            failed.insert(session);
        }
    }
    Report { removed, unsure, busy: working, failed: failed.len() }
}

fn ledger_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_config_dir().map_err(|e| e.to_string())?.join(SESSIONS))
}

/// Removes the browser's screenshots from the conversations of OpenTerm's Claude agents. Without
/// `apply` it only counts them.
#[tauri::command]
pub async fn browser_screenshots_remove(app: AppHandle, apply: bool) -> Result<Report, String> {
    let (dirs, ledger) = (crate::providers::claude_dirs(&app)?, ledger_path(&app)?);
    tokio::task::spawn_blocking(move || run(&dirs, &ledger, apply)).await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PICTURE: &str = "aVZCT1J3MEtHZ29BQUFBTlNVaEVVZ0FB";

    /// A made-up account folder in a temp folder.
    struct Fake {
        base: PathBuf,
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    impl Fake {
        fn new() -> Self {
            let base = std::env::temp_dir().join(format!("openterm-transcripts-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(base.join("account/projects/-work")).unwrap();
            Fake { base }
        }

        fn project(&self) -> PathBuf {
            self.base.join("account/projects/-work")
        }

        fn ledger(&self) -> PathBuf {
            self.base.join(SESSIONS)
        }

        fn write(&self, name: &str, rows: &[Value]) -> PathBuf {
            let path = self.project().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, rows.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
            path
        }

        fn picture(&self, session: &str, name: &str) -> PathBuf {
            let path = self.project().join(session).join("tool-results").join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "png").unwrap();
            path
        }

        /// A conversation with one browser screenshot, its picture file, and a picture the user attached.
        fn conversation(&self, session: &str) -> (PathBuf, PathBuf) {
            let file = self.picture(session, &format!("mcp-openterm_board-blob-1-{}.png", &session[..8]));
            let mut rows = vec![json!({"type": "user", "sessionId": session, "message": {"role": "user", "content": [image(), {"type": "text", "text": "look"}]}})];
            rows.extend(shot("t1", &file));
            rows.push(json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "A red page."}]}}));
            (self.write(&format!("{session}.jsonl"), &rows), file)
        }

        fn own(&self, session: &str) {
            remember(&self.ledger(), session).unwrap();
        }

        fn run(&self, apply: bool) -> Report {
            super::run(&[self.base.join("account")], &self.ledger(), apply)
        }
    }

    fn id() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    fn image() -> Value {
        json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": PICTURE}})
    }

    fn call(id: &str, tool: &str) -> Value {
        json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "name": tool, "input": {}}]}})
    }

    fn answer(id: &str, blocks: Value) -> Value {
        json!({"parentUuid": "p", "type": "user", "message": {"role": "user", "content": [{"tool_use_id": id, "type": "tool_result", "content": blocks}]}, "toolUseResult": blocks})
    }

    fn shot(id: &str, file: &Path) -> Vec<Value> {
        vec![call(id, TOOL), answer(id, json!([{"type": "text", "text": "One dialog is open."}, image(), {"type": "text", "text": format!("[Image: source: {}]", file.display())}]))]
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn the_screenshot_goes_from_every_place_and_the_rest_stays() {
        let f = Fake::new();
        let session = id();
        let (path, file) = f.conversation(&session);
        f.own(&session);
        let before = read(&path);
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(86400);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();

        // counting changes nothing
        assert_eq!(f.run(false), Report { removed: 1, ..Default::default() });
        assert_eq!(read(&path), before);
        assert!(file.exists());

        assert_eq!(f.run(true), Report { removed: 1, ..Default::default() });
        let after = read(&path);
        let (old_rows, rows): (Vec<&str>, Vec<&str>) = (before.lines().collect(), after.lines().collect());
        assert_eq!(rows.len(), old_rows.len());
        for same in [0, 1, 3] {
            assert_eq!(rows[same], old_rows[same], "row {same}");
        }
        assert!(rows[0].contains(PICTURE), "a picture the user attached is gone");
        let row: Value = serde_json::from_str(rows[2]).unwrap();
        let left = json!([{"type": "text", "text": "One dialog is open."}, serde_json::from_str::<Value>(NOTE).unwrap()]);
        assert_eq!(row["message"]["content"][0]["content"], left);
        assert_eq!(row["toolUseResult"], left);
        assert_eq!(row["message"]["content"][0]["tool_use_id"], "t1");
        assert!(!file.exists(), "the picture file is left");
        // the CLI deletes old records by their date, so it stays
        assert_eq!(path.metadata().unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs(), old.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs());
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&path.metadata().unwrap().permissions()) & 0o777, 0o600);
        // no temp file stays, and a second time there is nothing to do
        assert_eq!(std::fs::read_dir(f.project()).unwrap().count(), 2);
        assert_eq!(f.run(true), Report::default());
    }

    #[test]
    fn a_conversation_openterm_did_not_start_is_left_and_counted() {
        let f = Fake::new();
        let (mine, users) = (id(), id());
        f.conversation(&mine);
        f.own(&mine);
        // in the same folder: one the user continued from an agent's, and one that only talks about the tool
        let (path, file) = f.conversation(&users);
        let talk = f.write(&format!("{}.jsonl", id()), &[json!({"type": "user", "message": {"content": format!("what is {TOOL}?")}})]);
        let before = (read(&path), read(&talk));
        assert_eq!(f.run(true), Report { removed: 1, unsure: 1, ..Default::default() });
        assert_eq!((read(&path), read(&talk)), before);
        assert!(file.exists());
    }

    #[test]
    fn pictures_of_other_tools_stay() {
        let f = Fake::new();
        let session = id();
        let path = f.write(&format!("{session}.jsonl"), &[call("a", "Read"), answer("a", json!([image()])), call("b", "mcp__other__browser_screenshot"), answer("b", json!([image()])), call("c", TOOL), answer("c", json!("The user said no."))]);
        f.own(&session);
        let before = read(&path);
        assert_eq!(f.run(true), Report::default());
        assert_eq!(read(&path), before);
    }

    #[test]
    fn subagents_and_set_aside_copies_are_cleaned_too() {
        let f = Fake::new();
        let session = id();
        let file = f.picture(&session, "mcp-openterm_board-blob-1-a.png");
        f.own(&session);
        let paths = [
            f.write(&format!("{session}/subagents/agent-1.jsonl"), &shot("s", &file)),
            f.write(&format!("{session}/subagents/workflows/w/agent-2.jsonl"), &shot("w", &file)),
            f.write(&format!("{session}.orphaned-17-ab.jsonl"), &shot("t", &file)),
            f.write(&format!("{session}.jsonl.superseded-17"), &shot("t", &file)),
        ];
        // the copies hold the same screenshot: it counts once
        assert_eq!(f.run(true), Report { removed: 3, ..Default::default() });
        for path in paths {
            assert!(!read(&path).contains(PICTURE), "{}", path.display());
        }
    }

    #[test]
    fn what_does_not_look_as_expected_is_left_unchanged() {
        let f = Fake::new();
        let picture = || answer("t", json!([image()]));
        let with = |change: &dyn Fn(&mut Value)| { let mut row = picture(); change(&mut row); row.to_string() };
        let cases = [
            ("a half-written row", format!("{}\n{{\"type\":\"us", picture())),
            ("an unknown second copy", with(&|r| r["toolUseResult"] = json!({"pages": [image()]}))),
            ("another line about the file", with(&|r| r["message"]["content"][0]["content"] = json!([image(), {"type": "text", "text": "Saved to /x/tool-results/mcp-a.png"}]))),
            ("a third copy", with(&|r| r["preview"] = json!(PICTURE))),
            ("an unknown block", with(&|r| r["message"]["content"][0]["content"] = json!([image(), {"type": "resource", "blob": "x"}]))),
            ("two results in one row", with(&|r| { let other = json!({"type": "tool_result", "tool_use_id": "x", "content": [image()]}); r["message"]["content"].as_array_mut().unwrap().push(other) })),
        ];
        for (what, rows) in cases {
            let session = id();
            let path = f.project().join(format!("{session}.jsonl"));
            let text = format!("{}\n{rows}\n", call("t", TOOL));
            std::fs::write(&path, &text).unwrap();
            f.own(&session);
            assert_eq!(f.run(true), Report { failed: 1, ..Default::default() }, "{what}");
            assert_eq!(read(&path), text, "{what}");
            std::fs::remove_file(&path).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_record_that_is_a_link_is_never_changed() {
        let f = Fake::new();
        let linked = id();
        let outside = f.base.join("outside.jsonl");
        std::fs::write(&outside, shot("t", Path::new("/x/mcp-openterm_board-blob-3-x.png")).iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
        std::os::unix::fs::symlink(&outside, f.project().join(format!("{linked}.jsonl"))).unwrap();
        f.own(&linked);
        let before = read(&outside);
        assert_eq!(f.run(true), FAILED);
        assert_eq!(read(&outside), before);
    }

    const FAILED: Report = Report { removed: 0, unsure: 0, busy: 0, failed: 1 };

    /// The conversation must stay as it is, be reported, and lose none of its picture files.
    fn assert_left(f: &Fake, want: Report, unchanged: &[&Path], what: &str) {
        let before: Vec<Vec<u8>> = unchanged.iter().map(|p| std::fs::read(p).unwrap()).collect();
        assert_eq!(f.run(false), want, "{what}, counted");
        assert_eq!(f.run(true), want, "{what}");
        for (path, before) in unchanged.iter().zip(before) {
            assert!(std::fs::read(path).is_ok_and(|now| now == before), "{what}: {} changed", path.display());
        }
    }

    #[test]
    fn a_picture_a_fork_still_names_stays_and_so_does_the_record() {
        let f = Fake::new();
        let (session, fork) = (id(), id());
        let (path, file) = f.conversation(&session);
        f.own(&session);
        let fork = f.write(&format!("{fork}.jsonl"), &shot("t1", &file));
        assert_left(&f, Report { unsure: 1, ..FAILED }, &[&path, &file, &fork], "a fork");
        // once the fork is gone nothing holds the picture
        std::fs::remove_file(fork).unwrap();
        assert_eq!(f.run(true), Report { removed: 1, ..Default::default() });
        assert!(!file.exists());
    }

    #[test]
    fn a_picture_another_conversation_only_mentions_stays() {
        let f = Fake::new();
        let session = id();
        let (path, file) = f.conversation(&session);
        f.own(&session);
        let talk = f.write(&format!("{}.jsonl", id()), &[json!({"type": "user", "message": {"content": format!("see {}.", file.display())}})]);
        assert_left(&f, FAILED, &[&path, &file, &talk], "a mention");
    }

    #[test]
    fn a_record_of_the_same_conversation_that_stays_keeps_the_picture_it_names() {
        let f = Fake::new();
        let session = id();
        let file = f.picture(&session, "mcp-openterm_board-blob-6-s.png");
        let sub = f.write(&format!("{session}/subagents/agent-1.jsonl"), &shot("s", &file));
        let main = f.write(&format!("{session}.jsonl"), &[json!({"type": "assistant", "message": {"content": [{"type": "text", "text": format!("It is in {}", file.display())}]}})]);
        f.own(&session);
        assert_left(&f, FAILED, &[&sub, &main, &file], "a mention in the main record");
    }

    #[test]
    fn one_bad_record_keeps_the_whole_conversation_and_its_pictures() {
        let f = Fake::new();
        let session = id();
        let (path, file) = f.conversation(&session);
        f.own(&session);
        std::fs::File::options().append(true).open(&path).unwrap().write_all(b"{\"type\":\"us").unwrap();
        let copy = f.write(&format!("{session}.orphaned-17-ab.jsonl"), &shot("t1", &file));
        assert_left(&f, FAILED, &[&path, &file, &copy], "a half-written record and a good copy");
    }

    #[test]
    fn a_picture_is_found_under_another_project_folder_and_one_elsewhere_keeps_the_record() {
        let f = Fake::new();
        // the CLI moved the record to another project, and left the session's folder
        let session = id();
        let moved = f.base.join("account/projects/-other").join(&session).join("tool-results/mcp-openterm_board-blob-5-m.png");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::write(&moved, "png").unwrap();
        let path = f.write(&format!("{session}.jsonl"), &shot("a", &moved));
        f.own(&session);
        assert_eq!(f.run(true), Report { removed: 1, ..Default::default() });
        assert!(!moved.exists() && !read(&path).contains(PICTURE));
        // a file that is there, but not in a folder of this session
        let session = id();
        let elsewhere = f.base.join("mcp-openterm_board-blob-9-z.png");
        std::fs::write(&elsewhere, "png").unwrap();
        let path = f.write(&format!("{session}.jsonl"), &shot("a", &elsewhere));
        f.own(&session);
        assert_left(&f, FAILED, &[&path, &elsewhere], "a file elsewhere");
        // a file that is gone already holds nothing up
        std::fs::remove_file(&elsewhere).unwrap();
        assert_eq!(f.run(true), Report { removed: 1, ..Default::default() });
    }

    #[cfg(unix)]
    #[test]
    fn links_among_a_sessions_files_are_not_followed() {
        use std::os::unix::fs::symlink;
        for what in ["the picture", "tool-results", "the session folder"] {
            let f = Fake::new();
            let (session, other) = (id(), id());
            let name = "mcp-openterm_board-blob-1-a.png";
            let target = f.picture(&other, name);
            let folder = f.project().join(&session);
            match what {
                "the picture" => { std::fs::create_dir_all(folder.join("tool-results")).unwrap(); symlink(&target, folder.join("tool-results").join(name)).unwrap(); }
                "tool-results" => { std::fs::create_dir_all(&folder).unwrap(); symlink(target.parent().unwrap(), folder.join("tool-results")).unwrap(); }
                _ => symlink(f.project().join(&other), &folder).unwrap(),
            }
            let path = f.write(&format!("{session}.jsonl"), &shot("a", &folder.join("tool-results").join(name)));
            f.own(&session);
            assert_left(&f, FAILED, &[&path, &target], what);
        }
    }

    #[cfg(unix)]
    #[test]
    fn what_cannot_be_read_is_reported_and_keeps_every_picture_it_might_name() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        let f = Fake::new();
        let (locked, session) = (id(), id());
        let (unreadable, _) = f.conversation(&locked);
        f.own(&locked);
        mode(&unreadable, 0o000);
        assert_eq!(f.run(true), FAILED);
        let (path, file) = f.conversation(&session);
        f.own(&session);
        assert_left(&f, Report { failed: 2, ..FAILED }, &[&path, &file], "an unreadable record");
        mode(&unreadable, 0o600);
        // a folder that cannot be listed
        let folder = f.base.join("account/projects/-locked");
        std::fs::create_dir_all(&folder).unwrap();
        mode(&folder, 0o000);
        let report = f.run(true);
        mode(&folder, 0o700);
        assert_eq!(report, Report { failed: 3, ..FAILED });
        assert_eq!(f.run(true), Report { removed: 2, ..Default::default() });
    }

    #[test]
    fn a_screenshot_that_cannot_be_placed_or_stays_elsewhere_in_the_record_is_reported() {
        let f = Fake::new();
        let file = Path::new("/x/mcp-openterm_board-blob-7-q.png");
        let mut again = shot("t", file);
        again.push(json!({"type": "progress", "data": {"message": answer("t", json!([image()]))}}));
        for (what, rows) in [("an answer without its call", vec![shot("t", file).remove(1)]), ("the picture in another row", again)] {
            let session = id();
            let path = f.write(&format!("{session}.jsonl"), &rows);
            f.own(&session);
            assert_left(&f, FAILED, &[&path], what);
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn a_copy_a_crash_left_is_removed_and_other_files_are_not() {
        let f = Fake::new();
        let session = id();
        let ours = [f.write(&format!(".openterm-{}.tmp", id()), &[]), f.write(&format!("{session}/subagents/.openterm-{}.tmp", id()), &[])];
        let others = [f.write(".openterm-notes.tmp", &[]), f.write(&format!("{}.tmp", id()), &[])];
        f.run(false);
        assert!(ours.iter().all(|p| p.exists()), "counting deletes nothing");
        assert_eq!(f.run(true), Report::default());
        assert!(!ours.iter().any(|p| p.exists()) && others.iter().all(|p| p.exists()));
    }

    #[cfg(unix)]
    #[test]
    fn a_picture_file_that_cannot_be_deleted_leaves_the_record_for_the_next_try() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fake::new();
        let session = id();
        let (path, file) = f.conversation(&session);
        f.own(&session);
        let before = read(&path);
        let set = |mode| std::fs::set_permissions(file.parent().unwrap(), std::fs::Permissions::from_mode(mode)).unwrap();
        set(0o500);
        let report = f.run(true);
        set(0o700);
        assert_eq!(report, Report { failed: 1, ..Default::default() });
        assert_eq!(read(&path), before);
        assert_eq!(f.run(true), Report { removed: 1, ..Default::default() });
        assert!(!file.exists());
    }

    #[test]
    fn a_record_that_changed_meanwhile_keeps_the_conversation_as_it_is() {
        let f = Fake::new();
        let session = id();
        let (path, file) = f.conversation(&session);
        let copy = f.write(&format!("{session}.orphaned-17-ab.jsonl"), &shot("t1", &file));
        let records = [&copy, &path].map(|p| Record { path: p.clone(), before: p.metadata().unwrap() });
        std::fs::File::options().append(true).open(&path).unwrap().write_all(b"{}\n").unwrap();
        assert_eq!(clean_all(&records, &HashSet::from([file.clone()])), (HashSet::new(), false));
        assert!(read(&path).contains(PICTURE) && read(&copy).contains(PICTURE) && file.exists());
        assert_eq!(std::fs::read_dir(f.project()).unwrap().count(), 3, "a temp file is left");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_conversation_with_a_running_turn_is_left_until_it_ends() {
        let f = Fake::new();
        let (resumed, renamed) = (id(), id());
        let paths = [f.conversation(&resumed).0, f.conversation(&renamed).0];
        f.own(&resumed);
        f.own(&renamed);
        let before = paths.each_ref().map(|p| read(p));
        // the CLI may go on under another id than the one it was given; it says so in its first line
        let mut turn = Turn::begin_with(f.ledger(), Some(&resumed)).await;
        turn.saw(&json!({"type": "system", "subtype": "init", "session_id": renamed}).to_string()).await;
        let run = |apply| { let (dirs, ledger) = (vec![f.base.join("account")], f.ledger()); tokio::task::spawn_blocking(move || super::run(&dirs, &ledger, apply)) };
        assert_eq!(run(true).await.unwrap(), Report { busy: 2, ..Default::default() });
        assert_eq!(paths.each_ref().map(|p| read(p)), before);
        // two turns in one conversation: the first to end does not free it
        let second = Turn::begin_with(f.ledger(), Some(&resumed)).await;
        drop(turn);
        assert_eq!(run(true).await.unwrap(), Report { removed: 1, busy: 1, ..Default::default() });
        drop(second);
        assert_eq!(run(true).await.unwrap(), Report { removed: 1, ..Default::default() });
    }

    #[tokio::test]
    async fn a_turn_notes_the_session_the_cli_reports_once() {
        let f = Fake::new();
        let session = id();
        for _ in 0..2 {
            let mut turn = Turn::begin_with(f.ledger(), None).await;
            turn.saw("not json").await;
            for kind in ["system", "assistant"] {
                turn.saw(&json!({"type": kind, "session_id": session}).to_string()).await;
            }
        }
        // what is no session id is not noted
        Turn::begin_with(f.ledger(), None).await.saw(&json!({"session_id": "../x\ny"}).to_string()).await;
        assert_eq!(read(&f.ledger()), format!("{session}\n"));
    }

    #[test]
    fn two_accounts_that_share_one_folder_count_once_and_no_folder_is_fine() {
        let f = Fake::new();
        let session = id();
        f.conversation(&session);
        f.own(&session);
        let other = f.base.join("other");
        std::fs::create_dir_all(&other).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(f.base.join("account/projects"), other.join("projects")).unwrap();
        let report = super::run(&[f.base.join("account"), other, f.base.join("missing")], &f.ledger(), false);
        assert_eq!(report, Report { removed: 1, ..Default::default() });
    }
}
