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
/// How long the browser may take to quit by itself before it is killed.
const QUIT_WAIT: Duration = Duration::from_secs(3);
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
    // The process group of a browser that was told to quit, and when it is killed. Whoever waits for it
    // has taken `child` out, so without this an exit of OpenTerm in that time would not know of it.
    #[cfg(unix)]
    quitting: Option<(i32, std::time::Instant)>,
}

impl Inner {
    /// Who holds the chat's browser; see `BrowserState::control`.
    pub(crate) fn control(&self, chat_id: &str) -> Control {
        if chat_id == USER_CHAT { Control::User } else { self.controls.get(chat_id).copied().unwrap_or(Control::Agent) }
    }

    /// Takes the browser out, for `quit`.
    pub(crate) fn take_browser(&mut self) -> (Option<Cdp>, Option<Child>) {
        #[cfg(unix)]
        if let Some(pid) = self.child.as_ref().and_then(|c| c.id()) {
            self.quitting = Some((pid as i32, std::time::Instant::now() + QUIT_WAIT));
        }
        (self.cdp.take(), self.child.take())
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

/// Ends the note of a browser that is quitting. If the wait for it was cut off, as a call can be,
/// the browser is killed now.
#[cfg(unix)]
struct QuitNote<'a>(&'a BrowserState, bool);

#[cfg(unix)]
impl Drop for QuitNote<'_> {
    fn drop(&mut self) {
        if let (Some((group, _)), false) = (self.0.inner.lock().unwrap().quitting.take(), self.1) {
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }
}

/// Asks the browser to quit and waits until it and every process it started are gone. Only then is
/// what it saves with a delay, such as the cookies of a login made just before, on the disk. What has
/// not quit in `QUIT_WAIT` is killed. `cdp` and `child` come from `Inner::take_browser`.
pub(crate) async fn quit(state: &BrowserState, cdp: Option<Cdp>, child: &mut Child) {
    #[cfg(unix)]
    let mut note = QuitNote(state, false);
    #[cfg(not(unix))]
    let _ = state;
    if let Some(cdp) = cdp {
        drop(cdp.start("Browser.close", json!({}), None));
    }
    #[cfg(unix)]
    let group = child.id().map(|pid| pid as i32);
    let gone = async {
        let _ = child.wait().await;
        #[cfg(unix)]
        while group.is_some_and(|group| unsafe { libc::killpg(group, 0) } == 0) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    if tokio::time::timeout(QUIT_WAIT, gone).await.is_err() {
        #[cfg(unix)]
        if let Some(group) = group {
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
        kill_and_wait(child).await;
    }
    #[cfg(unix)]
    {
        note.1 = true;
    }
}

/// Called when OpenTerm exits, also for the restart after an update. Waits until the browser is gone.
pub fn shutdown(app: &AppHandle) {
    tauri::async_runtime::block_on(shutdown_with(&app.state::<BrowserState>()));
}

async fn shutdown_with(state: &BrowserState) {
    state.closing.store(true, Ordering::SeqCst);
    let (cdp, child) = {
        let mut inner = state.inner.lock().unwrap();
        inner.tabs.clear();
        inner.take_browser()
    };
    if let Some(mut child) = child {
        quit(state, cdp, &mut child).await;
    }
    // One that is being cleared or replaced right now: let it have the rest of its time.
    #[cfg(unix)]
    loop {
        let Some((group, until)) = state.inner.lock().unwrap().quitting else { return };
        if std::time::Instant::now() >= until {
            unsafe { libc::killpg(group, libc::SIGKILL) };
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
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
/// pipe. The old process has quit or is killed, and gone, before the new one starts, because it holds the
/// profile lock. Call with the gate held.
pub(crate) async fn restart(state: &BrowserState, installed: &Installed, profile: &Path) -> Result<Cdp, String> {
    if let Some(cdp) = state.alive() {
        return Ok(cdp);
    }
    let (cdp, old, gone, sessions) = {
        let mut inner = state.inner.lock().unwrap();
        // Tabs of the old browser are gone with it.
        let (gone, sessions): (Vec<String>, Vec<String>) = inner.tabs.drain().map(|(chat, tab)| (chat, tab.session)).unzip();
        let (cdp, old) = inner.take_browser();
        (cdp, old, gone, sessions)
    };
    if let Some(mut old) = old {
        quit(state, cdp, &mut old).await;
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

    // --- quitting ---

    /// A browser on a temp profile that is killed, and the profile removed, also when a test fails.
    struct Quitting {
        state: BrowserState,
        installed: Installed,
        profile: PathBuf,
        pids: Vec<i32>,
    }

    impl Drop for Quitting {
        fn drop(&mut self) {
            for pid in &self.pids {
                unsafe { libc::killpg(*pid, libc::SIGKILL) };
            }
            let _ = std::fs::remove_dir_all(&self.profile);
        }
    }

    impl Quitting {
        async fn new() -> Self {
            let (state, installed, profile) = restart_fixture().await;
            Quitting { state, installed, profile, pids: vec![] }
        }

        /// A running browser with a tab on `url`, fully loaded.
        async fn open(&mut self, url: &str) -> (Cdp, String) {
            let cdp = restart(&self.state, &self.installed, &self.profile).await.unwrap();
            self.pids.push(self.state.inner.lock().unwrap().child.as_ref().unwrap().id().unwrap() as i32);
            let (cdp, session) = tab_on(&self.state, cdp, "chat").await.unwrap();
            let mut pages = self.state.subscribe();
            cdp.call("Page.navigate", json!({"url": url}), Some(&session)).await.unwrap();
            let loaded = async { while pages.recv().await.unwrap().method != "Page.loadEventFired" {} };
            tokio::time::timeout(Duration::from_secs(10), loaded).await.expect("page did not load");
            (cdp, session)
        }

        /// Whether any process of the last browser is left.
        fn left(&self) -> bool {
            group_alive(*self.pids.last().unwrap())
        }
    }

    fn group_alive(pid: i32) -> bool {
        unsafe { libc::killpg(pid, 0) == 0 }
    }

    /// A site that signs in whoever opens /login, and says on / whether the visitor is signed in.
    async fn serve_login() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let cookie = if request.starts_with("GET /login") { "Set-Cookie: login=made-up; Max-Age=86400\r\n" } else { "" };
                    let body = format!("<!doctype html><title>{}</title><textarea id=t></textarea>", if request.contains("login=made-up") { "in" } else { "out" });
                    let _ = sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{cookie}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        site
    }

    async fn value(cdp: &Cdp, session: &str, expression: &str) -> Value {
        cdp.call("Runtime.evaluate", json!({"expression": expression, "userGesture": true}), Some(session)).await.unwrap()["result"]["value"].clone()
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_login_made_just_before_openterm_exits_survives() {
        let mut q = Quitting::new().await;
        let site = serve_login().await;
        q.open(&format!("{site}/login")).await;
        let started = std::time::Instant::now();
        shutdown_with(&q.state).await;
        println!("exit took {:?}", started.elapsed());
        assert!(!q.left(), "a browser process is left");
        assert!(started.elapsed() < Duration::from_secs(2), "took {:?}", started.elapsed());
        assert!(q.state.inner.lock().unwrap().child.is_none());
        // the next start of OpenTerm
        q.state = BrowserState::default();
        let (cdp, session) = q.open(&site).await;
        assert_eq!(value(&cdp, &session, "document.title").await, "in");
    }

    /// Opens a page that does `before`, exits, and returns how long that took.
    async fn exit_with(before: &str) -> Duration {
        let mut q = Quitting::new().await;
        let site = serve_login().await;
        let (cdp, session) = q.open(&format!("{site}/login")).await;
        // typed text makes the page count as used, which a "leave site?" question needs
        cdp.call("Runtime.evaluate", json!({"expression": "t.focus()", "userGesture": true}), Some(&session)).await.unwrap();
        for kind in ["keyDown", "keyUp"] {
            cdp.call("Input.dispatchKeyEvent", json!({"type": kind, "key": "a", "code": "KeyA", "text": "a", "windowsVirtualKeyCode": 65}), Some(&session)).await.unwrap();
        }
        assert_eq!(value(&cdp, &session, "t.value").await, "a");
        value(&cdp, &session, before).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let started = std::time::Instant::now();
        shutdown_with(&q.state).await;
        let took = started.elapsed();
        println!("{before}: exit took {took:?}");
        assert!(!q.left(), "a browser process is left");
        q.state = BrowserState::default();
        let (cdp, session) = q.open(&site).await;
        assert_eq!(value(&cdp, &session, "document.title").await, "in", "{before}: the login is lost");
        took
    }

    #[tokio::test]
    #[ignore]
    async fn real_an_open_dialog_or_a_leave_question_does_not_block_the_exit() {
        for before in [
            "setTimeout(() => alert('hello'), 0); 0",
            "setTimeout(() => { while (confirm('again?') || true) {} }, 0); 0",
            "addEventListener('beforeunload', e => { e.preventDefault(); e.returnValue = 'x' }); 0",
        ] {
            let took = exit_with(before).await;
            assert!(took < Duration::from_secs(2), "{before}: took {took:?}");
        }
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_browser_that_does_not_quit_is_killed_after_the_wait() {
        let mut q = Quitting::new().await;
        q.open("data:text/html,x").await;
        unsafe { libc::kill(*q.pids.last().unwrap(), libc::SIGSTOP) };
        let started = std::time::Instant::now();
        shutdown_with(&q.state).await;
        let took = started.elapsed();
        assert!(took >= QUIT_WAIT && took < QUIT_WAIT + Duration::from_secs(1), "took {took:?}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!q.left(), "a browser process is left");
    }

    #[tokio::test]
    #[ignore]
    async fn real_an_exit_while_a_hung_browser_is_cleared_or_replaced_kills_it() {
        for clearing in [true, false] {
            let mut q = Quitting::new().await;
            q.open("data:text/html,x").await;
            unsafe { libc::kill(*q.pids.last().unwrap(), libc::SIGSTOP) };
            if !clearing {
                // the pipe is lost, so the browser is replaced
                let (a, _) = tokio::io::duplex(64);
                let (r, w) = tokio::io::split(a);
                let dead = Cdp::new(w, r).0;
                while !dead.closed() { tokio::time::sleep(Duration::from_millis(10)).await; }
                q.state.inner.lock().unwrap().cdp = Some(dead);
            }
            let started = std::time::Instant::now();
            let stop = async {
                if clearing {
                    let _ = crate::browser_pane::clear_data_with(&q.state, &q.profile, &q.profile.join("none")).await;
                } else {
                    assert!(restart(&q.state, &q.installed, &q.profile).await.is_err(), "a browser started during the exit");
                }
            };
            let exit = async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                shutdown_with(&q.state).await;
                // what OpenTerm leaves when its process ends here
                tokio::time::sleep(Duration::from_millis(200)).await;
                (started.elapsed(), q.left())
            };
            let (_, (took, left)) = tokio::join!(stop, exit);
            assert!(!left, "clearing {clearing}: a browser process is left after {took:?}");
            assert!(took < QUIT_WAIT + Duration::from_secs(1), "clearing {clearing}: took {took:?}");
        }
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_wait_that_is_cut_off_kills_the_browser_and_forgets_it() {
        let mut q = Quitting::new().await;
        q.open("data:text/html,x").await;
        unsafe { libc::kill(*q.pids.last().unwrap(), libc::SIGSTOP) };
        let (cdp, child) = q.state.inner.lock().unwrap().take_browser();
        let mut child = child.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(300), quit(&q.state, cdp, &mut child)).await.is_err());
        // its number may belong to another program later, so nothing may be kept to kill
        assert!(q.state.inner.lock().unwrap().quitting.is_none());
        let _ = child.wait().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!q.left(), "a browser process is left");
    }

    const CRASH_PROFILE: &str = "OPENTERM_TEST_CRASH_PROFILE";

    /// Not a test of its own: the process `real_no_browser_stays_after_openterm_is_killed` kills.
    #[tokio::test]
    #[ignore]
    async fn real_crash_helper() {
        let Ok(profile) = std::env::var(CRASH_PROFILE) else { return };
        let (state, installed, _unused) = restart_fixture().await;
        let _ = std::fs::remove_dir_all(_unused);
        let cdp = restart(&state, &installed, Path::new(&profile)).await.unwrap();
        let pid = state.inner.lock().unwrap().child.as_ref().unwrap().id().unwrap();
        let (cdp, session) = tab_on(&state, cdp, "chat").await.unwrap();
        value(&cdp, &session, "setTimeout(() => alert('hello'), 0); 0").await;
        std::fs::write(Path::new(&profile).join("pid"), pid.to_string()).unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
    }

    #[tokio::test]
    #[ignore]
    async fn real_no_browser_stays_after_openterm_is_killed() {
        let mut q = Quitting::new().await;
        let mut openterm = Command::new(std::env::current_exe().unwrap())
            .args(["browser::tests::real_crash_helper", "--exact", "--ignored"])
            .env(CRASH_PROFILE, &q.profile)
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let file = q.profile.join("pid");
        for _ in 0..200 {
            if file.exists() { break; }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        q.pids.push(std::fs::read_to_string(&file).unwrap().parse().unwrap());
        assert!(q.left());
        openterm.kill().await.unwrap();
        let started = std::time::Instant::now();
        while q.left() && started.elapsed() < Duration::from_secs(10) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        println!("gone after {:?}", started.elapsed());
        assert!(!q.left(), "a browser process is left");
    }
}
