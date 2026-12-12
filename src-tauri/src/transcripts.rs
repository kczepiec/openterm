//! Removes the browser's screenshots from the records Claude Code keeps of OpenTerm's own agents.
//!
//! The CLI writes each conversation to `projects/<folder>/<session>.jsonl` in the account's folder. A
//! screenshot is in it twice, and once more as a file beside it. A conversation is changed only when
//! OpenTerm started it (`SESSIONS` lists them) and no turn runs in it; any other that holds browser
//! screenshots is left alone and counted. The format is the CLI's own, so whatever does not look as
//! expected leaves the file as it is.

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

/// What a removal did, or would do.
#[derive(Serialize, Default, Debug, PartialEq)]
pub struct Report {
    /// Screenshots removed.
    pub removed: usize,
    /// Conversations left alone because it is not certain that OpenTerm started them.
    pub unsure: usize,
    /// Conversations left alone because an agent is working in them.
    pub busy: usize,
    /// Conversations left alone because their record could not be read or changed.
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
    /// What the CLI wrote about where it saved the pictures.
    sources: Vec<String>,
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
fn without_picture(raw: Option<&RawValue>, pictures: &mut Vec<String>, sources: &mut Vec<String>) -> Result<Option<String>, ()> {
    // an error or a refusal is plain text
    let Some(list) = items(raw) else { return Ok(None) };
    let (mut kept, mut note_at) = (Vec::new(), None);
    let mut unknown = false;
    for raw in list {
        let block = value(raw).ok_or(())?;
        match block["type"].as_str() {
            Some("image") => {
                pictures.push(block["source"]["data"].as_str().ok_or(())?.to_string());
                note_at.get_or_insert(kept.len());
            }
            Some("text") if block["text"].as_str().is_some_and(|t| t.starts_with("[Image: source:")) => sources.push(block["text"].as_str().unwrap_or("").to_string()),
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
    let mut out = Cleaned { text: String::with_capacity(text.len()), calls: HashSet::new(), sources: vec![] };
    for (n, line) in text.split('\n').enumerate() {
        if n > 0 {
            out.text.push('\n');
        }
        if shots.is_empty() || !line.contains("tool_result") {
            out.text.push_str(line);
            continue;
        }
        let row: Row = serde_json::from_str(line).map_err(|_| ())?;
        let blocks = blocks(&row);
        let (mut edits, mut pictures) = (Vec::new(), Vec::new());
        for raw in &blocks {
            let block = value(raw).ok_or(())?;
            let Some(id) = block["tool_use_id"].as_str().filter(|id| block["type"] == "tool_result" && shots.contains(*id)) else { continue };
            let content = serde_json::from_str::<Content>(raw.get()).map_err(|_| ())?.content;
            if let (Some(new), Some(old)) = (without_picture(content, &mut pictures, &mut out.sources)?, content) {
                edits.push((range_in(line, old.get()), new));
                out.calls.insert(id.to_string());
            }
        }
        if edits.is_empty() {
            out.text.push_str(line);
            continue;
        }
        // the copy names no call, so it must be clear whose it is
        if let Some(new) = without_picture(row.copy, &mut pictures, &mut out.sources)? {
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
        if serde_json::from_str::<Row>(&new).is_err() || pictures.iter().any(|p| new.contains(p.as_str())) || new.contains("/tool-results/") {
            return Err(());
        }
        out.text.push_str(&new);
    }
    Ok(out)
}

/// Puts `new` in place of the record and deletes its picture files in `pictures`, unless the record
/// changed since `before` was read. A picture that cannot be deleted leaves the record as it is, so the
/// next try still finds it. The date stays, because the CLI deletes old records by it.
fn replace(path: &Path, new: &Cleaned, before: &std::fs::Metadata, pictures: &Path) -> std::io::Result<()> {
    let temp = path.with_file_name(format!(".openterm-{}.tmp", uuid::Uuid::new_v4()));
    let written = (|| {
        let mut options = std::fs::File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&temp)?;
        file.write_all(new.text.as_bytes())?;
        file.set_modified(before.modified()?)?;
        file.sync_all()?;
        let now = path.symlink_metadata()?;
        if now.len() != before.len() || now.modified()? != before.modified()? {
            return Err(std::io::ErrorKind::ResourceBusy.into());
        }
        delete_pictures(pictures, &new.sources)?;
        std::fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// Deletes the picture files that `sources` name, only regular files that lie in `dir`.
fn delete_pictures(dir: &Path, sources: &[String]) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // `file_type` does not follow a link
        if name.starts_with("mcp-") && entry.file_type()?.is_file() && sources.iter().any(|s| s.contains(&format!("/{name}]"))) {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

// --- all records ---

fn children(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect()
}

/// The records below `dir`, where a conversation's subagents are.
fn records_below(dir: &Path, found: &mut Vec<PathBuf>) {
    for path in children(dir) {
        match path.symlink_metadata() {
            Ok(meta) if meta.is_dir() => records_below(&path, found),
            _ if path.extension().is_some_and(|e| e == "jsonl") => found.push(path),
            _ => {}
        }
    }
}

/// An account's records: the session each belongs to, that session's folder, and the file. A copy the
/// CLI set aside is named after its session too.
fn records(account: &Path) -> Vec<(String, PathBuf, PathBuf)> {
    let mut out = vec![];
    for path in children(&account.join("projects")).iter().flat_map(|project| children(project)) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let session = name.split('.').next().unwrap_or("").to_string();
        let folder = path.with_file_name(&session);
        if name.contains(".jsonl") {
            out.push((session, folder, path));
        } else if name == session {
            let mut found = vec![];
            records_below(&folder.join("subagents"), &mut found);
            out.extend(found.into_iter().map(|path| (session.clone(), folder.clone(), path)));
        }
    }
    out
}

/// Goes through the records in the account folders `dirs`. Without `apply` nothing is changed.
fn run(dirs: &[PathBuf], ledger: &Path, apply: bool) -> Report {
    let ours = started_here(ledger);
    let mut seen = HashSet::new();
    let (mut removed, mut unsure, mut working, mut failed) = (HashSet::new(), HashSet::new(), HashSet::new(), HashSet::new());
    for (session, folder, path) in dirs.iter().flat_map(|dir| records(dir)) {
        // two accounts can share one folder
        if !path.canonicalize().is_ok_and(|real| real.is_file() && seen.insert(real)) {
            continue;
        }
        let _gate = apply.then(|| GATE.blocking_write());
        let Ok(before) = path.symlink_metadata() else { continue };
        let bytes = std::fs::read(&path).unwrap_or_default();
        if !String::from_utf8_lossy(&bytes).contains(TOOL) {
            continue;
        }
        let cleaned = std::str::from_utf8(&bytes).map_err(|_| ()).and_then(clean);
        if cleaned.as_ref().is_ok_and(|c| c.calls.is_empty()) {
            continue;
        }
        if !ours.contains(&session) {
            unsure.insert(session);
        } else if busy().lock().unwrap().contains_key(&session) {
            working.insert(session);
        } else {
            let done = match &cleaned {
                Ok(new) if before.is_file() => !apply || replace(&path, new, &before, &folder.join("tool-results")).is_ok(),
                _ => false,
            };
            match cleaned {
                Ok(new) if done => removed.extend(new.calls.into_iter().map(|call| (session.clone(), call))),
                _ => { failed.insert(session); }
            }
        }
    }
    Report { removed: removed.len(), unsure: unsure.len(), busy: working.len(), failed: failed.len() }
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
            let file = self.picture(session, "mcp-openterm_board-blob-1-a.png");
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
    fn links_are_never_changed_and_only_the_sessions_own_picture_files_are_deleted() {
        let f = Fake::new();
        // a record that is a link to a file elsewhere
        let linked = id();
        let outside = f.base.join("outside.jsonl");
        std::fs::write(&outside, shot("t", Path::new("/x.png")).iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
        std::os::unix::fs::symlink(&outside, f.project().join(format!("{linked}.jsonl"))).unwrap();
        f.own(&linked);
        // a row that names a file elsewhere, and a link in the session's own folder
        let session = id();
        let elsewhere = f.base.join("mcp-openterm_board-blob-9-z.png");
        std::fs::write(&elsewhere, "png").unwrap();
        let link = f.picture(&session, "mcp-openterm_board-blob-1-a.png");
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        let other = f.picture(&session, "mcp-openterm_board-blob-2-b.png");
        let rows: Vec<Value> = shot("a", &elsewhere).into_iter().chain(shot("b", &link)).collect();
        f.write(&format!("{session}.jsonl"), &rows);
        f.own(&session);
        let before = read(&outside);
        assert_eq!(f.run(true), Report { removed: 2, failed: 1, ..Default::default() });
        assert_eq!(read(&outside), before);
        assert!(elsewhere.exists() && other.exists());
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
    fn a_record_that_changed_meanwhile_is_not_replaced() {
        let f = Fake::new();
        let (path, file) = f.conversation(&id());
        let before = path.metadata().unwrap();
        let new = clean(&read(&path)).unwrap();
        std::fs::File::options().append(true).open(&path).unwrap().write_all(b"{}\n").unwrap();
        assert!(replace(&path, &new, &before, file.parent().unwrap()).is_err());
        assert!(read(&path).contains(PICTURE) && file.exists());
        assert_eq!(std::fs::read_dir(f.project()).unwrap().count(), 2, "a temp file is left");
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
