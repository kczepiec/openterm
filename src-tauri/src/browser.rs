//! The built-in browser: an installed Chromium-family browser run headless and driven over
//! `--remote-debugging-pipe`. One browser process serves every chat; each chat gets one tab.

use crate::browser_pane::{Pane, Release, USER_CHAT};
use crate::cdp::{Cdp, Event};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
#[cfg(unix)]
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tauri::{AppHandle, Manager};
#[cfg(unix)]
use tokio::net::unix::pipe;
use tokio::process::Child;
#[cfg(unix)]
use tokio::process::Command;
use tokio::sync::{broadcast, mpsc, Mutex};

/// Whether the built-in browser works on this system. Elsewhere the crate compiles without it: agents are
/// offered no browser tools, and the Browser view says that it is not available.
pub const AVAILABLE: bool = cfg!(target_os = "macos");
const NOT_HERE: &str = "The built-in browser is not available on this system.";
const NO_BROWSER: &str = "No Chromium browser found. Install Google Chrome, Microsoft Edge, Brave or Chromium to use the OpenTerm browser.";
const IN_USE: &str = "The browser profile is in use by another OpenTerm or the browser failed to start.";
const FIRST_REPLY: Duration = Duration::from_secs(10);
/// How long a new window may stay blank before it is closed. A link that opens a window
/// reports its address a moment after the window appears.
const POPUP_WAIT: Duration = Duration::from_secs(5);
/// The page area every tab is given, in CSS pixels. The scale factor is pinned to 1, so a
/// screenshot pixel is a CSS pixel and the agent can click what it sees.
pub const VIEWPORT: (u32, u32) = (1280, 800);
/// The folder under the app data folder that holds the browser's profiles, one per vendor.
pub const PROFILE_DIR: &str = "browser-profile";

pub struct Installed {
    pub vendor: &'static str,
    pub path: PathBuf,
}

/// Looks for an installed browser: Chrome, Edge, Brave, then Chromium; the system
/// `/Applications` before `~/Applications`.
pub fn find_browser(home: &Path, exists: impl Fn(&Path) -> bool) -> Option<Installed> {
    const BROWSERS: [(&str, &str); 4] = [
        ("chrome", "Google Chrome.app/Contents/MacOS/Google Chrome"),
        ("edge", "Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
        ("brave", "Brave Browser.app/Contents/MacOS/Brave Browser"),
        ("chromium", "Chromium.app/Contents/MacOS/Chromium"),
    ];
    let roots = [PathBuf::from("/Applications"), home.join("Applications")];
    BROWSERS.iter().find_map(|(vendor, rel)| {
        roots.iter().map(|root| root.join(rel)).find(|p| exists(p)).map(|path| Installed { vendor, path })
    })
}

pub fn launch_args(profile: &Path) -> Vec<String> {
    vec![
        "--headless=new".into(),
        format!("--user-data-dir={}", profile.display()),
        // Without it the cache of a profile under Application Support goes to ~/Library/Caches, and
        // would outlive the profile.
        format!("--disk-cache-dir={}", profile.join("Cache").display()),
        "--remote-debugging-pipe".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--window-size=1280,800".into(),
        "about:blank".into(),
    ]
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Control {
    Agent,
    User,
}

/// What a snapshot line names: the node, and the role and name the line showed. The approval box
/// shows the role and name, and the grant holds the node.
#[derive(Clone, Debug, PartialEq)]
pub struct RefInfo {
    pub node: i64,
    pub role: String,
    pub name: String,
}

pub struct Tab {
    pub target: String,
    pub session: String,
    pub refs: HashMap<String, RefInfo>,
}

#[derive(Default)]
pub(crate) struct Inner {
    pub(crate) child: Option<Child>,
    pub(crate) cdp: Option<Cdp>,
    pub(crate) tabs: HashMap<String, Tab>,
    // Who holds each chat's browser. Kept per chat, not per tab, so a tab that is made again
    // after a crash, a restart or cleared data stays with whoever held it. Missing means the
    // agent; only the user's hold is stored.
    controls: HashMap<String, Control>,
    // Chats that were deleted. Their ids never come back, and none of them gets a tab again: not for
    // a call still on its way, not for a pane still on screen.
    deleted: HashSet<String>,
}

impl Inner {
    /// Who holds the chat's browser; see `BrowserState::control`.
    pub(crate) fn control(&self, chat_id: &str) -> Control {
        if chat_id == USER_CHAT { Control::User } else { self.controls.get(chat_id).copied().unwrap_or(Control::Agent) }
    }
}

pub struct BrowserState {
    // Never held across an await. Shared with the event pump.
    pub(crate) inner: Arc<StdMutex<Inner>>,
    // Serializes starting the browser and creating tabs, so two chats asking at once
    // get one browser and one tab each.
    pub(crate) gate: Mutex<()>,
    // Set when OpenTerm exits: no browser may be started or kept after that.
    closing: AtomicBool,
    // Every browser event, as the pump sees it. Whoever waits for a page event subscribes
    // before causing it; events carry their session, so each waiter picks its own tab's.
    pages: broadcast::Sender<Event>,
    // What the pane shows: watchers, the live picture, the user's held buttons, the events it gets.
    pane: Arc<Pane>,
}

impl Default for BrowserState {
    fn default() -> Self {
        BrowserState {
            inner: Arc::default(),
            gate: Mutex::new(()),
            closing: AtomicBool::new(false),
            pages: broadcast::channel(256).0,
            pane: Arc::default(),
        }
    }
}

impl BrowserState {
    /// A receiver of page events from now on.
    pub(crate) fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.pages.subscribe()
    }

    pub(crate) fn pane(&self) -> &Arc<Pane> {
        &self.pane
    }

    /// Where the pane's events go: the page, in the app; a list, in a test.
    pub(crate) fn set_sink(&self, sink: crate::browser_pane::Sink) {
        self.pane.set_sink(sink);
    }

    /// Who holds the chat's browser; the agent unless the user took it. The user's own tab is
    /// always the user's.
    pub(crate) fn control(&self, chat_id: &str) -> Control {
        self.inner.lock().unwrap().control(chat_id)
    }

    /// Notes that the chat is deleted: it gets no tab any more.
    pub(crate) fn mark_deleted(&self, chat_id: &str) {
        self.inner.lock().unwrap().deleted.insert(chat_id.to_string());
    }

    fn refuse_deleted(&self, chat_id: &str) -> Result<(), String> {
        if self.inner.lock().unwrap().deleted.contains(chat_id) { Err("This conversation was deleted.".into()) } else { Ok(()) }
    }

    /// Forgets the chat's tab and who held it; returns the tab.
    pub(crate) fn forget_chat(&self, chat_id: &str) -> Option<Tab> {
        let mut inner = self.inner.lock().unwrap();
        inner.controls.remove(chat_id);
        inner.tabs.remove(chat_id)
    }

    /// Changes who holds the chat's browser and tells the page. Mouse buttons the user still
    /// holds are let go when the agent takes over, so a drag cannot stay stuck.
    pub(crate) fn set_control(&self, chat_id: &str, control: Control) {
        if chat_id == USER_CHAT {
            return;
        }
        // The event goes out under the lock, so two quick changes reach the page in the order they
        // happened. The sink only hands the event on; it never calls back here. Emitting under the
        // lock is safe only while Tauri's `tracing` feature is off (Cargo.toml does not turn it
        // on): check this before enabling it.
        let mut inner = self.inner.lock().unwrap();
        let before = inner.controls.get(chat_id).copied().unwrap_or(Control::Agent);
        match control {
            Control::User => inner.controls.insert(chat_id.to_string(), control),
            Control::Agent => inner.controls.remove(chat_id),
        };
        if before != control {
            self.pane.emit("browser-control", json!({"chatId": chat_id, "control": control}));
            self.pane.dialogs.poke();
        }
        if control == Control::Agent {
            if let (Some(held), Some(tab)) = (self.pane.take_held(chat_id), inner.tabs.get(chat_id)) {
                self.pane.queue_release(Release { session: tab.session.clone(), buttons: held.buttons, x: held.x, y: held.y });
            }
        }
    }

    /// The target and session of a chat's tab.
    pub(crate) fn tab_ids(&self, chat_id: &str) -> Option<(String, String)> {
        self.inner.lock().unwrap().tabs.get(chat_id).map(|t| (t.target.clone(), t.session.clone()))
    }

    /// The chats that have a tab, the user's own not among them, with their target ids.
    pub(crate) fn agent_tabs(&self) -> Vec<(String, String)> {
        let mut tabs: Vec<_> = self.inner.lock().unwrap().tabs.iter().filter(|(chat, _)| chat.as_str() != USER_CHAT).map(|(chat, t)| (chat.clone(), t.target.clone())).collect();
        tabs.sort();
        tabs
    }

    /// Replaces the refs of a chat's tab.
    pub(crate) fn set_refs(&self, chat_id: &str, refs: HashMap<String, RefInfo>) {
        if let Some(tab) = self.inner.lock().unwrap().tabs.get_mut(chat_id) {
            tab.refs = refs;
        }
    }

    pub(crate) fn ref_info(&self, chat_id: &str, r: &str) -> Option<RefInfo> {
        self.inner.lock().unwrap().tabs.get(chat_id)?.refs.get(r).cloned()
    }

    pub(crate) fn ref_node(&self, chat_id: &str, r: &str) -> Option<i64> {
        self.ref_info(chat_id, r).map(|i| i.node)
    }

    #[cfg(test)]
    pub(crate) fn add_tab(&self, chat_id: &str, tab: Tab) {
        self.inner.lock().unwrap().tabs.insert(chat_id.to_string(), tab);
    }

    #[cfg(test)]
    pub(crate) fn take_child(&self) -> Option<Child> {
        self.inner.lock().unwrap().child.take()
    }

    /// The connection of a browser that is still running.
    pub(crate) fn alive(&self) -> Option<Cdp> {
        let mut inner = self.inner.lock().unwrap();
        let exited = match inner.child.as_mut() {
            Some(child) => !matches!(child.try_wait(), Ok(None)),
            None => true,
        };
        match &inner.cdp {
            Some(cdp) if !exited && !cdp.closed() => Some(cdp.clone()),
            _ => None,
        }
    }
}

/// Kills the browser and everything it started. The browser leads its own process group.
pub(crate) fn kill(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
    }
    let _ = child.start_kill();
}

/// Kills the browser and waits (bounded) until it is gone, so its profile lock is released.
pub(crate) async fn kill_and_wait(child: &mut Child) {
    kill(child);
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
}

/// Hands the chat's browser to the agent or the user. It outlives the tab: a new tab of the
/// chat starts with the same holder.
pub fn set_control(app: &AppHandle, chat_id: &str, control: Control) {
    app.state::<BrowserState>().set_control(chat_id, control);
}

/// Called when OpenTerm exits.
pub fn shutdown(app: &AppHandle) {
    let state = app.state::<BrowserState>();
    state.closing.store(true, Ordering::SeqCst);
    let mut inner = state.inner.lock().unwrap();
    inner.cdp = None;
    inner.tabs.clear();
    if let Some(mut child) = inner.child.take() {
        kill(&mut child);
    }
}

#[cfg(unix)]
fn cloexec(fd: RawFd) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
    }
}

#[cfg(unix)]
fn nonblocking(fd: RawFd) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
}

/// A pipe with close-on-exec set on both ends: (read, write).
#[cfg(unix)]
fn make_pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as RawFd; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    cloexec(fds[0]);
    cloexec(fds[1]);
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// Runs `program` with one pipe it reads on fd 3 and one it writes on fd 4. Only the
/// child holds those ends; ours are close-on-exec, so no other process we start can
/// inherit control of the program, and we see EOF when it dies.
#[cfg(unix)]
fn launch(program: &Path, args: &[String]) -> std::io::Result<(Child, pipe::Sender, pipe::Receiver)> {
    let (child_reads, we_write) = make_pipe()?;
    let (we_read, child_writes) = make_pipe()?;
    let (cr, cw) = (std::os::fd::AsRawFd::as_raw_fd(&child_reads), std::os::fd::AsRawFd::as_raw_fd(&child_writes));
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).process_group(0);
    unsafe {
        cmd.pre_exec(move || {
            // The ends may already sit on fd 3 or 4, so first move both above them. `dup2`
            // onto the same number would keep close-on-exec; onto another number it clears it.
            let a = libc::fcntl(cr, libc::F_DUPFD, 5);
            let b = libc::fcntl(cw, libc::F_DUPFD, 5);
            if a < 0 || b < 0 || libc::dup2(a, 3) < 0 || libc::dup2(b, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::close(a);
            libc::close(b);
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    drop((child_reads, child_writes));
    nonblocking(std::os::fd::AsRawFd::as_raw_fd(&we_write));
    nonblocking(std::os::fd::AsRawFd::as_raw_fd(&we_read));
    let tx = pipe::Sender::from_owned_fd(we_write)?;
    let rx = pipe::Receiver::from_owned_fd(we_read)?;
    Ok((child, tx, rx))
}

/// Never reached: without `AVAILABLE` nothing is started.
#[cfg(not(unix))]
fn launch(_program: &Path, _args: &[String]) -> std::io::Result<(Child, tokio::io::Empty, tokio::io::Empty)> {
    Err(std::io::ErrorKind::Unsupported.into())
}

pub struct Running {
    pub cdp: Cdp,
    pub child: Child,
    pub events: mpsc::UnboundedReceiver<Event>,
}

/// Starts the browser on `profile` and waits for its first reply. A browser that exits or
/// stays silent first (a second start on a profile in use) gives the "in use" error.
pub async fn spawn(installed: &Installed, profile: &Path) -> Result<Running, String> {
    let (mut child, tx, rx) = launch(&installed.path, &launch_args(profile)).map_err(|e| format!("Could not start the browser: {e}"))?;
    let (cdp, events) = Cdp::new(tx, rx);
    match tokio::time::timeout(FIRST_REPLY, cdp.call("Browser.getVersion", json!({}), None)).await {
        Ok(Ok(_)) => Ok(Running { cdp, child, events }),
        _ => {
            kill_and_wait(&mut child).await;
            Err(IN_USE.into())
        }
    }
}

/// Settings every browser gets right after it starts. Returns the blank page it starts with.
async fn configure(cdp: &Cdp) -> Result<Option<String>, String> {
    cdp.call("Browser.setDownloadBehavior", json!({"behavior": "deny"}), None).await?;
    // Target events let the pump follow popups and notice closed tabs.
    cdp.call("Target.setDiscoverTargets", json!({"discover": true}), None).await?;
    let targets = cdp.call("Target.getTargets", json!({}), None).await?;
    let blank = targets["targetInfos"].as_array().and_then(|all| all.iter().find(|t| t["type"] == "page")).and_then(|t| t["targetId"].as_str());
    Ok(blank.map(String::from))
}

/// What to do with a window opened by one of our tabs, from its current address.
#[derive(Debug, PartialEq)]
enum Popup {
    /// Load the address in the opener's tab.
    Open,
    /// The address is not known yet.
    Wait,
    /// Not a web address: nothing to show.
    Close,
}

fn popup_action(url: &str) -> Popup {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Popup::Open
    } else if lower.is_empty() || lower == "about:blank" {
        Popup::Wait
    } else {
        Popup::Close
    }
}

/// Reacts to browser events until the browser goes away.
fn pump(state: &BrowserState, cdp: Cdp, mut events: mpsc::UnboundedReceiver<Event>) {
    let inner = state.inner.clone();
    let pages = state.pages.clone();
    let pane = state.pane.clone();
    tokio::spawn(async move {
        // Windows of ours that have not shown an address yet: window target -> opener target.
        let mut waiting: HashMap<String, String> = HashMap::new();
        loop {
            tokio::select! {
                event = events.recv() => {
                    let Some(event) = event else { break };
                    // Pictures are many and big, and nobody waits for one. The end of a dialog carries
                    // what the user typed into it.
                    if !matches!(event.method.as_str(), "Page.screencastFrame" | "Page.javascriptDialogClosed") {
                        let _ = pages.send(event.clone());
                    }
                    // Before `handle`, which forgets a closed tab this still has to name; the page
                    // is told once the tab is forgotten.
                    let gone = pane.route(&inner, &cdp, &event);
                    handle(&cdp, &inner, &mut waiting, event);
                    if let Some(chat) = gone {
                        pane.gone(vec![chat]);
                    }
                }
                _ = pane.wake() => pane.flush_releases(&cdp),
            }
        }
        // The browser is gone. Its tabs go with it, unless a newer browser has taken over.
        let (chats, sessions): (Vec<String>, Vec<String>) = {
            let mut inner = inner.lock().unwrap();
            if inner.cdp.as_ref().is_some_and(|c| c.same(&cdp)) { inner.tabs.drain().map(|(chat, tab)| (chat, tab.session)).unzip() } else { (vec![], vec![]) }
        };
        if !chats.is_empty() {
            pane.forget_tabs(sessions);
            pane.gone(chats);
        }
    });
}

fn close_target(cdp: &Cdp, target: String) {
    let cdp = cdp.clone();
    tokio::spawn(async move {
        let _ = cdp.call("Target.closeTarget", json!({"targetId": target}), None).await;
    });
}

fn handle(cdp: &Cdp, inner: &StdMutex<Inner>, waiting: &mut HashMap<String, String>, event: Event) {
    match event.method.as_str() {
        // A page's dialog waits for the user (`browser_dialog`). Two do not: "leave this page?" gets a
        // yes, as a no would keep a page with unsaved text in its tab for good; and a dialog of a page
        // nobody can see is dismissed.
        "Page.javascriptDialogOpening" => {
            let leaving = event.params["type"] == "beforeunload";
            if leaving || !inner.lock().unwrap().tabs.values().any(|t| Some(t.session.as_str()) == event.session.as_deref()) {
                drop(cdp.start("Page.handleJavaScriptDialog", json!({"accept": leaving}), event.session.as_deref()));
            }
        }
        "Target.targetCreated" | "Target.targetInfoChanged" => {
            let info = &event.params["targetInfo"];
            let (Some("page"), Some(id)) = (info["type"].as_str(), info["targetId"].as_str()) else { return };
            let url = info["url"].as_str().unwrap_or("");
            let opener = if event.method == "Target.targetCreated" {
                let Some(opener) = info["openerId"].as_str().filter(|o| !o.is_empty()) else { return };
                // Only the page itself may move its tab. A window a frame opened is closed: loaded by
                // the page around the frame it would go out as that page's own request, with its
                // cookies. The main frame has the id of its target.
                if info["openerFrameId"] != opener {
                    close_target(cdp, id.to_string());
                    return;
                }
                opener.to_string()
            } else {
                match waiting.get(id) {
                    Some(o) => o.clone(),
                    None => return,
                }
            };
            // A window opened by one of our tabs shows its page in that tab. Any other window
            // was not created by us and nobody manages it.
            let session = inner.lock().unwrap().tabs.values().find(|t| t.target == opener).map(|t| t.session.clone());
            let Some(session) = session else {
                waiting.remove(id);
                close_target(cdp, id.to_string());
                return;
            };
            match popup_action(url) {
                Popup::Open => {
                    waiting.remove(id);
                    let (cdp, id, url) = (cdp.clone(), id.to_string(), url.to_string());
                    tokio::spawn(async move {
                        // The opener page starts the navigation itself, as its link would have:
                        // `Page.navigate` would count as typed in, which drops the protection
                        // of strict cookies and of the request's origin headers.
                        let go = format!("location.href = {}", json!(url));
                        let _ = cdp.call("Runtime.evaluate", json!({"expression": go}), Some(&session)).await;
                        let _ = cdp.call("Target.closeTarget", json!({"targetId": id}), None).await;
                    });
                }
                Popup::Wait => {
                    // Only the first sighting starts the timer.
                    if waiting.insert(id.to_string(), opener).is_none() {
                        let (cdp, id) = (cdp.clone(), id.to_string());
                        tokio::spawn(async move {
                            tokio::time::sleep(POPUP_WAIT).await;
                            let _ = cdp.call("Target.closeTarget", json!({"targetId": id}), None).await;
                        });
                    }
                }
                Popup::Close => {
                    waiting.remove(id);
                    close_target(cdp, id.to_string());
                }
            }
        }
        // Refs name nodes of one document: a new document in the main frame voids them.
        "Page.frameNavigated" if event.params["frame"]["parentId"].is_null() => {
            let session = event.session.as_deref();
            if let Some(tab) = inner.lock().unwrap().tabs.values_mut().find(|t| Some(t.session.as_str()) == session) {
                tab.refs.clear();
            }
        }
        // A tab that was closed or crashed is forgotten, so the next request makes a new one.
        "Target.targetDestroyed" | "Target.targetCrashed" => {
            let Some(id) = event.params["targetId"].as_str() else { return };
            waiting.remove(id);
            let removed = {
                let mut inner = inner.lock().unwrap();
                let chat = inner.tabs.iter().find(|(_, t)| t.target == id).map(|(c, _)| c.clone());
                chat.and_then(|c| inner.tabs.remove(&c)).is_some()
            };
            if removed && event.method == "Target.targetCrashed" {
                close_target(cdp, id.to_string());
            }
        }
        // File choosers are intercepted and never answered, so no file is picked.
        _ => {}
    }
}

/// Returns the running browser, replacing it when there is none or it died or lost its
/// pipe. The old process is killed and gone before the new one starts, because it holds the
/// profile lock. Call with the gate held.
pub(crate) async fn restart(state: &BrowserState, installed: &Installed, profile: &Path) -> Result<Cdp, String> {
    if let Some(cdp) = state.alive() {
        return Ok(cdp);
    }
    let (old, gone, sessions) = {
        let mut inner = state.inner.lock().unwrap();
        inner.cdp = None;
        // Tabs of the old browser are gone with it.
        let (gone, sessions): (Vec<String>, Vec<String>) = inner.tabs.drain().map(|(chat, tab)| (chat, tab.session)).unzip();
        (inner.child.take(), gone, sessions)
    };
    if let Some(mut old) = old {
        kill_and_wait(&mut old).await;
    }
    state.pane.forget_tabs(sessions);
    state.pane.gone(gone);
    if state.closing.load(Ordering::SeqCst) {
        return Err("OpenTerm is closing.".into());
    }
    let mut running = spawn(installed, profile).await?;
    match configure(&running.cdp).await {
        Ok(home) => state.pane.focus.set_home(home),
        Err(e) => {
            kill_and_wait(&mut running.child).await;
            return Err(e);
        }
    }
    pump(state, running.cdp.clone(), running.events);
    let mut inner = state.inner.lock().unwrap();
    if state.closing.load(Ordering::SeqCst) {
        drop(inner);
        kill_and_wait(&mut running.child).await;
        return Err("OpenTerm is closing.".into());
    }
    inner.cdp = Some(running.cdp.clone());
    inner.child = Some(running.child);
    Ok(running.cdp)
}

/// The folder of all the browser's profiles.
pub fn profile_root(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join(PROFILE_DIR))
}

/// Where an earlier build's browser kept the cache of the profiles in `profile_root`.
pub fn old_cache_root(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_cache_dir().map_err(|e| e.to_string())?.join(PROFILE_DIR))
}

async fn start_locked(app: &AppHandle, state: &BrowserState) -> Result<Cdp, String> {
    if let Some(cdp) = state.alive() {
        return Ok(cdp);
    }
    if !AVAILABLE {
        return Err(NOT_HERE.into());
    }
    let home = dirs::home_dir().unwrap_or_default();
    let installed = find_browser(&home, |p| p.exists()).ok_or(NO_BROWSER)?;
    let profile = profile_root(app)?.join(installed.vendor);
    std::fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
    restart(state, &installed, &profile).await
}

async fn open_tab(cdp: &Cdp) -> Result<Tab, String> {
    // In the background: it rests until someone watches it or acts in it (`browser_focus`).
    let target = cdp.call("Target.createTarget", json!({"url": "about:blank", "background": true}), None).await?["targetId"].as_str().ok_or("no target id")?.to_string();
    match attach(cdp, &target).await {
        Ok(session) => Ok(Tab { target, session, refs: HashMap::new() }),
        Err(e) => {
            let _ = cdp.call("Target.closeTarget", json!({"targetId": target}), None).await;
            Err(e)
        }
    }
}

async fn attach(cdp: &Cdp, target: &str) -> Result<String, String> {
    let attached: Value = cdp.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None).await?;
    let session = attached["sessionId"].as_str().ok_or("no session id")?.to_string();
    cdp.call("Page.enable", json!({}), Some(&session)).await?;
    // Lifecycle events name the document they belong to, so a load can be matched to its navigation.
    cdp.call("Page.setLifecycleEventsEnabled", json!({"enabled": true}), Some(&session)).await?;
    // A fixed page area at scale factor 1, so screenshot pixels and click points agree.
    let metrics = json!({"width": VIEWPORT.0, "height": VIEWPORT.1, "deviceScaleFactor": 1, "mobile": false});
    cdp.call("Emulation.setDeviceMetricsOverride", metrics, Some(&session)).await?;
    cdp.call("Page.setInterceptFileChooserDialog", json!({"enabled": true}), Some(&session)).await?;
    Ok(session)
}

/// The tab of a chat, created on first use, and the session to drive it with.
pub async fn tab(app: &AppHandle, chat_id: &str) -> Result<(Cdp, String), String> {
    let state = app.state::<BrowserState>();
    // A tab of a running browser is returned without the gate, so a slow start of another
    // chat's tab does not hold this one back.
    if let Some(found) = existing_tab(&state, chat_id) {
        return Ok(found);
    }
    let _gate = state.gate.lock().await;
    state.refuse_deleted(chat_id)?;
    let cdp = start_locked(app, &state).await?;
    tab_on(&state, cdp, chat_id).await
}

pub(crate) fn existing_tab(state: &BrowserState, chat_id: &str) -> Option<(Cdp, String)> {
    let cdp = state.alive()?;
    let session = state.inner.lock().unwrap().tabs.get(chat_id)?.session.clone();
    Some((cdp, session))
}

/// The chat's tab on a running browser, created when missing. Call with the gate held.
pub(crate) async fn tab_on(state: &BrowserState, cdp: Cdp, chat_id: &str) -> Result<(Cdp, String), String> {
    if let Some(session) = state.inner.lock().unwrap().tabs.get(chat_id).map(|t| t.session.clone()) {
        return Ok((cdp, session));
    }
    state.refuse_deleted(chat_id)?;
    let tab = open_tab(&cdp).await?;
    let (target, session) = (tab.target.clone(), tab.session.clone());
    state.inner.lock().unwrap().tabs.insert(chat_id.to_string(), tab);
    // A tab closed before it was in the map left no event to act on: look again now that it is.
    if cdp.call("Target.getTargetInfo", json!({"targetId": target}), None).await.is_err() {
        let mut inner = state.inner.lock().unwrap();
        if inner.tabs.get(chat_id).is_some_and(|t| t.target == target) {
            inner.tabs.remove(chat_id);
        }
        return Err("The browser tab closed while it was being opened. Try again.".into());
    }
    crate::browser_pane::tab_created(state, &cdp, chat_id, &session).await;
    Ok((cdp, session))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn knows(list: &'static [&'static str]) -> impl Fn(&Path) -> bool {
        move |p| list.iter().any(|k| Path::new(k) == p)
    }

    #[test]
    fn finds_in_preference_order() {
        let found = find_browser(
            Path::new("/Users/me"),
            knows(&[
                "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
                "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            ]),
        )
        .unwrap();
        assert_eq!(found.vendor, "edge");
    }

    #[test]
    fn finds_in_home_applications() {
        let found = find_browser(
            Path::new("/Users/me"),
            knows(&["/Users/me/Applications/Chromium.app/Contents/MacOS/Chromium"]),
        )
        .unwrap();
        assert_eq!(found.vendor, "chromium");
    }

    #[test]
    fn none_found() {
        assert!(find_browser(Path::new("/Users/me"), |_| false).is_none());
    }

    #[test]
    fn launch_args_use_pipe_not_port() {
        let args = launch_args(Path::new("/tmp/p"));
        assert!(args.contains(&"--remote-debugging-pipe".to_string()));
        assert!(!args.iter().any(|a| a.starts_with("--remote-debugging-port")));
        assert!(args.contains(&"--user-data-dir=/tmp/p".to_string()));
        assert!(args.contains(&"--disk-cache-dir=/tmp/p/Cache".to_string()));
    }

    #[tokio::test]
    async fn child_gets_pipe_on_fds_3_and_4_and_nothing_else() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // Echoes fd 3 to fd 4.
        let script = "cat <&3 >&4";
        let (mut child, mut tx, mut rx) = launch(Path::new("/bin/sh"), &["-c".into(), script.into()]).unwrap();
        tx.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        rx.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
        // Closing our write end gives the child EOF, so it exits and we see EOF too.
        drop(tx);
        assert_eq!(rx.read(&mut buf).await.unwrap(), 0);
        assert!(child.wait().await.unwrap().success());
    }

    #[tokio::test]
    async fn parent_ends_do_not_leak_into_other_children() {
        let (_child, tx, rx) = launch(Path::new("/bin/sleep"), &["5".into()]).unwrap();
        let (a, b) = (std::os::fd::AsRawFd::as_raw_fd(&tx), std::os::fd::AsRawFd::as_raw_fd(&rx));
        let out = Command::new("/bin/sh")
            .args(["-c", &format!("test -e /dev/fd/{a} || test -e /dev/fd/{b}; echo $?")])
            .output()
            .await
            .unwrap();
        // Exit status 1 from `test`: neither number is open in the other child.
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "1");
    }

    /// Needs an installed browser. Uses a temp profile and kills only what it starts.
    #[tokio::test]
    #[ignore]
    async fn real_browser_opens_tab() {
        let installed = find_browser(&dirs::home_dir().unwrap(), |p| p.exists()).expect("no browser installed");
        let profile = std::env::temp_dir().join(format!("openterm-browser-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&profile).unwrap();
        let mut running = spawn(&installed, &profile).await.unwrap();
        configure(&running.cdp).await.unwrap();
        pump(&BrowserState::default(), running.cdp.clone(), running.events);
        let cdp = running.cdp.clone();

        let tab = open_tab(&cdp).await.unwrap();
        let eval = cdp.call("Runtime.evaluate", json!({"expression": "1+1"}), Some(&tab.session)).await.unwrap();
        assert_eq!(eval["result"]["value"], 2);

        // A popup is closed, our own tab stays.
        cdp.call("Runtime.evaluate", json!({"expression": "window.open('about:blank'); 0", "userGesture": true}), Some(&tab.session)).await.unwrap();
        let mut ours_only = false;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let targets = cdp.call("Target.getTargets", json!({}), None).await.unwrap();
            let popups = targets["targetInfos"].as_array().unwrap().iter().filter(|t| t["type"] == "page" && t["openerId"].as_str().is_some_and(|s| !s.is_empty())).count();
            let mine = targets["targetInfos"].as_array().unwrap().iter().any(|t| t["targetId"] == tab.target.as_str());
            if popups == 0 && mine {
                ours_only = true;
                break;
            }
        }
        assert!(ours_only, "popup was not closed");

        // A second start on the same profile fails fast with the in-use error.
        let started = std::time::Instant::now();
        let second = spawn(&installed, &profile).await;
        assert_eq!(second.err().as_deref(), Some(IN_USE));
        assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());

        kill(&mut running.child);
        let _ = running.child.wait().await;
        let _ = std::fs::remove_dir_all(&profile);
    }

    async fn restart_fixture() -> (BrowserState, Installed, PathBuf) {
        let installed = find_browser(&dirs::home_dir().unwrap(), |p| p.exists()).expect("no browser installed");
        let profile = std::env::temp_dir().join(format!("openterm-browser-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&profile).unwrap();
        (BrowserState::default(), installed, profile)
    }

    fn fake_tab() -> Tab {
        Tab { target: "t".into(), session: "s".into(), refs: HashMap::new() }
    }

    async fn assert_restarted(state: &BrowserState, installed: &Installed, profile: &Path) {
        let cdp = restart(state, installed, profile).await.unwrap();
        cdp.call("Browser.getVersion", json!({}), None).await.unwrap();
        assert!(state.inner.lock().unwrap().tabs.is_empty());
        let child = state.inner.lock().unwrap().child.take();
        if let Some(mut c) = child {
            kill_and_wait(&mut c).await;
        }
        let _ = std::fs::remove_dir_all(profile);
    }

    #[tokio::test]
    #[ignore]
    async fn restart_after_pipe_closed_with_process_alive() {
        let (state, installed, profile) = restart_fixture().await;
        restart(&state, &installed, &profile).await.unwrap();
        // Swap in a connection whose pipe is closed while the process keeps running.
        let (a, b) = tokio::io::duplex(64);
        drop(b);
        let (r, w) = tokio::io::split(a);
        let (dead, _events) = Cdp::new(w, r);
        for _ in 0..50 {
            if dead.closed() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(dead.closed());
        {
            let mut inner = state.inner.lock().unwrap();
            inner.cdp = Some(dead);
            inner.tabs.insert("chat".into(), fake_tab());
        }
        assert_restarted(&state, &installed, &profile).await;
    }

    #[tokio::test]
    #[ignore]
    async fn restart_after_process_killed() {
        let (state, installed, profile) = restart_fixture().await;
        restart(&state, &installed, &profile).await.unwrap();
        state.inner.lock().unwrap().tabs.insert("chat".into(), fake_tab());
        {
            let mut inner = state.inner.lock().unwrap();
            let child = inner.child.as_mut().unwrap();
            kill(child);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_restarted(&state, &installed, &profile).await;
    }

    #[tokio::test]
    #[ignore]
    async fn no_start_after_shutdown_flag() {
        let (state, installed, profile) = restart_fixture().await;
        state.closing.store(true, Ordering::SeqCst);
        assert!(restart(&state, &installed, &profile).await.is_err());
        assert!(state.inner.lock().unwrap().child.is_none());
        let _ = std::fs::remove_dir_all(&profile);
    }

    #[test]
    fn popup_action_by_address() {
        assert_eq!(popup_action("https://a.com/x"), Popup::Open);
        assert_eq!(popup_action("HTTP://a.com"), Popup::Open);
        assert_eq!(popup_action(""), Popup::Wait);
        assert_eq!(popup_action("about:blank"), Popup::Wait);
        for other in ["file:///etc/passwd", "chrome://settings", "javascript:alert(1)", "data:text/html,x", "blob:https://a.com/x"] {
            assert_eq!(popup_action(other), Popup::Close, "{other}");
        }
    }

    fn event(method: &str, params: Value) -> Event {
        Event { method: method.into(), params, session: None }
    }

    #[tokio::test]
    async fn closed_and_crashed_tabs_leave_the_map() {
        let state = BrowserState::default();
        let (a, b) = tokio::io::duplex(64);
        drop(b);
        let (r, w) = tokio::io::split(a);
        let (cdp, _events) = Cdp::new(w, r);
        let mut waiting = HashMap::new();
        for method in ["Target.targetDestroyed", "Target.targetCrashed"] {
            state.add_tab("chat", fake_tab());
            state.add_tab("other", Tab { target: "t2".into(), ..fake_tab() });
            handle(&cdp, &state.inner, &mut waiting, event(method, json!({"targetId": "t"})));
            assert!(state.tab_ids("chat").is_none(), "{method}");
            assert!(state.tab_ids("other").is_some(), "{method}");
        }
    }

    #[tokio::test]
    async fn a_main_frame_navigation_drops_the_refs() {
        let state = BrowserState::default();
        let (a, b) = tokio::io::duplex(64);
        drop(b);
        let (r, w) = tokio::io::split(a);
        let (cdp, _events) = Cdp::new(w, r);
        let mut waiting = HashMap::new();
        let mut tab = fake_tab();
        tab.refs.insert("e1".into(), RefInfo { node: 7, role: "button".into(), name: "Go".into() });
        state.add_tab("chat", tab);
        let with_session = |params: Value| Event { method: "Page.frameNavigated".into(), params, session: Some("s".into()) };
        // A frame inside the page keeps them.
        handle(&cdp, &state.inner, &mut waiting, with_session(json!({"frame": {"id": "f", "parentId": "main"}})));
        assert_eq!(state.ref_node("chat", "e1"), Some(7));
        handle(&cdp, &state.inner, &mut waiting, with_session(json!({"frame": {"id": "main"}})));
        assert_eq!(state.ref_node("chat", "e1"), None);
    }

    fn sink(state: &BrowserState) -> Arc<StdMutex<Vec<String>>> {
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let log = seen.clone();
        state.set_sink(Arc::new(move |name, payload| {
            if name == "browser-gone" {
                log.lock().unwrap().push(payload["chatId"].as_str().unwrap().to_string());
            }
        }));
        seen
    }

    #[tokio::test]
    async fn a_browser_that_died_tells_the_page_its_tabs_are_gone() {
        let state = BrowserState::default();
        let gone = sink(&state);
        let (a, b) = tokio::io::duplex(64);
        let (r, w) = tokio::io::split(a);
        let (cdp, events) = Cdp::new(w, r);
        state.inner.lock().unwrap().cdp = Some(cdp.clone());
        state.add_tab("chat", fake_tab());
        state.pane().watch_add("chat", "w");
        pump(&state, cdp, events);
        drop(b);
        for _ in 0..100 {
            if !gone.lock().unwrap().is_empty() { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(*gone.lock().unwrap(), ["chat"]);
        assert!(state.tab_ids("chat").is_none());
        // the watch stays, for the tab that comes next
        assert!(state.pane().watching("chat"));
    }

    #[tokio::test]
    async fn an_old_browsers_pump_never_clears_a_new_browsers_tabs() {
        let state = BrowserState::default();
        let gone = sink(&state);
        let (a, b) = tokio::io::duplex(64);
        let (r, w) = tokio::io::split(a);
        let (old, events) = Cdp::new(w, r);
        pump(&state, old, events);
        // the state already holds a newer connection, with a tab
        let (a2, _b2) = tokio::io::duplex(64);
        let (r2, w2) = tokio::io::split(a2);
        let (new, _events2) = Cdp::new(w2, r2);
        state.inner.lock().unwrap().cdp = Some(new);
        state.add_tab("chat", fake_tab());
        drop(b);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(state.tab_ids("chat").is_some());
        assert!(gone.lock().unwrap().is_empty());
    }
}
