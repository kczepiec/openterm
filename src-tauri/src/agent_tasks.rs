//! Background agent tasks: a queue of prompts, each run by a Claude Code / Codex account in a
//! project folder. One task per account at a time; the rest wait. The queue and finished tasks
//! are kept in `agent_tasks.json`; a task that was running when the app quit comes back as
//! interrupted.

use crate::providers::{self, AgentEvent, AgentReq, Kind};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::watch;

const MAX_LOG: usize = 300;
const MAX_TEXT: usize = 4000;
const MAX_FINISHED: usize = 200;
const MODES: [&str; 3] = ["acceptEdits", "plan", "bypassPermissions"];

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    Interrupted,
}

impl Status {
    fn finished(self) -> bool {
        !matches!(self, Status::Queued | Status::Running)
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct LogItem {
    /// "text" or "tool"
    pub kind: String,
    pub text: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct Task {
    pub id: String,
    pub prompt: String,
    pub cwd: String,
    #[serde(default)]
    pub kind: Option<Kind>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    pub permission_mode: String,
    pub status: Status,
    pub created: i64,
    #[serde(default)]
    pub started: Option<i64>,
    #[serde(default)]
    pub finished: Option<i64>,
    /// Name of the account that ran it.
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub result: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub log: Vec<LogItem>,
    #[serde(default)]
    pub cost_usd: f64,
    #[serde(default)]
    pub duration_ms: u64,
}

#[derive(Default)]
struct State {
    loaded: bool,
    tasks: Vec<Task>,
    /// Accounts handed to a task that hasn't started its CLI yet (or is running).
    reserved: HashSet<String>,
    cancels: HashMap<String, watch::Sender<bool>>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(State::default()))
}

fn path(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join("agent_tasks.json"))
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Reads the saved queue; tasks that were running when the app quit are marked interrupted.
fn parse(json: &str, at: i64) -> Vec<Task> {
    let mut tasks: Vec<Task> = serde_json::from_str(json).unwrap_or_default();
    for t in tasks.iter_mut().filter(|t| t.status == Status::Running) {
        t.status = Status::Interrupted;
        t.finished = Some(at);
    }
    tasks
}

fn with<R>(app: &AppHandle, f: impl FnOnce(&mut State) -> R) -> R {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.loaded {
        st.loaded = true;
        st.tasks = path(app).and_then(|p| std::fs::read_to_string(p).ok()).map(|s| parse(&s, now())).unwrap_or_default();
    }
    f(&mut st)
}

/// Keeps every queued/running task and the newest finished ones.
fn trim(tasks: &mut Vec<Task>) {
    let mut finished = 0;
    for i in (0..tasks.len()).rev() {
        if tasks[i].status.finished() {
            finished += 1;
            if finished > MAX_FINISHED {
                tasks.remove(i);
            }
        }
    }
}

fn persist(app: &AppHandle, st: &mut State) {
    trim(&mut st.tasks);
    let Some(p) = path(app) else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string_pretty(&st.tasks) {
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(tmp, p);
        }
    }
}

fn notify(app: &AppHandle, task: &Task) {
    let _ = app.emit("agent-task", task);
}

fn clip(s: &str) -> String {
    if s.chars().count() <= MAX_TEXT {
        return s.to_string();
    }
    let mut out: String = s.chars().take(MAX_TEXT).collect();
    out.push('…');
    out
}

/// Applies one agent event to a running task. Returns true when the task reached an end state.
fn apply(t: &mut Task, ev: AgentEvent, at: i64) -> bool {
    match ev {
        AgentEvent::Account { name, .. } => t.account = Some(name),
        AgentEvent::Text { text } => {
            if !text.trim().is_empty() {
                t.log.push(LogItem { kind: "text".into(), text: clip(&text) });
            }
        }
        AgentEvent::Tool { name } => t.log.push(LogItem { kind: "tool".into(), text: name }),
        AgentEvent::Usage { .. } | AgentEvent::Session { .. } => {}
        AgentEvent::Done { result, is_error, cost_usd, duration_ms } => {
            t.status = if is_error { Status::Failed } else { Status::Done };
            if is_error {
                t.error = clip(&result);
            }
            t.result = clip(&result);
            t.cost_usd = cost_usd;
            t.duration_ms = duration_ms;
            t.finished = Some(at);
            return true;
        }
        AgentEvent::Error { message } => {
            t.status = if message == "Stopped" { Status::Cancelled } else { Status::Failed };
            if t.status == Status::Failed {
                t.error = clip(&message);
            }
            t.finished = Some(at);
            return true;
        }
    }
    if t.log.len() > MAX_LOG {
        let extra = t.log.len() - MAX_LOG;
        t.log.drain(..extra);
    }
    false
}

// ---------- scheduler ----------

fn sched() -> &'static tokio::sync::Mutex<()> {
    static S: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    S.get_or_init(|| tokio::sync::Mutex::new(()))
}

static RETRY: AtomicBool = AtomicBool::new(false);

fn kick(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { schedule(app).await });
}

/// Starts every queued task that has a free account, oldest first. Tasks whose accounts are all
/// busy (a task, an automation or a chat elsewhere) are tried again a few seconds later.
async fn schedule(app: AppHandle) {
    let _g = sched().lock().await;
    let queued: Vec<(String, Option<String>, Option<Kind>)> = with(&app, |st| {
        st.tasks.iter().filter(|t| t.status == Status::Queued).map(|t| (t.id.clone(), t.provider_id.clone(), t.kind)).collect()
    });
    let mut waiting = false;
    for (id, pid, kind) in queued {
        let reserved = with(&app, |st| st.reserved.clone());
        match providers::free_account(&app, pid.as_deref(), kind, &reserved).await {
            Ok(Some((acc_id, acc_name))) => start(&app, &id, acc_id, acc_name),
            Ok(None) => waiting = true,
            Err(e) => with(&app, |st| {
                if let Some(t) = st.tasks.iter_mut().find(|t| t.id == id && t.status == Status::Queued) {
                    t.status = Status::Failed;
                    t.error = e;
                    t.finished = Some(now());
                    let t = t.clone();
                    persist(&app, st);
                    notify(&app, &t);
                }
            }),
        }
    }
    if waiting && !RETRY.swap(true, Ordering::SeqCst) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            RETRY.store(false, Ordering::SeqCst);
            kick(&app);
        });
    }
}

fn start(app: &AppHandle, id: &str, acc_id: String, acc_name: String) {
    let (tx, rx) = watch::channel(false);
    let req = with(app, |st| {
        let t = st.tasks.iter_mut().find(|t| t.id == id && t.status == Status::Queued)?;
        t.status = Status::Running;
        t.started = Some(now());
        t.account = Some(acc_name);
        let req = AgentReq {
            provider_id: Some(acc_id.clone()),
            kind: None,
            prompt: t.prompt.clone(),
            model: t.model.clone(),
            cwd: Some(t.cwd.clone()),
            permission_mode: Some(t.permission_mode.clone()),
            session_id: None,
            resume: false, system: None, skills: false, mcp: vec![], files: vec![], board: None, allow: vec![], team_role: None, no_cards: false, schema: None, restricted: false, fallback_model: None,
        };
        let t = t.clone();
        st.reserved.insert(acc_id.clone());
        st.cancels.insert(id.to_string(), tx);
        persist(app, st);
        notify(app, &t);
        Some(req)
    });
    let Some(req) = req else { return };
    let app = app.clone();
    let id = id.to_string();
    tauri::async_runtime::spawn(async move {
        let (app2, id2) = (app.clone(), id.clone());
        let mut on_event = move |ev: AgentEvent| {
            with(&app2, |st| {
                if let Some(t) = st.tasks.iter_mut().find(|t| t.id == id2 && t.status == Status::Running) {
                    let ended = apply(t, ev, now());
                    let t = t.clone();
                    if ended {
                        persist(&app2, st);
                    }
                    notify(&app2, &t);
                }
            })
        };
        let res = providers::run_turn(&app, req, rx, &mut on_event).await;
        with(&app, |st| {
            st.reserved.remove(&acc_id);
            st.cancels.remove(&id);
            if let Some(t) = st.tasks.iter_mut().find(|t| t.id == id && t.status == Status::Running) {
                t.status = Status::Failed;
                t.error = res.err().unwrap_or_else(|| "The agent ended without a result".into());
                t.finished = Some(now());
                let t = t.clone();
                persist(&app, st);
                notify(&app, &t);
            }
        });
        kick(&app);
    });
}

// ---------- commands ----------

#[tauri::command]
pub fn agent_tasks_list(app: AppHandle) -> Vec<Task> {
    with(&app, |st| st.tasks.clone())
}

#[tauri::command]
pub fn agent_task_add(
    app: AppHandle,
    prompt: String,
    cwd: String,
    kind: Option<Kind>,
    provider_id: Option<String>,
    model: Option<String>,
    permission_mode: Option<String>,
) -> Result<Task, String> {
    if prompt.trim().is_empty() {
        return Err("Describe the task first".into());
    }
    if !std::path::Path::new(&cwd).is_dir() {
        return Err(format!("Folder not found: {cwd}"));
    }
    let mode = permission_mode.unwrap_or_else(|| "acceptEdits".into());
    if !MODES.contains(&mode.as_str()) {
        return Err(format!("unknown permission mode: {mode}"));
    }
    let task = Task {
        id: uuid::Uuid::new_v4().to_string(),
        prompt: prompt.trim().to_string(),
        cwd,
        kind,
        provider_id: provider_id.filter(|s| !s.is_empty()),
        model: model.map(|m| m.trim().to_string()).filter(|m| !m.is_empty()),
        permission_mode: mode,
        status: Status::Queued,
        created: now(),
        started: None,
        finished: None,
        account: None,
        result: String::new(),
        error: String::new(),
        log: vec![],
        cost_usd: 0.0,
        duration_ms: 0,
    };
    with(&app, |st| {
        st.tasks.push(task.clone());
        persist(&app, st);
    });
    notify(&app, &task);
    kick(&app);
    Ok(task)
}

/// Takes a queued task off the queue, or stops a running one.
#[tauri::command]
pub fn agent_task_cancel(app: AppHandle, id: String) {
    with(&app, |st| {
        if let Some(tx) = st.cancels.get(&id) {
            let _ = tx.send(true);
            return;
        }
        if let Some(t) = st.tasks.iter_mut().find(|t| t.id == id && t.status == Status::Queued) {
            t.status = Status::Cancelled;
            t.finished = Some(now());
            let t = t.clone();
            persist(&app, st);
            notify(&app, &t);
        }
    });
}

/// Queues a finished task again, as a new task.
#[tauri::command]
pub fn agent_task_retry(app: AppHandle, id: String) -> Result<Task, String> {
    let t = with(&app, |st| st.tasks.iter().find(|t| t.id == id).cloned()).ok_or("unknown task")?;
    agent_task_add(app, t.prompt, t.cwd, t.kind, t.provider_id, t.model, Some(t.permission_mode))
}

/// Removes finished tasks: one by id, or all of them when `id` is empty.
#[tauri::command]
pub fn agent_tasks_remove(app: AppHandle, id: Option<String>) {
    with(&app, |st| {
        st.tasks.retain(|t| !t.status.finished() || id.as_deref().is_some_and(|i| i != t.id));
        persist(&app, st);
    });
    let _ = app.emit("agent-tasks-reload", ());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(status: Status) -> Task {
        Task {
            id: "t".into(),
            prompt: "p".into(),
            cwd: "/".into(),
            kind: None,
            provider_id: None,
            model: None,
            permission_mode: "acceptEdits".into(),
            status,
            created: 0,
            started: None,
            finished: None,
            account: None,
            result: String::new(),
            error: String::new(),
            log: vec![],
            cost_usd: 0.0,
            duration_ms: 0,
        }
    }

    #[test]
    fn running_tasks_come_back_interrupted() {
        let json = serde_json::to_string(&vec![task(Status::Running), task(Status::Queued), task(Status::Done)]).unwrap();
        let tasks = parse(&json, 42);
        assert_eq!(tasks[0].status, Status::Interrupted);
        assert_eq!(tasks[0].finished, Some(42));
        assert_eq!(tasks[1].status, Status::Queued);
        assert_eq!(tasks[2].status, Status::Done);
        assert!(parse("not json", 0).is_empty());
    }

    #[test]
    fn events_drive_the_task() {
        let mut t = task(Status::Running);
        assert!(!apply(&mut t, AgentEvent::Account { id: "a".into(), name: "Work".into() }, 1));
        assert!(!apply(&mut t, AgentEvent::Text { text: "Reading files".into() }, 1));
        assert!(!apply(&mut t, AgentEvent::Text { text: "  ".into() }, 1));
        assert!(!apply(&mut t, AgentEvent::Tool { name: "Read".into() }, 1));
        assert!(apply(&mut t, AgentEvent::Done { result: "All good".into(), is_error: false, cost_usd: 0.01, duration_ms: 900 }, 7));
        assert_eq!(t.account.as_deref(), Some("Work"));
        assert_eq!(t.log.len(), 2);
        assert_eq!(t.status, Status::Done);
        assert_eq!(t.result, "All good");
        assert_eq!(t.finished, Some(7));

        let mut s = task(Status::Running);
        assert!(apply(&mut s, AgentEvent::Error { message: "Stopped".into() }, 1));
        assert_eq!(s.status, Status::Cancelled);
        let mut f = task(Status::Running);
        assert!(apply(&mut f, AgentEvent::Error { message: "boom".into() }, 1));
        assert_eq!((f.status, f.error.as_str()), (Status::Failed, "boom"));
    }

    #[test]
    fn log_and_history_are_capped() {
        let mut t = task(Status::Running);
        for i in 0..MAX_LOG + 20 {
            apply(&mut t, AgentEvent::Tool { name: i.to_string() }, 0);
        }
        assert_eq!(t.log.len(), MAX_LOG);
        assert_eq!(t.log[0].text, "20");

        let mut tasks: Vec<Task> = (0..MAX_FINISHED + 5).map(|_| task(Status::Done)).collect();
        tasks.insert(0, task(Status::Queued));
        trim(&mut tasks);
        assert_eq!(tasks.len(), MAX_FINISHED + 1);
        assert_eq!(tasks[0].status, Status::Queued);
    }
}
