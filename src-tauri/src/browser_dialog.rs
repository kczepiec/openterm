//! What a page asks in a dialog of its own (alert, confirm, prompt). The page stands still until the
//! user answers in the pane: the agent never answers, and is only told that a dialog waits and, later,
//! whether the user chose OK or Cancel. What the user types into a prompt goes from
//! `browser_dialog_answer` to the page and nowhere else: not to a log, not into an error, not to the agent.
//!
//! While a dialog is open the browser answers nothing that needs the page (scripts, pictures, focus) and
//! drops mouse and key events. So nothing here waits for such an answer without also waiting for the
//! dialog, and a button or key that went down before the dialog is let go after it.

use crate::browser::{BrowserState, Control, Inner};
use crate::browser_pane::{Pane, chat_of};
use crate::cdp::{Cdp, Event};
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tokio::sync::watch;

/// The longest text of a page the pane is given, and the longest answer to a prompt, in characters.
const TEXT_MAX: usize = 10_000;
/// A dialog that comes this soon after the one before it is the next "in a row".
const IN_A_ROW: Duration = Duration::from_secs(10);
/// How long the browser may take to close a dialog.
const ANSWER_WAIT: Duration = Duration::from_secs(5);
const GONE: &str = "This dialog is already closed.";
const NOT_TAKEN: &str = "The page did not take the answer. Try again.";
/// What the user's own input gets while a dialog is open.
pub const ANSWER_FIRST: &str = "The page waits for an answer to its dialog.";

/// A dialog that waits for the user.
struct Open {
    /// Names this dialog: an answer given to an older one never reaches a newer one.
    id: u64,
    chat: String,
    kind: &'static str,
    /// The host of the page, or of the frame in it, that asks.
    host: String,
    text: String,
    /// Part of the text was left out.
    cut: bool,
    /// What a prompt has filled in.
    preset: String,
    /// How many came in a row, this one among them.
    row: u32,
    /// It came while the agent held the browser.
    of_agent: bool,
    /// What the user chose, once it is on its way to the page.
    answer: Option<End>,
}

impl Open {
    fn event(&self) -> Value {
        json!({"chatId": self.chat, "dialog": self.id, "kind": self.kind, "host": self.host, "text": self.text, "cut": self.cut, "preset": self.preset, "row": self.row})
    }
}

/// What the agent may know of a dialog: its kind and the page's words.
#[derive(Clone, Debug, PartialEq)]
pub struct Waits {
    pub kind: &'static str,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum End {
    Ok,
    Cancel,
    /// The page went on without an answer, as when it was left or reloaded.
    Unanswered,
    /// The user closed the page.
    PageClosed,
}

/// The last dialog that ended and that the agent has not been told of.
pub struct Ended {
    pub dialog: Waits,
    pub end: End,
    /// How many there were since the agent was last told, this one among them.
    pub count: u32,
}

#[derive(Default)]
struct Table {
    // By session.
    open: HashMap<String, Open>,
    /// When the last dialog of a tab closed, and how many there had been in a row.
    last: HashMap<String, (Instant, u32)>,
    /// Buttons and keys to let go of once the tab's dialog is closed.
    later: HashMap<String, Vec<(&'static str, Value)>>,
    // By chat: it outlives the tab.
    ended: HashMap<String, Ended>,
    next_id: u64,
}

pub struct Dialogs {
    table: StdMutex<Table>,
    /// Told of every dialog that opens.
    opened: watch::Sender<()>,
}

impl Default for Dialogs {
    fn default() -> Self {
        Dialogs { table: StdMutex::default(), opened: watch::channel(()).0 }
    }
}

fn cut(text: &str) -> (String, bool) {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(TEXT_MAX).collect();
    (head, chars.next().is_some())
}

impl Table {
    /// Takes a tab's dialog away and notes for the agent how it ended.
    fn end(&mut self, session: &str, agent_holds: bool) -> Option<Open> {
        let d = self.open.remove(session)?;
        self.last.insert(session.to_string(), (Instant::now(), d.row));
        let end = d.answer.unwrap_or(End::Unanswered);
        // one that came and went while the user held the browser is not the agent's to read
        if d.of_agent || agent_holds {
            let count = self.ended.get(&d.chat).map_or(0, |e| e.count) + 1;
            self.ended.insert(d.chat.clone(), Ended { dialog: Waits { kind: d.kind, text: d.text.clone() }, end, count });
        }
        Some(d)
    }
}

impl Dialogs {
    /// The dialog a tab stands still at.
    pub fn waiting(&self, session: &str) -> Option<Waits> {
        self.table.lock().unwrap().open.get(session).map(|d| Waits { kind: d.kind, text: d.text.clone() })
    }

    /// Resolves when a dialog of the tab waits for the user.
    pub async fn wait_open(&self, session: &str) -> Waits {
        let mut opened = self.opened.subscribe();
        loop {
            if let Some(d) = self.waiting(session) {
                return d;
            }
            // the sender lives as long as `self`
            let _ = opened.changed().await;
        }
    }

    /// The dialog that ended and that the agent has not been told of yet.
    pub fn take_ended(&self, chat: &str) -> Option<Ended> {
        self.table.lock().unwrap().ended.remove(chat)
    }

    /// Every dialog that waits, as its event.
    pub fn list(&self) -> Vec<Value> {
        self.table.lock().unwrap().open.values().map(Open::event).collect()
    }

    pub fn forget_chat(&self, chat: &str) {
        self.table.lock().unwrap().ended.remove(chat);
    }
}

impl Pane {
    /// A page opened a dialog: it waits for the user. "Leave this page?" is not asked (see `browser::handle`).
    pub fn dialog_opened(&self, inner: &StdMutex<Inner>, event: &Event) {
        let Some(kind) = ["alert", "confirm", "prompt"].into_iter().find(|k| event.params["type"] == *k) else { return };
        let Some(session) = event.session.as_deref() else { return };
        let Some((chat, _)) = chat_of(inner, session) else { return };
        let of_agent = inner.lock().unwrap().control(&chat) == Control::Agent;
        let field = |name: &str| event.params[name].as_str().unwrap_or("");
        let (text, was_cut) = cut(field("message"));
        let payload = {
            let mut table = self.dialogs.table.lock().unwrap();
            table.next_id += 1;
            let row = match table.last.get(session) {
                Some((at, row)) if at.elapsed() <= IN_A_ROW => row + 1,
                _ => 1,
            };
            let d = Open { id: table.next_id, chat, kind, host: crate::browser_tools::host_of(field("url")), text, cut: was_cut, preset: cut(field("defaultPrompt")).0, row, of_agent, answer: None };
            let payload = d.event();
            table.open.insert(session.to_string(), d);
            payload
        };
        self.dialogs.opened.send_replace(());
        self.emit("browser-dialog", payload);
    }

    /// A tab's dialog is closed: buttons and keys that went down before it are let go.
    pub fn dialog_closed(&self, inner: &StdMutex<Inner>, cdp: &Cdp, session: &str) {
        let held_by_agent = chat_of(inner, session).is_some_and(|(chat, _)| inner.lock().unwrap().control(&chat) == Control::Agent);
        let (ended, later) = {
            let mut table = self.dialogs.table.lock().unwrap();
            (table.end(session, held_by_agent), table.later.remove(session))
        };
        for (method, params) in later.into_iter().flatten() {
            drop(cdp.start(method, params, Some(session)));
        }
        self.tell_closed(ended);
    }

    fn tell_closed(&self, ended: Option<Open>) {
        if let Some(d) = ended {
            self.emit("browser-dialog-closed", json!({"chatId": d.chat, "dialog": d.id}));
        }
    }

    /// A tab is gone, and its dialog with it.
    pub fn dialog_tab_ended(&self, session: &str) {
        let ended = {
            let mut table = self.dialogs.table.lock().unwrap();
            table.later.remove(session);
            let ended = table.end(session, false);
            table.last.remove(session);
            ended
        };
        self.tell_closed(ended);
    }

    /// Lets go of a button or key in a tab: now, or after the dialog that is open there.
    pub fn let_go(&self, cdp: &Cdp, session: &str, method: &'static str, params: Value) -> Option<impl Future<Output = Result<Value, String>> + Send + use<>> {
        let mut table = self.dialogs.table.lock().unwrap();
        if table.open.contains_key(session) {
            table.later.entry(session.to_string()).or_default().push((method, params));
            return None;
        }
        Some(cdp.start(method, params, Some(session)))
    }
}

/// A button or key that is down in a page, or another thing to take back. It is let go of when this ends,
/// also when the call that pressed it is cut short.
pub struct Down<'a> {
    pane: &'a Pane,
    cdp: &'a Cdp,
    session: &'a str,
    up: Option<(&'static str, Value)>,
}

impl<'a> Down<'a> {
    pub fn new(pane: &'a Pane, cdp: &'a Cdp, session: &'a str, method: &'static str, up: Value) -> Self {
        Down { pane, cdp, session, up: Some((method, up)) }
    }

    /// Lets go and waits until the page took it.
    pub async fn up(mut self) -> Result<(), String> {
        let Some((method, params)) = self.up.take() else { return Ok(()) };
        match self.pane.let_go(self.cdp, self.session, method, params) {
            Some(reply) => reply.await.map(|_| ()),
            None => Ok(()),
        }
    }

    /// It never went down.
    pub fn forget(mut self) {
        self.up = None;
    }
}

impl Drop for Down<'_> {
    fn drop(&mut self) {
        if let Some((method, params)) = self.up.take() {
            drop(self.pane.let_go(self.cdp, self.session, method, params));
        }
    }
}

/// The user's answer.
pub enum Answer {
    /// OK, with what they typed when it is a prompt.
    Ok(Option<String>),
    Cancel,
    /// Close the page: the way out of one that asks again and again.
    ClosePage,
}

/// Reads an answer as the page sends it. No error repeats what was typed.
pub fn parse_answer(answer: &str, text: Option<String>) -> Result<Answer, String> {
    match answer {
        "ok" if text.as_ref().is_some_and(|t| t.chars().count() > TEXT_MAX) => Err(format!("An answer can have at most {TEXT_MAX} characters.")),
        "ok" => Ok(Answer::Ok(text)),
        "cancel" => Ok(Answer::Cancel),
        "close" => Ok(Answer::ClosePage),
        _ => Err("Unknown answer.".into()),
    }
}

/// Passes the user's answer to the page. It is for the dialog the user saw (`id`): when that one is
/// closed, or answered already, nothing is sent.
pub async fn answer_with(state: &BrowserState, cdp: &Cdp, chat: &str, id: u64, answer: Answer) -> Result<(), String> {
    let (target, session) = state.tab_ids(chat).ok_or(GONE)?;
    let dialogs = &state.pane().dialogs;
    let sent = {
        let mut table = dialogs.table.lock().unwrap();
        let open = table.open.get_mut(&session).filter(|d| d.id == id && d.answer.is_none()).ok_or(GONE)?;
        let handle = |params: Value| cdp.start("Page.handleJavaScriptDialog", params, Some(&session));
        match answer {
            Answer::Ok(text) => {
                open.answer = Some(End::Ok);
                let mut params = json!({"accept": true});
                if open.kind == "prompt" {
                    params["promptText"] = json!(text.unwrap_or_default());
                }
                handle(params).boxed()
            }
            Answer::Cancel => {
                open.answer = Some(End::Cancel);
                handle(json!({"accept": false})).boxed()
            }
            Answer::ClosePage => {
                open.answer = Some(End::PageClosed);
                cdp.start("Target.closeTarget", json!({"targetId": target}), None).boxed()
            }
        }
    };
    match tokio::time::timeout(ANSWER_WAIT, sent).await {
        Ok(Ok(_)) => Ok(()),
        // the error of the browser is not passed on: it could quote the answer
        _ => {
            if let Some(d) = dialogs.table.lock().unwrap().open.get_mut(&session).filter(|d| d.id == id) {
                d.answer = None;
            }
            Err(NOT_TAKEN.into())
        }
    }
}

/// The user answers the dialog `dialog` of a chat's page: "ok" (with `text` for a prompt), "cancel", or
/// "close" for the whole page.
#[tauri::command]
pub async fn browser_dialog_answer(app: AppHandle, chat_id: String, dialog: u64, answer: String, text: Option<String>) -> Result<(), String> {
    let answer = parse_answer(&answer, text)?;
    let state = app.state::<BrowserState>();
    let cdp = state.alive().ok_or(GONE)?;
    answer_with(&state, &cdp, &chat_id, dialog, answer).await
}

/// The dialogs that wait, for a page that loaded again.
#[tauri::command]
pub fn browser_dialogs(app: AppHandle) -> Vec<Value> {
    app.state::<BrowserState>().pane().dialogs.list()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::Tab;
    use crate::browser_pane::tests::{Events, collect, fake_cdp, fake_cdp_with, named, wait_for};

    fn state() -> (BrowserState, Events) {
        let state = BrowserState::default();
        for (chat, n) in [("chat", "1"), ("other", "2")] {
            state.add_tab(chat, Tab { target: format!("T{n}"), session: format!("S{n}"), refs: HashMap::new() });
        }
        let events = collect(&state);
        (state, events)
    }

    fn open(state: &BrowserState, session: &str, kind: &str, text: &str) {
        let params = json!({"type": kind, "message": text, "url": "https://shop.example:8443/pay?token=1", "defaultPrompt": "Ann"});
        state.pane().dialog_opened(&state.inner, &Event { method: "Page.javascriptDialogOpening".into(), params, session: Some(session.into()) });
    }

    fn close(state: &BrowserState, cdp: &Cdp, session: &str) {
        state.pane().dialog_closed(&state.inner, cdp, session);
    }

    #[tokio::test]
    async fn a_dialog_is_shown_whole_with_the_host_that_asks_and_listed_until_it_closes() {
        let (state, events) = state();
        let (cdp, _) = fake_cdp();
        let text = format!("Sure?\n{}", "x".repeat(5_000));
        open(&state, "S1", "confirm", &text);
        let shown = json!({"chatId": "chat", "dialog": 1, "kind": "confirm", "host": "shop.example:8443", "text": text, "cut": false, "preset": "Ann", "row": 1});
        assert_eq!(named(&events, "browser-dialog"), [shown.clone()]);
        assert_eq!(state.pane().dialogs.list(), [shown]);
        assert_eq!(state.pane().dialogs.waiting("S2"), None);
        close(&state, &cdp, "S1");
        assert_eq!(named(&events, "browser-dialog-closed"), [json!({"chatId": "chat", "dialog": 1})]);
        assert!(state.pane().dialogs.list().is_empty());
        // a text without end is cut, and says so; "leave this page?" is never asked
        open(&state, "S1", "alert", &"y".repeat(TEXT_MAX + 1));
        let last = named(&events, "browser-dialog").pop().unwrap();
        assert_eq!((last["text"].as_str().unwrap().len(), &last["cut"]), (TEXT_MAX, &json!(true)));
        open(&state, "S2", "beforeunload", "");
        assert_eq!(state.pane().dialogs.waiting("S2"), None);
    }

    #[tokio::test]
    async fn an_answer_goes_once_and_only_to_the_dialog_the_user_saw() {
        let (state, _) = state();
        let (cdp, seen) = fake_cdp();
        let gone = |r: Result<(), String>| assert_eq!(r.err().as_deref(), Some(GONE));
        gone(answer_with(&state, &cdp, "chat", 1, Answer::Cancel).await);
        open(&state, "S1", "confirm", "first");
        close(&state, &cdp, "S1");
        open(&state, "S1", "prompt", "second");
        gone(answer_with(&state, &cdp, "chat", 1, Answer::Ok(None)).await);
        gone(answer_with(&state, &cdp, "other", 2, Answer::Ok(None)).await);
        answer_with(&state, &cdp, "chat", 2, Answer::Ok(Some("Bob".into()))).await.unwrap();
        gone(answer_with(&state, &cdp, "chat", 2, Answer::Cancel).await);
        let sent = wait_for(&seen, "Page.handleJavaScriptDialog", 1).await;
        assert_eq!(sent.len(), 1);
        assert_eq!((&sent[0]["params"], &sent[0]["sessionId"]), (&json!({"accept": true, "promptText": "Bob"}), &json!("S1")));
    }

    #[tokio::test]
    async fn a_refused_answer_can_be_given_again_and_no_error_repeats_it() {
        let (state, _) = state();
        let (cdp, _) = fake_cdp_with("", 0, json!({"Page.handleJavaScriptDialog": {"refused": true}}));
        open(&state, "S1", "prompt", "pin?");
        for _ in 0..2 {
            assert_eq!(answer_with(&state, &cdp, "chat", 1, Answer::Ok(Some("hunter2".into()))).await.err().as_deref(), Some(NOT_TAKEN));
        }
        let long = "hunter2".repeat(TEXT_MAX);
        assert!(!parse_answer("ok", Some(long)).err().unwrap().contains("hunter2"));
        assert!(parse_answer("yes", None).is_err());
    }

    #[tokio::test]
    async fn the_agent_is_told_how_it_ended_and_nothing_of_a_dialog_between_the_user_and_the_page() {
        let (state, _) = state();
        let (cdp, _) = fake_cdp();
        let told = || state.pane().dialogs.take_ended("chat").map(|e| (e.dialog.text, e.end, e.count));
        for (n, (answer, end)) in [(Answer::Ok(None), End::Ok), (Answer::Cancel, End::Cancel), (Answer::ClosePage, End::PageClosed)].into_iter().enumerate() {
            open(&state, "S1", "confirm", "a");
            answer_with(&state, &cdp, "chat", n as u64 + 1, answer).await.unwrap();
            close(&state, &cdp, "S1");
            assert_eq!(told(), Some(("a".into(), end, 1)));
        }
        assert_eq!(told(), None);
        open(&state, "S1", "alert", "b");
        close(&state, &cdp, "S1");
        open(&state, "S1", "alert", "c");
        state.pane().dialog_tab_ended("S1");
        assert_eq!(told(), Some(("c".into(), End::Unanswered, 2)));
        // the user holds the browser: the dialog is theirs, unless it came while the agent held it
        state.set_control("chat", Control::User);
        open(&state, "S1", "alert", "private");
        close(&state, &cdp, "S1");
        assert_eq!(told(), None);
        state.set_control("chat", Control::Agent);
        open(&state, "S1", "alert", "d");
        state.set_control("chat", Control::User);
        close(&state, &cdp, "S1");
        assert_eq!(told(), Some(("d".into(), End::Unanswered, 1)));
    }

    #[tokio::test]
    async fn dialogs_in_a_row_are_counted_per_tab() {
        let (state, events) = state();
        let (cdp, _) = fake_cdp();
        for session in ["S1", "S1", "S2", "S1"] {
            open(&state, session, "alert", "again");
            close(&state, &cdp, session);
        }
        // after a while the count starts again
        state.pane().dialogs.table.lock().unwrap().last.get_mut("S1").unwrap().0 -= IN_A_ROW * 2;
        open(&state, "S1", "alert", "later");
        let rows: Vec<Value> = named(&events, "browser-dialog").iter().map(|d| d["row"].clone()).collect();
        assert_eq!(rows, [1, 2, 1, 3, 1]);
    }

    #[tokio::test]
    async fn what_is_down_when_a_dialog_opens_is_let_go_after_it() {
        let (state, _) = state();
        let (cdp, seen) = fake_cdp();
        let pane = state.pane();
        open(&state, "S1", "alert", "x");
        drop(Down::new(pane, &cdp, "S1", "Input.dispatchMouseEvent", json!({"type": "mouseReleased"})));
        Down::new(pane, &cdp, "S1", "Input.dispatchKeyEvent", json!({"type": "keyUp"})).up().await.unwrap();
        Down::new(pane, &cdp, "S1", "Never.down", json!({})).forget();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(seen.lock().unwrap().is_empty());
        close(&state, &cdp, "S1");
        wait_for(&seen, "Input.dispatchKeyEvent", 1).await;
        let methods: Vec<Value> = seen.lock().unwrap().iter().map(|m| m["method"].clone()).collect();
        assert_eq!(methods, ["Input.dispatchMouseEvent", "Input.dispatchKeyEvent"]);
        // with no dialog it goes at once, also when the call was cut short
        drop(Down::new(pane, &cdp, "S1", "Input.dispatchKeyEvent", json!({"type": "keyUp"})));
        wait_for(&seen, "Input.dispatchKeyEvent", 2).await;
    }
}
