//! Saved multi-step workflows: run on demand, on a schedule, on local or several SSH hosts.

use crate::ssh::SshConn;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

const MAX_OUTPUT: usize = 64 * 1024;
const MAX_RUNS: usize = 100;
const DEFAULT_STEP_TIMEOUT: u64 = 1800;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Step {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub command: String,
    #[serde(default)]
    pub continue_on_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Target {
    Local {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    Ssh {
        #[serde(default)]
        conns: Vec<String>,
    },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Schedule {
    Interval { minutes: u32 },
    Daily { time: String },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Automation {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub steps: Vec<Step>,
    pub target: Target,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<Schedule>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct StepRun {
    pub name: String,
    pub command: String,
    /// pending | running | ok | failed | skipped
    pub status: String,
    pub exit_code: Option<i32>,
    pub output: String,
    pub duration_ms: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct HostRun {
    pub target: String,
    pub steps: Vec<StepRun>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Run {
    pub id: String,
    pub automation_id: String,
    pub automation_name: String,
    /// manual | schedule | mcp
    pub trigger: String,
    /// Unix seconds.
    pub started: u64,
    pub finished: Option<u64>,
    /// running | ok | failed | cancelled
    pub status: String,
    pub hosts: Vec<HostRun>,
}

// ---------- storage ----------

fn config_dir(app: &AppHandle) -> Option<PathBuf> {
    let d = app.path().app_config_dir().ok()?;
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

fn load_automations(app: &AppHandle) -> Vec<Automation> {
    config_dir(app)
        .and_then(|d| std::fs::read(d.join("automations.json")).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn load_history(app: &AppHandle) -> Vec<Run> {
    config_dir(app)
        .and_then(|d| std::fs::read(d.join("automation-runs.json")).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn push_history(app: &AppHandle, run: Run) {
    let Some(d) = config_dir(app) else { return };
    let mut all = load_history(app);
    all.insert(0, run);
    all.truncate(MAX_RUNS);
    if let Ok(b) = serde_json::to_vec_pretty(&all) {
        let _ = std::fs::write(d.join("automation-runs.json"), b);
    }
}

fn now_ts() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---------- execution ----------

type Emit = Arc<dyn Fn(&str, Value) + Send + Sync>;

struct Live {
    cancel: watch::Sender<bool>,
    run: Arc<Mutex<Run>>,
    automation_id: String,
}

fn live() -> &'static Mutex<HashMap<String, Live>> {
    static L: OnceLock<Mutex<HashMap<String, Live>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new()))
}

enum HostTarget {
    Local(Option<String>),
    Ssh(Box<SshConn>),
    Missing(String),
}

struct HostPlan {
    label: String,
    target: HostTarget,
}

fn upd<F: FnOnce(&mut Run)>(run: &Arc<Mutex<Run>>, f: F) {
    if let Ok(mut r) = run.lock() {
        f(&mut r);
    }
}

fn append_output(out: &mut String, chunk: &str) {
    if out.len() >= MAX_OUTPUT {
        return;
    }
    let room = MAX_OUTPUT - out.len();
    if chunk.len() <= room {
        out.push_str(chunk);
    } else {
        let mut cut = room;
        while !chunk.is_char_boundary(cut) {
            cut -= 1;
        }
        out.push_str(&chunk[..cut]);
        out.push_str(if crate::i18n::is_pl() { "\n[... wynik przycięty ...]\n" } else { "\n[... output truncated ...]\n" });
    }
}

/// Replaces `{{name}}` with the given values.
fn substitute(cmd: &str, params: &HashMap<String, String>) -> String {
    let mut s = cmd.to_string();
    for (k, v) in params {
        s = s.replace(&format!("{{{{{k}}}}}"), v);
    }
    s
}

fn shell_command(cmd: &str, cwd: Option<&str>) -> Command {
    #[cfg(windows)]
    let mut c = {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", cmd]);
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = Command::new("sh");
        c.args(["-lc", cmd]);
        c
    };
    if let Some(d) = cwd.filter(|s| !s.is_empty()) {
        let d = if let Some(rest) = d.strip_prefix("~/") {
            dirs::home_dir().map(|h| h.join(rest).to_string_lossy().into_owned()).unwrap_or_else(|| d.to_string())
        } else {
            d.to_string()
        };
        c.current_dir(d);
    }
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    c
}

/// Ok(exit code) or Err(message). `sink` receives output as it arrives.
async fn run_local(
    cmd: &str,
    cwd: Option<&str>,
    timeout: Duration,
    cancel: &mut watch::Receiver<bool>,
    sink: &mut (dyn FnMut(&str) + Send),
) -> Result<i32, String> {
    let mut child = shell_command(cmd, cwd).spawn().map_err(|e| crate::t!("cannot start: {e}", "nie można uruchomić: {e}"))?;
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    fn pump<R: tokio::io::AsyncRead + Unpin + Send + 'static>(mut r: R, tx: mpsc::UnboundedSender<String>) {
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n) = r.read(&mut buf).await {
                if n == 0 || tx.send(String::from_utf8_lossy(&buf[..n]).into_owned()).is_err() {
                    break;
                }
            }
        });
    }
    if let Some(o) = child.stdout.take() {
        pump(o, tx.clone());
    }
    if let Some(e) = child.stderr.take() {
        pump(e, tx.clone());
    }
    drop(tx);
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            chunk = rx.recv() => match chunk {
                Some(c) => sink(&c),
                None => break,
            },
            _ = &mut deadline => {
                let _ = child.kill().await;
                return Err(crate::t!("timed out ({} s)", "przekroczono limit czasu ({} s)", timeout.as_secs()));
            }
            _ = cancel.changed() => {
                if *cancel.borrow() {
                    let _ = child.kill().await;
                    return Err(crate::i18n::tr("cancelled", "anulowano").into());
                }
            }
        }
    }
    let status = child.wait().await.map_err(|e| e.to_string())?;
    Ok(status.code().unwrap_or(-1))
}

async fn run_host(
    run_id: String,
    hi: usize,
    plan: HostPlan,
    steps: Vec<Step>,
    run: Arc<Mutex<Run>>,
    mut cancel: watch::Receiver<bool>,
    emit: Emit,
) -> bool {
    let mut host_ok = true;
    for (si, step) in steps.iter().enumerate() {
        if !host_ok || *cancel.borrow() {
            break;
        }
        let progress = |status: &str, chunk: Option<&str>| {
            emit(
                "automation-progress",
                json!({"run_id": run_id, "host": plan.label, "host_index": hi, "step_index": si, "status": status, "chunk": chunk}),
            );
        };
        upd(&run, |r| r.hosts[hi].steps[si].status = "running".into());
        progress("running", None);
        let start = Instant::now();
        let timeout = Duration::from_secs(step.timeout_secs.unwrap_or(DEFAULT_STEP_TIMEOUT));
        let mut sink = |chunk: &str| {
            upd(&run, |r| append_output(&mut r.hosts[hi].steps[si].output, chunk));
            progress("running", Some(chunk));
        };
        let res: Result<i32, String> = match &plan.target {
            HostTarget::Local(cwd) => run_local(&step.command, cwd.as_deref(), timeout, &mut cancel, &mut sink).await,
            HostTarget::Ssh(c) => {
                tokio::select! {
                    r = crate::remote::exec(c, &step.command, timeout) => r.map(|o| {
                        let mut text = o.stdout;
                        if !o.stderr.is_empty() {
                            if !text.is_empty() && !text.ends_with('\n') { text.push('\n'); }
                            text.push_str(&o.stderr);
                        }
                        sink(&text);
                        o.code
                    }),
                    _ = async { while !*cancel.borrow() { if cancel.changed().await.is_err() { std::future::pending::<()>().await; } } } => Err(crate::i18n::tr("cancelled", "anulowano").to_string()),
                }
            }
            HostTarget::Missing(e) => Err(e.clone()),
        };
        let ms = start.elapsed().as_millis() as u64;
        let (code, ok) = match res {
            Ok(c) => (Some(c), c == 0),
            Err(e) => {
                upd(&run, |r| append_output(&mut r.hosts[hi].steps[si].output, &format!("{e}\n")));
                (None, false)
            }
        };
        let status = if ok { "ok" } else { "failed" };
        upd(&run, |r| {
            let s = &mut r.hosts[hi].steps[si];
            s.exit_code = code;
            s.duration_ms = ms;
            s.status = status.into();
        });
        progress(status, None);
        if !ok && !step.continue_on_error {
            host_ok = false;
        }
    }
    // everything not reached is skipped
    upd(&run, |r| {
        for s in r.hosts[hi].steps.iter_mut().filter(|s| s.status == "pending") {
            s.status = "skipped".into();
        }
    });
    host_ok
}

/// Runs all hosts in parallel; returns the final status.
async fn execute(
    run: Arc<Mutex<Run>>,
    plans: Vec<HostPlan>,
    steps: Vec<Step>,
    cancel: watch::Receiver<bool>,
    emit: Emit,
) -> String {
    let run_id = run.lock().map(|r| r.id.clone()).unwrap_or_default();
    let tasks = plans.into_iter().enumerate().map(|(hi, p)| {
        run_host(run_id.clone(), hi, p, steps.clone(), run.clone(), cancel.clone(), emit.clone())
    });
    let results = join_all(tasks).await;
    let status = if *cancel.borrow() {
        "cancelled"
    } else if results.iter().all(|ok| *ok) {
        "ok"
    } else {
        "failed"
    };
    upd(&run, |r| {
        r.status = status.into();
        r.finished = Some(now_ts());
    });
    status.to_string()
}

fn start_run(app: &AppHandle, auto: &Automation, trigger: &str, params: &HashMap<String, String>) -> Result<String, String> {
    if auto.steps.is_empty() {
        return Err(crate::i18n::tr("automation has no steps", "automatyzacja nie ma kroków").into());
    }
    {
        let l = live().lock().map_err(|e| e.to_string())?;
        if l.values().any(|x| x.automation_id == auto.id) {
            return Err(crate::i18n::tr("this automation is already running", "ta automatyzacja już działa").into());
        }
    }
    let steps: Vec<Step> = auto
        .steps
        .iter()
        .map(|s| Step { command: substitute(&s.command, params), ..s.clone() })
        .collect();
    let plans: Vec<HostPlan> = match &auto.target {
        Target::Local { cwd } => vec![HostPlan { label: "Lokalnie".into(), target: HostTarget::Local(cwd.clone()) }],
        Target::Ssh { conns } => {
            if conns.is_empty() {
                return Err(crate::i18n::tr("no server selected", "nie wybrano żadnego serwera").into());
            }
            conns
                .iter()
                .map(|id| match crate::remote::find(app, id) {
                    Some(c) => HostPlan { label: c.name.clone(), target: HostTarget::Ssh(Box::new(c)) },
                    None => HostPlan {
                        label: id.clone(),
                        target: HostTarget::Missing(crate::t!("no saved connection \"{id}\"", "nie ma zapisanego połączenia „{id}”")),
                    },
                })
                .collect()
        }
    };
    let run_id = uuid::Uuid::new_v4().to_string();
    let run = Arc::new(Mutex::new(new_run(&run_id, auto, trigger, &plans, &steps)));
    let (tx, rx) = watch::channel(false);
    live()
        .lock()
        .map_err(|e| e.to_string())?
        .insert(run_id.clone(), Live { cancel: tx, run: run.clone(), automation_id: auto.id.clone() });
    let a = app.clone();
    let emit: Emit = Arc::new(move |ev, payload| {
        let _ = a.emit(ev, payload);
    });
    let app2 = app.clone();
    let name = auto.name.clone();
    let id2 = run_id.clone();
    tauri::async_runtime::spawn(async move {
        let status = execute(run.clone(), plans, steps, rx, emit.clone()).await;
        let snapshot = run.lock().map(|r| r.clone());
        if let Ok(r) = snapshot {
            push_history(&app2, r);
        }
        if let Ok(mut l) = live().lock() {
            l.remove(&id2);
        }
        emit("automation-finished", json!({"run_id": id2, "status": status, "automation_name": name}));
    });
    Ok(run_id)
}

fn new_run(run_id: &str, auto: &Automation, trigger: &str, plans: &[HostPlan], steps: &[Step]) -> Run {
    Run {
        id: run_id.to_string(),
        automation_id: auto.id.clone(),
        automation_name: auto.name.clone(),
        trigger: trigger.to_string(),
        started: now_ts(),
        finished: None,
        status: "running".into(),
        hosts: plans
            .iter()
            .map(|p| HostRun {
                target: p.label.clone(),
                steps: steps
                    .iter()
                    .enumerate()
                    .map(|(i, s)| StepRun {
                        name: s.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| format!("Krok {}", i + 1)),
                        command: s.command.clone(),
                        status: "pending".into(),
                        exit_code: None,
                        output: String::new(),
                        duration_ms: 0,
                    })
                    .collect(),
            })
            .collect(),
    }
}

fn all_runs(app: &AppHandle, limit: usize) -> Vec<Run> {
    let mut out: Vec<Run> = live()
        .lock()
        .map(|l| l.values().filter_map(|x| x.run.lock().ok().map(|r| r.clone())).collect())
        .unwrap_or_default();
    out.sort_by(|a, b| b.started.cmp(&a.started));
    out.extend(load_history(app));
    out.truncate(limit);
    out
}

// ---------- commands ----------

#[tauri::command]
pub fn automations_get(app: AppHandle) -> Vec<Automation> {
    load_automations(&app)
}

#[tauri::command]
pub fn automations_set(app: AppHandle, list: Vec<Automation>) -> Result<(), String> {
    let d = config_dir(&app).ok_or(crate::i18n::tr("no config directory", "brak katalogu konfiguracji"))?;
    let b = serde_json::to_vec_pretty(&list).map_err(|e| e.to_string())?;
    std::fs::write(d.join("automations.json"), b).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn automation_run(app: AppHandle, id: String, params: Option<HashMap<String, String>>) -> Result<String, String> {
    let auto = load_automations(&app).into_iter().find(|a| a.id == id).ok_or(crate::i18n::tr("automation not found", "nie znaleziono automatyzacji"))?;
    start_run(&app, &auto, "manual", &params.unwrap_or_default())
}

#[tauri::command]
pub fn automation_cancel(run_id: String) -> Result<(), String> {
    let l = live().lock().map_err(|e| e.to_string())?;
    l.get(&run_id).ok_or(crate::i18n::tr("this run has already finished", "to uruchomienie już się zakończyło"))?.cancel.send(true).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn automation_runs(app: AppHandle, limit: Option<usize>) -> Vec<Run> {
    all_runs(&app, limit.unwrap_or(MAX_RUNS))
}

// ---------- scheduler ----------

/// `HH:MM` -> minutes since midnight.
fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Whether a scheduled automation should start now.
/// `baseline`: unix time of the last start (or first sight); `fired_date`: local date of the last daily start.
fn is_due(s: &Schedule, now: u64, baseline: u64, today: &str, minute_of_day: u32, fired_date: Option<&str>) -> bool {
    match s {
        Schedule::Interval { minutes } => *minutes > 0 && now >= baseline + *minutes as u64 * 60,
        Schedule::Daily { time } => match parse_hhmm(time) {
            Some(t) => minute_of_day >= t && fired_date != Some(today),
            None => false,
        },
    }
}

/// Local date and minute of day, from the system `date`.
fn local_now() -> Option<(String, u32)> {
    let out = crate::util::run("date", &["+%F %H:%M"], None)?;
    let (d, t) = out.trim().split_once(' ')?;
    Some((d.to_string(), parse_hhmm(t)?))
}

struct Seen {
    baseline: u64,
    fired_date: Option<String>,
}

pub fn init(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut seen: HashMap<String, Seen> = HashMap::new();
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let list = load_automations(&app);
            let now = now_ts();
            let local = local_now();
            let history = load_history(&app);
            for a in list.iter().filter(|a| a.enabled && a.schedule.is_some()) {
                let sched = a.schedule.as_ref().unwrap();
                let first = !seen.contains_key(&a.id);
                let entry = seen.entry(a.id.clone()).or_insert_with(|| Seen {
                    baseline: history.iter().find(|r| r.automation_id == a.id).map(|r| r.started).unwrap_or(now),
                    // no catch-up of a daily slot that passed before we first saw it
                    fired_date: None,
                });
                let (today, mod_) = match &local {
                    Some((d, m)) => (d.as_str(), *m),
                    None => ("", 0),
                };
                if first {
                    if let Schedule::Daily { time } = sched {
                        if parse_hhmm(time).is_some_and(|t| mod_ >= t) && local.is_some() {
                            entry.fired_date = Some(today.to_string());
                        }
                    }
                }
                if matches!(sched, Schedule::Daily { .. }) && local.is_none() {
                    continue;
                }
                if a.params.as_ref().is_some_and(|p| !p.is_empty()) {
                    continue; // needs run-time values
                }
                if is_due(sched, now, entry.baseline, today, mod_, entry.fired_date.as_deref())
                    && start_run(&app, a, "schedule", &HashMap::new()).is_ok()
                {
                    entry.baseline = now;
                    entry.fired_date = Some(today.to_string());
                }
            }
        }
    });
}

// ---------- MCP ----------

pub fn mcp_tools() -> Vec<Value> {
    vec![
        json!({"name": "automation_list", "description": "List saved automations (multi-step workflows) with their targets, steps and schedules.",
            "inputSchema": {"type": "object", "properties": {}}}),
        json!({"name": "automation_run", "description": "Run a saved automation by id or name and wait (max 10 min) for it to finish. Returns per-host, per-step output.",
            "inputSchema": {"type": "object", "properties": {
                "automation": {"type": "string", "description": "Automation id or name"},
                "params": {"type": "object", "description": "Values for {{placeholders}}", "additionalProperties": {"type": "string"}}
            }, "required": ["automation"]}}),
        json!({"name": "automation_runs", "description": "Recent automation runs (newest first) with statuses and outputs.",
            "inputSchema": {"type": "object", "properties": {"limit": {"type": "integer", "description": "default 10"}}}}),
    ]
}

pub async fn mcp_call(app: &AppHandle, name: &str, args: &Value) -> Option<Result<String, String>> {
    fn pretty<T: Serialize>(v: &T) -> Result<String, String> {
        serde_json::to_string_pretty(v).map_err(|e| e.to_string())
    }
    match name {
        "automation_list" => Some(pretty(&load_automations(app))),
        "automation_runs" => {
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
            Some(pretty(&all_runs(app, limit)))
        }
        "automation_run" => Some(mcp_run(app, args).await),
        _ => None,
    }
}

async fn mcp_run(app: &AppHandle, args: &Value) -> Result<String, String> {
    let key = args.get("automation").and_then(|v| v.as_str()).ok_or(crate::i18n::tr("missing field: automation", "brak pola automation"))?;
    let params: HashMap<String, String> = args
        .get("params")
        .and_then(|v| v.as_object())
        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))).collect())
        .unwrap_or_default();
    let auto = load_automations(app)
        .into_iter()
        .find(|a| a.id == key || a.name.eq_ignore_ascii_case(key))
        .ok_or_else(|| crate::t!("automation \"{key}\" not found", "nie znaleziono automatyzacji „{key}”"))?;
    let run_id = start_run(app, &auto, "mcp", &params)?;
    let deadline = Instant::now() + Duration::from_secs(600);
    while live().lock().map(|l| l.contains_key(&run_id)).unwrap_or(false) {
        if Instant::now() > deadline {
            return Err(crate::t!("10 minute limit exceeded; run {run_id} is still going (automation_runs)", "limit 10 minut przekroczony; uruchomienie {run_id} nadal trwa (automation_runs)"));
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let run = load_history(app).into_iter().find(|r| r.id == run_id).ok_or(crate::i18n::tr("run result not found", "nie znaleziono wyniku uruchomienia"))?;
    serde_json::to_string_pretty(&run).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_due() {
        let s = Schedule::Interval { minutes: 15 };
        assert!(!is_due(&s, 1000 + 14 * 60, 1000, "", 0, None));
        assert!(is_due(&s, 1000 + 15 * 60, 1000, "", 0, None));
        assert!(!is_due(&Schedule::Interval { minutes: 0 }, 99999, 0, "", 0, None));
    }

    #[test]
    fn daily_due() {
        let s = Schedule::Daily { time: "03:00".into() };
        assert!(!is_due(&s, 0, 0, "2026-01-02", 2 * 60 + 59, None));
        assert!(is_due(&s, 0, 0, "2026-01-02", 3 * 60, None));
        assert!(is_due(&s, 0, 0, "2026-01-02", 3 * 60, Some("2026-01-01")));
        assert!(!is_due(&s, 0, 0, "2026-01-02", 5 * 60, Some("2026-01-02")));
        assert!(!is_due(&Schedule::Daily { time: "25:00".into() }, 0, 0, "d", 1000, None));
    }

    #[test]
    fn placeholders() {
        let mut p = HashMap::new();
        p.insert("katalog".to_string(), "/tmp/x".to_string());
        assert_eq!(substitute("tar {{katalog}} {{katalog}}", &p), "tar /tmp/x /tmp/x");
    }

    fn step(c: &str, cont: bool) -> Step {
        Step { name: None, command: c.into(), continue_on_error: cont, timeout_secs: None }
    }

    async fn run_local_auto(steps: Vec<Step>) -> Run {
        let auto = Automation {
            id: "a".into(),
            name: "t".into(),
            description: None,
            steps: steps.clone(),
            target: Target::Local { cwd: None },
            schedule: None,
            enabled: false,
            params: None,
        };
        let plans = vec![HostPlan { label: "Lokalnie".into(), target: HostTarget::Local(None) }];
        let run = Arc::new(Mutex::new(new_run("r", &auto, "manual", &plans, &steps)));
        let (_tx, rx) = watch::channel(false);
        let emit: Emit = Arc::new(|_, _| {});
        execute(run.clone(), plans, steps, rx, emit).await;
        let r = run.lock().unwrap().clone();
        r
    }

    #[tokio::test]
    async fn stops_on_failure() {
        let r = run_local_auto(vec![step("echo ok", false), step("false", false), step("echo never", false)]).await;
        let s = &r.hosts[0].steps;
        assert_eq!(s[0].status, "ok");
        assert!(s[0].output.contains("ok"));
        assert_eq!(s[0].exit_code, Some(0));
        assert_eq!(s[1].status, "failed");
        assert_eq!(s[1].exit_code, Some(1));
        assert_eq!(s[2].status, "skipped");
        assert_eq!(r.status, "failed");
        assert!(r.finished.is_some());
    }

    #[tokio::test]
    async fn continue_on_error_keeps_going() {
        let r = run_local_auto(vec![step("false", true), step("echo after", false)]).await;
        assert_eq!(r.hosts[0].steps[1].status, "ok");
        assert_eq!(r.status, "ok");
    }

    #[test]
    fn output_truncated() {
        let mut o = String::new();
        append_output(&mut o, &"a".repeat(MAX_OUTPUT + 10));
        assert!(o.len() < MAX_OUTPUT + 100);
        let n = o.len();
        append_output(&mut o, "more");
        assert_eq!(o.len(), n);
    }
}
