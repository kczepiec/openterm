//! The built-in browser: an installed Chromium-family browser run headless and driven over
//! `--remote-debugging-pipe`. One browser process serves every chat; each chat gets one tab.

use crate::cdp::{Cdp, Event};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex as StdMutex;
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tokio::net::unix::pipe;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, Mutex};

const NO_BROWSER: &str = "No Chromium browser found. Install Google Chrome, Microsoft Edge, Brave or Chromium to use the OpenTerm browser.";
const IN_USE: &str = "The browser profile is in use by another OpenTerm or the browser failed to start.";
const FIRST_REPLY: Duration = Duration::from_secs(10);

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
        "--remote-debugging-pipe".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--window-size=1280,800".into(),
        "about:blank".into(),
    ]
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize)]
pub enum Control {
    Agent,
    User,
}

pub struct Tab {
    pub target: String,
    pub session: String,
    pub control: Control,
    pub refs: HashMap<String, i64>,
}

#[derive(Default)]
struct Inner {
    child: Option<Child>,
    cdp: Option<Cdp>,
    tabs: HashMap<String, Tab>,
}

#[derive(Default)]
pub struct BrowserState {
    // Never held across an await.
    inner: StdMutex<Inner>,
    // Serializes starting the browser and creating tabs, so two chats asking at once
    // get one browser and one tab each.
    gate: Mutex<()>,
    // Set when OpenTerm exits: no browser may be started or kept after that.
    closing: AtomicBool,
}

impl BrowserState {
    /// The connection of a browser that is still running.
    fn alive(&self) -> Option<Cdp> {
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
fn kill(child: &mut Child) {
    if let Some(pid) = child.id() {
        unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
    }
    let _ = child.start_kill();
}

/// Kills the browser and waits (bounded) until it is gone, so its profile lock is released.
async fn kill_and_wait(child: &mut Child) {
    kill(child);
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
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

fn cloexec(fd: RawFd) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
    }
}

fn nonblocking(fd: RawFd) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
}

/// A pipe with close-on-exec set on both ends: (read, write).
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

/// Settings every browser gets right after it starts.
async fn configure(cdp: &Cdp) -> Result<(), String> {
    cdp.call("Browser.setDownloadBehavior", json!({"behavior": "deny"}), None).await?;
    // Target events let the pump close popups.
    cdp.call("Target.setDiscoverTargets", json!({"discover": true}), None).await?;
    Ok(())
}

/// Reacts to browser events until the browser goes away.
fn pump(cdp: Cdp, mut events: mpsc::UnboundedReceiver<Event>) {
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            handle(&cdp, event);
        }
    });
}

fn handle(cdp: &Cdp, event: Event) {
    match event.method.as_str() {
        // Pages never wait on a dialog: it is dismissed.
        "Page.javascriptDialogOpening" => {
            let cdp = cdp.clone();
            tokio::spawn(async move {
                let _ = cdp.call("Page.handleJavaScriptDialog", json!({"accept": false}), event.session.as_deref()).await;
            });
        }
        // A page opened by another page was not created by us and nobody manages it.
        "Target.targetCreated" => {
            let info = &event.params["targetInfo"];
            if info["type"] == "page" && info["openerId"].as_str().is_some_and(|s| !s.is_empty()) {
                if let Some(id) = info["targetId"].as_str().map(String::from) {
                    let cdp = cdp.clone();
                    tokio::spawn(async move {
                        let _ = cdp.call("Target.closeTarget", json!({"targetId": id}), None).await;
                    });
                }
            }
        }
        // File choosers are intercepted and never answered, so no file is picked.
        _ => {}
    }
}

/// Returns the running browser, replacing it when there is none or it died or lost its
/// pipe. The old process is killed and gone before the new one starts, because it holds the
/// profile lock. Call with the gate held.
async fn restart(state: &BrowserState, installed: &Installed, profile: &Path) -> Result<Cdp, String> {
    if let Some(cdp) = state.alive() {
        return Ok(cdp);
    }
    let old = {
        let mut inner = state.inner.lock().unwrap();
        inner.cdp = None;
        // Tabs of the old browser are gone with it.
        inner.tabs.clear();
        inner.child.take()
    };
    if let Some(mut old) = old {
        kill_and_wait(&mut old).await;
    }
    if state.closing.load(Ordering::SeqCst) {
        return Err("OpenTerm is closing.".into());
    }
    let mut running = spawn(installed, profile).await?;
    if let Err(e) = configure(&running.cdp).await {
        kill_and_wait(&mut running.child).await;
        return Err(e);
    }
    pump(running.cdp.clone(), running.events);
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

async fn start_locked(app: &AppHandle, state: &BrowserState) -> Result<Cdp, String> {
    if let Some(cdp) = state.alive() {
        return Ok(cdp);
    }
    let home = dirs::home_dir().unwrap_or_default();
    let installed = find_browser(&home, |p| p.exists()).ok_or(NO_BROWSER)?;
    let profile = app.path().app_data_dir().map_err(|e| e.to_string())?.join("browser-profile").join(installed.vendor);
    std::fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
    restart(state, &installed, &profile).await
}

pub async fn ensure(app: &AppHandle) -> Result<Cdp, String> {
    let state = app.state::<BrowserState>();
    let _gate = state.gate.lock().await;
    start_locked(app, &state).await
}

async fn open_tab(cdp: &Cdp) -> Result<Tab, String> {
    let target = cdp.call("Target.createTarget", json!({"url": "about:blank"}), None).await?["targetId"].as_str().ok_or("no target id")?.to_string();
    match attach(cdp, &target).await {
        Ok(session) => Ok(Tab { target, session, control: Control::Agent, refs: HashMap::new() }),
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
    cdp.call("Page.setInterceptFileChooserDialog", json!({"enabled": true}), Some(&session)).await?;
    Ok(session)
}

/// The tab of a chat, created on first use, and the session to drive it with.
pub async fn tab(app: &AppHandle, chat_id: &str) -> Result<(Cdp, String), String> {
    let state = app.state::<BrowserState>();
    let _gate = state.gate.lock().await;
    let cdp = start_locked(app, &state).await?;
    if let Some(tab) = state.inner.lock().unwrap().tabs.get(chat_id) {
        return Ok((cdp, tab.session.clone()));
    }
    let tab = open_tab(&cdp).await?;
    let session = tab.session.clone();
    state.inner.lock().unwrap().tabs.insert(chat_id.to_string(), tab);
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
        pump(running.cdp.clone(), running.events);
        let cdp = running.cdp.clone();

        let tab = open_tab(&cdp).await.unwrap();
        let eval = cdp.call("Runtime.evaluate", json!({"expression": "1+1"}), Some(&tab.session)).await.unwrap();
        assert_eq!(eval["result"]["value"], 2);

        // A popup is closed, our own tab stays.
        cdp.call("Runtime.evaluate", json!({"expression": "window.open('about:blank'); 0", "userGesture": true}), Some(&tab.session)).await.unwrap();
        let mut ours_only = false;
        for _ in 0..40 {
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
        Tab { target: "t".into(), session: "s".into(), control: Control::Agent, refs: HashMap::new() }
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
}
