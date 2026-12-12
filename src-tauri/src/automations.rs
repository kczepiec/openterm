//! Saved multi-step workflows: run on demand, on a schedule, on local or several SSH hosts.

use crate::providers::{AgentEvent, AgentReq, Kind};
use crate::ssh::SshConn;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

const MAX_OUTPUT: usize = 64 * 1024;
const MAX_RUNS: usize = 100;
/// Node visits per host before a run is stopped (loops, limit skips included).
const MAX_VISITS: u32 = 50;
const DEFAULT_STEP_TIMEOUT: u64 = 1800;
/// How much of the previous step's output `{{prev.output}}` carries (its end).
const PREV_OUTPUT_MAX: usize = 16 * 1024;
const PREV_OUTPUT: &str = "{{prev.output}}";
const MESSAGE: &str = "{{message}}";

/// v1 step: only read to migrate old automations into nodes.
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

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CondTest {
    /// the previous node succeeded
    ExitOk,
    /// the previous node's output contains `value`
    OutputContains,
    /// an agent answers `value` (a question) with yes or no
    Agent,
}

fn default_permission() -> String {
    "acceptEdits".into()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum NodeKind {
    Command {
        command: String,
        #[serde(default)]
        continue_on_error: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_secs: Option<u64>,
    },
    Condition {
        test: CondTest,
        #[serde(default)]
        value: String,
        /// agent test only: fixed account, or a kind to pick from (neither = default kind)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_kind: Option<Kind>,
    },
    Agent {
        #[serde(default)]
        prompt: String,
        #[serde(default)]
        model: String,
        #[serde(default = "default_permission")]
        permission: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_secs: Option<u64>,
        /// fixed account, or a kind to pick from (neither = default kind)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_kind: Option<Kind>,
        /// resume the session of the latest earlier Agent node in this run on the same account and kind
        #[serde(default)]
        r#continue: bool,
        /// in a thread: start a new session on every message instead of resuming this node's last one
        #[serde(default)]
        fresh: bool,
    },
    Notify {
        #[serde(default)]
        title: String,
        #[serde(default)]
        body: String,
    },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Node {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    /// how many times the node may run in one flow (loops); default 3
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u32>,
    #[serde(flatten)]
    pub kind: NodeKind,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Branch {
    Yes,
    No,
    Fail,
}

/// `from` is a node id or "trigger"; no branch = the success path.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Edge {
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<Branch>,
}

/// Sticky note on the canvas; no effect on runs.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Note {
    pub id: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub w: f64,
    #[serde(default)]
    pub h: f64,
    #[serde(default)]
    pub text: String,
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
    /// v1 only; moved into `nodes` on load
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub edges: Vec<Edge>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
    /// Canvas drawings (pencil, shapes, text). Never run; kept as the editor wrote them so a
    /// shape this build does not know cannot make the whole file unreadable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drawings: Vec<Value>,
    pub target: Target,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<Schedule>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Vec<String>>,
}

/// Horizontal distance between migrated nodes on the canvas.
const MIGRATE_GAP_X: f64 = 340.0;

/// Turns a v1 step list into a left-to-right chain of command nodes.
fn migrate(mut a: Automation) -> Automation {
    if !a.nodes.is_empty() || a.steps.is_empty() {
        a.steps.clear();
        return a;
    }
    let mut prev = "trigger".to_string();
    for (i, s) in std::mem::take(&mut a.steps).into_iter().enumerate() {
        let id = format!("n{}", i + 1);
        a.nodes.push(Node {
            id: id.clone(),
            name: s.name,
            x: (i + 1) as f64 * MIGRATE_GAP_X,
            y: 0.0,
            max_runs: None,
            kind: NodeKind::Command { command: s.command, continue_on_error: s.continue_on_error, timeout_secs: s.timeout_secs },
        });
        a.edges.push(Edge { from: prev, to: id.clone(), branch: None });
        prev = id;
    }
    a
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct StepRun {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub name: String,
    pub command: String,
    /// pending | running | ok | failed | skipped
    pub status: String,
    pub exit_code: Option<i32>,
    pub output: String,
    pub duration_ms: u64,
    /// branch a condition took: yes | no
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// which run of the node this is, for nodes that can repeat
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_no: Option<u32>,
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
    /// manual | schedule | mcp | test | chat
    pub trigger: String,
    /// Unix seconds.
    pub started: u64,
    pub finished: Option<u64>,
    /// running | ok | failed | cancelled
    pub status: String,
    pub hosts: Vec<HostRun>,
    /// sessions the Agent nodes ended with, in the order they ran
    #[serde(skip)]
    pub sessions: Vec<(String, NodeSession)>,
    /// what a thread shows as the run's reply: the last Agent answer, else the last node's
    /// output; for a failed run, the output of the node it stopped on
    #[serde(skip)]
    pub reply: Option<String>,
}

/// A CLI conversation an Agent node can resume: it lives in that account's config folder.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NodeSession {
    pub account: String,
    pub kind: Kind,
    pub id: String,
}

/// A run started from an agent's thread: a snapshot of the thread's settings when the message was
/// sent, the user's message, and each Agent node's last session there.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct FlowCtx {
    pub chat_id: String,
    pub agent_id: String,
    pub agent_name: String,
    /// the agent's workspace: the run's folder (Local), whatever the automation's target
    pub cwd: String,
    /// the agent's permission mode; replaces each Agent node's own
    pub mode: String,
    /// "Always allow" patterns of the agent and the chat
    pub allow: Vec<String>,
    /// the agent's role and memories
    pub system: Option<String>,
    pub skills: bool,
    pub mcp: Vec<String>,
    /// attached to the message; go to the first Agent node that runs
    pub files: Vec<String>,
    /// the agent's account and kind, for nodes that name none
    pub provider_id: Option<String>,
    pub kind: Option<Kind>,
    /// the agent's model, for nodes with none of their own
    pub model: Option<String>,
    pub message: String,
    #[serde(default)]
    pub node_sessions: HashMap<String, NodeSession>,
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
        .and_then(|b| serde_json::from_slice::<Vec<Automation>>(&b).ok())
        .unwrap_or_default()
        .into_iter()
        .map(migrate)
        .collect()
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
type AgentSink = Box<dyn FnMut(AgentEvent) + Send>;
/// Runs one agent turn (the providers' runner; a fake in tests).
type AgentRunner =
    Arc<dyn Fn(AgentReq, watch::Receiver<bool>, AgentSink) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// Saved accounts at the start of a run: each one's kind, and the kind used when a node names none.
#[derive(Clone, Default)]
struct Accounts {
    kinds: HashMap<String, Kind>,
    default_kind: Kind,
}

/// What a run needs besides the graph. `ctx` is set only for a run from a thread.
struct Env {
    agent: AgentRunner,
    accounts: Accounts,
    ctx: Option<FlowCtx>,
}

struct Live {
    cancel: watch::Sender<bool>,
    run: Arc<Mutex<Run>>,
    automation_id: String,
    /// editor test run: kept out of the run list and history
    test: bool,
    /// run from an agent's thread
    chat: bool,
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

/// `message`: the thread's message, given to the command as `OPENTERM_MESSAGE` (never in its text).
fn shell_command(cmd: &str, cwd: Option<&str>, message: Option<&str>) -> Command {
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
    match message {
        Some(m) => c.env("OPENTERM_MESSAGE", m),
        None => c.env_remove("OPENTERM_MESSAGE"),
    };
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    c
}

/// Ok(exit code) or Err(message). `sink` receives output as it arrives.
async fn run_local(
    cmd: &str,
    cwd: Option<&str>,
    message: Option<&str>,
    timeout: Duration,
    cancel: &mut watch::Receiver<bool>,
    sink: &mut (dyn FnMut(&str) + Send),
) -> Result<i32, String> {
    let mut child = shell_command(cmd, cwd, message).spawn().map_err(|e| crate::t!("cannot start: {e}", "nie można uruchomić: {e}"))?;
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

/// The automation's graph with params already filled in.
struct Graph {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

impl Graph {
    fn index(&self, id: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.id == id)
    }

    /// Node the edge from `from` (node id or "trigger") on `branch` leads to.
    fn next(&self, from: &str, branch: Option<Branch>) -> Option<usize> {
        self.edges.iter().find(|e| e.from == from && e.branch == branch).and_then(|e| self.index(&e.to))
    }

    /// Display order: breadth-first from the trigger, then nodes nothing leads to.
    fn order(&self) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::new();
        let mut queue = std::collections::VecDeque::from(vec!["trigger".to_string()]);
        while let Some(from) = queue.pop_front() {
            for e in self.edges.iter().filter(|e| e.from == from) {
                if let Some(i) = self.index(&e.to) {
                    if !out.contains(&i) {
                        out.push(i);
                        queue.push_back(e.to.clone());
                    }
                }
            }
        }
        for i in 0..self.nodes.len() {
            if !out.contains(&i) {
                out.push(i);
            }
        }
        out
    }
}

/// End of the previous step's output, for `{{prev.output}}`.
fn prev_output(last: &Option<(bool, String)>) -> String {
    let s = last.as_ref().map(|l| l.1.trim_end()).unwrap_or_default();
    if s.len() <= PREV_OUTPUT_MAX {
        return s.to_string();
    }
    let mut cut = s.len() - PREV_OUTPUT_MAX;
    while !s.is_char_boundary(cut) {
        cut += 1;
    }
    s[cut..].to_string()
}

fn expand_home(d: &str) -> String {
    match d.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().map(|h| h.join(rest).to_string_lossy().into_owned()).unwrap_or_else(|| d.to_string()),
        None => d.to_string(),
    }
}

/// Folder an agent works in: the local target's folder; agents for SSH hosts run here, in the home folder.
fn agent_cwd(target: &HostTarget) -> Option<String> {
    match target {
        HostTarget::Local(Some(d)) if !d.trim().is_empty() => Some(expand_home(d)),
        _ => None,
    }
}

/// The model an agent Condition runs on with Claude, and the one it falls back to when busy.
const CONDITION_MODEL: &str = "haiku";
const CONDITION_FALLBACK: &str = "sonnet";

/// What an agent Condition must answer on Claude (`--json-schema`): the verdict and a short reason.
const VERDICT_SCHEMA: &str = r#"{"type":"object","properties":{"verdict":{"type":"boolean","description":"true for YES, false for NO"},"reason":{"type":"string","description":"One sentence: why"}},"required":["verdict","reason"],"additionalProperties":false}"#;

/// An agent Condition's answer: the structured verdict and its reason (Claude), else YES/NO in
/// the text (Codex, or a CLI without `--json-schema`).
fn verdict(answer: &str) -> Option<(bool, Option<String>)> {
    if let Ok(v) = serde_json::from_str::<Value>(answer.trim())
        && let Some(y) = v.get("verdict").and_then(Value::as_bool)
    {
        return Some((y, v.get("reason").and_then(Value::as_str).map(String::from)));
    }
    yes_no(answer).map(|y| (y, None))
}

/// Reads YES/NO (or TAK/NIE) from the first or last word of an answer.
fn yes_no(answer: &str) -> Option<bool> {
    let word = |w: &str| match w.trim_matches(|c: char| !c.is_alphabetic()).to_uppercase().as_str() {
        "YES" | "TAK" => Some(true),
        "NO" | "NIE" => Some(false),
        _ => None,
    };
    let words: Vec<&str> = answer.split_whitespace().collect();
    words.first().and_then(|w| word(w)).or_else(|| words.last().and_then(|w| word(w)))
}

fn condition_prompt(question: &str, prev: &str) -> String {
    let mut p = format!("{}\n\nAnswer with exactly one word: YES or NO.", question.trim());
    if !prev.is_empty() {
        p.push_str(&format!("\n\nOutput of the previous step:\n{prev}"));
    }
    p
}

/// An agent's final answer, and the session it can be resumed with (when its account is known).
struct AgentAnswer {
    text: String,
    session: Option<NodeSession>,
}

/// Runs one agent turn: `on` gets readable progress, the result is the agent's final answer.
async fn ask_agent(
    agent: &AgentRunner,
    accounts: &Accounts,
    req: AgentReq,
    cancel: watch::Receiver<bool>,
    timeout: Duration,
    on: &mut (dyn FnMut(&str) + Send),
) -> Result<AgentAnswer, String> {
    // Claude keeps the id it was started with; Codex reports its own
    let started_with = req.session_id.clone();
    let mut reported: Option<String> = None;
    let mut account: Option<String> = None;
    let (tx, mut rx) = mpsc::unbounded_channel::<AgentEvent>();
    let fut = agent(req, cancel, Box::new(move |ev| {
        let _ = tx.send(ev);
    }));
    tokio::pin!(fut);
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut outcome: Option<Result<String, String>> = None;
    let mut fut_done = false;
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Some(AgentEvent::Account { id, name }) => {
                    account = Some(id);
                    on(&format!("{}\n", crate::t!("account: {name}", "konto: {name}")));
                }
                Some(AgentEvent::Session { id }) => reported = Some(id),
                Some(AgentEvent::Text { text }) => on(&format!("{}\n", text.trim_end())),
                Some(AgentEvent::Tool { name }) => on(&format!("▸ {name}\n")),
                Some(AgentEvent::Usage { .. }) => {}
                Some(AgentEvent::Done { result, is_error, .. }) => {
                    outcome.get_or_insert(if is_error { Err(result) } else { Ok(result) });
                }
                Some(AgentEvent::Error { message }) => {
                    outcome.get_or_insert(Err(message));
                }
                // the sink went away with the finished run
                None => break,
            },
            r = &mut fut, if !fut_done => {
                fut_done = true;
                if let Err(e) = r {
                    outcome.get_or_insert(Err(e));
                }
            }
            // dropping the run kills the CLI
            _ = &mut deadline => return Err(crate::t!("timed out ({} s)", "przekroczono limit czasu ({} s)", timeout.as_secs())),
        }
    }
    let text = outcome.unwrap_or_else(|| Err(crate::i18n::tr("the agent ended without an answer", "agent zakończył bez odpowiedzi").into()))?;
    let session = account.and_then(|account| {
        let kind = *accounts.kinds.get(&account)?;
        let id = reported.or(started_with.filter(|_| kind == Kind::Claude))?;
        Some(NodeSession { account, kind, id })
    });
    Ok(AgentAnswer { text, session })
}

/// Pauses before each new try of an agent turn that hit a passing error, in ms.
const RETRY_DELAYS_MS: [u64; 2] = if cfg!(test) { [1, 1] } else { [5_000, 20_000] };

/// An error that may pass when the turn is tried again soon: the API overloaded or down, or the
/// network. Never a usage limit (it resets in hours), a refused session or anything else.
fn transient(err: &str) -> bool {
    let e = err.to_lowercase();
    if ["usage limit", "limit reached", "no conversation found"].iter().any(|s| e.contains(s)) {
        return false;
    }
    [
        "overloaded", "api error: 5", "api error: 429", "status code 5", "rate_limit_error", "internal server error", "service unavailable",
        "bad gateway", "gateway timeout", "econnreset", "etimedout", "econnrefused", "socket hang up", "fetch failed", "network error",
        "connection error",
    ]
    .iter()
    .any(|s| e.contains(s))
}

/// `ask_agent`, tried again after a pause (`RETRY_DELAYS_MS`) while it fails with a passing error.
/// `req` builds each try's request, so a new conversation gets a new id. Stop ends the wait.
async fn ask_retrying(
    agent: &AgentRunner,
    accounts: &Accounts,
    req: &(dyn Fn() -> AgentReq + Send + Sync),
    cancel: watch::Receiver<bool>,
    timeout: Duration,
    on: &mut (dyn FnMut(&str) + Send),
) -> Result<AgentAnswer, String> {
    let mut tries = 0;
    loop {
        let res = ask_agent(agent, accounts, req(), cancel.clone(), timeout, on).await;
        let Err(e) = &res else { return res };
        let Some(ms) = RETRY_DELAYS_MS.get(tries).copied().filter(|_| transient(e) && !*cancel.borrow()) else { return res };
        tries += 1;
        let first = e.lines().next().unwrap_or_default();
        on(&format!("{}\n", crate::t!("passing error, trying again in {} s ({}/{}): {}", "chwilowy błąd, ponawiam za {} s ({}/{}): {}", ms / 1000, tries, RETRY_DELAYS_MS.len(), first)));
        let mut c = cancel.clone();
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(ms)) => {}
            _ = async { while !*c.borrow() { if c.changed().await.is_err() { std::future::pending::<()>().await } } } => return res,
        }
    }
}

/// The session an Agent node resumes, if any: with `continue`, the latest earlier session in this run
/// on the node's account and kind; else, unless `fresh`, the node's own last session in the thread.
/// `kind`: the kind the node runs on (its account's, its own, or the default).
fn pick_session(node: &Node, kind: Kind, ran: &[(String, NodeSession)], stored: &HashMap<String, NodeSession>) -> Option<NodeSession> {
    let NodeKind::Agent { provider, r#continue, fresh, .. } = &node.kind else { return None };
    let fits = |s: &NodeSession| s.kind == kind && provider.as_ref().filter(|p| !p.is_empty()).is_none_or(|p| *p == s.account);
    if let Some((_, s)) = ran.iter().rev().find(|(_, s)| fits(s)).filter(|_| *r#continue) {
        return Some(s.clone());
    }
    if *fresh {
        return None;
    }
    stored.get(&node.id).filter(|s| fits(s)).cloned()
}

/// What `claude --resume` answers for a session it does not have.
fn session_missing(err: &str) -> bool {
    err.to_lowercase().contains("no conversation found")
}

/// A node's result with spacing evened out, hashed; none for an empty one (a silent failed check
/// such as `test -f done` says nothing about progress).
fn fingerprint(result: &str) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let words: Vec<&str> = result.split_whitespace().collect();
    if words.is_empty() {
        return None;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    words.hash(&mut h);
    Some(h.finish())
}

/// How many times a node may run in one flow: default 3, 1..=10.
fn limit_of(n: &Node) -> u32 {
    n.max_runs.unwrap_or(3).clamp(1, 10)
}

fn node_label(n: &Node) -> String {
    if let Some(name) = n.name.as_ref().filter(|s| !s.trim().is_empty()) {
        return name.clone();
    }
    match &n.kind {
        NodeKind::Command { .. } => crate::i18n::tr("Command", "Polecenie").into(),
        NodeKind::Condition { .. } => crate::i18n::tr("Condition", "Warunek").into(),
        NodeKind::Agent { .. } => "Agent".into(),
        NodeKind::Notify { .. } => crate::i18n::tr("Notification", "Powiadomienie").into(),
    }
}

fn node_summary(n: &Node) -> String {
    match &n.kind {
        NodeKind::Command { command, .. } => command.clone(),
        NodeKind::Condition { test: CondTest::ExitOk, .. } => crate::i18n::tr("previous step succeeded?", "poprzedni krok się udał?").into(),
        NodeKind::Condition { test: CondTest::OutputContains, value, .. } => {
            crate::t!("output contains \"{value}\"?", "wynik zawiera „{value}”?")
        }
        NodeKind::Condition { value, .. } => value.clone(),
        NodeKind::Agent { prompt, .. } => prompt.clone(),
        NodeKind::Notify { title, .. } => title.clone(),
    }
}

/// `message` reaches local commands only; SSH commands never get it.
async fn exec_command(
    target: &HostTarget,
    cmd: &str,
    message: Option<&str>,
    timeout: Duration,
    cancel: &mut watch::Receiver<bool>,
    sink: &mut (dyn FnMut(&str) + Send),
) -> Result<i32, String> {
    match target {
        HostTarget::Local(cwd) => run_local(cmd, cwd.as_deref(), message, timeout, cancel, sink).await,
        HostTarget::Ssh(c) => {
            tokio::select! {
                r = crate::remote::exec(c, cmd, timeout) => r.map(|o| {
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
    }
}

/// Walks the graph on one host; false when it stopped on an unhandled failure.
#[allow(clippy::too_many_arguments)]
async fn run_host(
    run_id: String,
    hi: usize,
    plan: HostPlan,
    graph: Arc<Graph>,
    run: Arc<Mutex<Run>>,
    mut cancel: watch::Receiver<bool>,
    emit: Emit,
    env: Arc<Env>,
) -> bool {
    let ctx = env.ctx.as_ref();
    let message = ctx.map(|c| c.message.as_str());
    let no_sessions = HashMap::new();
    let stored = ctx.map_or(&no_sessions, |c| &c.node_sessions);
    // what the thread sees of a node (thread runs only): `extra` adds status, text, limit or session
    let flow = |node: &Node, run_no: u32, kind: &str, extra: Value| {
        let Some(c) = ctx else { return };
        let mut p = json!({"runId": run_id, "chatId": c.chat_id, "nodeId": node.id, "name": node_label(node), "runNo": run_no, "kind": kind});
        if let (Some(p), Value::Object(extra)) = (p.as_object_mut(), extra) {
            p.extend(extra);
        }
        emit("flow-event", p);
    };
    // the last Agent answer, and the output of the last node that ran (or the reason it stopped)
    let mut last_answer: Option<String> = None;
    let mut last_out = String::new();
    // the message's files went to an Agent node already
    let mut files_sent = false;
    // sessions of the Agent nodes that ran here, oldest first
    let mut ran: Vec<(String, NodeSession)> = Vec::new();
    let order = graph.order();
    let mut slot = vec![0usize; graph.nodes.len()];
    for (si, ni) in order.iter().enumerate() {
        slot[*ni] = si;
    }
    // how often each node ran, and the StepRun of its latest run
    let mut runs = vec![0u32; graph.nodes.len()];
    let mut latest = slot.clone();
    let mut visits = 0u32;
    // a fingerprint of each node's last result, for `no progress` (see `same_result`)
    let mut results: Vec<Option<u64>> = vec![None; graph.nodes.len()];
    // a node can repeat when it has a limit or an edge leads back to it
    let repeats = |ni: usize| {
        graph.nodes[ni].max_runs.is_some()
            || graph.edges.iter().any(|e| graph.index(&e.to) == Some(ni) && graph.index(&e.from).is_some_and(|f| slot[f] >= slot[ni]))
    };
    let mut host_ok = true;
    // (succeeded, output) of the last node that ran
    let mut last: Option<(bool, String)> = None;
    let mut cur = graph.next("trigger", None);
    while let Some(ni) = cur {
        if *cancel.borrow() {
            break;
        }
        let node = &graph.nodes[ni];
        let limit = limit_of(node);
        // writes `msg` to the node's latest StepRun and sets its status
        let mark = |si: usize, status: &str, msg: String| {
            upd(&run, |r| {
                let s = &mut r.hosts[hi].steps[si];
                append_output(&mut s.output, &format!("{msg}\n"));
                s.status = status.into();
            });
            emit(
                "automation-progress",
                json!({"run_id": run_id, "host": plan.label, "host_index": hi, "step_index": si, "node_id": node.id, "status": status, "chunk": null}),
            );
        };
        // an entry of its own for a visit that did not run the node
        let record = |status: &str, msg: String| {
            let mut idx = 0;
            upd(&run, |r| {
                let mut s = r.hosts[hi].steps[slot[ni]].clone();
                s.status = status.into();
                s.exit_code = None;
                s.output = format!("{msg}\n");
                s.duration_ms = 0;
                s.branch = None;
                s.run_no = Some(runs[ni] + 1);
                r.hosts[hi].steps.push(s);
                idx = r.hosts[hi].steps.len() - 1;
            });
            emit(
                "automation-progress",
                json!({"run_id": run_id, "host": plan.label, "host_index": hi, "step_index": idx, "node_id": node.id, "status": status, "chunk": null}),
            );
            flow(node, runs[ni] + 1, "stage", json!({"status": status, "limit": limit, "text": msg}));
        };
        visits += 1;
        if visits > MAX_VISITS {
            last_out = crate::t!("stopped: more than {MAX_VISITS} steps ran in this flow", "zatrzymano: w tym przepływie wykonało się ponad {MAX_VISITS} kroków");
            record("failed", last_out.clone());
            host_ok = false;
            break;
        }
        if runs[ni] >= limit {
            let (name, n) = (node_label(node), runs[ni]);
            last_out = crate::t!("{name} ran {n} times, its limit", "{name} wykonał się {n} razy, to jego limit");
            if let Some(f) = graph.next(&node.id, Some(Branch::Fail)) {
                record("skipped", last_out.clone());
                cur = Some(f);
            } else {
                record("failed", last_out.clone());
                host_ok = false;
                break;
            }
            continue;
        }
        runs[ni] += 1;
        let si = if runs[ni] == 1 {
            if repeats(ni) {
                upd(&run, |r| r.hosts[hi].steps[slot[ni]].run_no = Some(1));
            }
            slot[ni]
        } else {
            let mut idx = 0;
            upd(&run, |r| {
                let mut s = r.hosts[hi].steps[slot[ni]].clone();
                s.status = "running".into();
                s.exit_code = None;
                s.output = String::new();
                s.duration_ms = 0;
                s.branch = None;
                s.run_no = Some(runs[ni]);
                r.hosts[hi].steps.push(s);
                idx = r.hosts[hi].steps.len() - 1;
            });
            idx
        };
        latest[ni] = si;
        let progress = |status: &str, chunk: Option<&str>| {
            emit(
                "automation-progress",
                json!({"run_id": run_id, "host": plan.label, "host_index": hi, "step_index": si, "node_id": node.id, "status": status, "chunk": chunk}),
            );
        };
        let fail = |msg: String| mark(si, "failed", msg);
        upd(&run, |r| r.hosts[hi].steps[si].status = "running".into());
        progress("running", None);
        let run_no = runs[ni];
        let stage = |status: &str, text: Option<&str>| flow(node, run_no, "stage", json!({"status": status, "limit": limit, "text": text}));
        // a node that ended because the user pressed Stop shows as cancelled, not failed
        let end = |status: &'static str, cancel: &watch::Receiver<bool>| if status == "failed" && *cancel.borrow() { "cancelled" } else { status };
        stage("running", None);
        let start = Instant::now();
        // what this run gives `same_result`: an Agent answer, or the output of a failed Command
        let mut result: Option<String> = None;
        match &node.kind {
            NodeKind::Command { command, continue_on_error, timeout_secs } => {
                let timeout = Duration::from_secs(timeout_secs.unwrap_or(DEFAULT_STEP_TIMEOUT));
                let mut sink = |chunk: &str| {
                    upd(&run, |r| append_output(&mut r.hosts[hi].steps[si].output, chunk));
                    progress("running", Some(chunk));
                };
                let res = exec_command(&plan.target, command, message, timeout, &mut cancel, &mut sink).await;
                let ms = start.elapsed().as_millis() as u64;
                let (code, ok) = match res {
                    Ok(c) => (Some(c), c == 0),
                    Err(e) => {
                        upd(&run, |r| append_output(&mut r.hosts[hi].steps[si].output, &format!("{e}\n")));
                        (None, false)
                    }
                };
                let status = if ok { "ok" } else { "failed" };
                let mut output = String::new();
                upd(&run, |r| {
                    let s = &mut r.hosts[hi].steps[si];
                    s.exit_code = code;
                    s.duration_ms = ms;
                    s.status = status.into();
                    output = s.output.clone();
                });
                progress(status, None);
                flow(node, run_no, "step", json!({"status": status, "text": output}));
                stage(end(status, &cancel), None);
                last_out = output.clone();
                if !ok {
                    result = Some(output.clone());
                }
                last = Some((ok, output));
                cur = if ok {
                    graph.next(&node.id, None)
                } else if let Some(f) = graph.next(&node.id, Some(Branch::Fail)) {
                    Some(f)
                } else if *continue_on_error {
                    graph.next(&node.id, None)
                } else {
                    host_ok = false;
                    None
                };
            }
            NodeKind::Condition { test, value, provider, agent_kind } => {
                let mut answer = String::new();
                let yes = match test {
                    CondTest::ExitOk => last.as_ref().is_none_or(|l| l.0),
                    CondTest::OutputContains => last.as_ref().is_some_and(|l| l.1.contains(value.as_str())),
                    CondTest::Agent => {
                        let prev = prev_output(&last);
                        let (provider_id, kind) = (provider.clone().filter(|p| !p.is_empty()).or_else(|| ctx.and_then(|c| c.provider_id.clone())), agent_kind.or(ctx.and_then(|c| c.kind)));
                        let claude = provider_id.as_ref().and_then(|p| env.accounts.kinds.get(p).copied()).or(kind).unwrap_or(env.accounts.default_kind) == Kind::Claude;
                        // in a thread, the thread's account and kind stand in for none; still read-only, never resumed
                        let req = || AgentReq {
                            provider_id: provider_id.clone(),
                            kind,
                            prompt: condition_prompt(&value.replace(PREV_OUTPUT, &prev), &prev),
                            // a yes/no judgement needs no large model
                            model: claude.then(|| CONDITION_MODEL.into()),
                            cwd: agent_cwd(&plan.target),
                            permission_mode: Some("plan".into()),
                            session_id: None,
                            resume: false, system: None, skills: false, mcp: vec![], files: vec![], board: None, allow: vec![], team_role: None, no_cards: false,
                            schema: Some(VERDICT_SCHEMA.into()),
                            restricted: true,
                            fallback_model: claude.then(|| CONDITION_FALLBACK.into()),
                        };
                        let mut sink = |chunk: &str| {
                            upd(&run, |r| append_output(&mut r.hosts[hi].steps[si].output, chunk));
                            progress("running", Some(chunk));
                        };
                        let timeout = Duration::from_secs(DEFAULT_STEP_TIMEOUT);
                        let res = ask_retrying(&env.agent, &env.accounts, &req, cancel.clone(), timeout, &mut sink).await;
                        let err = match res.map(|a| (verdict(&a.text), a.text)) {
                            Ok((Some((y, reason)), a)) => {
                                answer = a;
                                // a structured verdict streams no text: its reason shows instead
                                if let Some(r) = reason.filter(|r| !r.trim().is_empty()) {
                                    sink(&format!("{}\n", r.trim()));
                                }
                                Ok(y)
                            }
                            Ok((None, a)) => Err(crate::t!("the agent did not answer yes or no: {a}", "agent nie odpowiedział tak ani nie: {a}")),
                            Err(e) => Err(e),
                        };
                        match err {
                            Ok(y) => y,
                            Err(e) => {
                                fail(e.clone());
                                flow(node, run_no, "step", json!({"status": "failed", "text": e}));
                                stage(end("failed", &cancel), None);
                                last_out = e;
                                host_ok = false;
                                break;
                            }
                        }
                    }
                };
                let (branch, word) = if yes { (Branch::Yes, crate::i18n::tr("yes", "tak")) } else { (Branch::No, crate::i18n::tr("no", "nie")) };
                let mut output = String::new();
                upd(&run, |r| {
                    let s = &mut r.hosts[hi].steps[si];
                    s.status = "ok".into();
                    s.output = if answer.is_empty() { word.into() } else { format!("{}{word}", s.output) };
                    s.branch = Some(if yes { "yes" } else { "no" }.into());
                    s.duration_ms = start.elapsed().as_millis() as u64;
                    output = s.output.clone();
                });
                progress("ok", None);
                flow(node, run_no, "step", json!({"status": "ok", "text": output}));
                stage("ok", None);
                last_out = output;
                cur = graph.next(&node.id, Some(branch));
            }
            NodeKind::Notify { title, body } => {
                let prev = prev_output(&last);
                let (title, body) = (title.replace(PREV_OUTPUT, &prev), body.replace(PREV_OUTPUT, &prev));
                emit("automation-notify", json!({"run_id": run_id, "host": plan.label, "title": title, "body": body}));
                let output = if body.is_empty() { title.clone() } else { format!("{title}\n{body}") };
                upd(&run, |r| {
                    let s = &mut r.hosts[hi].steps[si];
                    s.status = "ok".into();
                    s.output = output.clone();
                    s.duration_ms = start.elapsed().as_millis() as u64;
                });
                progress("ok", None);
                stage("ok", None);
                last_out = output;
                cur = graph.next(&node.id, None);
            }
            NodeKind::Agent { prompt, model, permission, timeout_secs, provider, agent_kind, .. } => {
                let accounts = &env.accounts;
                // in a thread, the thread's account, kind and model stand in for a node's missing ones
                let provider = provider.clone().filter(|p| !p.is_empty()).or_else(|| ctx.and_then(|c| c.provider_id.clone()));
                let agent_kind = agent_kind.or(ctx.and_then(|c| c.kind));
                let model = match ctx {
                    Some(c) if model.trim().is_empty() => c.model.clone(),
                    _ => Some(model.clone()),
                };
                let kind = provider.as_ref().filter(|p| !p.is_empty()).and_then(|p| accounts.kinds.get(p).copied()).or(agent_kind).unwrap_or(accounts.default_kind);
                // a session whose account is gone is dropped
                let picked = pick_session(node, kind, &ran, stored).filter(|s| accounts.kinds.contains_key(&s.account));
                let prompt = prompt.replace(PREV_OUTPUT, &prev_output(&last));
                // resuming pins the session's account; a new conversation gets its id here, so it can be resumed later
                let req = |s: Option<&NodeSession>| {
                    let mut r = AgentReq {
                        provider_id: s.map(|s| s.account.clone()).or_else(|| provider.clone()),
                        kind: agent_kind,
                        prompt: prompt.clone(),
                        model: model.clone(),
                        cwd: agent_cwd(&plan.target),
                        permission_mode: Some(permission.clone()),
                        session_id: Some(s.map_or_else(|| uuid::Uuid::new_v4().to_string(), |s| s.id.clone())),
                        resume: s.is_some(),
                        system: None, skills: false, mcp: vec![], files: vec![], board: None, allow: vec![], team_role: None, no_cards: false, schema: None, restricted: false, fallback_model: None,
                    };
                    // a thread's turn: the agent's mode, approvals, board server and prompt; no cards
                    if let Some(c) = ctx {
                        r.cwd = Some(c.cwd.clone());
                        r.permission_mode = Some(c.mode.clone());
                        r.system = c.system.clone();
                        r.skills = c.skills;
                        r.mcp = c.mcp.clone();
                        r.files = if files_sent { vec![] } else { c.files.clone() };
                        r.board = Some(crate::board_mcp::BoardRun {
                            agent_id: c.agent_id.clone(),
                            chat_id: c.chat_id.clone(),
                            agent_name: c.agent_name.clone(),
                            cwd: Some(c.cwd.clone()),
                            team: None,
                            group: false,
                            claude: false,
                        });
                        r.allow = c.allow.clone();
                        r.no_cards = true;
                    }
                    r
                };
                let mut sink = |chunk: &str| {
                    upd(&run, |r| append_output(&mut r.hosts[hi].steps[si].output, chunk));
                    progress("running", Some(chunk));
                };
                let timeout = Duration::from_secs(timeout_secs.unwrap_or(DEFAULT_STEP_TIMEOUT));
                let mut res = ask_retrying(&env.agent, accounts, &|| req(picked.as_ref()), cancel.clone(), timeout, &mut sink).await;
                if picked.is_some() && res.as_ref().is_err_and(|e| session_missing(e)) {
                    sink(&format!("{}\n", crate::i18n::tr("the conversation is gone; starting a new one", "tej rozmowy już nie ma; zaczynam nową")));
                    res = ask_retrying(&env.agent, accounts, &|| req(None), cancel.clone(), timeout, &mut sink).await;
                }
                files_sent = true;
                let res = res.map(|a| {
                    if let Some(s) = a.session {
                        flow(node, run_no, "session", json!({"session": s}));
                        ran.push((node.id.clone(), s.clone()));
                        upd(&run, |r| r.sessions.push((node.id.clone(), s)));
                    }
                    a.text
                });
                let ok = res.is_ok();
                let status = if ok { "ok" } else { "failed" };
                upd(&run, |r| {
                    let s = &mut r.hosts[hi].steps[si];
                    if let Err(e) = &res {
                        append_output(&mut s.output, &format!("{e}\n"));
                    }
                    s.duration_ms = start.elapsed().as_millis() as u64;
                    s.status = status.into();
                });
                progress(status, None);
                match &res {
                    Ok(text) => {
                        flow(node, run_no, "answer", json!({"text": text}));
                        stage(status, None);
                        last_answer = Some(text.clone());
                        result = Some(text.clone());
                    }
                    Err(e) => stage(end(status, &cancel), Some(e)),
                }
                let text = res.unwrap_or_else(|e| e);
                last_out = text.clone();
                last = Some((ok, text));
                cur = if ok {
                    graph.next(&node.id, None)
                } else if let Some(f) = graph.next(&node.id, Some(Branch::Fail)) {
                    Some(f)
                } else {
                    host_ok = false;
                    None
                };
            }
        }
        // the same answer, or the same failure, as this node's previous run: the loop goes nowhere
        if let Some(fp) = result.as_deref().and_then(fingerprint) {
            if results[ni] == Some(fp) && !*cancel.borrow() {
                let name = node_label(node);
                last_out = crate::t!(
                    "stopped: no progress, {name} gave the same result as on its previous run",
                    "zatrzymano: brak postępu, {name} dał ten sam wynik co poprzednio"
                );
                mark(si, "failed", last_out.clone());
                stage("failed", Some(&last_out));
                host_ok = false;
                break;
            }
            results[ni] = Some(fp);
        }
    }
    // everything not reached is skipped
    let last_out = last_out.trim_end().to_string();
    let reply = if host_ok { last_answer.unwrap_or(last_out) } else { last_out };
    upd(&run, |r| {
        for s in r.hosts[hi].steps.iter_mut().filter(|s| s.status == "pending") {
            s.status = "skipped".into();
        }
        r.reply = Some(reply);
    });
    host_ok
}

/// Runs all hosts in parallel; returns the final status.
async fn execute(
    run: Arc<Mutex<Run>>,
    plans: Vec<HostPlan>,
    graph: Arc<Graph>,
    cancel: watch::Receiver<bool>,
    emit: Emit,
    env: Arc<Env>,
) -> String {
    let run_id = run.lock().map(|r| r.id.clone()).unwrap_or_default();
    let tasks = plans.into_iter().enumerate().map(|(hi, p)| {
        run_host(run_id.clone(), hi, p, graph.clone(), run.clone(), cancel.clone(), emit.clone(), env.clone())
    });
    let results = join_all(tasks).await;
    let status = if *cancel.borrow() {
        "cancelled"
    } else if results.iter().all(|ok| *ok) {
        "ok"
    } else {
        "failed"
    };
    let mut reply = None;
    upd(&run, |r| {
        r.status = status.into();
        r.finished = Some(now_ts());
        reply = r.reply.clone();
    });
    if let Some(c) = &env.ctx {
        let text = reply.filter(|_| status != "cancelled");
        emit(
            "flow-event",
            json!({"runId": run_id, "chatId": c.chat_id, "nodeId": null, "name": null, "runNo": null, "kind": "done", "status": status, "text": text}),
        );
    }
    status.to_string()
}

/// Fills `{{name}}` params into everything a node runs or compares. `message` is reserved on every
/// run: a param of that name is dropped. `message` (a run from a thread) fills `{{message}}`; outside
/// a thread it is empty. Commands keep `{{message}}` as written: they read the message from
/// `OPENTERM_MESSAGE`, so neither the user's text nor a param ever becomes shell code.
fn fill_graph(auto: &Automation, params: &HashMap<String, String>, message: Option<&str>) -> Graph {
    let mut params = params.clone();
    params.remove("message");
    let text = |s: &str| substitute(s, &params).replace(MESSAGE, message.unwrap_or_default());
    let nodes = auto
        .nodes
        .iter()
        .cloned()
        .map(|mut n| {
            match &mut n.kind {
                NodeKind::Command { command, .. } => *command = substitute(command, &params),
                NodeKind::Condition { value, .. } => *value = text(value),
                NodeKind::Agent { prompt, .. } => *prompt = text(prompt),
                NodeKind::Notify { title, body } => {
                    *title = text(title);
                    *body = text(body);
                }
            }
            n
        })
        .collect();
    Graph { nodes, edges: auto.edges.clone() }
}

/// The one host of a run from a thread: Local, in the agent's workspace.
fn thread_plan(ctx: &FlowCtx) -> HostPlan {
    HostPlan { label: "Lokalnie".into(), target: HostTarget::Local(Some(ctx.cwd.clone())) }
}

/// Whether a new run of `automation_id` must wait for one already going.
fn already_running(l: &HashMap<String, Live>, automation_id: &str, test: bool, chat: bool) -> bool {
    !chat && l.values().any(|x| x.automation_id == automation_id && x.test == test && !x.chat)
}

/// Ids of the live runs started from a thread.
fn chat_runs(l: &HashMap<String, Live>) -> Vec<String> {
    l.iter().filter(|(_, x)| x.chat).map(|(id, _)| id.clone()).collect()
}

fn start_run(app: &AppHandle, auto: &Automation, trigger: &str, params: &HashMap<String, String>) -> Result<String, String> {
    launch(app, auto, trigger, params, None, None).map(|(id, _)| id)
}

/// Starts a run in the background. `test`: run id for an editor test run (no history, no finished event).
/// `ctx`: the thread a run was started from.
fn launch(
    app: &AppHandle,
    auto: &Automation,
    trigger: &str,
    params: &HashMap<String, String>,
    test: Option<String>,
    ctx: Option<FlowCtx>,
) -> Result<(String, tauri::async_runtime::JoinHandle<Run>), String> {
    let auto = migrate(auto.clone());
    let graph = fill_graph(&auto, params, ctx.as_ref().map(|c| c.message.as_str()));
    if graph.next("trigger", None).is_none() {
        return Err(crate::i18n::tr("no step is connected to the trigger", "żaden krok nie jest połączony z wyzwalaczem").into());
    }
    {
        let l = live().lock().map_err(|e| e.to_string())?;
        if already_running(&l, &auto.id, test.is_some(), trigger == "chat") {
            return Err(crate::i18n::tr("this automation is already running", "ta automatyzacja już działa").into());
        }
    }
    let plans: Vec<HostPlan> = match (&ctx, &auto.target) {
        (Some(c), _) => vec![thread_plan(c)],
        (None, Target::Local { cwd }) => vec![HostPlan { label: "Lokalnie".into(), target: HostTarget::Local(cwd.clone()) }],
        (None, Target::Ssh { conns }) => {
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
    let graph = Arc::new(graph);
    let is_test = test.is_some();
    let run_id = test.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let multi = plans.len() > 1;
    let run = Arc::new(Mutex::new(new_run(&run_id, &auto, trigger, &plans, &graph)));
    let (tx, rx) = watch::channel(false);
    live()
        .lock()
        .map_err(|e| e.to_string())?
        .insert(run_id.clone(), Live { cancel: tx, run: run.clone(), automation_id: auto.id.clone(), test: is_test, chat: trigger == "chat" });
    let a = app.clone();
    let name = auto.name.clone();
    let emit: Emit = Arc::new(move |ev, payload| {
        if ev == "automation-notify" {
            notify(&a, &name, &payload, multi);
        } else {
            let _ = a.emit(ev, payload);
        }
    });
    let a2 = app.clone();
    let agent: AgentRunner = Arc::new(move |req, cancel, mut sink| {
        let app = a2.clone();
        Box::pin(async move { crate::providers::run_turn(&app, req, cancel, &mut *sink).await })
    });
    let (kinds, default_kind) = crate::providers::account_kinds(app);
    let env = Arc::new(Env { agent, accounts: Accounts { kinds, default_kind }, ctx });
    let app2 = app.clone();
    let name = auto.name.clone();
    let id2 = run_id.clone();
    let trigger = trigger.to_string();
    let handle = tauri::async_runtime::spawn(async move {
        let status = execute(run.clone(), plans, graph, rx, emit.clone(), env).await;
        let snapshot = run.lock().map(|r| r.clone()).unwrap_or_else(|e| e.into_inner().clone());
        if !is_test {
            push_history(&app2, snapshot.clone());
        }
        if let Ok(mut l) = live().lock() {
            l.remove(&id2);
        }
        if !is_test {
            emit("automation-finished", json!({"run_id": id2, "status": status, "automation_name": name, "trigger": trigger}));
        }
        snapshot
    });
    Ok((run_id, handle))
}

/// System notification from a notify step; the host is added when the run has several.
fn notify(app: &AppHandle, automation: &str, payload: &Value, multi: bool) {
    use tauri_plugin_notification::NotificationExt;
    let text = |k: &str| payload[k].as_str().unwrap_or_default().to_string();
    let mut title = text("title");
    if title.trim().is_empty() {
        title = automation.to_string();
    }
    if multi {
        title = format!("{title} · {}", text("host"));
    }
    let _ = app.notification().builder().title(title).body(text("body")).show();
}

/// Only `node_id` and what it needs: a one-step graph started from the trigger.
fn single_node(mut auto: Automation, node_id: &str) -> Result<Automation, String> {
    auto = migrate(auto);
    auto.nodes.retain(|n| n.id == node_id);
    if auto.nodes.is_empty() {
        return Err(crate::i18n::tr("this step no longer exists", "ten krok już nie istnieje").into());
    }
    auto.edges = vec![Edge { from: "trigger".into(), to: node_id.into(), branch: None }];
    Ok(auto)
}

fn new_run(run_id: &str, auto: &Automation, trigger: &str, plans: &[HostPlan], graph: &Graph) -> Run {
    let order = graph.order();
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
                steps: order
                    .iter()
                    .map(|&i| {
                        let n = &graph.nodes[i];
                        StepRun {
                            node_id: Some(n.id.clone()),
                            name: node_label(n),
                            command: node_summary(n),
                            status: "pending".into(),
                            exit_code: None,
                            output: String::new(),
                            duration_ms: 0,
                            branch: None,
                            run_no: None,
                        }
                    })
                    .collect(),
            })
            .collect(),
        sessions: vec![],
        reply: None,
    }
}

fn all_runs(app: &AppHandle, limit: usize) -> Vec<Run> {
    let mut out: Vec<Run> = live()
        .lock()
        .map(|l| l.values().filter(|x| !x.test).filter_map(|x| x.run.lock().ok().map(|r| r.clone())).collect())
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

/// Runs a flow as an agent's turn in its thread: Local in the agent's workspace, with the thread's
/// mode, approvals and prompt (`ctx`). Progress reaches the page as `flow-event`s; the run also goes
/// to the history. Never waits for, nor holds up, other runs of the same automation.
#[tauri::command]
pub fn automation_run_thread(app: AppHandle, id: String, ctx: FlowCtx) -> Result<String, String> {
    let auto = load_automations(&app).into_iter().find(|a| a.id == id).ok_or(crate::i18n::tr("automation not found", "nie znaleziono automatyzacji"))?;
    launch(&app, &auto, "chat", &HashMap::new(), None, Some(ctx)).map(|(id, _)| id)
}

/// Stops every run started from a thread. The page calls it once when it loads: a reload loses the
/// run ids, so those runs could not be stopped, and their approvals would ask for a run shown as stopped.
#[tauri::command]
pub fn automation_reset_chat_runs() -> Result<(), String> {
    let l = live().lock().map_err(|e| e.to_string())?;
    for id in chat_runs(&l) {
        if let Some(x) = l.get(&id) {
            let _ = x.cancel.send(true);
        }
    }
    Ok(())
}

/// Editor test run of an unsaved draft (whole flow, or one step); resolves when it ends.
#[tauri::command]
pub async fn automation_test(
    app: AppHandle,
    draft: Automation,
    node_id: Option<String>,
    params: Option<HashMap<String, String>>,
    run_id: String,
) -> Result<Run, String> {
    let auto = match node_id {
        Some(id) => single_node(draft, &id)?,
        None => draft,
    };
    let (_, handle) = launch(&app, &auto, "test", &params.unwrap_or_default(), Some(run_id), None)?;
    handle.await.map_err(|e| e.to_string())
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

    fn auto_with(steps: Vec<Step>, nodes: Vec<Node>, edges: Vec<Edge>) -> Automation {
        Automation {
            id: "a".into(),
            name: "t".into(),
            description: None,
            steps,
            nodes,
            edges,
            notes: vec![],
            drawings: vec![],
            target: Target::Local { cwd: None },
            schedule: None,
            enabled: false,
            params: None,
        }
    }

    /// Stand-in for the CLI: answers YES when the prompt mentions "hello", echoes other prompts.
    fn fake_agent() -> AgentRunner {
        Arc::new(|req: AgentReq, _cancel, mut sink: AgentSink| {
            Box::pin(async move {
                sink(AgentEvent::Account { id: "p1".into(), name: "Test".into() });
                sink(AgentEvent::Session { id: "s1".into() });
                let result = if req.prompt.contains("YES or NO") {
                    if req.prompt.contains("hello") { "YES" } else { "No." }.to_string()
                } else {
                    format!("got: {}", req.prompt)
                };
                sink(AgentEvent::Text { text: result.clone() });
                sink(AgentEvent::Done { result, is_error: false, cost_usd: 0.0, duration_ms: 1 });
                Ok(())
            })
        })
    }

    async fn run_auto(auto: Automation) -> Run {
        run_with(&auto, &HashMap::new(), None, fake_agent()).await
    }

    /// `ctx`: a run from a thread, with its message and stored sessions.
    async fn run_with(auto: &Automation, params: &HashMap<String, String>, ctx: Option<FlowCtx>, agent: AgentRunner) -> Run {
        run_events(auto, params, ctx, agent).await.0
    }

    /// The run, and every `flow-event` payload it emitted.
    async fn run_events(auto: &Automation, params: &HashMap<String, String>, ctx: Option<FlowCtx>, agent: AgentRunner) -> (Run, Vec<Value>) {
        run_events_on(auto, params, ctx, agent, watch::channel(false).1).await
    }

    /// `run_events` with the run's stop switch given by the caller.
    async fn run_events_on(
        auto: &Automation,
        params: &HashMap<String, String>,
        ctx: Option<FlowCtx>,
        agent: AgentRunner,
        rx: watch::Receiver<bool>,
    ) -> (Run, Vec<Value>) {
        let auto = migrate(auto.clone());
        let graph = Arc::new(fill_graph(&auto, params, ctx.as_ref().map(|c| c.message.as_str())));
        let plans = vec![match &ctx {
            Some(c) => thread_plan(c),
            None => HostPlan { label: "Lokalnie".into(), target: HostTarget::Local(None) },
        }];
        let run = Arc::new(Mutex::new(new_run("r", &auto, "manual", &plans, &graph)));
        let events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let events2 = events.clone();
        let emit: Emit = Arc::new(move |ev, p| {
            if ev == "flow-event" {
                events2.lock().unwrap().push(p);
            }
        });
        execute(run.clone(), plans, graph, rx, emit, Arc::new(Env { agent, accounts: accounts(), ctx })).await;
        let r = run.lock().unwrap().clone();
        let ev = events.lock().unwrap().clone();
        (r, ev)
    }

    /// v1 step list, run through the migration.
    async fn run_local_auto(steps: Vec<Step>) -> Run {
        run_auto(auto_with(steps, vec![], vec![])).await
    }

    fn cmd(id: &str, c: &str) -> Node {
        Node { id: id.into(), name: None, x: 0.0, y: 0.0, max_runs: None, kind: NodeKind::Command { command: c.into(), continue_on_error: false, timeout_secs: None } }
    }

    fn cond(id: &str, test: CondTest, value: &str) -> Node {
        Node { id: id.into(), name: None, x: 0.0, y: 0.0, max_runs: None, kind: NodeKind::Condition { test, value: value.into(), provider: None, agent_kind: None } }
    }

    fn edge(from: &str, to: &str, branch: Option<Branch>) -> Edge {
        Edge { from: from.into(), to: to.into(), branch }
    }

    fn status_of<'a>(r: &'a Run, id: &str) -> &'a StepRun {
        r.hosts[0].steps.iter().find(|s| s.node_id.as_deref() == Some(id)).unwrap()
    }

    #[test]
    fn migrates_steps_to_a_chain() {
        let a = migrate(auto_with(vec![step("echo a", false), step("echo b", true)], vec![], vec![]));
        assert!(a.steps.is_empty());
        assert_eq!(a.nodes.len(), 2);
        assert_eq!(a.edges.len(), 2);
        assert_eq!((a.edges[0].from.as_str(), a.edges[0].to.as_str()), ("trigger", "n1"));
        assert_eq!((a.edges[1].from.as_str(), a.edges[1].to.as_str()), ("n1", "n2"));
        assert!(matches!(&a.nodes[1].kind, NodeKind::Command { continue_on_error: true, .. }));
        assert!(a.nodes[1].x > a.nodes[0].x);
        // a v1 file parses and re-serializes as v2
        let v1 = r#"[{"id":"x","name":"n","steps":[{"command":"ls","continue_on_error":false}],"target":{"kind":"local"},"enabled":false}]"#;
        let list: Vec<Automation> = serde_json::from_str(v1).unwrap();
        let v2 = serde_json::to_string(&migrate(list[0].clone())).unwrap();
        assert!(v2.contains(r#""kind":"command""#) && !v2.contains("steps"));
        let back: Automation = serde_json::from_str(&v2).unwrap();
        assert_eq!(back.nodes.len(), 1);
    }

    #[test]
    fn parses_what_the_editor_saves() {
        // payload captured from the canvas editor
        let json = r#"[{"id":"a1","name":"n","target":{"kind":"local"},"schedule":{"kind":"daily","time":"03:00"},"enabled":true,
            "nodes":[{"id":"n1","name":"Usage","x":340,"y":3,"kind":"command","command":"docker system df","continue_on_error":true},
                     {"id":"c","x":1020,"y":6.5,"kind":"condition","test":"exit_ok","value":""},
                     {"id":"y","x":1360,"y":-57,"kind":"command","command":"echo yes","continue_on_error":false}],
            "edges":[{"from":"trigger","to":"n1"},{"from":"n1","to":"c"},{"from":"c","to":"y","branch":"yes"}],
            "drawings":[{"id":"d1","kind":"pen","x":10,"y":20,"w":30,"h":5,"points":[[0,0],[30,5]]},{"id":"d2","kind":"text","x":0,"y":0,"w":160,"h":32,"text":"hi"}]}]"#;
        let list: Vec<Automation> = serde_json::from_str(json).unwrap();
        // drawings survive a save untouched
        let back = serde_json::to_value(&list[0]).unwrap();
        assert_eq!(back["drawings"][0]["points"][1][0], 30);
        assert_eq!(back["drawings"][1]["text"], "hi");
        let g = fill_graph(&list[0], &HashMap::new(), None);
        assert_eq!(g.next("trigger", None), Some(0));
        assert_eq!(g.next("c", Some(Branch::Yes)), Some(2));
        assert_eq!(g.next("c", Some(Branch::No)), None);
    }

    #[tokio::test]
    async fn condition_takes_a_branch() {
        let nodes = vec![cmd("a", "echo hello"), cond("c", CondTest::OutputContains, "hell"), cmd("y", "echo yes"), cmd("n", "echo no")];
        let edges = vec![edge("trigger", "a", None), edge("a", "c", None), edge("c", "y", Some(Branch::Yes)), edge("c", "n", Some(Branch::No))];
        let r = run_auto(auto_with(vec![], nodes, edges)).await;
        assert_eq!(status_of(&r, "c").branch.as_deref(), Some("yes"));
        assert_eq!(status_of(&r, "y").status, "ok");
        assert_eq!(status_of(&r, "n").status, "skipped");
        assert_eq!(r.status, "ok");
    }

    #[tokio::test]
    async fn notify_sends_and_continues() {
        let note = Node { id: "m".into(), name: None, x: 0.0, y: 0.0, max_runs: None, kind: NodeKind::Notify { title: "Done".into(), body: "all good".into() } };
        let nodes = vec![cmd("a", "false"), note, cond("c", CondTest::ExitOk, ""), cmd("y", "echo yes"), cmd("n", "echo no")];
        let edges = vec![
            edge("trigger", "a", None),
            edge("a", "m", Some(Branch::Fail)),
            edge("m", "c", None),
            edge("c", "y", Some(Branch::Yes)),
            edge("c", "n", Some(Branch::No)),
        ];
        let auto = migrate(auto_with(vec![], nodes, edges));
        let graph = Arc::new(fill_graph(&auto, &HashMap::new(), None));
        let plans = vec![HostPlan { label: "Lokalnie".into(), target: HostTarget::Local(None) }];
        let run = Arc::new(Mutex::new(new_run("r", &auto, "manual", &plans, &graph)));
        let (_tx, rx) = watch::channel(false);
        let sent = Arc::new(Mutex::new(Vec::<Value>::new()));
        let sent2 = sent.clone();
        let emit: Emit = Arc::new(move |ev, p| {
            if ev == "automation-notify" {
                sent2.lock().unwrap().push(p);
            }
        });
        execute(run.clone(), plans, graph, rx, emit, Arc::new(Env { agent: fake_agent(), accounts: accounts(), ctx: None })).await;
        let r = run.lock().unwrap().clone();
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["title"], "Done");
        assert_eq!(status_of(&r, "m").status, "ok");
        // the condition still reads the failed command, not the notification
        assert_eq!(status_of(&r, "n").status, "ok");
        assert_eq!(status_of(&r, "y").status, "skipped");
    }

    fn agent(id: &str, prompt: &str) -> Node {
        Node {
            id: id.into(),
            name: None,
            x: 0.0,
            y: 0.0,
            max_runs: None,
            kind: NodeKind::Agent {
                prompt: prompt.into(),
                model: String::new(),
                permission: "acceptEdits".into(),
                timeout_secs: None,
                provider: None,
                agent_kind: None,
                r#continue: false,
                fresh: false,
            },
        }
    }

    #[tokio::test]
    async fn agent_reads_the_previous_output() {
        let nodes = vec![cmd("a", "echo hello"), agent("g", "Summarize: {{prev.output}}")];
        let edges = vec![edge("trigger", "a", None), edge("a", "g", None)];
        let r = run_auto(auto_with(vec![], nodes, edges)).await;
        let g = status_of(&r, "g");
        assert_eq!(g.status, "ok");
        assert!(g.output.contains("got: Summarize: hello"), "{}", g.output);
    }

    #[tokio::test]
    async fn agent_condition_takes_a_branch() {
        let ask = |id: &str| Node {
            id: id.into(),
            name: None,
            x: 0.0,
            y: 0.0,
            max_runs: None,
            kind: NodeKind::Condition { test: CondTest::Agent, value: "Did it greet?".into(), provider: None, agent_kind: None },
        };
        for (echo, taken, skipped) in [("echo hello", "y", "n"), ("echo bye", "n", "y")] {
            let nodes = vec![cmd("a", echo), ask("c"), cmd("y", "echo yes"), cmd("n", "echo no")];
            let edges = vec![edge("trigger", "a", None), edge("a", "c", None), edge("c", "y", Some(Branch::Yes)), edge("c", "n", Some(Branch::No))];
            let r = run_auto(auto_with(vec![], nodes, edges)).await;
            assert_eq!(status_of(&r, taken).status, "ok", "{echo}");
            assert_eq!(status_of(&r, skipped).status, "skipped", "{echo}");
        }
    }

    #[test]
    fn reads_yes_or_no() {
        assert_eq!(yes_no("YES"), Some(true));
        assert_eq!(yes_no("No."), Some(false));
        assert_eq!(yes_no("Tak"), Some(true));
        assert_eq!(yes_no("After checking the log, the answer is NO"), Some(false));
        assert_eq!(yes_no("maybe"), None);
        assert_eq!(yes_no(""), None);
    }

    #[tokio::test]
    async fn single_node_runs_alone() {
        let nodes = vec![cmd("a", "echo first"), cmd("b", "echo second")];
        let edges = vec![edge("trigger", "a", None), edge("a", "b", None)];
        let only = single_node(auto_with(vec![], nodes, edges), "b").unwrap();
        let r = run_auto(only).await;
        assert_eq!(r.hosts[0].steps.len(), 1);
        assert!(status_of(&r, "b").output.contains("second"));
        assert!(single_node(auto_with(vec![], vec![], vec![]), "x").is_err());
    }

    #[tokio::test]
    async fn fail_edge_handles_a_failure() {
        let nodes = vec![cmd("a", "false"), cmd("ok", "echo next"), cmd("f", "echo recover"), cond("c", CondTest::ExitOk, "")];
        let edges = vec![edge("trigger", "a", None), edge("a", "ok", None), edge("a", "f", Some(Branch::Fail))];
        let r = run_auto(auto_with(vec![], nodes, edges)).await;
        assert_eq!(status_of(&r, "a").status, "failed");
        assert_eq!(status_of(&r, "f").status, "ok");
        assert_eq!(status_of(&r, "ok").status, "skipped");
        assert_eq!(status_of(&r, "c").status, "skipped"); // not connected
        assert_eq!(r.status, "ok");
    }

    fn runs_of<'a>(r: &'a Run, id: &str) -> Vec<&'a StepRun> {
        r.hosts[0].steps.iter().filter(|s| s.node_id.as_deref() == Some(id)).collect()
    }

    /// runs that executed, without the entries that record a limit
    fn ran_of<'a>(r: &'a Run, id: &str) -> Vec<&'a StepRun> {
        runs_of(r, id).into_iter().filter(|s| !s.output.contains("its limit")).collect()
    }

    fn limited(mut n: Node, max: u32) -> Node {
        n.max_runs = Some(max);
        n
    }

    #[tokio::test]
    async fn loop_without_failure_ends_at_the_limit() {
        let nodes = vec![cmd("a", "true"), cmd("b", "true")];
        let edges = vec![edge("trigger", "a", None), edge("a", "b", None), edge("b", "a", None)];
        let r = run_auto(auto_with(vec![], nodes, edges)).await;
        assert_eq!(r.status, "failed");
        assert_eq!(ran_of(&r, "a").len(), 3);
        assert_eq!(runs_of(&r, "a").last().unwrap().output, "Command ran 3 times, its limit\n");
        assert_eq!(ran_of(&r, "a").iter().map(|s| s.run_no).collect::<Vec<_>>(), vec![Some(1), Some(2), Some(3)]);
    }

    #[tokio::test]
    async fn loop_runs_until_its_limit() {
        let mut a = cmd("a", "true");
        a.name = Some("A".into());
        let nodes = vec![a, { let mut b = limited(cmd("b", "false"), 2); b.name = Some("B".into()); b }];
        let edges = vec![edge("trigger", "a", None), edge("a", "b", None), edge("b", "a", Some(Branch::Fail))];
        let r = run_auto(auto_with(vec![], nodes, edges)).await;
        assert_eq!(r.status, "failed");
        let b = ran_of(&r, "b");
        assert_eq!(b.len(), 2);
        assert_eq!(runs_of(&r, "b").len(), 3);
        assert_eq!(runs_of(&r, "b")[2].output, "B ran 2 times, its limit\n");
        assert_eq!((b[0].run_no, b[1].run_no), (Some(1), Some(2)));
        assert_eq!(b[1].status, "failed");
        assert_eq!(b[1].exit_code, Some(1));
        assert!(!b[1].output.contains("its limit"), "{}", b[1].output);
        // the limit is its own entry: a's third run is real, the fourth is the limit
        let a = runs_of(&r, "a");
        assert_eq!(a.len(), 4);
        assert_eq!((a[2].status.as_str(), a[2].exit_code), ("ok", Some(0)));
        assert!(!a[2].output.contains("its limit"));
        assert_eq!((a[3].status.as_str(), a[3].run_no, a[3].output.as_str()), ("failed", Some(4), "A ran 3 times, its limit\n"));
        assert_eq!(r.hosts[0].steps.last().unwrap().node_id.as_deref(), Some("a"));
    }

    #[tokio::test]
    async fn limit_takes_the_fail_branch() {
        let mut a = limited(cmd("a", "true"), 1);
        a.name = Some("A".into());
        let nodes = vec![a, cmd("b", "true"), cmd("c", "echo limit")];
        let edges = vec![edge("trigger", "a", None), edge("a", "b", None), edge("b", "a", None), edge("a", "c", Some(Branch::Fail))];
        let r = run_auto(auto_with(vec![], nodes, edges)).await;
        assert_eq!(ran_of(&r, "a").len(), 1);
        assert_eq!(ran_of(&r, "b").len(), 1);
        assert_eq!(status_of(&r, "c").status, "ok");
        let a = runs_of(&r, "a");
        assert_eq!(a.len(), 2);
        assert_eq!((a[0].status.as_str(), a[0].exit_code), ("ok", Some(0)));
        assert_eq!((a[1].status.as_str(), a[1].run_no, a[1].output.as_str()), ("skipped", Some(2), "A ran 1 times, its limit\n"));
        assert_eq!(r.status, "ok");
    }

    #[tokio::test]
    async fn same_failure_twice_ends_the_loop() {
        // check fails the same way after each fix: stop at its second run, not at its limit of 5
        let mut check = limited(cmd("check", "echo 'test x failed'; false"), 5);
        check.name = Some("Check".into());
        let nodes = vec![check, limited(cmd("fix", "true"), 5)];
        let edges = vec![edge("trigger", "check", None), edge("check", "fix", Some(Branch::Fail)), edge("fix", "check", None)];
        let r = run_auto(auto_with(vec![], nodes, edges)).await;
        assert_eq!(r.status, "failed");
        let c = ran_of(&r, "check");
        assert_eq!(c.len(), 2);
        assert!(c[1].output.contains("no progress, Check gave the same result"), "{}", c[1].output);
        assert_eq!(ran_of(&r, "fix").len(), 1);
    }

    #[tokio::test]
    async fn silent_or_changing_results_keep_looping() {
        // a silent failing check is no sign of being stuck; it ends at its limit as before
        let nodes = vec![limited(cmd("check", "false"), 3), limited(cmd("fix", "true"), 5)];
        let edges = vec![edge("trigger", "check", None), edge("check", "fix", Some(Branch::Fail)), edge("fix", "check", None)];
        let r = run_auto(auto_with(vec![], nodes, edges)).await;
        assert_eq!(ran_of(&r, "check").len(), 3);
        // a failure whose output changes keeps looping
        let nodes = vec![limited(cmd("check", "echo $$; false"), 3), limited(cmd("fix", "true"), 5)];
        let edges = vec![edge("trigger", "check", None), edge("check", "fix", Some(Branch::Fail)), edge("fix", "check", None)];
        let r = run_auto(auto_with(vec![], nodes, edges)).await;
        assert_eq!(ran_of(&r, "check").len(), 3);
    }

    #[tokio::test]
    async fn same_answer_twice_ends_the_loop() {
        // the fake agent echoes its prompt, so a loop of one agent answers the same each time
        let nodes = vec![limited(agent("a", "same"), 5), limited(cmd("b", "true"), 5)];
        let edges = vec![edge("trigger", "a", None), edge("a", "b", None), edge("b", "a", None)];
        let r = run_auto(auto_with(vec![], nodes, edges)).await;
        assert_eq!(r.status, "failed");
        assert_eq!(ran_of(&r, "a").len(), 2);
        assert!(r.reply.as_deref().unwrap_or_default().contains("no progress"));
    }

    #[tokio::test]
    async fn fail_loop_is_capped() {
        let nodes = vec![limited(cmd("a", "false"), 10), limited(cmd("b", "false"), 10)];
        let edges = vec![edge("trigger", "a", None), edge("a", "b", Some(Branch::Fail)), edge("b", "a", Some(Branch::Fail))];
        let r = run_auto(auto_with(vec![], nodes, edges)).await;
        assert_eq!(r.status, "failed");
        let steps = &r.hosts[0].steps;
        assert!(steps.len() <= MAX_VISITS as usize + 1);
        let end = steps.last().unwrap();
        assert_eq!(end.status, "failed");
        assert!(end.output.contains("more than 50 steps"), "{}", end.output);
    }

    #[test]
    fn old_files_have_no_run_no() {
        let s: StepRun = serde_json::from_str(r#"{"name":"n","command":"c","status":"ok","exit_code":0,"output":"","duration_ms":1}"#).unwrap();
        assert_eq!(s.run_no, None);
        assert!(!serde_json::to_string(&s).unwrap().contains("run_no"));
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

    fn accounts() -> Accounts {
        Accounts { kinds: HashMap::from([("p1".to_string(), Kind::Claude), ("p2".to_string(), Kind::Codex)]), default_kind: Kind::Claude }
    }

    fn sess(account: &str, kind: Kind, id: &str) -> NodeSession {
        NodeSession { account: account.into(), kind, id: id.into() }
    }

    /// (provider_id, session_id, resume, prompt) of each request an agent got
    type Seen = Arc<Mutex<Vec<(Option<String>, Option<String>, bool, String)>>>;

    /// The fake agent that also records what it was asked; `missing`: a session id the CLI no longer knows.
    fn recording_agent(missing: Option<&str>) -> (AgentRunner, Seen) {
        let seen: Seen = Arc::new(Mutex::new(vec![]));
        let (inner, seen2, missing) = (fake_agent(), seen.clone(), missing.map(String::from));
        let agent: AgentRunner = Arc::new(move |req: AgentReq, cancel, mut sink: AgentSink| {
            seen2.lock().unwrap().push((req.provider_id.clone(), req.session_id.clone(), req.resume, req.prompt.clone()));
            if req.resume && req.session_id == missing {
                let id = req.session_id.clone().unwrap_or_default();
                return Box::pin(async move {
                    sink(AgentEvent::Account { id: "p1".into(), name: "Test".into() });
                    sink(AgentEvent::Done { result: format!("No conversation found with session ID: {id}"), is_error: true, cost_usd: 0.0, duration_ms: 1 });
                    Ok(())
                });
            }
            inner(req, cancel, sink)
        });
        (agent, seen)
    }

    fn thread(message: &str, stored: &[(&str, NodeSession)]) -> FlowCtx {
        FlowCtx { message: message.into(), node_sessions: stored.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(), ..Default::default() }
    }

    fn agent_node(id: &str, prompt: &str, cont: bool, fresh: bool, kind: Option<Kind>) -> Node {
        let mut n = agent(id, prompt);
        if let NodeKind::Agent { r#continue, fresh: f, agent_kind, .. } = &mut n.kind {
            *r#continue = cont;
            *f = fresh;
            *agent_kind = kind;
        }
        n
    }

    #[tokio::test]
    async fn message_never_enters_commands() {
        let nodes = vec![cmd("a", r#"echo "{{message}}""#)];
        let edges = vec![edge("trigger", "a", None)];
        let mut params = HashMap::new();
        params.insert("message".to_string(), "; echo PARAM; ".to_string());
        let auto = auto_with(vec![], nodes, edges);
        let r = run_with(&auto, &params, Some(thread(r#""; echo PWNED; ""#, &[])), fake_agent()).await;
        let a = status_of(&r, "a");
        assert_eq!(a.output, "{{message}}\n");
        assert!(!a.output.contains("PWNED") && !a.output.contains("PARAM"));
    }

    #[tokio::test]
    async fn command_reads_message_from_env() {
        let nodes = vec![cmd("a", r#"printf %s "$OPENTERM_MESSAGE""#)];
        let auto = auto_with(vec![], nodes, vec![edge("trigger", "a", None)]);
        let r = run_with(&auto, &HashMap::new(), Some(thread(r#"a"b;c"#, &[])), fake_agent()).await;
        assert_eq!(status_of(&r, "a").output, r#"a"b;c"#);
        // outside a thread the variable is unset
        let r = run_with(&auto, &HashMap::new(), None, fake_agent()).await;
        assert_eq!(status_of(&r, "a").output, "");
    }

    #[tokio::test]
    async fn message_fills_agent_prompts() {
        let note = Node { id: "m".into(), name: None, x: 0.0, y: 0.0, max_runs: None, kind: NodeKind::Notify { title: "{{message}}".into(), body: "".into() } };
        let nodes = vec![agent("g", "do: {{message}}"), note];
        let mut params = HashMap::new();
        params.insert("message".to_string(), "param".to_string());
        let auto = auto_with(vec![], nodes, vec![edge("trigger", "g", None), edge("g", "m", None)]);
        let r = run_with(&auto, &params, Some(thread("fix it", &[])), fake_agent()).await;
        assert!(status_of(&r, "g").output.contains("got: do: fix it"), "{}", status_of(&r, "g").output);
        assert_eq!(status_of(&r, "m").output, "fix it");
        // outside a thread the message is empty, even with a param called message
        let r = run_with(&auto, &params, None, fake_agent()).await;
        let g = &status_of(&r, "g").output;
        assert!(g.contains("got: do:") && !g.contains("param"), "{g}");
        assert_eq!(status_of(&r, "m").output, "");
    }

    #[tokio::test]
    async fn message_param_never_enters_commands_outside_thread() {
        let nodes = vec![cmd("a", r#"echo "{{message}}""#)];
        let auto = auto_with(vec![], nodes, vec![edge("trigger", "a", None)]);
        let mut params = HashMap::new();
        params.insert("message".to_string(), r#""; echo PWNED; echo ""#.to_string());
        let g = fill_graph(&auto, &params, None);
        match &g.nodes[0].kind {
            NodeKind::Command { command, .. } => assert_eq!(command, r#"echo "{{message}}""#),
            _ => unreachable!(),
        }
        let r = run_with(&auto, &params, None, fake_agent()).await;
        let a = status_of(&r, "a");
        assert_eq!(a.output, "{{message}}\n");
        assert!(!a.output.contains("PWNED"));
    }

    #[test]
    fn pick_session_order() {
        let cont = agent_node("b", "", true, false, None);
        let ran = vec![("a".to_string(), sess("p2", Kind::Codex, "x")), ("a".to_string(), sess("p1", Kind::Claude, "s1"))];
        let stored = HashMap::from([("b".to_string(), sess("p1", Kind::Claude, "old"))]);
        // continue: the latest earlier session of the same kind
        assert_eq!(pick_session(&cont, Kind::Claude, &ran, &stored), Some(sess("p1", Kind::Claude, "s1")));
        // continue, nothing of this kind ran: the node's own stored session
        assert_eq!(pick_session(&cont, Kind::Claude, &ran[..1], &stored), Some(sess("p1", Kind::Claude, "old")));
        // continue never takes another kind's session
        let codex = agent_node("b", "", true, false, Some(Kind::Codex));
        assert_eq!(pick_session(&codex, Kind::Codex, &ran[1..], &HashMap::new()), None);
        // a fixed account only continues its own sessions
        let mut fixed = agent_node("b", "", true, false, None);
        if let NodeKind::Agent { provider, .. } = &mut fixed.kind {
            *provider = Some("p3".into());
        }
        assert_eq!(pick_session(&fixed, Kind::Claude, &ran, &HashMap::new()), None);
        // fresh skips the stored one
        let fresh = agent_node("b", "", true, true, None);
        assert_eq!(pick_session(&fresh, Kind::Claude, &ran[..1], &stored), None);
        assert_eq!(pick_session(&fresh, Kind::Claude, &ran, &stored), Some(sess("p1", Kind::Claude, "s1")));
        // nothing
        let plain = agent_node("b", "", false, false, None);
        assert_eq!(pick_session(&plain, Kind::Claude, &ran, &HashMap::new()), None);
        assert_eq!(pick_session(&plain, Kind::Claude, &ran, &stored), Some(sess("p1", Kind::Claude, "old")));
        // a stored session of another kind is not resumed
        assert_eq!(pick_session(&plain, Kind::Codex, &[], &stored), None);
    }

    #[tokio::test]
    async fn agent_session_is_captured() {
        let auto = auto_with(vec![], vec![agent("g", "hi")], vec![edge("trigger", "g", None)]);
        let r = run_with(&auto, &HashMap::new(), Some(thread("m", &[])), fake_agent()).await;
        assert_eq!(r.sessions, vec![("g".to_string(), sess("p1", Kind::Claude, "s1"))]);
        // the setting is saved as `continue`
        let v = serde_json::to_value(agent_node("g", "", true, true, None)).unwrap();
        assert_eq!((v["continue"].as_bool(), v["fresh"].as_bool()), (Some(true), Some(true)));
        let n: Node = serde_json::from_str(r#"{"id":"g","kind":"agent","prompt":"p"}"#).unwrap();
        assert!(matches!(n.kind, NodeKind::Agent { r#continue: false, fresh: false, .. }));
    }

    #[tokio::test]
    async fn resume_pins_the_account() {
        let auto = auto_with(vec![], vec![agent("g", "hi")], vec![edge("trigger", "g", None)]);
        let (a, seen) = recording_agent(None);
        run_with(&auto, &HashMap::new(), Some(thread("m", &[("g", sess("p1", Kind::Claude, "old"))])), a).await;
        let seen = seen.lock().unwrap();
        assert_eq!((seen[0].0.as_deref(), seen[0].1.as_deref(), seen[0].2), (Some("p1"), Some("old"), true));
    }

    #[tokio::test]
    async fn continue_resumes_the_earlier_node() {
        let nodes = vec![agent("a", "one"), agent_node("b", "two", true, false, None)];
        let auto = auto_with(vec![], nodes, vec![edge("trigger", "a", None), edge("a", "b", None)]);
        let (a, seen) = recording_agent(None);
        let r = run_with(&auto, &HashMap::new(), None, a).await;
        let seen = seen.lock().unwrap();
        assert!(!seen[0].2);
        assert_eq!((seen[1].0.as_deref(), seen[1].1.as_deref(), seen[1].2), (Some("p1"), Some("s1"), true));
        assert_eq!(r.sessions.len(), 2);
    }

    #[tokio::test]
    async fn gone_account_or_session_starts_fresh() {
        let auto = auto_with(vec![], vec![agent("g", "hi")], vec![edge("trigger", "g", None)]);
        // the account was removed
        let (a, seen) = recording_agent(None);
        run_with(&auto, &HashMap::new(), Some(thread("m", &[("g", sess("gone", Kind::Claude, "old"))])), a).await;
        assert!(!seen.lock().unwrap()[0].2);
        // the CLI no longer knows the session: one fresh retry
        let (a, seen) = recording_agent(Some("old"));
        let r = run_with(&auto, &HashMap::new(), Some(thread("m", &[("g", sess("p1", Kind::Claude, "old"))])), a).await;
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].2 && !seen[1].2);
        assert_eq!(status_of(&r, "g").status, "ok");
        assert_eq!(r.sessions, vec![("g".to_string(), sess("p1", Kind::Claude, "s1"))]);
    }

    #[test]
    fn verdicts() {
        assert_eq!(verdict(r#"{"verdict":true,"reason":"tests pass"}"#), Some((true, Some("tests pass".into()))));
        assert_eq!(verdict(r#"{"verdict":false,"reason":""}"#), Some((false, Some(String::new()))));
        assert_eq!(verdict("No."), Some((false, None)));
        assert_eq!(verdict(r#"{"answer":"yes"}"#), None);
        assert!(serde_json::from_str::<Value>(VERDICT_SCHEMA).is_ok());
    }

    #[tokio::test]
    async fn agent_condition_asks_for_a_verdict() {
        let ask = cond("c", CondTest::Agent, "done?");
        let auto = auto_with(vec![], vec![ask], vec![edge("trigger", "c", None)]);
        let (a, seen) = request_agent();
        run_with(&auto, &HashMap::new(), None, a).await;
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].schema.as_deref(), Some(VERDICT_SCHEMA));
        assert!(seen[0].restricted);
        assert_eq!((seen[0].model.as_deref(), seen[0].fallback_model.as_deref()), (Some(CONDITION_MODEL), Some(CONDITION_FALLBACK)));
    }

    #[test]
    fn passing_errors() {
        for e in ["API Error: 529 {\"type\":\"overloaded_error\"}", "API Error: 500 Internal server error", "fetch failed", "Connection error.", "read ECONNRESET"] {
            assert!(transient(e), "{e}");
        }
        for e in ["Claude AI usage limit reached|1765000000", "No conversation found with session ID: x", "Stopped", "invalid session id", "timed out (1800 s)"] {
            assert!(!transient(e), "{e}");
        }
    }

    /// Fails the first `fails` turns with `error`, then answers like `fake_agent`; counts the turns.
    fn flaky_agent(fails: usize, error: &'static str) -> (AgentRunner, Arc<Mutex<usize>>) {
        let n = Arc::new(Mutex::new(0usize));
        let (inner, n2) = (fake_agent(), n.clone());
        let agent: AgentRunner = Arc::new(move |req: AgentReq, cancel, mut sink: AgentSink| {
            let k = { let mut g = n2.lock().unwrap(); *g += 1; *g };
            if k <= fails {
                return Box::pin(async move {
                    sink(AgentEvent::Error { message: error.into() });
                    Ok(())
                });
            }
            inner(req, cancel, sink)
        });
        (agent, n)
    }

    #[tokio::test]
    async fn passing_errors_are_tried_again() {
        let auto = auto_with(vec![], vec![agent("a", "one")], vec![edge("trigger", "a", None)]);
        let (a, n) = flaky_agent(2, "API Error: 529 overloaded");
        let r = run_with(&auto, &HashMap::new(), None, a).await;
        assert_eq!(*n.lock().unwrap(), 3);
        assert_eq!(status_of(&r, "a").status, "ok");
        // a third passing error is the end
        let (a, n) = flaky_agent(3, "API Error: 529 overloaded");
        let r = run_with(&auto, &HashMap::new(), None, a).await;
        assert_eq!(*n.lock().unwrap(), 3);
        assert_eq!(status_of(&r, "a").status, "failed");
        // other errors are not tried again
        let (a, n) = flaky_agent(1, "Claude AI usage limit reached");
        let r = run_with(&auto, &HashMap::new(), None, a).await;
        assert_eq!(*n.lock().unwrap(), 1);
        assert_eq!(status_of(&r, "a").status, "failed");
    }

    #[tokio::test]
    async fn agent_condition_never_resumes() {
        let ask = Node {
            id: "c".into(),
            name: None,
            x: 0.0,
            y: 0.0,
            max_runs: None,
            kind: NodeKind::Condition { test: CondTest::Agent, value: "{{message}}?".into(), provider: None, agent_kind: None },
        };
        let nodes = vec![agent("a", "one"), ask];
        let auto = auto_with(vec![], nodes, vec![edge("trigger", "a", None), edge("a", "c", None)]);
        let (a, seen) = recording_agent(None);
        run_with(&auto, &HashMap::new(), Some(thread("hello", &[("c", sess("p1", Kind::Claude, "old"))])), a).await;
        let seen = seen.lock().unwrap();
        assert_eq!((seen[1].1.as_deref(), seen[1].2), (None, false));
        assert!(seen[1].3.starts_with("hello?"));
    }

    /// Every request an agent got, in order (the fake agent answers them).
    fn request_agent() -> (AgentRunner, Arc<Mutex<Vec<AgentReq>>>) {
        let seen = Arc::new(Mutex::new(Vec::<AgentReq>::new()));
        let (inner, seen2) = (fake_agent(), seen.clone());
        let agent: AgentRunner = Arc::new(move |req: AgentReq, cancel, sink: AgentSink| {
            seen2.lock().unwrap().push(req.clone());
            inner(req, cancel, sink)
        });
        (agent, seen)
    }

    /// A thread of agent "Ada" in chat "c1", with every field of its context set.
    fn chat_ctx(message: &str) -> FlowCtx {
        FlowCtx {
            chat_id: "c1".into(),
            agent_id: "ada".into(),
            agent_name: "Ada".into(),
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            mode: "default".into(),
            allow: vec!["Bash(ls:*)".into()],
            system: Some("You are Ada.".into()),
            skills: true,
            mcp: vec!["m1".into()],
            files: vec!["/tmp/a.txt".into()],
            provider_id: None,
            kind: None,
            model: Some("opus".into()),
            message: message.into(),
            node_sessions: HashMap::new(),
        }
    }

    fn with_permission(mut n: Node, mode: &str) -> Node {
        if let NodeKind::Agent { permission, .. } = &mut n.kind {
            *permission = mode.into();
        }
        n
    }

    fn of_kind<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
        events.iter().filter(|e| e["kind"] == kind).collect()
    }

    #[tokio::test]
    async fn thread_run_uses_the_thread_context() {
        let auto = auto_with(vec![], vec![with_permission(agent("g", "hi"), "bypassPermissions")], vec![edge("trigger", "g", None)]);
        let (a, seen) = request_agent();
        let ctx = chat_ctx("m");
        run_with(&auto, &HashMap::new(), Some(ctx.clone()), a).await;
        let seen = seen.lock().unwrap();
        let r = &seen[0];
        assert_eq!(r.permission_mode.as_deref(), Some("default"));
        assert_eq!(r.allow, vec!["Bash(ls:*)".to_string()]);
        assert!(r.no_cards);
        assert_eq!(r.cwd.as_deref(), Some(ctx.cwd.as_str()));
        let b = r.board.as_ref().expect("the thread's board server");
        assert_eq!((b.agent_id.as_str(), b.chat_id.as_str(), b.agent_name.as_str(), b.group), ("ada", "c1", "Ada", false));
        assert!(b.team.is_none());
        assert_eq!(r.system.as_deref(), Some("You are Ada."));
        assert!(r.skills);
        assert_eq!(r.mcp, vec!["m1".to_string()]);
        // the node has no model of its own: the thread's
        assert_eq!(r.model.as_deref(), Some("opus"));
    }

    #[tokio::test]
    async fn node_settings_win_over_the_thread() {
        let mut g = agent("g", "hi");
        if let NodeKind::Agent { model, provider, agent_kind, .. } = &mut g.kind {
            *model = "haiku".into();
            *provider = Some("p2".into());
            *agent_kind = Some(Kind::Codex);
        }
        let auto = auto_with(vec![], vec![g, agent("h", "two")], vec![edge("trigger", "g", None), edge("g", "h", None)]);
        let (a, seen) = request_agent();
        let mut ctx = chat_ctx("m");
        ctx.provider_id = Some("p1".into());
        ctx.kind = Some(Kind::Claude);
        run_with(&auto, &HashMap::new(), Some(ctx), a).await;
        let seen = seen.lock().unwrap();
        assert_eq!((seen[0].provider_id.as_deref(), seen[0].kind, seen[0].model.as_deref()), (Some("p2"), Some(Kind::Codex), Some("haiku")));
        assert_eq!((seen[1].provider_id.as_deref(), seen[1].kind, seen[1].model.as_deref()), (Some("p1"), Some(Kind::Claude), Some("opus")));
    }

    #[tokio::test]
    async fn files_go_to_the_first_agent_only() {
        let auto = auto_with(vec![], vec![agent("a", "one"), agent("b", "two")], vec![edge("trigger", "a", None), edge("a", "b", None)]);
        let (a, seen) = request_agent();
        run_with(&auto, &HashMap::new(), Some(chat_ctx("m")), a).await;
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].files, vec!["/tmp/a.txt".to_string()]);
        assert!(seen[1].files.is_empty());
    }

    #[tokio::test]
    async fn final_answer_is_the_last_agent_answer() {
        let auto = auto_with(vec![], vec![agent("g", "hi"), cmd("c", "echo done")], vec![edge("trigger", "g", None), edge("g", "c", None)]);
        let (r, ev) = run_events(&auto, &HashMap::new(), Some(chat_ctx("m")), fake_agent()).await;
        assert_eq!(r.status, "ok");
        let done = of_kind(&ev, "done");
        assert_eq!(done.len(), 1);
        assert_eq!((done[0]["status"].as_str(), done[0]["text"].as_str()), (Some("ok"), Some("got: hi")));
        assert_eq!((done[0]["runId"].as_str(), done[0]["chatId"].as_str()), (Some("r"), Some("c1")));
        assert_eq!(ev.last().unwrap()["kind"], "done");
        // the agent's answer, its session, and the command's output
        let answer = of_kind(&ev, "answer");
        assert_eq!((answer[0]["nodeId"].as_str(), answer[0]["text"].as_str(), answer[0]["name"].as_str()), (Some("g"), Some("got: hi"), Some("Agent")));
        let session = of_kind(&ev, "session");
        assert_eq!(session[0]["nodeId"], "g");
        assert_eq!(session[0]["session"], json!({"account": "p1", "kind": "claude", "id": "s1"}));
        let step = of_kind(&ev, "step");
        assert_eq!((step[0]["nodeId"].as_str(), step[0]["status"].as_str(), step[0]["text"].as_str()), (Some("c"), Some("ok"), Some("done\n")));
        // each node: running, then its end, with its run number and limit
        let stages: Vec<(String, String, u64, u64)> = of_kind(&ev, "stage")
            .iter()
            .map(|e| (e["nodeId"].as_str().unwrap().into(), e["status"].as_str().unwrap().into(), e["runNo"].as_u64().unwrap(), e["limit"].as_u64().unwrap()))
            .collect();
        assert_eq!(
            stages,
            vec![("g".into(), "running".into(), 1, 3), ("g".into(), "ok".into(), 1, 3), ("c".into(), "running".into(), 1, 3), ("c".into(), "ok".into(), 1, 3)]
        );
        // with no agent answer: the last node's output
        let auto = auto_with(vec![], vec![cmd("c", "echo done")], vec![edge("trigger", "c", None)]);
        let (_, ev) = run_events(&auto, &HashMap::new(), Some(chat_ctx("m")), fake_agent()).await;
        assert_eq!(of_kind(&ev, "done")[0]["text"], "done");
    }

    #[tokio::test]
    async fn failed_run_ends_with_its_error() {
        let auto = auto_with(vec![], vec![agent("g", "hi"), cmd("c", "echo broke; false")], vec![edge("trigger", "g", None), edge("g", "c", None)]);
        let (r, ev) = run_events(&auto, &HashMap::new(), Some(chat_ctx("m")), fake_agent()).await;
        assert_eq!(r.status, "failed");
        let done = of_kind(&ev, "done");
        assert_eq!((done[0]["status"].as_str(), done[0]["text"].as_str()), (Some("failed"), Some("broke")));
    }

    #[tokio::test]
    async fn limit_entries_reach_the_thread() {
        let nodes = vec![limited(cmd("a", "true"), 1), cmd("b", "true")];
        let edges = vec![edge("trigger", "a", None), edge("a", "b", None), edge("b", "a", None)];
        let (_, ev) = run_events(&auto_with(vec![], nodes, edges), &HashMap::new(), Some(chat_ctx("m")), fake_agent()).await;
        let last = of_kind(&ev, "stage").into_iter().last().unwrap().clone();
        assert_eq!((last["nodeId"].as_str(), last["status"].as_str(), last["runNo"].as_u64(), last["limit"].as_u64()), (Some("a"), Some("failed"), Some(2), Some(1)));
        assert!(last["text"].as_str().unwrap().contains("its limit"));
    }

    #[tokio::test]
    async fn scheduled_runs_keep_node_permission() {
        let auto = auto_with(vec![], vec![with_permission(agent("g", "hi"), "bypassPermissions")], vec![edge("trigger", "g", None)]);
        let (a, seen) = request_agent();
        let (_, ev) = run_events(&auto, &HashMap::new(), None, a).await;
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].permission_mode.as_deref(), Some("bypassPermissions"));
        assert!(seen[0].board.is_none());
        assert!(!seen[0].no_cards);
        assert!(seen[0].files.is_empty() && seen[0].system.is_none());
        // no thread, no flow events
        assert!(ev.is_empty());
    }

    #[tokio::test]
    async fn agent_condition_uses_the_thread_account() {
        let ask = Node {
            id: "c".into(),
            name: None,
            x: 0.0,
            y: 0.0,
            max_runs: None,
            kind: NodeKind::Condition { test: CondTest::Agent, value: "hello?".into(), provider: None, agent_kind: None },
        };
        let auto = auto_with(vec![], vec![ask], vec![edge("trigger", "c", None)]);
        let (a, seen) = request_agent();
        let mut ctx = chat_ctx("m");
        ctx.provider_id = Some("p2".into());
        ctx.kind = Some(Kind::Codex);
        run_with(&auto, &HashMap::new(), Some(ctx), a).await;
        let seen = seen.lock().unwrap();
        let r = &seen[0];
        assert_eq!((r.provider_id.as_deref(), r.kind), (Some("p2"), Some(Kind::Codex)));
        assert_eq!(r.permission_mode.as_deref(), Some("plan"));
        assert!(r.board.is_none() && !r.resume && !r.no_cards);
    }

    #[tokio::test]
    async fn codex_turn_without_a_session_is_not_recorded() {
        // Codex reports its own id; with none reported, the id the request made up is not its session
        let silent = |account: &'static str| -> AgentRunner {
            Arc::new(move |_req: AgentReq, _cancel, mut sink: AgentSink| {
                Box::pin(async move {
                    sink(AgentEvent::Account { id: account.into(), name: "Test".into() });
                    sink(AgentEvent::Done { result: "ok".into(), is_error: false, cost_usd: 0.0, duration_ms: 1 });
                    Ok(())
                })
            })
        };
        let auto = auto_with(vec![], vec![agent("g", "hi")], vec![edge("trigger", "g", None)]);
        let r = run_with(&auto, &HashMap::new(), Some(thread("m", &[])), silent("p2")).await;
        assert!(r.sessions.is_empty(), "{:?}", r.sessions);
        // Claude keeps the id it was started with
        let r = run_with(&auto, &HashMap::new(), Some(thread("m", &[])), silent("p1")).await;
        assert_eq!(r.sessions.len(), 1);
        assert_eq!(r.sessions[0].1.kind, Kind::Claude);
    }

    #[test]
    fn thread_runs_never_block_or_get_blocked() {
        let entry = |id: &str, test: bool, chat: bool| Live {
            cancel: watch::channel(false).0,
            run: Arc::new(Mutex::new(new_run("x", &auto_with(vec![], vec![], vec![]), "manual", &[], &Graph { nodes: vec![], edges: vec![] }))),
            automation_id: id.into(),
            test,
            chat,
        };
        let chat_only = HashMap::from([("1".to_string(), entry("a", false, true))]);
        assert!(!already_running(&chat_only, "a", false, false));
        let manual = HashMap::from([("1".to_string(), entry("a", false, false))]);
        assert!(already_running(&manual, "a", false, false));
        assert!(!already_running(&manual, "a", false, true));
        assert!(!already_running(&manual, "b", false, false));
        assert!(!already_running(&manual, "a", true, false));
    }

    #[tokio::test]
    async fn a_stop_is_not_a_failure() {
        // the user presses Stop while the agent works: the CLI ends with "Stopped"
        let (tx, rx) = watch::channel(false);
        let tx = Arc::new(tx);
        let stopper: AgentRunner = Arc::new(move |_req: AgentReq, _cancel, mut sink: AgentSink| {
            let tx = tx.clone();
            Box::pin(async move {
                sink(AgentEvent::Account { id: "p1".into(), name: "Test".into() });
                let _ = tx.send(true);
                sink(AgentEvent::Error { message: "Stopped".into() });
                Ok(())
            })
        });
        let auto = auto_with(vec![], vec![agent("g", "hi"), cmd("c", "echo never")], vec![edge("trigger", "g", None), edge("g", "c", None)]);
        let (r, ev) = run_events_on(&auto, &HashMap::new(), Some(chat_ctx("m")), stopper, rx).await;
        assert_eq!(r.status, "cancelled");
        let stages: Vec<&str> = of_kind(&ev, "stage").iter().map(|e| e["status"].as_str().unwrap()).collect();
        assert_eq!(stages, vec!["running", "cancelled"]);
        let done = of_kind(&ev, "done");
        assert_eq!((done[0]["status"].as_str(), done[0]["text"].as_str()), (Some("cancelled"), None));
    }

    #[test]
    fn reset_stops_only_chat_runs() {
        let entry = |test: bool, chat: bool| Live {
            cancel: watch::channel(false).0,
            run: Arc::new(Mutex::new(new_run("x", &auto_with(vec![], vec![], vec![]), "manual", &[], &Graph { nodes: vec![], edges: vec![] }))),
            automation_id: "a".into(),
            test,
            chat,
        };
        let l = HashMap::from([
            ("chat".to_string(), entry(false, true)),
            ("manual".to_string(), entry(false, false)),
            ("test".to_string(), entry(true, false)),
        ]);
        assert_eq!(chat_runs(&l), vec!["chat".to_string()]);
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
