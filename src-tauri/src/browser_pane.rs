//! The browser pane's side of the browser: the live picture, the user's own mouse and keyboard,
//! who holds the browser, and the commands the page calls. The user's keystrokes go from
//! `browser_input` straight to the browser and nowhere else: not to a log, not into an error,
//! not to disk. So `UserInput` has no `Debug`, and every error here is fixed text.

use crate::browser::{self, BrowserState, Control, Inner, VIEWPORT};
use crate::browser_focus::{Acting, Focus, rest_later, wake};
use crate::browser_tools::check_url;
use crate::cdp::{Cdp, Event};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tokio::runtime::Handle;
use tokio::sync::{Mutex, Notify};

/// The chat id of the user's own tab (the full-size view): always in the user's hands, and no
/// agent may use it.
pub const USER_CHAT: &str = "user";

/// At most about 15 pictures a second: the next one is only asked for this long after the last.
const FRAME_GAP: Duration = Duration::from_millis(66);
/// How long a picture waits for the page to say it drew it, before it is acknowledged anyway.
const FRAME_WAIT: Duration = Duration::from_secs(1);
/// How long starting a picture is tried, and how far apart, while a navigation swaps the page.
const START_WAIT: Duration = Duration::from_secs(5);
const START_PAUSE: Duration = Duration::from_millis(20);
/// How often, and how far apart, deleting the profile folder is tried again: a helper process
/// may still write for a moment after the kill.
const DELETE_TRIES: u32 = 5;
const DELETE_PAUSE: Duration = Duration::from_millis(250);
/// Longest text one `Text` input may carry, in characters.
const TEXT_MAX: usize = 10_000;
/// Longest `key`, `code` and key `text`, in characters.
const KEY_MAX: usize = 64;
const KEY_TEXT_MAX: usize = 32;
/// Largest wheel step on one axis.
const WHEEL_MAX: f64 = 10_000.0;
const NOT_YOURS: &str = "The agent holds the browser. Take it over first.";
const NO_PAGE: &str = "No browser page is open.";
const BAD_INPUT: &str = "That input is not valid.";
const NOT_TAKEN: &str = "The browser did not take the input.";

const ALT: u32 = 1;
const CTRL: u32 = 2;
const META: u32 = 4;
const SHIFT: u32 = 8;

/// Where events for the page go.
pub type Sink = Arc<dyn Fn(&str, Value) + Send + Sync>;

/// Buttons of the user's mouse that are down, and where the pointer last was.
pub struct Held {
    pub buttons: Vec<&'static str>,
    pub x: f64,
    pub y: f64,
}

/// Buttons to let go of in a tab: the user held them when the agent took over.
pub struct Release {
    pub session: String,
    pub buttons: Vec<&'static str>,
    pub x: f64,
    pub y: f64,
}

/// What a page's dialog said: one line, cut. It was dismissed.
pub struct Dialog {
    pub kind: &'static str,
    pub text: String,
    /// How many there were since the agent was last told, this one among them.
    pub count: u32,
}

/// How long a closed session is remembered: longer than any ack of its last picture can take.
const ENDED_KEEP: Duration = Duration::from_secs(60);

pub struct Pane {
    sink: StdMutex<Sink>,
    // Who watches each chat's picture, by the id each view gave. Kept per chat, not per tab: it
    // survives a replaced tab.
    watchers: StdMutex<HashMap<String, HashSet<String>>>,
    // One at a time per chat: starting and stopping its picture.
    chat_locks: StdMutex<HashMap<String, Arc<Mutex<()>>>>,
    // The picture each chat's page has not yet confirmed: its number, and how to wake the ack.
    pending: StdMutex<HashMap<String, (u64, Arc<Notify>)>>,
    frame_seq: AtomicU64,
    // When each tab's next picture may be acknowledged.
    next_ack: StdMutex<HashMap<String, Instant>>,
    // Sessions of tabs that closed or crashed, so that a picture's late ack cannot put one back in
    // `next_ack`, with when each closed. Kept for `ENDED_KEEP` only.
    ended: StdMutex<HashMap<String, Instant>>,
    held: StdMutex<HashMap<String, Held>>,
    releases: StdMutex<Vec<Release>>,
    wake: Notify,
    // The last dialog of each tab (by session) that the agent has not been told of.
    dialogs: StdMutex<HashMap<String, Dialog>>,
    /// Which tabs are awake; see `browser_focus`.
    pub focus: Focus,
}

impl Default for Pane {
    fn default() -> Self {
        Pane {
            sink: StdMutex::new(Arc::new(|_, _| {})),
            watchers: StdMutex::default(),
            chat_locks: StdMutex::default(),
            pending: StdMutex::default(),
            frame_seq: AtomicU64::new(0),
            next_ack: StdMutex::default(),
            ended: StdMutex::default(),
            held: StdMutex::default(),
            releases: StdMutex::default(),
            wake: Notify::new(),
            dialogs: StdMutex::default(),
            focus: Focus::default(),
        }
    }
}

impl Pane {
    pub fn set_sink(&self, sink: Sink) {
        *self.sink.lock().unwrap() = sink;
    }

    pub fn emit(&self, name: &str, payload: Value) {
        let sink = self.sink.lock().unwrap().clone();
        sink(name, payload);
    }

    /// Tells the page these chats lost their tab.
    pub fn gone(&self, chats: Vec<String>) {
        for chat in chats {
            self.emit("browser-gone", json!({"chatId": chat}));
        }
    }

    pub fn watch_add(&self, chat: &str, watcher: &str) {
        self.watchers.lock().unwrap().entry(chat.to_string()).or_default().insert(watcher.to_string());
    }

    /// An "off" of a watcher that is not there changes nothing.
    pub fn watch_remove(&self, chat: &str, watcher: &str) {
        let mut w = self.watchers.lock().unwrap();
        if let Some(set) = w.get_mut(chat) {
            set.remove(watcher);
            if set.is_empty() {
                w.remove(chat);
            }
        }
    }

    pub fn watching(&self, chat: &str) -> bool {
        self.watchers.lock().unwrap().contains_key(chat)
    }

    /// Forgets every watcher, as when the page reloads; returns the chats that had one.
    pub fn take_all_watchers(&self) -> Vec<String> {
        self.watchers.lock().unwrap().drain().map(|(chat, _)| chat).collect()
    }

    fn chat_lock(&self, chat: &str) -> Arc<Mutex<()>> {
        self.chat_locks.lock().unwrap().entry(chat.to_string()).or_default().clone()
    }

    /// The page drew picture `seq` of the chat: its ack may go. An old or unknown number does nothing.
    pub fn frame_done(&self, chat: &str, seq: u64) {
        if let Some((n, notify)) = self.pending.lock().unwrap().get(chat) {
            if *n == seq {
                notify.notify_one();
            }
        }
    }

    /// Notes that a session is closed, so a late ack of its picture is not paced. Sessions closed
    /// longer ago than `ENDED_KEEP` are forgotten: no ack of theirs can still be on its way.
    fn mark_ended(&self, session: &str, now: Instant) {
        let mut ended = self.ended.lock().unwrap();
        ended.retain(|_, at| now.saturating_duration_since(*at) <= ENDED_KEEP);
        ended.insert(session.to_string(), now);
    }

    pub fn is_ended(&self, session: &str) -> bool {
        self.ended.lock().unwrap().contains_key(session)
    }

    /// Forgets what belongs to tabs that are gone (their sessions): held buttons, pacing, pictures
    /// not confirmed.
    pub fn forget_tabs(&self, sessions: Vec<String>) {
        let now = Instant::now();
        for session in &sessions {
            self.mark_ended(session, now);
        }
        self.held.lock().unwrap().clear();
        self.next_ack.lock().unwrap().clear();
        self.pending.lock().unwrap().clear();
        self.dialogs.lock().unwrap().clear();
        self.focus.forget_all();
    }

    /// Forgets what belongs to one chat that is deleted, and its closed tab if it had one.
    fn forget_chat(&self, chat: &str, session: Option<&str>) {
        self.watchers.lock().unwrap().remove(chat);
        self.chat_locks.lock().unwrap().remove(chat);
        if let Some(session) = session {
            self.tab_ended(chat, session);
        }
    }

    /// Forgets what belongs to a chat's tab that closed or crashed.
    fn tab_ended(&self, chat: &str, session: &str) {
        self.mark_ended(session, Instant::now());
        self.next_ack.lock().unwrap().remove(session);
        self.held.lock().unwrap().remove(chat);
        self.pending.lock().unwrap().remove(chat);
        self.dialogs.lock().unwrap().remove(session);
        self.focus.forget(session);
    }

    /// Passes on a dialog a page showed: to the pane at once, and to the agent with its next result,
    /// unless the user holds the browser (then it answers what the user did, and is not the agent's to
    /// read). "Leave this page?" is not passed on, and a prompt's filled-in value is not repeated.
    fn dialog(&self, inner: &StdMutex<Inner>, event: &Event) {
        let Some(kind) = ["alert", "confirm", "prompt"].into_iter().find(|k| event.params["type"] == *k) else { return };
        let Some(session) = event.session.as_deref() else { return };
        let Some((chat, _)) = chat_of(inner, session) else { return };
        let text = crate::browser_tools::shown(event.params["message"].as_str().unwrap_or(""));
        if inner.lock().unwrap().control(&chat) == Control::Agent {
            let mut dialogs = self.dialogs.lock().unwrap();
            let count = dialogs.get(session).map_or(0, |d| d.count) + 1;
            dialogs.insert(session.to_string(), Dialog { kind, text: text.clone(), count });
        }
        self.emit("browser-dialog", json!({"chatId": chat, "kind": kind, "text": text}));
    }

    /// The dialog the agent has not been told of yet.
    pub fn take_dialog(&self, session: &str) -> Option<Dialog> {
        self.dialogs.lock().unwrap().remove(session)
    }

    /// How long to wait before acknowledging a picture of this tab, so that no more than about
    /// 15 are asked for in a second. The browser sends the next one only after the ack.
    pub fn ack_delay(&self, session: &str, now: Instant) -> Duration {
        let mut next = self.next_ack.lock().unwrap();
        // A tab that closed while its picture waited for the page: nothing to pace. `route` marks
        // the session before it clears the table, and this looks while holding it, so no order of
        // the two leaves the session in the table.
        if self.is_ended(session) {
            return Duration::ZERO;
        }
        let slot = match next.get(session) {
            Some(&at) if at > now => at,
            _ => now,
        };
        next.insert(session.to_string(), slot + FRAME_GAP);
        slot - now
    }

    /// Notes what a mouse event did to the buttons the user holds.
    pub fn track_mouse(&self, chat: &str, kind: &str, button: &str, x: f64, y: f64) {
        let name: &'static str = match button {
            "left" => "left",
            "middle" => "middle",
            "right" => "right",
            _ => "",
        };
        let mut held = self.held.lock().unwrap();
        match kind {
            "mousePressed" if !name.is_empty() => {
                let h = held.entry(chat.to_string()).or_insert(Held { buttons: vec![], x, y });
                if !h.buttons.contains(&name) {
                    h.buttons.push(name);
                }
                (h.x, h.y) = (x, y);
            }
            "mouseReleased" => {
                if let Some(h) = held.get_mut(chat) {
                    h.buttons.retain(|b| *b != name);
                    (h.x, h.y) = (x, y);
                    if h.buttons.is_empty() {
                        held.remove(chat);
                    }
                }
            }
            _ => {
                if let Some(h) = held.get_mut(chat) {
                    (h.x, h.y) = (x, y);
                }
            }
        }
    }

    pub fn take_held(&self, chat: &str) -> Option<Held> {
        self.held.lock().unwrap().remove(chat)
    }

    pub fn queue_release(&self, release: Release) {
        self.releases.lock().unwrap().push(release);
        self.wake.notify_one();
    }

    pub fn take_releases(&self) -> Vec<Release> {
        std::mem::take(&mut *self.releases.lock().unwrap())
    }

    /// Resolves when a release was queued.
    pub async fn wake(&self) {
        self.wake.notified().await;
    }

    /// Lets go of every queued button, in the tab it was held in.
    pub fn flush_releases(&self, cdp: &Cdp) {
        for r in self.take_releases() {
            for button in r.buttons {
                let (cdp, session) = (cdp.clone(), r.session.clone());
                let params = json!({"type": "mouseReleased", "x": r.x, "y": r.y, "button": button, "buttons": 0, "clickCount": 1});
                tokio::spawn(async move {
                    let _ = cdp.call("Input.dispatchMouseEvent", params, Some(&session)).await;
                });
            }
        }
    }

    /// Acts on a browser event for the pane: pictures, page changes, tabs that went away. Called
    /// before the pump forgets a closed tab. Returns the chat whose tab went away: tell the page
    /// (`gone`) once the tab is forgotten.
    pub fn route(self: &Arc<Self>, inner: &StdMutex<Inner>, cdp: &Cdp, event: &Event) -> Option<String> {
        match event.method.as_str() {
            "Page.screencastFrame" => self.frame(inner, cdp, event),
            "Page.javascriptDialogOpening" => self.dialog(inner, event),
            "Page.frameNavigated" if event.params["frame"]["parentId"].is_null() => self.page_changed(inner, cdp, event, false),
            "Page.loadEventFired" => self.page_changed(inner, cdp, event, false),
            // The main frame has the id of its target.
            "Page.navigatedWithinDocument" => self.page_changed(inner, cdp, event, true),
            "Target.targetDestroyed" | "Target.targetCrashed" => {
                let id = event.params["targetId"].as_str()?;
                let found = inner.lock().unwrap().tabs.iter().find(|(_, t)| t.target == id).map(|(c, t)| (c.clone(), t.session.clone()));
                let (chat, session) = found?;
                self.tab_ended(&chat, &session);
                return Some(chat);
            }
            _ => {}
        }
        None
    }

    fn frame(self: &Arc<Self>, inner: &StdMutex<Inner>, cdp: &Cdp, event: &Event) {
        let Some(session) = event.session.clone() else { return };
        let chat = chat_of(inner, &session).map(|(chat, _)| chat).filter(|c| self.watching(c));
        // A watched picture goes to the page, which says when it has drawn it.
        let waiting = chat.map(|chat| {
            let seq = self.frame_seq.fetch_add(1, Ordering::SeqCst) + 1;
            let notify = Arc::new(Notify::new());
            self.pending.lock().unwrap().insert(chat.clone(), (seq, notify.clone()));
            let meta = &event.params["metadata"];
            self.emit("browser-frame", json!({"chatId": chat, "seq": seq, "data": event.params["data"], "width": meta["deviceWidth"], "height": meta["deviceHeight"]}));
            (chat, seq, notify)
        });
        // Always acknowledged, also when nobody watches any more: the browser sends no further
        // picture before it is. A watched one waits for the page (at most a second), and every
        // ack keeps the gap, so the pictures come at a steady pace and cannot pile up.
        let (pane, cdp, ack) = (self.clone(), cdp.clone(), event.params["sessionId"].clone());
        tokio::spawn(async move {
            if let Some((chat, seq, notify)) = waiting {
                let _ = tokio::time::timeout(FRAME_WAIT, notify.notified()).await;
                let mut pending = pane.pending.lock().unwrap();
                if pending.get(&chat).is_some_and(|(n, _)| *n == seq) {
                    pending.remove(&chat);
                }
            }
            let delay = pane.ack_delay(&session, Instant::now());
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let _ = cdp.call("Page.screencastFrameAck", json!({"sessionId": ack}), Some(&session)).await;
        });
    }

    fn page_changed(self: &Arc<Self>, inner: &StdMutex<Inner>, cdp: &Cdp, event: &Event, main_only: bool) {
        let Some((chat, target)) = event.session.as_deref().and_then(|s| chat_of(inner, s)) else { return };
        if main_only && event.params["frameId"] != target.as_str() {
            return;
        }
        let (pane, cdp) = (self.clone(), cdp.clone());
        tokio::spawn(async move {
            let Ok(info) = cdp.call("Target.getTargetInfo", json!({"targetId": target}), None).await else { return };
            let info = &info["targetInfo"];
            pane.emit("browser-page", json!({"chatId": chat, "url": info["url"].as_str().unwrap_or(""), "title": info["title"].as_str().unwrap_or("")}));
        });
    }
}

/// The chat and target of a tab, by its session.
fn chat_of(inner: &StdMutex<Inner>, session: &str) -> Option<(String, String)> {
    inner.lock().unwrap().tabs.iter().find(|(_, t)| t.session == session).map(|(c, t)| (c.clone(), t.target.clone()))
}

/// The user's mouse and keyboard, as the page sends them. No `Debug`: a derived one would
/// print the keystrokes.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum UserInput {
    Mouse {
        #[serde(rename = "type")]
        type_: String,
        x: f64,
        y: f64,
        button: String,
        click_count: u32,
        modifiers: u32,
    },
    Wheel { x: f64, y: f64, dx: f64, dy: f64 },
    Key {
        #[serde(rename = "type")]
        type_: String,
        key: String,
        code: String,
        text: Option<String>,
        modifiers: u32,
    },
    Text { text: String },
}

/// Reads an input. The error is fixed text: serde's own would quote what was typed.
pub fn parse_input(v: Value) -> Result<UserInput, String> {
    serde_json::from_value(v).map_err(|_| BAD_INPUT.to_string())
}

/// Whether the user's input may reach the page: only while the user holds the browser.
pub fn input_allowed(control: Control) -> bool {
    control == Control::User
}

fn point(v: f64, size: u32) -> Result<f64, String> {
    if v.is_finite() { Ok(v.clamp(0.0, f64::from(size - 1))) } else { Err(BAD_INPUT.into()) }
}

fn button_bit(button: &str) -> Option<u32> {
    match button {
        "left" => Some(1),
        "right" => Some(2),
        "middle" => Some(4),
        "none" => Some(0),
        _ => None,
    }
}

/// The editing commands macOS gives a shortcut. A headless browser has no menu that does it,
/// so the key event carries them. Shift+Meta+Z is redo; a letter alone types.
pub fn editing_commands(key: &str, modifiers: u32) -> Vec<&'static str> {
    let shift = modifiers & SHIFT != 0;
    let select = |plain: &'static str, extend: &'static str| vec![if shift { extend } else { plain }];
    match (modifiers & (ALT | CTRL | META), key.to_ascii_lowercase().as_str()) {
        (META, "a") if !shift => vec!["selectAll"],
        (META, "z") => vec![if shift { "redo" } else { "undo" }],
        (META, "arrowleft") => select("moveToBeginningOfLine", "moveToBeginningOfLineAndModifySelection"),
        (META, "arrowright") => select("moveToEndOfLine", "moveToEndOfLineAndModifySelection"),
        (META, "arrowup") => select("moveToBeginningOfDocument", "moveToBeginningOfDocumentAndModifySelection"),
        (META, "arrowdown") => select("moveToEndOfDocument", "moveToEndOfDocumentAndModifySelection"),
        (ALT, "arrowleft") => select("moveWordLeft", "moveWordLeftAndModifySelection"),
        (ALT, "arrowright") => select("moveWordRight", "moveWordRightAndModifySelection"),
        _ => vec![],
    }
}

/// The legacy key code of a key; 0 when it has none.
fn virtual_key(key: &str) -> u32 {
    if key == " " { 32 } else { crate::browser_tools::virtual_key(key) }
}

/// Checks one input and turns it into the browser command that carries it; none for empty text.
/// Coordinates are clamped into the page, and nothing in an error repeats the input.
pub fn plan(input: &UserInput) -> Result<Option<(&'static str, Value)>, String> {
    match input {
        UserInput::Mouse { type_, x, y, button, click_count, modifiers } => {
            let kind = ["mouseMoved", "mousePressed", "mouseReleased"].into_iter().find(|k| k == type_).ok_or(BAD_INPUT)?;
            let bit = button_bit(button).ok_or(BAD_INPUT)?;
            let moved = kind == "mouseMoved";
            if !(moved && *click_count <= 3 || (1..=3).contains(click_count)) {
                return Err(BAD_INPUT.into());
            }
            let buttons = if kind == "mouseReleased" { 0 } else { bit };
            let params = json!({
                "type": kind, "x": point(*x, VIEWPORT.0)?, "y": point(*y, VIEWPORT.1)?, "button": button,
                "clickCount": if moved { 0 } else { *click_count }, "modifiers": modifiers & 15, "buttons": buttons,
            });
            Ok(Some(("Input.dispatchMouseEvent", params)))
        }
        UserInput::Wheel { x, y, dx, dy } => {
            if !dx.is_finite() || !dy.is_finite() {
                return Err(BAD_INPUT.into());
            }
            let params = json!({"type": "mouseWheel", "x": point(*x, VIEWPORT.0)?, "y": point(*y, VIEWPORT.1)?, "deltaX": dx.clamp(-WHEEL_MAX, WHEEL_MAX), "deltaY": dy.clamp(-WHEEL_MAX, WHEEL_MAX)});
            Ok(Some(("Input.dispatchMouseEvent", params)))
        }
        UserInput::Key { type_, key, code, text, modifiers } => {
            let down = match type_.as_str() {
                "keyDown" => true,
                "keyUp" => false,
                _ => return Err(BAD_INPUT.into()),
            };
            let long = |s: &str, max: usize| s.chars().count() > max;
            if key.is_empty() || long(key, KEY_MAX) || long(code, KEY_MAX) || text.as_deref().is_some_and(|t| long(t, KEY_TEXT_MAX)) {
                return Err(BAD_INPUT.into());
            }
            let modifiers = modifiers & 15;
            let mut params = json!({"type": "keyUp", "modifiers": modifiers, "key": key, "code": code, "windowsVirtualKeyCode": virtual_key(key)});
            if down {
                // A shortcut types nothing; Enter types a carriage return, whatever the page said.
                let typed = match text.as_deref() {
                    _ if key == "Enter" => Some("\r"),
                    Some(t) if modifiers & (CTRL | META) == 0 && !t.is_empty() && !t.chars().any(char::is_control) => Some(t),
                    _ => None,
                };
                params["type"] = json!(if typed.is_some() { "keyDown" } else { "rawKeyDown" });
                if let Some(t) = typed {
                    params["text"] = json!(t);
                }
                let commands = editing_commands(key, modifiers);
                if !commands.is_empty() {
                    params["commands"] = json!(commands);
                }
            }
            Ok(Some(("Input.dispatchKeyEvent", params)))
        }
        UserInput::Text { text } => {
            if text.chars().count() > TEXT_MAX {
                return Err(BAD_INPUT.into());
            }
            Ok((!text.is_empty()).then(|| ("Input.insertText", json!({"text": text}))))
        }
    }
}

/// Sends the user's input to the chat's tab, only while the user holds the browser.
pub async fn input_with(state: &BrowserState, cdp: &Cdp, chat: &str, input: UserInput) -> Result<(), String> {
    if !input_allowed(state.control(chat)) {
        return Err(NOT_YOURS.into());
    }
    let (_, session) = state.tab_ids(chat).ok_or(NO_PAGE)?;
    let Some((method, params)) = plan(&input)? else { return Ok(()) };
    // A button counts as held from the moment its press is sent, not when the browser answers: the
    // agent may take over in between, and then it is let go.
    let pane = state.pane();
    let _acting = Acting::begin(pane, cdp, chat, &session).await;
    if let UserInput::Mouse { type_, button, .. } = &input {
        pane.track_mouse(chat, type_, button, params["x"].as_f64().unwrap_or(0.0), params["y"].as_f64().unwrap_or(0.0));
    }
    // The error of the browser is not passed on: it could quote the input.
    let sent = cdp.call(method, params, Some(&session)).await.map_err(|_| NOT_TAKEN.to_string());
    // The agent took over while the event was on its way: nothing is left held.
    if matches!(input, UserInput::Mouse { .. }) && !input_allowed(state.control(chat)) {
        if let Some(held) = pane.take_held(chat) {
            pane.queue_release(Release { session, buttons: held.buttons, x: held.x, y: held.y });
        }
    }
    sent.map(|_| ())
}

/// Wakes a chat's tab and starts its picture. A stop always goes first, so a picture already running (and an
/// ack it waits for) is restarted, and the page gets a frame of a still page. While a navigation
/// swaps the page the browser refuses the start ("Not attached to an active page"), so it is tried
/// again until it is taken; once taken, it goes on over later navigations.
async fn start_screencast(state: &BrowserState, cdp: &Cdp, chat: &str, session: &str) {
    let until = Instant::now() + START_WAIT;
    wake(state.pane(), cdp, session).await;
    loop {
        stop_screencast(cdp, session).await;
        let params = json!({"format": "jpeg", "quality": 70, "maxWidth": VIEWPORT.0, "maxHeight": VIEWPORT.1, "everyNthFrame": 1});
        if cdp.call("Page.startScreencast", params, Some(session)).await.is_ok() || Instant::now() > until {
            return;
        }
        tokio::time::sleep(START_PAUSE).await;
        // the tab closed meanwhile: there is nothing to show
        if state.tab_ids(chat).is_none_or(|(_, now)| now != session) {
            return;
        }
    }
}

/// A tab was made for a chat: the page learns of it, and the picture starts if someone watches.
pub async fn tab_created(state: &BrowserState, cdp: &Cdp, chat: &str, session: &str) {
    state.pane().emit("browser-page", json!({"chatId": chat, "url": "about:blank", "title": ""}));
    let lock = state.pane().chat_lock(chat);
    let _turn = lock.lock().await;
    if state.pane().watching(chat) {
        start_screencast(state, cdp, chat, session).await;
    }
}

/// Nobody watches the chat any more: its picture stops, and its tab may rest.
async fn end_watch(state: &BrowserState, cdp: &Cdp, chat: &str, session: &str) {
    stop_screencast(cdp, session).await;
    rest_later(state.pane(), cdp, chat, session, &Handle::current());
}

async fn stop_screencast(cdp: &Cdp, session: &str) {
    let _ = cdp.call("Page.stopScreencast", json!({}), Some(session)).await;
}

/// A view (`watcher`, its own id) starts or stops watching the chat's picture. The picture runs
/// while any view watches. Starting and stopping go one at a time per chat and are decided from
/// who watches at that moment, so calls that overlap cannot leave the picture in the wrong state.
/// The tab is looked up (`find`) only once the chat's lock is held: one made while this waited
/// for it is still seen, and its picture starts.
pub async fn watch_core(state: &BrowserState, find: impl FnOnce() -> Option<Cdp>, chat: &str, watcher: &str, on: bool) {
    let pane = state.pane();
    let lock = pane.chat_lock(chat);
    let _turn = lock.lock().await;
    let cdp = find();
    let was = pane.watching(chat);
    if on { pane.watch_add(chat, watcher) } else { pane.watch_remove(chat, watcher) }
    // No tab yet: the watcher is kept, and the picture starts with the tab.
    let (Some(cdp), Some((_, session))) = (cdp, state.tab_ids(chat)) else { return };
    if on {
        start_screencast(state, &cdp, chat, &session).await;
    } else if was && !pane.watching(chat) {
        end_watch(state, &cdp, chat, &session).await;
    }
}

/// `watch_core` for a browser and tab that are running.
pub async fn watch(state: &BrowserState, chat: &str, watcher: &str, on: bool) {
    watch_core(state, || browser::existing_tab(state, chat).map(|(cdp, _)| cdp), chat, watcher, on).await;
}

/// `watch_core` with a connection at hand.
#[cfg(test)]
pub async fn watch_with(state: &BrowserState, cdp: &Cdp, chat: &str, watcher: &str, on: bool) {
    watch_core(state, || Some(cdp.clone()), chat, watcher, on).await;
}

/// Stops the pictures of chats that lost all their watchers.
async fn stop_casts(state: &BrowserState, cdp: &Cdp, chats: Vec<String>) {
    for chat in chats {
        let lock = state.pane().chat_lock(&chat);
        let _turn = lock.lock().await;
        // A view of the new page may have joined meanwhile.
        if let (false, Some((_, session))) = (state.pane().watching(&chat), state.tab_ids(&chat)) {
            end_watch(state, cdp, &chat, &session).await;
        }
    }
}

/// `reset` without the app: the page loaded again, its views are gone, nobody watches any more.
#[cfg(test)]
pub async fn reset_with(state: &BrowserState, cdp: &Cdp) {
    let chats = state.pane().take_all_watchers();
    stop_casts(state, cdp, chats).await;
}

/// `reset_with` for the app, called when the page loads.
pub fn reset(app: &AppHandle) {
    let state = app.state::<BrowserState>();
    let chats = state.pane().take_all_watchers();
    let cdp = state.inner.lock().unwrap().cdp.clone();
    if let (Some(cdp), false) = (cdp, chats.is_empty()) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { stop_casts(&app.state::<BrowserState>(), &cdp, chats).await });
    }
}

/// What the user asks of the page's history and address.
pub enum Go {
    Back,
    Forward,
    Reload,
    Url(String),
}

pub fn go_command(action: &str, url: Option<&str>) -> Result<Go, String> {
    match action {
        "back" => Ok(Go::Back),
        "forward" => Ok(Go::Forward),
        "reload" => Ok(Go::Reload),
        // The address is the user's own, but an error still never repeats it.
        "url" => url.and_then(|u| check_url(u).ok()).map(Go::Url).ok_or_else(|| "That address cannot be opened. Give an http or https address.".to_string()),
        _ => Err("Unknown browser action.".into()),
    }
}

pub async fn go_with(state: &BrowserState, cdp: &Cdp, chat: &str, go: Go) -> Result<(), String> {
    if !input_allowed(state.control(chat)) {
        return Err(NOT_YOURS.into());
    }
    let (_, session) = state.tab_ids(chat).ok_or(NO_PAGE)?;
    let _acting = Acting::begin(state.pane(), cdp, chat, &session).await;
    let call = |method: &'static str, params: Value| cdp.call(method, params, Some(&session));
    match go {
        Go::Reload => {
            call("Page.reload", json!({})).await?;
        }
        Go::Url(url) => {
            let reply = call("Page.navigate", json!({"url": url})).await?;
            if let Some(error) = reply["errorText"].as_str() {
                return Err(format!("Could not load the page: {error}"));
            }
        }
        Go::Back | Go::Forward => {
            let history = call("Page.getNavigationHistory", json!({})).await?;
            let entries = history["entries"].as_array().cloned().unwrap_or_default();
            let at = history["currentIndex"].as_i64().unwrap_or(-1);
            let to = if matches!(go, Go::Back) { at - 1 } else { at + 1 };
            let entry = usize::try_from(to).ok().and_then(|i| entries.get(i)).and_then(|e| e["id"].as_i64());
            let id = entry.ok_or(if matches!(go, Go::Back) { "No page to go back to." } else { "No page to go forward to." })?;
            // The agent may have taken over while the history was read.
            if !input_allowed(state.control(chat)) {
                return Err(NOT_YOURS.into());
            }
            call("Page.navigateToHistoryEntry", json!({"entryId": id})).await?;
        }
    }
    Ok(())
}

/// Removes the browser's profile folder. A link in its place is removed itself, never followed.
/// A helper process may still write for a moment after the kill, so it is tried a few times.
async fn remove_profile(root: &Path) -> Result<(), String> {
    let mut tries = 0;
    loop {
        let result = match root.symlink_metadata() {
            Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(root),
            Ok(_) => std::fs::remove_file(root),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        };
        tries += 1;
        match result {
            Ok(()) => return Ok(()),
            Err(e) if tries >= DELETE_TRIES => return Err(format!("Could not delete the browser data: {e}")),
            Err(_) => tokio::time::sleep(DELETE_PAUSE).await,
        }
    }
}

/// Stops the browser, deletes its profile folder `root` and the folder `cache` an earlier build left
/// its cache in, and forgets every tab. Who holds which chat stays; each chat is told its tab is gone.
pub async fn clear_data_with(state: &BrowserState, root: &Path, cache: &Path) -> Result<(), String> {
    let _gate = state.gate.lock().await;
    let (child, chats, sessions) = {
        let mut inner = state.inner.lock().unwrap();
        inner.cdp = None;
        let (chats, sessions): (Vec<String>, Vec<String>) = inner.tabs.drain().map(|(chat, tab)| (chat, tab.session)).unzip();
        (inner.child.take(), chats, sessions)
    };
    if let Some(mut child) = child {
        browser::kill_and_wait(&mut child).await;
    }
    state.pane().forget_tabs(sessions);
    let (profile, cache) = (remove_profile(root).await, remove_profile(cache).await);
    state.pane().gone(chats);
    profile.and(cache)
}

/// Closes the tab of a chat that was deleted and forgets the chat: who held it, who watched it. It gets
/// no tab again (`BrowserState::mark_deleted`). Other chats' tabs and the user's own stay.
pub async fn close_with(state: &BrowserState, chat: &str) {
    state.mark_deleted(chat);
    let (tab, cdp) = {
        // a tab that is being made for the chat is made first, and then closed
        let _gate = state.gate.lock().await;
        (state.forget_chat(chat), state.inner.lock().unwrap().cdp.clone())
    };
    state.pane().forget_chat(chat, tab.as_ref().map(|t| t.session.as_str()));
    if let Some(tab) = tab {
        state.pane().gone(vec![chat.to_string()]);
        if let Some(cdp) = cdp {
            let _ = cdp.call("Target.closeTarget", json!({"targetId": tab.target}), None).await;
        }
    }
}

/// Changes who holds a chat's browser, as the page asks. The user's own tab never changes hands.
pub fn set_control_checked(state: &BrowserState, chat: &str, control: Control) -> Result<(), String> {
    if chat == USER_CHAT {
        return Err("The user's own browser always stays with the user.".into());
    }
    state.set_control(chat, control);
    Ok(())
}

/// The vendor of the browser that would be used.
pub fn vendor_of(home: &Path, exists: impl Fn(&Path) -> bool) -> Option<String> {
    browser::find_browser(home, exists).map(|i| i.vendor.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabInfo {
    pub url: String,
    pub title: String,
    pub control: Control,
    pub width: u32,
    pub height: u32,
}

async fn tab_info(state: &BrowserState, cdp: &Cdp, chat: &str) -> Result<TabInfo, String> {
    let (target, _) = state.tab_ids(chat).ok_or(NO_PAGE)?;
    let info = cdp.call("Target.getTargetInfo", json!({"targetId": target}), None).await?;
    let text = |k: &str| info["targetInfo"][k].as_str().unwrap_or("").to_string();
    Ok(TabInfo { url: text("url"), title: text("title"), control: state.control(chat), width: VIEWPORT.0, height: VIEWPORT.1 })
}

/// One agent tab as the full-size view lists it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabSummary {
    pub chat_id: String,
    pub url: String,
    pub title: String,
    pub control: Control,
}

/// How long one tab may take to name its page before it is listed without.
const LIST_WAIT: Duration = Duration::from_secs(2);

/// The agents' open tabs (not the user's own) with page and holder. Without a running browser the
/// list is empty: nothing is started.
pub async fn tabs_with(state: &BrowserState, cdp: Option<&Cdp>) -> Vec<TabSummary> {
    let Some(cdp) = cdp else { return Vec::new() };
    let asks = state.agent_tabs().into_iter().map(|(chat, target)| async move {
        let info = tokio::time::timeout(LIST_WAIT, cdp.call("Target.getTargetInfo", json!({"targetId": target}), None)).await;
        let text = |k: &str| info.as_ref().ok().and_then(|r| r.as_ref().ok()).and_then(|r| r["targetInfo"][k].as_str()).unwrap_or("").to_string();
        TabSummary { url: text("url"), title: text("title"), control: state.control(&chat), chat_id: chat }
    });
    let list = futures_util::future::join_all(asks).await;
    // a tab that went away while we waited is not listed (its `browser-gone` has been sent)
    let alive: Vec<String> = state.agent_tabs().into_iter().map(|(chat, _)| chat).collect();
    list.into_iter().filter(|t| alive.contains(&t.chat_id)).collect()
}

/// The chat's tab and the connection to its browser, when it is open. Makes neither.
fn open_tab(state: &BrowserState, chat: &str) -> Result<(Cdp, String), String> {
    browser::existing_tab(state, chat).ok_or_else(|| NO_PAGE.to_string())
}

/// Starts the browser and the chat's tab, and returns the tab's state. The user's own tab is
/// `chat_id` "user".
#[tauri::command]
pub async fn browser_open(app: AppHandle, chat_id: String) -> Result<TabInfo, String> {
    let (cdp, _) = browser::tab(&app, &chat_id).await?;
    tab_info(&app.state::<BrowserState>(), &cdp, &chat_id).await
}

/// A view of the page (`watcher`, an id of its own) watches the chat's picture, or stops.
#[tauri::command]
pub async fn browser_watch(app: AppHandle, chat_id: String, watcher: String, on: bool) -> Result<(), String> {
    watch(&app.state::<BrowserState>(), &chat_id, &watcher, on).await;
    Ok(())
}

/// The page drew picture `seq` of the chat: the browser may send the next one.
#[tauri::command]
pub fn browser_frame_done(app: AppHandle, chat_id: String, seq: u64) {
    app.state::<BrowserState>().pane().frame_done(&chat_id, seq);
}

/// The user's mouse or keyboard. The input is taken as raw JSON, so that a malformed one
/// cannot come back in an error.
#[tauri::command]
pub async fn browser_input(app: AppHandle, chat_id: String, input: Value) -> Result<(), String> {
    let input = parse_input(input)?;
    let state = app.state::<BrowserState>();
    let (cdp, _) = open_tab(&state, &chat_id)?;
    input_with(&state, &cdp, &chat_id, input).await
}

/// Gives the chat's browser to the user or back to the agent. Giving it back also ends the
/// agent's wait for the user, if it is in one: the user is done.
#[tauri::command]
pub fn browser_control(app: AppHandle, chat_id: String, control: Control) -> Result<(), String> {
    if chat_id == USER_CHAT {
        return set_control_checked(&app.state::<BrowserState>(), &chat_id, control);
    }
    // The browser changes hands first, so no handoff is left waiting for a user who gave it back.
    browser::set_control(&app, &chat_id, control);
    if control == Control::Agent {
        crate::board_mcp::finish_chat_handoffs(&app, &chat_id);
    }
    Ok(())
}

/// Back, forward, reload or a new address, for the user only.
#[tauri::command]
pub async fn browser_go(app: AppHandle, chat_id: String, action: String, url: Option<String>) -> Result<(), String> {
    let go = go_command(&action, url.as_deref())?;
    let state = app.state::<BrowserState>();
    let (cdp, _) = open_tab(&state, &chat_id)?;
    go_with(&state, &cdp, &chat_id, go).await
}

/// Stops the browser and deletes everything it saved: cookies, logins, history.
#[tauri::command]
pub async fn browser_clear_data(app: AppHandle) -> Result<(), String> {
    clear_data_with(&app.state::<BrowserState>(), &browser::profile_root(&app)?, &browser::old_cache_root(&app)?).await
}

/// A chat was deleted: its tab closes, and what the agent still had open for it (a wait for the user,
/// approvals not used yet) ends.
#[tauri::command]
pub async fn browser_close(app: AppHandle, chat_id: String) -> Result<(), String> {
    if chat_id == USER_CHAT {
        return Err("The user's own browser is not a conversation's.".into());
    }
    crate::board_mcp::drop_chat(&app, &chat_id);
    close_with(&app.state::<BrowserState>(), &chat_id).await;
    Ok(())
}

/// The agents' open tabs, so the full-size view lists them right after a reload. Starts nothing.
#[tauri::command]
pub async fn browser_tabs(app: AppHandle) -> Vec<TabSummary> {
    let state = app.state::<BrowserState>();
    tabs_with(&state, state.alive().as_ref()).await
}

/// The vendor of the browser that would be used, without starting anything.
#[tauri::command]
pub fn browser_info() -> Option<String> {
    vendor_of(&dirs::home_dir().unwrap_or_default(), |p| p.exists())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::browser::{BrowserState, Control, Tab};
    use crate::cdp::{Cdp, Event};
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex as StdMutex};
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn mouse(kind: &str, x: f64, y: f64, button: &str, click_count: u32) -> UserInput {
        UserInput::Mouse { type_: kind.into(), x, y, button: button.into(), click_count, modifiers: 0 }
    }

    fn key(kind: &str, key: &str, code: &str, text: Option<&str>, modifiers: u32) -> UserInput {
        UserInput::Key { type_: kind.into(), key: key.into(), code: code.into(), text: text.map(String::from), modifiers }
    }

    type Events = Arc<StdMutex<Vec<(String, Value)>>>;

    /// Makes the state's events collectable.
    fn collect(state: &BrowserState) -> Events {
        let events = Events::default();
        let sink = events.clone();
        state.set_sink(Arc::new(move |name, payload| sink.lock().unwrap().push((name.to_string(), payload))));
        events
    }

    fn named(events: &Events, name: &str) -> Vec<Value> {
        events.lock().unwrap().iter().filter(|(n, _)| n == name).map(|(_, v)| v.clone()).collect()
    }

    fn tab(target: &str, session: &str) -> Tab {
        Tab { target: target.into(), session: session.into(), refs: HashMap::new() }
    }

    /// A browser that records every request and answers it with a page address and title.
    pub(crate) fn fake_cdp() -> (Cdp, Arc<StdMutex<Vec<Value>>>) {
        fake_cdp_slow("", 0)
    }

    /// The same, but it answers `slow` only after `ms` milliseconds.
    fn fake_cdp_slow(slow: &'static str, ms: u64) -> (Cdp, Arc<StdMutex<Vec<Value>>>) {
        fake_cdp_with(slow, ms, json!({}))
    }

    /// The same, with `replies` (method -> result) for the requests that should get more than a page address.
    pub(crate) fn fake_cdp_with(slow: &'static str, ms: u64, replies: Value) -> (Cdp, Arc<StdMutex<Vec<Value>>>) {
        let (client_w, mut browser_r) = tokio::io::duplex(1 << 20);
        let (mut browser_w, client_r) = tokio::io::duplex(1 << 20);
        let (cdp, _events) = Cdp::new(client_w, client_r);
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            let mut buf = Vec::new();
            while let Ok(b) = browser_r.read_u8().await {
                if b != 0 {
                    buf.push(b);
                    continue;
                }
                let msg: Value = serde_json::from_slice(&buf).unwrap();
                buf.clear();
                let result = match msg["method"].as_str().and_then(|m| replies.get(m)) {
                    Some(r) => r.clone(),
                    None => json!({"targetInfo": {"url": "https://example.com/", "title": "Example"}}),
                };
                let reply = if result["refused"] == true { json!({"id": msg["id"], "error": {"code": -32000, "message": "Not attached to an active page"}}) } else { json!({"id": msg["id"], "result": result}) };
                let delay = msg["method"] == slow;
                log.lock().unwrap().push(msg);
                if delay {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                let _ = browser_w.write_all(&crate::cdp::frame(&reply)).await;
            }
        });
        (cdp, seen)
    }

    async fn wait_for(seen: &Arc<StdMutex<Vec<Value>>>, method: &str, count: usize) -> Vec<Value> {
        for _ in 0..200 {
            let found: Vec<Value> = seen.lock().unwrap().iter().filter(|m| m["method"] == method).cloned().collect();
            if found.len() >= count {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{method} was not sent {count} times");
    }

    fn frame_event(session: &str) -> Event {
        Event {
            method: "Page.screencastFrame".into(),
            params: json!({"data": "AAAA", "metadata": {"deviceWidth": 1280, "deviceHeight": 800}, "sessionId": 7}),
            session: Some(session.into()),
        }
    }

    // --- pure helpers ---

    #[test]
    fn user_input_refused_for_agent_control() {
        assert!(!input_allowed(Control::Agent));
        assert!(input_allowed(Control::User));
    }

    #[test]
    fn user_input_deserializes() {
        let v = json!({"kind":"mouse","type":"mousePressed","x":1,"y":2,"button":"left","clickCount":1,"modifiers":0});
        let Ok(UserInput::Mouse { type_, x, y, button, click_count, modifiers }) = parse_input(v) else { panic!("not a mouse input") };
        assert_eq!((type_.as_str(), x, y, button.as_str(), click_count, modifiers), ("mousePressed", 1.0, 2.0, "left", 1, 0));
        let v = json!({"kind":"wheel","x":1,"y":2,"dx":3,"dy":-4});
        assert!(matches!(parse_input(v), Ok(UserInput::Wheel { dx, dy, .. }) if dx == 3.0 && dy == -4.0));
        let v = json!({"kind":"key","type":"keyDown","key":"a","code":"KeyA","text":"a","modifiers":0});
        assert!(matches!(parse_input(v), Ok(UserInput::Key { .. })));
        let v = json!({"kind":"key","type":"keyUp","key":"a","code":"KeyA","modifiers":0});
        assert!(matches!(parse_input(v), Ok(UserInput::Key { text: None, .. })));
        assert!(matches!(parse_input(json!({"kind":"text","text":"hi"})), Ok(UserInput::Text { .. })));
    }

    #[test]
    fn a_malformed_input_error_never_repeats_what_was_typed() {
        for bad in [
            json!({"kind":"key","type":"keyDown","key":"hunter2secret","code":5,"modifiers":0}),
            json!({"kind":"hunter2secret"}),
            json!({"kind":"text","text":["hunter2secret"]}),
            json!({"kind":"mouse","type":"mousePressed","x":"hunter2secret","y":1,"button":"left","clickCount":1,"modifiers":0}),
            json!("hunter2secret"),
        ] {
            let Err(e) = parse_input(bad) else { panic!("accepted") };
            assert!(!e.contains("hunter2secret"), "{e}");
        }
    }

    #[test]
    fn go_url_checks_scheme() {
        assert!(go_command("url", Some("file:///x")).is_err());
        assert!(go_command("url", Some("javascript:alert(1)")).is_err());
        assert!(go_command("url", None).is_err());
        assert!(matches!(go_command("url", Some("example.com")), Ok(Go::Url(u)) if u == "https://example.com/"));
        assert!(matches!(go_command("back", None), Ok(Go::Back)));
        assert!(matches!(go_command("forward", Some("ignored")), Ok(Go::Forward)));
        assert!(matches!(go_command("reload", None), Ok(Go::Reload)));
        assert!(go_command("sideways", None).is_err());
    }

    #[test]
    fn mouse_is_clamped_checked_and_mapped() {
        let (method, p) = plan(&mouse("mousePressed", 5000.0, -3.0, "left", 2)).unwrap().unwrap();
        assert_eq!(method, "Input.dispatchMouseEvent");
        assert_eq!((p["type"].as_str(), p["x"].as_f64(), p["y"].as_f64(), p["clickCount"].as_u64(), p["button"].as_str()), (Some("mousePressed"), Some(1279.0), Some(0.0), Some(2), Some("left")));
        assert_eq!(p["buttons"], 1);
        // A move while a button is held reports it, a release reports none.
        assert_eq!(plan(&mouse("mouseMoved", 1.0, 1.0, "left", 0)).unwrap().unwrap().1["buttons"], 1);
        assert_eq!(plan(&mouse("mouseReleased", 1.0, 1.0, "left", 1)).unwrap().unwrap().1["buttons"], 0);
        assert_eq!(plan(&mouse("mouseMoved", 1.0, 1.0, "none", 0)).unwrap().unwrap().1["buttons"], 0);
        for button in ["left", "middle", "right", "none"] {
            assert!(plan(&mouse("mouseMoved", 1.0, 1.0, button, 0)).is_ok(), "{button}");
        }
        for bad in [
            mouse("mouseMoved", f64::NAN, 1.0, "left", 0),
            mouse("mouseMoved", 1.0, f64::INFINITY, "left", 0),
            mouse("mouseMoved", 1.0, 1.0, "back", 0),
            mouse("mousePressed", 1.0, 1.0, "left", 0),
            mouse("mousePressed", 1.0, 1.0, "left", 4),
            mouse("mouseReleased", 1.0, 1.0, "left", 0),
            mouse("mouseDragged", 1.0, 1.0, "left", 1),
        ] {
            assert!(plan(&bad).is_err());
        }
    }

    #[test]
    fn wheel_is_finite_and_clamped() {
        let w = |dx: f64, dy: f64| UserInput::Wheel { x: 10.0, y: 2000.0, dx, dy };
        let (_, p) = plan(&w(1.0, 99999.0)).unwrap().unwrap();
        assert_eq!((p["type"].as_str(), p["y"].as_f64(), p["deltaX"].as_f64(), p["deltaY"].as_f64()), (Some("mouseWheel"), Some(799.0), Some(1.0), Some(10_000.0)));
        assert!(plan(&w(f64::NAN, 1.0)).is_err());
    }

    #[test]
    fn text_is_capped_at_ten_thousand_characters() {
        let t = |n: usize| UserInput::Text { text: "é".repeat(n) };
        let (method, p) = plan(&t(10_000)).unwrap().unwrap();
        assert_eq!((method, p["text"].as_str().unwrap().chars().count()), ("Input.insertText", 10_000));
        let Err(e) = plan(&t(10_001)) else { panic!("accepted") };
        assert!(!e.contains('é'));
        assert!(plan(&t(0)).unwrap().is_none());
    }

    #[test]
    fn a_printable_key_is_sent_with_its_text() {
        let (method, down) = plan(&key("keyDown", "a", "KeyA", Some("a"), 0)).unwrap().unwrap();
        assert_eq!(method, "Input.dispatchKeyEvent");
        assert_eq!((down["type"].as_str(), down["text"].as_str(), down["key"].as_str(), down["code"].as_str(), down["windowsVirtualKeyCode"].as_u64()), (Some("keyDown"), Some("a"), Some("a"), Some("KeyA"), Some(65)));
        // Enter types a carriage return, whatever the page said.
        let enter = plan(&key("keyDown", "Enter", "Enter", None, 0)).unwrap().unwrap().1;
        assert_eq!((enter["type"].as_str(), enter["text"].as_str(), enter["windowsVirtualKeyCode"].as_u64()), (Some("keyDown"), Some("\r"), Some(13)));
        // A key with no text is a raw key; the release never carries text.
        let tab = plan(&key("keyDown", "Tab", "Tab", None, 0)).unwrap().unwrap().1;
        assert_eq!(tab["type"], "rawKeyDown");
        assert!(tab.get("text").is_none());
        let up = plan(&key("keyUp", "a", "KeyA", Some("a"), 0)).unwrap().unwrap().1;
        assert_eq!(up["type"], "keyUp");
        assert!(up.get("text").is_none());
        // A character that is a control character is no text.
        assert!(plan(&key("keyDown", "x", "KeyX", Some("\u{7}"), 0)).unwrap().unwrap().1.get("text").is_none());
        let space = plan(&key("keyDown", " ", "Space", Some(" "), 0)).unwrap().unwrap().1;
        assert_eq!((space["text"].as_str(), space["windowsVirtualKeyCode"].as_u64()), (Some(" "), Some(32)));
    }

    #[test]
    fn a_shortcut_types_nothing_and_carries_the_editing_command() {
        let meta_a = plan(&key("keyDown", "a", "KeyA", Some("a"), 4)).unwrap().unwrap().1;
        assert!(meta_a.get("text").is_none());
        assert_eq!(meta_a["type"], "rawKeyDown");
        assert_eq!(meta_a["commands"], json!(["selectAll"]));
        let redo = plan(&key("keyDown", "Z", "KeyZ", None, 4 | 8)).unwrap().unwrap().1;
        assert_eq!(redo["commands"], json!(["redo"]));
        let up = plan(&key("keyUp", "a", "KeyA", None, 4)).unwrap().unwrap().1;
        assert!(up.get("commands").is_none());
    }

    #[test]
    fn editing_commands_by_shortcut() {
        const META: u32 = 4;
        const SHIFT: u32 = 8;
        const ALT: u32 = 1;
        assert_eq!(editing_commands("a", META), ["selectAll"]);
        assert_eq!(editing_commands("A", META), ["selectAll"]);
        assert_eq!(editing_commands("z", META), ["undo"]);
        assert_eq!(editing_commands("z", META | SHIFT), ["redo"]);
        assert_eq!(editing_commands("Z", META | SHIFT), ["redo"]);
        assert_eq!(editing_commands("ArrowLeft", META), ["moveToBeginningOfLine"]);
        assert_eq!(editing_commands("ArrowRight", META | SHIFT), ["moveToEndOfLineAndModifySelection"]);
        assert_eq!(editing_commands("ArrowLeft", ALT), ["moveWordLeft"]);
        // A letter alone, or with Shift, is typing; Ctrl+A is no mac shortcut.
        assert!(editing_commands("a", 0).is_empty());
        assert!(editing_commands("a", SHIFT).is_empty());
        assert!(editing_commands("a", 2).is_empty());
    }

    #[test]
    fn key_input_is_checked() {
        assert!(plan(&key("keyPress", "a", "KeyA", None, 0)).is_err());
        assert!(plan(&key("keyDown", "", "KeyA", None, 0)).is_err());
        assert!(plan(&key("keyDown", &"k".repeat(65), "KeyA", None, 0)).is_err());
        assert!(plan(&key("keyDown", "a", &"c".repeat(65), None, 0)).is_err());
        assert!(plan(&key("keyDown", "a", "KeyA", Some(&"t".repeat(33)), 0)).is_err());
        // Modifier bits beyond Alt, Ctrl, Meta and Shift are dropped.
        assert_eq!(plan(&key("keyDown", "a", "KeyA", Some("a"), 0xFF)).unwrap().unwrap().1["modifiers"], 15);
    }

    #[test]
    fn frame_gap_is_about_fifteen_a_second() {
        let pane = Pane::default();
        let t0 = Instant::now();
        assert_eq!(pane.ack_delay("s", t0), Duration::ZERO);
        let second = pane.ack_delay("s", t0);
        assert!(second > Duration::from_millis(60) && second <= Duration::from_millis(70), "{second:?}");
        assert!(pane.ack_delay("s", t0 + Duration::from_secs(1)).is_zero());
        // Each tab has its own pace.
        assert!(pane.ack_delay("other", t0).is_zero());
    }

    // --- control ---

    #[test]
    fn set_control_emits_on_every_change_only() {
        let state = BrowserState::default();
        let events = collect(&state);
        state.set_control("chat", Control::User);
        state.set_control("chat", Control::User);
        state.set_control("chat", Control::Agent);
        state.set_control("chat", Control::Agent);
        assert_eq!(named(&events, "browser-control"), vec![json!({"chatId": "chat", "control": "user"}), json!({"chatId": "chat", "control": "agent"})]);
    }

    #[test]
    fn the_users_own_tab_is_always_the_users() {
        let state = BrowserState::default();
        let events = collect(&state);
        assert_eq!(state.control(USER_CHAT), Control::User);
        state.set_control(USER_CHAT, Control::Agent);
        assert_eq!(state.control(USER_CHAT), Control::User);
        assert!(events.lock().unwrap().is_empty());
        assert!(set_control_checked(&state, USER_CHAT, Control::Agent).is_err());
        assert!(set_control_checked(&state, "chat", Control::User).is_ok());
    }

    #[test]
    fn buttons_held_when_the_agent_takes_over_are_released() {
        let state = BrowserState::default();
        state.add_tab("chat", tab("t", "s"));
        state.set_control("chat", Control::User);
        state.pane().track_mouse("chat", "mousePressed", "left", 3.0, 4.0);
        state.pane().track_mouse("chat", "mousePressed", "right", 5.0, 6.0);
        state.pane().track_mouse("chat", "mouseReleased", "right", 5.0, 6.0);
        // Nothing is released while the user holds the browser.
        assert!(state.pane().take_releases().is_empty());
        state.set_control("chat", Control::Agent);
        let r = state.pane().take_releases();
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].session.as_str(), r[0].buttons.clone(), r[0].x, r[0].y), ("s", vec!["left"], 5.0, 6.0));
        // Once only; a user who held nothing leaves nothing.
        state.set_control("chat", Control::User);
        state.set_control("chat", Control::Agent);
        assert!(state.pane().take_releases().is_empty());
    }

    #[tokio::test]
    async fn queued_releases_reach_the_browser() {
        let (cdp, seen) = fake_cdp();
        let pane = Arc::new(Pane::default());
        pane.queue_release(Release { session: "s".into(), buttons: vec!["left", "middle"], x: 3.0, y: 4.0 });
        pane.flush_releases(&cdp);
        let sent = wait_for(&seen, "Input.dispatchMouseEvent", 2).await;
        assert!(sent.iter().all(|m| m["params"]["type"] == "mouseReleased" && m["params"]["x"] == 3.0 && m["sessionId"] == "s"));
        let buttons: Vec<_> = sent.iter().map(|m| m["params"]["button"].as_str().unwrap().to_string()).collect();
        assert_eq!(buttons, ["left", "middle"]);
    }

    // --- screencast and page events ---

    #[tokio::test]
    async fn a_watched_frame_is_emitted_and_acked() {
        let state = BrowserState::default();
        let events = collect(&state);
        state.add_tab("chat", tab("t", "s"));
        state.pane().watch_add("chat", "w");
        let (cdp, seen) = fake_cdp();
        state.pane().route(&state.inner, &cdp, &frame_event("s"));
        assert_eq!(named(&events, "browser-frame"), vec![json!({"chatId": "chat", "seq": 1, "data": "AAAA", "width": 1280, "height": 800})]);
        // The page has not drawn it yet: no ack, until it says so.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(seen.lock().unwrap().iter().all(|m| m["method"] != "Page.screencastFrameAck"));
        state.pane().frame_done("chat", 1);
        let acks = wait_for(&seen, "Page.screencastFrameAck", 1).await;
        assert_eq!((acks[0]["params"]["sessionId"].clone(), acks[0]["sessionId"].clone()), (json!(7), json!("s")));
    }

    #[tokio::test]
    async fn a_frame_nobody_watches_is_acked_and_dropped() {
        let state = BrowserState::default();
        let events = collect(&state);
        state.add_tab("chat", tab("t", "s"));
        let (cdp, seen) = fake_cdp();
        state.pane().route(&state.inner, &cdp, &frame_event("s"));
        wait_for(&seen, "Page.screencastFrameAck", 1).await;
        assert!(named(&events, "browser-frame").is_empty());
    }

    #[tokio::test]
    async fn unwatched_frames_are_acked_about_a_gap_apart() {
        let state = BrowserState::default();
        state.add_tab("chat", tab("t", "s"));
        let (cdp, seen) = fake_cdp();
        let started = Instant::now();
        for _ in 0..4 {
            state.pane().route(&state.inner, &cdp, &frame_event("s"));
        }
        wait_for(&seen, "Page.screencastFrameAck", 4).await;
        // Four acks one after the other take at least three gaps.
        assert!(started.elapsed() >= Duration::from_millis(190), "{:?}", started.elapsed());
    }

    #[tokio::test]
    async fn a_frame_the_page_never_confirms_is_acked_after_a_second() {
        let state = BrowserState::default();
        state.add_tab("chat", tab("t", "s"));
        state.pane().watch_add("chat", "w");
        let (cdp, seen) = fake_cdp();
        let started = Instant::now();
        state.pane().route(&state.inner, &cdp, &frame_event("s"));
        wait_for(&seen, "Page.screencastFrameAck", 1).await;
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(950) && waited < Duration::from_millis(1500), "{waited:?}");
    }

    #[tokio::test]
    async fn a_confirmed_frame_is_acked_at_once_but_never_faster_than_the_gap() {
        let state = BrowserState::default();
        state.add_tab("chat", tab("t", "s"));
        state.pane().watch_add("chat", "w");
        let (cdp, seen) = fake_cdp();
        let started = Instant::now();
        for seq in 1..=3 {
            state.pane().route(&state.inner, &cdp, &frame_event("s"));
            state.pane().frame_done("chat", seq);
            wait_for(&seen, "Page.screencastFrameAck", seq as usize).await;
        }
        let took = started.elapsed();
        // three frames, confirmed at once: two gaps, far less than the second of waiting
        assert!(took >= Duration::from_millis(125) && took < Duration::from_millis(600), "{took:?}");
    }

    #[tokio::test]
    async fn an_old_or_unknown_confirmation_is_ignored() {
        let state = BrowserState::default();
        state.add_tab("chat", tab("t", "s"));
        state.pane().watch_add("chat", "w");
        let (cdp, seen) = fake_cdp();
        state.pane().route(&state.inner, &cdp, &frame_event("s"));
        for (chat, seq) in [("chat", 0), ("chat", 2), ("other", 1)] {
            state.pane().frame_done(chat, seq);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(seen.lock().unwrap().iter().all(|m| m["method"] != "Page.screencastFrameAck"));
    }

    #[test]
    fn watching_is_a_set_of_ids_per_chat() {
        let pane = Pane::default();
        assert!(!pane.watching("a"));
        pane.watch_add("a", "w1");
        pane.watch_add("a", "w1");
        pane.watch_add("a", "w2");
        pane.watch_add("b", "w1");
        // the same id twice is one watcher
        pane.watch_remove("a", "w1");
        assert!(pane.watching("a"));
        pane.watch_remove("a", "w2");
        assert!(!pane.watching("a") && pane.watching("b"));
        // an extra "off", or one of an id that never watched, changes nothing
        pane.watch_remove("a", "w2");
        pane.watch_remove("b", "other");
        assert!(pane.watching("b"));
        assert_eq!(pane.take_all_watchers(), vec!["b".to_string()]);
        assert!(!pane.watching("b"));
    }

    /// The start and stop calls a browser got, in order.
    fn casts(seen: &Arc<StdMutex<Vec<Value>>>) -> Vec<String> {
        seen.lock().unwrap().iter().filter_map(|m| m["method"].as_str().filter(|m| m.ends_with("Screencast")).map(|m| m.trim_end_matches("Screencast").trim_start_matches("Page.").to_string())).collect()
    }

    #[tokio::test]
    async fn the_last_watcher_leaving_stops_the_screencast() {
        let state = BrowserState::default();
        state.add_tab("chat", tab("t", "s"));
        let (cdp, seen) = fake_cdp();
        watch_with(&state, &cdp, "chat", "page", true).await;
        watch_with(&state, &cdp, "chat", "view", true).await;
        watch_with(&state, &cdp, "chat", "page", false).await;
        // every start is preceded by a stop, so the second watcher of a running cast restarts it
        // and gets a picture of a still page
        assert_eq!(casts(&seen), ["stop", "start", "stop", "start"]);
        watch_with(&state, &cdp, "chat", "view", false).await;
        assert_eq!(casts(&seen), ["stop", "start", "stop", "start", "stop"]);
        let stop = seen.lock().unwrap().iter().rev().find(|m| m["method"] == "Page.stopScreencast").cloned().unwrap();
        assert_eq!(stop["sessionId"], "s");
        let start = seen.lock().unwrap().iter().find(|m| m["method"] == "Page.startScreencast").cloned().unwrap();
        assert_eq!(start["params"], json!({"format": "jpeg", "quality": 70, "maxWidth": 1280, "maxHeight": 800, "everyNthFrame": 1}));
    }

    #[tokio::test]
    async fn starting_the_picture_ends_when_the_tab_is_gone() {
        let state = Arc::new(BrowserState::default());
        state.add_tab("chat", tab("t", "s"));
        let (cdp, seen) = fake_cdp_with("", 0, json!({"Page.startScreencast": {"refused": true}}));
        let on = {
            let (state, cdp) = (state.clone(), cdp.clone());
            tokio::spawn(async move { watch_with(&state, &cdp, "chat", "w", true).await })
        };
        wait_for(&seen, "Page.startScreencast", 3).await;
        state.inner.lock().unwrap().tabs.clear();
        tokio::time::timeout(Duration::from_secs(1), on).await.expect("still trying").unwrap();
    }

    #[tokio::test]
    async fn an_off_that_comes_while_an_on_is_starting_waits_its_turn_and_stops_the_picture() {
        let state = Arc::new(BrowserState::default());
        state.add_tab("chat", tab("t", "s"));
        let (cdp, seen) = fake_cdp_slow("Page.startScreencast", 300);
        let on = {
            let (state, cdp) = (state.clone(), cdp.clone());
            tokio::spawn(async move { watch_with(&state, &cdp, "chat", "w", true).await })
        };
        wait_for(&seen, "Page.startScreencast", 1).await;
        // the off comes while the start is still on its way
        watch_with(&state, &cdp, "chat", "w", false).await;
        on.await.unwrap();
        assert!(!state.pane().watching("chat"));
        assert_eq!(casts(&seen).last().map(String::as_str), Some("stop"));
    }

    #[tokio::test]
    async fn on_off_on_overlapping_leaves_the_watcher_with_a_picture() {
        let state = Arc::new(BrowserState::default());
        state.add_tab("chat", tab("t", "s"));
        let (cdp, seen) = fake_cdp_slow("Page.startScreencast", 200);
        let run = |on: bool| {
            let (state, cdp) = (state.clone(), cdp.clone());
            tokio::spawn(async move { watch_with(&state, &cdp, "chat", "w", on).await })
        };
        let a = run(true);
        tokio::time::sleep(Duration::from_millis(30)).await;
        let b = run(false);
        tokio::time::sleep(Duration::from_millis(30)).await;
        let c = run(true);
        let _ = tokio::join!(a, b, c);
        assert!(state.pane().watching("chat"));
        assert_eq!(casts(&seen).last().map(String::as_str), Some("start"));
    }

    #[tokio::test]
    async fn a_page_reload_forgets_every_watcher_and_stops_the_casts() {
        let state = BrowserState::default();
        state.add_tab("chat", tab("t", "s"));
        state.add_tab("other", tab("t2", "s2"));
        let (cdp, seen) = fake_cdp();
        watch_with(&state, &cdp, "chat", "old-page", true).await;
        watch_with(&state, &cdp, "other", "old-page", true).await;
        seen.lock().unwrap().clear();
        reset_with(&state, &cdp).await;
        assert!(!state.pane().watching("chat") && !state.pane().watching("other"));
        let stops = wait_for(&seen, "Page.stopScreencast", 2).await;
        let mut sessions: Vec<_> = stops.iter().map(|m| m["sessionId"].as_str().unwrap().to_string()).collect();
        sessions.sort();
        assert_eq!(sessions, ["s", "s2"]);
        // the new page counts from none
        watch_with(&state, &cdp, "chat", "new-page", false).await;
        assert!(!state.pane().watching("chat"));
    }

    #[tokio::test]
    async fn watching_survives_a_replaced_tab() {
        let state = BrowserState::default();
        let events = collect(&state);
        state.add_tab("chat", tab("t", "s"));
        let (cdp, seen) = fake_cdp();
        watch_with(&state, &cdp, "chat", "w", true).await;
        // The tab crashes: the page is told (as the pump does, after the tab is forgotten), the watch stays.
        let gone = state.pane().route(&state.inner, &cdp, &Event { method: "Target.targetCrashed".into(), params: json!({"targetId": "t"}), session: None });
        assert_eq!(gone.as_deref(), Some("chat"));
        state.pane().gone(vec!["chat".into()]);
        assert_eq!(named(&events, "browser-gone"), vec![json!({"chatId": "chat"})]);
        assert!(state.pane().watching("chat"));
        // A new tab of the chat starts the picture without a new watch.
        state.add_tab("chat", tab("t2", "s2"));
        crate::browser_pane::tab_created(&state, &cdp, "chat", "s2").await;
        let starts = wait_for(&seen, "Page.startScreencast", 2).await;
        assert_eq!(starts[1]["sessionId"], "s2");
        assert_eq!(named(&events, "browser-page").last().unwrap(), &json!({"chatId": "chat", "url": "about:blank", "title": ""}));
    }

    #[tokio::test]
    async fn a_tab_made_for_nobody_starts_no_picture() {
        let state = BrowserState::default();
        let (cdp, seen) = fake_cdp();
        state.add_tab("chat", tab("t", "s"));
        tab_created(&state, &cdp, "chat", "s").await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(seen.lock().unwrap().iter().all(|m| m["method"] != "Page.startScreencast"));
    }

    #[tokio::test]
    async fn page_events_name_the_chat() {
        let state = BrowserState::default();
        let events = collect(&state);
        state.add_tab("chat", tab("t", "s"));
        let (cdp, _seen) = fake_cdp();
        let ev = |method: &str, params: Value, session: &str| Event { method: method.into(), params, session: Some(session.into()) };
        state.pane().route(&state.inner, &cdp, &ev("Page.frameNavigated", json!({"frame": {"id": "main"}}), "s"));
        state.pane().route(&state.inner, &cdp, &ev("Page.loadEventFired", json!({}), "s"));
        // A frame inside the page, and another tab's page, say nothing.
        state.pane().route(&state.inner, &cdp, &ev("Page.frameNavigated", json!({"frame": {"id": "f", "parentId": "main"}}), "s"));
        state.pane().route(&state.inner, &cdp, &ev("Page.loadEventFired", json!({}), "unknown"));
        for _ in 0..200 {
            if named(&events, "browser-page").len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let expected = json!({"chatId": "chat", "url": "https://example.com/", "title": "Example"});
        assert_eq!(named(&events, "browser-page"), vec![expected.clone(), expected]);
    }

    // --- input path ---

    #[tokio::test]
    async fn input_goes_nowhere_unless_the_user_holds_the_browser() {
        let state = BrowserState::default();
        state.add_tab("chat", tab("t", "s"));
        let Err(e) = input_with(&state, &fake_cdp().0, "chat", key("keyDown", "hunter2", "KeyH", Some("h"), 0)).await else { panic!("accepted") };
        assert!(!e.contains("hunter2"));
        let (cdp, seen) = fake_cdp();
        assert!(input_with(&state, &cdp, "chat", key("keyDown", "a", "KeyA", Some("a"), 0)).await.is_err());
        state.set_control("chat", Control::User);
        input_with(&state, &cdp, "chat", key("keyDown", "a", "KeyA", Some("a"), 0)).await.unwrap();
        let sent = wait_for(&seen, "Input.dispatchKeyEvent", 1).await;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["sessionId"], "s");
    }

    #[tokio::test]
    async fn a_button_still_down_is_released_when_control_moved_meanwhile() {
        let state = BrowserState::default();
        state.add_tab("chat", tab("t", "s"));
        state.set_control("chat", Control::User);
        let (cdp, _seen) = fake_cdp();
        input_with(&state, &cdp, "chat", mouse("mousePressed", 3.0, 4.0, "left", 1)).await.unwrap();
        state.set_control("chat", Control::Agent);
        assert_eq!(state.pane().take_releases().len(), 1);
    }

    #[tokio::test]
    async fn a_press_is_held_from_the_moment_it_is_sent() {
        let state = Arc::new(BrowserState::default());
        state.add_tab("chat", tab("t", "s"));
        state.set_control("chat", Control::User);
        let (cdp, seen) = fake_cdp_slow("Input.dispatchMouseEvent", 300);
        let press = {
            let (state, cdp) = (state.clone(), cdp.clone());
            tokio::spawn(async move { input_with(&state, &cdp, "chat", mouse("mousePressed", 3.0, 4.0, "left", 1)).await })
        };
        wait_for(&seen, "Input.dispatchMouseEvent", 1).await;
        // the agent takes over while the browser is still answering the press
        state.set_control("chat", Control::Agent);
        assert_eq!(state.pane().take_releases().len(), 1);
        press.await.unwrap().unwrap();
        assert!(state.pane().take_held("chat").is_none());
    }

    #[tokio::test]
    async fn a_press_the_browser_failed_is_still_released_on_handover() {
        let state = BrowserState::default();
        state.add_tab("chat", tab("t", "s"));
        state.set_control("chat", Control::User);
        // a connection that is closed: the call fails
        let (a, b) = tokio::io::duplex(64);
        drop(b);
        let (r, w) = tokio::io::split(a);
        let (dead, _events) = Cdp::new(w, r);
        for _ in 0..50 {
            if dead.closed() { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(input_with(&state, &dead, "chat", mouse("mousePressed", 3.0, 4.0, "left", 1)).await.is_err());
        state.set_control("chat", Control::Agent);
        assert_eq!(state.pane().take_releases().len(), 1);
    }

    #[tokio::test]
    async fn a_release_after_its_press_leaves_nothing_held() {
        let state = Arc::new(BrowserState::default());
        state.add_tab("chat", tab("t", "s"));
        state.set_control("chat", Control::User);
        let (cdp, _seen) = fake_cdp_slow("Input.dispatchMouseEvent", 100);
        let run = |kind: &'static str| {
            let (state, cdp) = (state.clone(), cdp.clone());
            tokio::spawn(async move { input_with(&state, &cdp, "chat", mouse(kind, 3.0, 4.0, "left", 1)).await })
        };
        let press = run("mousePressed");
        tokio::time::sleep(Duration::from_millis(20)).await;
        let release = run("mouseReleased");
        press.await.unwrap().unwrap();
        release.await.unwrap().unwrap();
        assert!(state.pane().take_held("chat").is_none());
    }

    #[tokio::test]
    async fn history_moves_check_control_again_before_they_act() {
        let state = Arc::new(BrowserState::default());
        state.add_tab("chat", tab("t", "s"));
        state.set_control("chat", Control::User);
        // two entries, so there is a page to go back to
        let history = json!({"Page.getNavigationHistory": {"currentIndex": 1, "entries": [{"id": 10}, {"id": 11}]}});
        let (cdp, seen) = fake_cdp_with("Page.getNavigationHistory", 200, history);
        let back = {
            let (state, cdp) = (state.clone(), cdp.clone());
            tokio::spawn(async move { go_with(&state, &cdp, "chat", Go::Back).await })
        };
        wait_for(&seen, "Page.getNavigationHistory", 1).await;
        state.set_control("chat", Control::Agent);
        assert_eq!(back.await.unwrap().err().as_deref(), Some(NOT_YOURS));
        assert!(seen.lock().unwrap().iter().all(|m| m["method"] != "Page.navigateToHistoryEntry"));
    }

    #[tokio::test]
    async fn a_new_picture_always_starts_with_a_stop() {
        // a watched tab that is made: no cast of an older tab of the chat can be left running
        let state = BrowserState::default();
        let (cdp, seen) = fake_cdp();
        state.add_tab("chat", tab("t", "s"));
        state.pane().watch_add("chat", "w");
        tab_created(&state, &cdp, "chat", "s").await;
        assert_eq!(casts(&seen), ["stop", "start"]);
    }

    #[tokio::test]
    async fn the_tab_is_looked_up_only_after_the_chat_lock_is_held() {
        let state = Arc::new(BrowserState::default());
        let lock = state.pane().chat_lock("chat");
        let turn = lock.lock().await;
        let looked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watch = {
            let (state, looked) = (state.clone(), looked.clone());
            tokio::spawn(async move {
                watch_core(&state, move || { looked.store(true, Ordering::SeqCst); None }, "chat", "w", true).await
            })
        };
        tokio::time::sleep(Duration::from_millis(60)).await;
        // a tab made meanwhile would be missed if it had been looked up before waiting for the lock
        assert!(!looked.load(Ordering::SeqCst));
        drop(turn);
        watch.await.unwrap();
        assert!(looked.load(Ordering::SeqCst));
        // no tab yet: the watcher is kept, and the picture starts with the tab
        assert!(state.pane().watching("chat"));
    }

    #[test]
    fn closed_sessions_are_remembered_only_while_a_late_ack_can_still_come() {
        let pane = Pane::default();
        let t0 = Instant::now();
        pane.mark_ended("a", t0);
        assert!(pane.is_ended("a"));
        // a later close forgets the old one: no ack of it can be waiting any more
        pane.mark_ended("b", t0 + ENDED_KEEP + Duration::from_secs(1));
        assert!(!pane.is_ended("a") && pane.is_ended("b"));
        assert_eq!(pane.ended.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_browser_that_went_away_ends_its_sessions_too() {
        let pane = Pane::default();
        pane.ack_delay("s1", Instant::now());
        pane.forget_tabs(vec!["s1".into(), "s2".into()]);
        assert!(pane.is_ended("s1") && pane.is_ended("s2"));
        assert!(pane.next_ack.lock().unwrap().is_empty());
        assert!(pane.ack_delay("s1", Instant::now()).is_zero());
        assert!(!pane.next_ack.lock().unwrap().contains_key("s1"));
    }

    #[tokio::test]
    async fn a_late_ack_does_not_put_a_closed_tab_back_in_the_pacing_table() {
        let state = BrowserState::default();
        state.add_tab("chat", tab("t", "s"));
        state.pane().watch_add("chat", "w");
        let (cdp, seen) = fake_cdp();
        // a picture waits for the page to confirm it; the tab closes meanwhile
        state.pane().route(&state.inner, &cdp, &frame_event("s"));
        let closed = Event { method: "Target.targetDestroyed".into(), params: json!({"targetId": "t"}), session: None };
        assert_eq!(state.pane().route(&state.inner, &cdp, &closed).as_deref(), Some("chat"));
        state.pane().frame_done("chat", 1);
        wait_for(&seen, "Page.screencastFrameAck", 1).await;
        assert!(!state.pane().next_ack.lock().unwrap().contains_key("s"));
    }

    #[test]
    fn the_address_never_comes_back_in_an_error() {
        for bad in ["hunter2://x", "file:///hunter2", "ftp://hunter2.example", "hunter2:hunter2"] {
            let Err(e) = go_command("url", Some(bad)) else { panic!("accepted {bad}") };
            assert!(!e.contains("hunter2"), "{e}");
        }
    }

    #[tokio::test]
    async fn a_move_inside_the_main_frame_is_a_page_change_but_a_frame_inside_is_not() {
        let state = BrowserState::default();
        let events = collect(&state);
        state.add_tab("chat", tab("t", "s"));
        let (cdp, _seen) = fake_cdp();
        let ev = |frame: &str| Event { method: "Page.navigatedWithinDocument".into(), params: json!({"frameId": frame, "url": "https://example.com/#x"}), session: Some("s".into()) };
        state.pane().route(&state.inner, &cdp, &ev("child"));
        state.pane().route(&state.inner, &cdp, &ev("t"));
        for _ in 0..200 {
            if !named(&events, "browser-page").is_empty() { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(named(&events, "browser-page").len(), 1);
    }

    // --- deleting a chat ---

    #[tokio::test]
    async fn a_deleted_chat_loses_its_tab_and_everything_kept_for_it_and_others_stay() {
        let state = BrowserState::default();
        let events = collect(&state);
        let (cdp, seen) = fake_cdp();
        state.inner.lock().unwrap().cdp = Some(cdp.clone());
        for (chat, t, s) in [("chat", "t", "s"), ("other", "t2", "s2"), (USER_CHAT, "t3", "s3")] {
            state.add_tab(chat, tab(t, s));
            watch_with(&state, &cdp, chat, "w", true).await;
        }
        state.set_control("chat", Control::User);
        state.set_control("other", Control::User);
        state.pane().track_mouse("chat", "mousePressed", "left", 1.0, 1.0);

        close_with(&state, "chat").await;
        let closed = wait_for(&seen, "Target.closeTarget", 1).await;
        assert_eq!(closed.iter().map(|m| m["params"]["targetId"].clone()).collect::<Vec<_>>(), [json!("t")]);
        assert!(state.tab_ids("chat").is_none() && !state.pane().watching("chat") && state.pane().take_held("chat").is_none());
        assert_eq!(state.control("chat"), Control::Agent);
        assert_eq!(named(&events, "browser-gone"), vec![json!({"chatId": "chat"})]);
        // a pane still on screen, or a call on its way, gets no new tab
        assert!(crate::browser::tab_on(&state, cdp.clone(), "chat").await.is_err());
        assert!(seen.lock().unwrap().iter().all(|m| m["method"] != "Target.createTarget"));

        assert!(state.tab_ids("other").is_some() && state.tab_ids(USER_CHAT).is_some());
        assert!(state.pane().watching("other") && state.pane().watching(USER_CHAT));
        assert_eq!(state.control("other"), Control::User);
        // a chat that never had a tab: nothing to close, nothing to say
        close_with(&state, "never").await;
        assert_eq!(named(&events, "browser-gone").len(), 1);
    }

    #[tokio::test]
    async fn a_tab_being_made_while_its_chat_is_deleted_does_not_stay() {
        let state = Arc::new(BrowserState::default());
        let (cdp, seen) = fake_cdp_with("Target.createTarget", 200, json!({"Target.createTarget": {"targetId": "t"}, "Target.attachToTarget": {"sessionId": "s"}}));
        state.inner.lock().unwrap().cdp = Some(cdp.clone());
        let making = {
            let (state, cdp) = (state.clone(), cdp.clone());
            tokio::spawn(async move {
                let _gate = state.gate.lock().await;
                crate::browser::tab_on(&state, cdp, "chat").await
            })
        };
        wait_for(&seen, "Target.createTarget", 1).await;
        close_with(&state, "chat").await;
        assert!(making.await.unwrap().is_ok());
        assert!(state.tab_ids("chat").is_none());
        wait_for(&seen, "Target.closeTarget", 1).await;
    }

    // --- clearing the data ---

    #[tokio::test]
    async fn clearing_data_removes_the_folder_but_never_follows_a_link() {
        let base = std::env::temp_dir().join(format!("openterm-pane-test-{}", uuid::Uuid::new_v4()));
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), "x").unwrap();
        let state = BrowserState::default();
        let events = collect(&state);
        state.add_tab("a", tab("t", "s"));
        state.add_tab("b", tab("t2", "s2"));
        state.set_control("a", Control::User);

        // A real folder goes with its content, and so does the cache an earlier build left; what is
        // beside that stays.
        let root: PathBuf = base.join("browser-profile");
        let caches = base.join("Caches");
        let cache = caches.join("browser-profile");
        std::fs::create_dir_all(cache.join("chrome/Default/Cache")).unwrap();
        std::fs::create_dir_all(caches.join("shell")).unwrap();
        std::fs::create_dir_all(root.join("chrome/Default")).unwrap();
        std::fs::write(root.join("chrome/Default/Cookies"), "x").unwrap();
        clear_data_with(&state, &root, &cache).await.unwrap();
        assert!(!root.exists());
        assert!(!cache.exists() && caches.join("shell").exists());
        // Tabs are forgotten and each is announced; control stays.
        assert!(state.tab_ids("a").is_none() && state.tab_ids("b").is_none());
        let mut gone: Vec<String> = named(&events, "browser-gone").iter().map(|v| v["chatId"].as_str().unwrap().to_string()).collect();
        gone.sort();
        assert_eq!(gone, ["a", "b"]);
        assert_eq!(state.control("a"), Control::User);

        // A link in its place is removed itself, not what it points to.
        std::os::unix::fs::symlink(&outside, &root).unwrap();
        std::os::unix::fs::symlink(&outside, &cache).unwrap();
        clear_data_with(&state, &root, &cache).await.unwrap();
        assert!(root.symlink_metadata().is_err() && cache.symlink_metadata().is_err());
        assert!(outside.join("keep.txt").exists());

        // Nothing there is not an error.
        clear_data_with(&state, &root, &cache).await.unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    // --- real browser (ignored: needs an installed browser; temp profile, kills only its own) ---

    /// Kills the browser this test started and removes its temp folders, also when a test fails.
    struct Guard {
        pid: Option<u32>,
        dirs: Vec<PathBuf>,
    }

    impl Guard {
        fn follow(&mut self, state: &BrowserState) {
            self.pid = state.inner.lock().unwrap().child.as_ref().and_then(|c| c.id());
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            if let Some(pid) = self.pid {
                unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
            }
            for dir in &self.dirs {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    struct Live {
        state: BrowserState,
        guard: Guard,
        cdp: Cdp,
        session: String,
        events: Events,
    }

    fn installed() -> crate::browser::Installed {
        crate::browser::find_browser(&dirs::home_dir().unwrap(), |p| p.exists()).expect("no browser installed")
    }

    async fn boot() -> Live {
        let base = std::env::temp_dir().join(format!("openterm-pane-test-{}", uuid::Uuid::new_v4()));
        let profile = base.join("browser-profile").join("chrome");
        std::fs::create_dir_all(&profile).unwrap();
        let state = BrowserState::default();
        let events = collect(&state);
        let mut guard = Guard { pid: None, dirs: vec![base] };
        let cdp = crate::browser::restart(&state, &installed(), &profile).await.unwrap();
        guard.follow(&state);
        let (cdp, session) = crate::browser::tab_on(&state, cdp, "chat").await.unwrap();
        Live { state, guard, cdp, session, events }
    }

    impl Live {
        async fn eval(&self, expression: &str) -> Value {
            let r = self.cdp.call("Runtime.evaluate", json!({"expression": expression, "returnByValue": true, "userGesture": true}), Some(&self.session)).await.unwrap();
            r["result"]["value"].clone()
        }

        async fn load(&self, html: &str) {
            let mut url = String::from("data:text/html,");
            for b in html.bytes() {
                if b.is_ascii_alphanumeric() { url.push(b as char) } else { url.push_str(&format!("%{b:02X}")) }
            }
            let mut rx = self.state.subscribe();
            self.cdp.call("Page.navigate", json!({"url": url}), Some(&self.session)).await.unwrap();
            let wait = async {
                while let Ok(ev) = rx.recv().await {
                    if ev.method == "Page.loadEventFired" {
                        break;
                    }
                }
            };
            tokio::time::timeout(Duration::from_secs(10), wait).await.expect("page did not load");
        }

        async fn input(&self, input: UserInput) -> Result<(), String> {
            input_with(&self.state, &self.cdp, "chat", input).await
        }

        /// Types text the way a keyboard does: a key down with its text, then up.
        async fn type_keys(&self, text: &str) {
            for c in text.chars() {
                let code = if c.is_ascii_digit() { format!("Digit{c}") } else { format!("Key{}", c.to_ascii_uppercase()) };
                let s = c.to_string();
                self.input(key("keyDown", &s, &code, Some(&s), 0)).await.unwrap();
                self.input(key("keyUp", &s, &code, None, 0)).await.unwrap();
            }
        }

        /// Waits as the page does: it confirms every picture it gets.
        async fn pass(&self, d: Duration) {
            let end = Instant::now() + d;
            while Instant::now() < end {
                if let Some(f) = named(&self.events, "browser-frame").last() {
                    self.state.pane().frame_done("chat", f["seq"].as_u64().unwrap());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        fn frames(&self) -> usize {
            named(&self.events, "browser-frame").len()
        }
    }

    #[tokio::test]
    #[ignore]
    async fn real_frames_arrive_while_watched_and_stop_after_the_last_watcher_leaves() {
        let live = boot().await;
        live.load("<body><script>setInterval(() => { document.body.style.background = '#' + (Math.random() * 0xffffff | 0).toString(16).padStart(6, '0') }, 16)</script>").await;
        // The page and the thread pane both watch.
        watch_with(&live.state, &live.cdp, "chat", "page", true).await;
        watch_with(&live.state, &live.cdp, "chat", "view", true).await;
        for _ in 0..200 {
            if live.frames() >= 3 {
                break;
            }
            live.pass(Duration::from_millis(50)).await;
        }
        assert!(live.frames() >= 3, "no pictures arrived");
        let first = named(&live.events, "browser-frame")[0].clone();
        assert_eq!(first["chatId"], "chat");
        assert!(first["data"].as_str().is_some_and(|d| d.len() > 100));
        assert!(first["width"].as_f64().unwrap() > 0.0 && first["height"].as_f64().unwrap() > 0.0, "{}", first["width"]);
        // About 15 a second, not the 60 the page changes at.
        let before = live.frames();
        live.pass(Duration::from_secs(2)).await;
        let rate = (live.frames() - before) as f64 / 2.0;
        assert!(rate > 3.0 && rate < 20.0, "{rate} pictures a second");
        // One watcher leaves: the picture goes on.
        watch_with(&live.state, &live.cdp, "chat", "page", false).await;
        let before = live.frames();
        live.pass(Duration::from_millis(700)).await;
        assert!(live.frames() > before);
        // The last one leaves: it stops.
        watch_with(&live.state, &live.cdp, "chat", "view", false).await;
        live.pass(Duration::from_millis(700)).await;
        let settled = live.frames();
        live.pass(Duration::from_secs(1)).await;
        assert_eq!(live.frames(), settled, "pictures kept coming");
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_second_watcher_of_a_still_page_gets_a_picture() {
        let live = boot().await;
        live.load("<body>still</body>").await;
        watch_with(&live.state, &live.cdp, "chat", "page", true).await;
        live.pass(Duration::from_millis(1500)).await;
        let first = live.frames();
        assert!(first >= 1, "no picture for the first watcher");
        // nothing on the page changes, yet the new view gets a picture
        watch_with(&live.state, &live.cdp, "chat", "view", true).await;
        live.pass(Duration::from_millis(1500)).await;
        assert!(live.frames() > first, "the second watcher got no picture");
        watch_with(&live.state, &live.cdp, "chat", "page", false).await;
        watch_with(&live.state, &live.cdp, "chat", "view", false).await;
    }

    /// Waits until `done`, confirming every chat's pictures as the page does; at most `limit`.
    async fn watch_until(live: &Live, chats: &[&str], limit: Duration, done: impl Fn(&[Value]) -> bool) -> bool {
        let end = Instant::now() + limit;
        loop {
            let frames = named(&live.events, "browser-frame");
            for chat in chats {
                if let Some(f) = frames.iter().rev().find(|f| f["chatId"] == *chat) {
                    live.state.pane().frame_done(chat, f["seq"].as_u64().unwrap());
                }
            }
            if done(&frames) {
                return true;
            }
            if Instant::now() > end {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// In a headless browser only the newest tab is in front; every tab must have a live picture and
    /// take input all the same.
    #[tokio::test]
    #[ignore]
    async fn real_every_tab_has_a_live_picture_and_takes_input_not_only_the_newest() {
        let moving = "<input id=t><p id=n>0</p><script>let k=0;setInterval(()=>n.textContent=++k,50)</script>";
        // two agents, and an agent with the user's own tab
        for newer in ["chat-b", USER_CHAT] {
            let mut live = boot().await;
            live.load(moving).await;
            let older = live.session.clone();
            let (_, session) = crate::browser::tab_on(&live.state, live.cdp.clone(), newer).await.unwrap();
            live.session = session;
            live.load(moving).await;
            live.session = older;
            for chat in ["chat", newer] {
                watch_with(&live.state, &live.cdp, chat, "w", true).await;
            }
            let count = |frames: &[Value], chat: &str| frames.iter().filter(|f| f["chatId"] == chat).count();
            watch_until(&live, &["chat", newer], Duration::from_secs(5), |f| count(f, "chat") >= 10 && count(f, newer) >= 10).await;
            let frames = named(&live.events, "browser-frame");
            let (old, new) = (count(&frames, "chat"), count(&frames, newer));
            assert!(old >= 10 && new >= 10, "pictures with {newer} newer: older tab {old}, newer tab {new}");
            // the user takes over the older tab: a click and typing land there
            live.state.set_control("chat", Control::User);
            let at = live.eval("(() => { const r = document.getElementById('t').getBoundingClientRect(); return [r.x + 5, r.y + 5] })()").await;
            for (kind, n) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 1)] {
                live.input(mouse(kind, at[0].as_f64().unwrap(), at[1].as_f64().unwrap(), "left", n)).await.unwrap();
            }
            live.type_keys("abc1").await;
            assert_eq!(live.eval("[document.activeElement.id, document.getElementById('t').value]").await, json!(["t", "abc1"]));
        }
    }

    /// A page that counts its animation frames.
    const ANIMATED: &str = "<div id=d style='width:99px;height:99px;background:red'></div><script>n=0;const f=()=>{d.style.marginLeft=(n++%500)+'px';requestAnimationFrame(f)};f()</script>";

    /// How many animation frames the chat's page ran in one second.
    async fn animation(live: &Live, session: &str) -> i64 {
        let count = || async {
            let r = live.cdp.call("Runtime.evaluate", json!({"expression": "n"}), Some(session)).await.unwrap();
            r["result"]["value"].as_i64().unwrap()
        };
        let before = count().await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        count().await - before
    }

    /// A tab nobody watches rests: its page runs no animation frames, whether it is the newest tab or
    /// not. A watched one runs, also while another view of it leaves.
    #[tokio::test]
    #[ignore]
    async fn real_a_tab_animates_only_while_it_is_watched() {
        let mut live = boot().await;
        live.load(ANIMATED).await;
        let older = live.session.clone();
        let (_, newer) = crate::browser::tab_on(&live.state, live.cdp.clone(), "newer").await.unwrap();
        live.session = newer.clone();
        live.load(ANIMATED).await;
        let rest = Duration::from_secs(6);
        tokio::time::sleep(rest).await;
        assert_eq!((animation(&live, &older).await, animation(&live, &newer).await), (0, 0), "nobody watches");

        for watcher in ["pane", "view"] {
            watch_with(&live.state, &live.cdp, "chat", watcher, true).await;
        }
        assert!(animation(&live, &older).await > 20, "a watched tab stands still");
        watch_with(&live.state, &live.cdp, "chat", "view", false).await;
        tokio::time::sleep(rest).await;
        assert!(animation(&live, &older).await > 20, "the second watcher left and the first one's tab stopped");
        assert_eq!(animation(&live, &newer).await, 0, "a tab nobody watches woke up");
        // gone and back at once: no gap
        watch_with(&live.state, &live.cdp, "chat", "pane", false).await;
        assert!(animation(&live, &older).await > 20, "the tab stopped without a delay");
        watch_with(&live.state, &live.cdp, "chat", "pane", true).await;
        tokio::time::sleep(rest).await;
        assert!(animation(&live, &older).await > 20, "an old leave stopped a tab that is watched again");
        watch_with(&live.state, &live.cdp, "chat", "pane", false).await;
        tokio::time::sleep(rest).await;
        assert_eq!(animation(&live, &older).await, 0, "nobody watches any more");
    }

    /// Serves one page, still or moving, with enough on it that its picture is far bigger than a
    /// blank one. Returns the port.
    async fn serve_page() -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let moving = String::from_utf8_lossy(&buf[..n]).starts_with("GET /moving");
                    let script = if moving { "<script>let k=0;setInterval(()=>n.textContent=++k,50)</script>" } else { "" };
                    let body = format!("<!doctype html><title>P</title><p id=n>0</p>{}{script}", "<p>The quick brown fox jumps over the lazy dog, again and again.".repeat(20));
                    let _ = sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        port
    }

    /// A watch that starts at any moment around a navigation ends with a picture of the new page.
    /// While the browser swaps pages it refuses to start the picture, for a few milliseconds that
    /// move from run to run, so many moments are tried.
    #[tokio::test]
    #[ignore]
    async fn real_a_watch_started_around_a_navigation_always_gets_a_picture() {
        let live = boot().await;
        let port = serve_page().await;
        let (mut missing, mut starts) = (Vec::new(), 0);
        for round in 0..4 {
            for page in ["still", "moving"] {
                for half_ms in 0..30u64 {
                    let chat = format!("{page}-{round}-{half_ms}");
                    let (cdp, session) = crate::browser::tab_on(&live.state, live.cdp.clone(), &chat).await.unwrap();
                    let from = named(&live.events, "browser-frame").len();
                    let url = format!("http://127.0.0.1:{port}/{page}");
                    let navigate = {
                        let (cdp, session) = (cdp.clone(), session.clone());
                        tokio::spawn(async move { cdp.call("Page.navigate", json!({"url": url}), Some(&session)).await })
                    };
                    tokio::time::sleep(Duration::from_micros(half_ms * 500)).await;
                    watch_with(&live.state, &cdp, &chat, "w", true).await;
                    navigate.await.unwrap().unwrap();
                    starts += 1;
                    // a picture of the page itself, not of the blank one before it; a moving page goes on
                    let want = if page == "moving" { 3 } else { 1 };
                    let of_page = |frames: &[Value]| frames[from..].iter().filter(|f| f["chatId"] == chat.as_str() && f["data"].as_str().unwrap().len() > 20_000).count() >= want;
                    if !watch_until(&live, &[&chat], Duration::from_secs(3), of_page).await {
                        missing.push(format!("{page} at {} ms", half_ms as f64 / 2.0));
                    }
                    watch_with(&live.state, &cdp, &chat, "w", false).await;
                    let (target, _) = live.state.tab_ids(&chat).unwrap();
                    let _ = cdp.call("Target.closeTarget", json!({"targetId": target}), None).await;
                }
            }
        }
        println!("{starts} starts, {} without a picture: {missing:?}", missing.len());
        assert!(missing.is_empty(), "{} of {starts} starts got no picture: {missing:?}", missing.len());
    }

    const GUARDED: &str = "<title>form</title><textarea id=t style='width:600px;height:400px'></textarea><script>onbeforeunload = (e) => { e.preventDefault(); e.returnValue = 'x' }</script>";

    /// A page that asks before it is left ("unsaved changes") asks only after a click, so the user
    /// clicks and types first.
    async fn fill_guarded(live: &Live) {
        live.load(GUARDED).await;
        for (kind, n) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 1)] {
            live.input(mouse(kind, 100.0, 100.0, "left", n)).await.unwrap();
        }
        live.type_keys("draft").await;
        assert_eq!(live.eval("document.getElementById('t').value").await, "draft");
    }

    /// Whether the expression gives `want` within a few seconds.
    async fn becomes(live: &Live, expression: &str, want: Value) -> bool {
        for _ in 0..40 {
            if live.eval(expression).await == want {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        false
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_page_with_unsaved_text_can_be_left_reloaded_and_closed() {
        let live = boot().await;
        live.state.set_control("chat", Control::User);
        let port = serve_page().await;
        let page = format!("http://127.0.0.1:{port}/still");
        let mut stuck = Vec::new();

        fill_guarded(&live).await;
        let went = go_with(&live.state, &live.cdp, "chat", Go::Url(page)).await;
        if went.is_err() || !becomes(&live, "document.title", json!("P")).await {
            stuck.push(format!("navigate {went:?}"));
            return assert!(stuck.is_empty(), "the page could not be left: {stuck:?}");
        }
        fill_guarded(&live).await;
        go_with(&live.state, &live.cdp, "chat", Go::Reload).await.unwrap();
        if !becomes(&live, "document.getElementById('t').value", json!("")).await {
            stuck.push("reload".into());
        }
        fill_guarded(&live).await;
        // two forms in a row are in the history: back goes to a page without the text
        go_with(&live.state, &live.cdp, "chat", Go::Back).await.unwrap();
        if !becomes(&live, "(document.getElementById('t') || {value: ''}).value", json!("")).await {
            stuck.push("back".into());
        }
        fill_guarded(&live).await;
        let (target, _) = live.state.tab_ids("chat").unwrap();
        // the user's own tab stays when a chat is deleted
        crate::browser::tab_on(&live.state, live.cdp.clone(), USER_CHAT).await.unwrap();
        close_with(&live.state, "chat").await;
        let mut open = true;
        for _ in 0..40 {
            let targets = live.cdp.call("Target.getTargets", json!({}), None).await.unwrap();
            open = targets["targetInfos"].as_array().unwrap().iter().any(|t| t["targetId"] == target.as_str());
            if !open {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if open {
            stuck.push("close".into());
        }
        let (own, _) = live.state.tab_ids(USER_CHAT).unwrap();
        live.cdp.call("Target.getTargetInfo", json!({"targetId": own}), None).await.unwrap();
        assert!(stuck.is_empty(), "the page could not be left: {stuck:?}");
        // leaving is not a dialog anybody is told of
        assert!(named(&live.events, "browser-dialog").is_empty());
    }

    #[tokio::test]
    #[ignore]
    async fn real_keys_reach_a_password_field_only_after_the_user_took_control() {
        let live = boot().await;
        live.load("<input id=pw type=password><input id=t>").await;
        live.eval("document.getElementById('pw').focus()").await;
        // The agent holds the browser: nothing goes in.
        let Err(refused) = live.input(key("keyDown", "h", "KeyH", Some("h"), 0)).await else { panic!("accepted") };
        assert_eq!(refused, NOT_YOURS);
        assert_eq!(live.eval("document.getElementById('pw').value").await, "");
        // The user took it: the keys land in the field, as typed.
        live.state.set_control("chat", Control::User);
        live.type_keys("hunter2").await;
        assert_eq!(live.eval("document.getElementById('pw').value").await, "hunter2");
        // And nothing of it is in an event the page was sent, or in the events we emitted.
        for (name, payload) in live.events.lock().unwrap().iter() {
            assert!(!payload.to_string().contains("hunter2"), "{name}");
        }
        // Back to the agent: refused again.
        live.state.set_control("chat", Control::Agent);
        assert!(live.input(key("keyDown", "x", "KeyX", Some("x"), 0)).await.is_err());
        assert_eq!(live.eval("document.getElementById('pw').value").await, "hunter2");
    }

    #[tokio::test]
    #[ignore]
    async fn real_select_all_then_typing_replaces_the_text() {
        let live = boot().await;
        live.load("<input id=t value='old text'>").await;
        live.eval("const t = document.getElementById('t'); t.focus(); t.setSelectionRange(3, 3)").await;
        live.state.set_control("chat", Control::User);
        // The user's Meta+A, then typing.
        live.input(key("keyDown", "a", "KeyA", Some("a"), 4)).await.unwrap();
        live.input(key("keyUp", "a", "KeyA", None, 4)).await.unwrap();
        assert_eq!(live.eval("[t.selectionStart, t.selectionEnd]").await, json!([0, 8]));
        live.type_keys("new").await;
        assert_eq!(live.eval("t.value").await, "new");
        // Meta+Left goes to the start of the line, Meta+Z undoes the typing.
        live.input(key("keyDown", "ArrowLeft", "ArrowLeft", None, 4)).await.unwrap();
        live.input(key("keyUp", "ArrowLeft", "ArrowLeft", None, 4)).await.unwrap();
        assert_eq!(live.eval("t.selectionStart").await, 0);
        live.input(key("keyDown", "z", "KeyZ", None, 4)).await.unwrap();
        live.input(key("keyUp", "z", "KeyZ", None, 4)).await.unwrap();
        assert_ne!(live.eval("t.value").await, "new");
        // The agent's own key tool has the same shortcut.
        live.state.set_control("chat", Control::Agent);
        live.eval("t.value = 'again'; t.focus(); t.setSelectionRange(0, 0)").await;
        crate::browser_tools::run_tool_on(&live.state, &live.cdp, "chat", "key", &json!({"keys": "Meta+a"}), &crate::browser_tools::Approval::NotNeeded).await.ok().unwrap();
        assert_eq!(live.eval("[t.selectionStart, t.selectionEnd]").await, json!([0, 5]));
    }

    #[tokio::test]
    #[ignore]
    async fn real_clearing_the_data_removes_the_profile_and_a_new_browser_starts() {
        let mut live = boot().await;
        live.state.set_control("chat", Control::User);
        live.load("<title>t</title>x").await;
        let base = live.guard.dirs[0].clone();
        let root = base.join("browser-profile");
        assert!(root.join("chrome").exists());
        // the browser keeps its cache inside the profile, so it goes with it
        assert!(root.join("chrome/Cache/Default/Cache").exists());
        clear_data_with(&live.state, &root, &base.join("old-cache")).await.unwrap();
        assert!(!root.exists());
        assert!(live.state.tab_ids("chat").is_none());
        assert_eq!(named(&live.events, "browser-gone"), vec![json!({"chatId": "chat"})]);
        assert_eq!(live.state.control("chat"), Control::User);
        // A new browser starts on a new, empty profile.
        let profile = root.join("chrome");
        std::fs::create_dir_all(&profile).unwrap();
        let cdp = crate::browser::restart(&live.state, &installed(), &profile).await.unwrap();
        live.guard.follow(&live.state);
        cdp.call("Browser.getVersion", json!({}), None).await.unwrap();
        let (_, session) = crate::browser::tab_on(&live.state, cdp, "chat").await.unwrap();
        assert!(!session.is_empty());
        assert_eq!(live.state.control("chat"), Control::User);
    }


    // --- the list of tabs ---

    #[tokio::test]
    async fn tabs_list_every_chat_but_the_users_with_page_and_control() {
        let state = BrowserState::default();
        state.add_tab("chat-a", tab("T1", "S1"));
        state.add_tab(USER_CHAT, tab("T2", "S2"));
        state.set_control("chat-a", Control::User);
        let (cdp, seen) = fake_cdp();
        let list = tabs_with(&state, Some(&cdp)).await;
        assert_eq!(list.len(), 1);
        let v = serde_json::to_value(&list[0]).unwrap();
        assert_eq!(v, json!({"chatId": "chat-a", "url": "https://example.com/", "title": "Example", "control": "user"}));
        // only the one tab was asked about
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn tabs_are_empty_without_a_running_browser_and_start_nothing() {
        let state = BrowserState::default();
        state.add_tab("chat-a", tab("T1", "S1"));
        assert!(tabs_with(&state, None).await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_tab_that_goes_away_while_the_list_waits_is_not_listed() {
        let state = BrowserState::default();
        state.add_tab("chat-a", tab("T1", "S1"));
        state.add_tab("chat-b", tab("T2", "S2"));
        let (cdp, _) = fake_cdp_slow("Target.getTargetInfo", 1_000);
        let gone = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            state.inner.lock().unwrap().tabs.remove("chat-a");
        };
        let (list, _) = tokio::join!(tabs_with(&state, Some(&cdp)), gone);
        assert_eq!(list.iter().map(|t| t.chat_id.as_str()).collect::<Vec<_>>(), ["chat-b"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_tab_that_does_not_answer_is_listed_without_page_text() {
        let state = BrowserState::default();
        state.add_tab("chat-a", tab("T1", "S1"));
        let (cdp, _) = fake_cdp_slow("Target.getTargetInfo", 60_000);
        let list = tabs_with(&state, Some(&cdp)).await;
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].url.as_str(), list[0].title.as_str()), ("", ""));
    }

    #[test]
    fn browser_info_names_only_the_vendor() {
        assert_eq!(vendor_of(Path::new("/Users/me"), |p| p.ends_with("Brave Browser")).as_deref(), Some("brave"));
        assert_eq!(vendor_of(Path::new("/Users/me"), |_| false), None);
    }
}
