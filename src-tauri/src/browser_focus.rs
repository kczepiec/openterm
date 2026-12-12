//! Which tabs the browser treats as being in front. A headless browser shows only its newest tab: an
//! older one is hidden, sends no picture and has no focus. Focus emulation makes a tab visible and
//! focused whatever its place, but then its animations run at full speed as well. So a tab has it only
//! while a pane watches it or something acts in it, and for a short time after. All other tabs rest
//! behind a blank page.

use crate::browser_pane::Pane;
use crate::cdp::Cdp;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::runtime::Handle;

/// How long a tab stays awake after its last use, so that it does not go to sleep and wake up between
/// an agent's calls.
const REST_AFTER: Duration = Duration::from_secs(5);
/// How long one attempt waits for the browser's answer. A page with an open dialog answers only when
/// the dialog closes; the switch is on its way then, and nothing waits longer for it.
const ANSWER_WAIT: Duration = Duration::from_secs(1);
/// How often, and how far apart, a switch the browser refused (a navigation swaps the page) is tried.
const TRIES: u32 = 100;
const PAUSE: Duration = Duration::from_millis(20);

#[derive(Default)]
struct Seat {
    /// What the browser was last told.
    awake: bool,
    /// How many calls act in the tab now.
    acting: u32,
    /// Counts the uses: a wait for rest that began before the last one does nothing.
    use_no: u64,
}

#[derive(Default)]
pub struct Focus {
    // By session. What is sent to the browser is sent while this is held, so that it arrives in the
    // order in which it was decided.
    seats: StdMutex<HashMap<String, Seat>>,
    // The blank page the browser starts with. In front, it hides every tab that has no focus emulation.
    home: StdMutex<Option<String>>,
}

impl Focus {
    pub fn set_home(&self, target: Option<String>) {
        *self.home.lock().unwrap() = target;
    }

    pub fn forget(&self, session: &str) {
        self.seats.lock().unwrap().remove(session);
    }

    pub fn forget_all(&self) {
        self.seats.lock().unwrap().clear();
    }
}

/// Wakes a tab: it is visible and focused from here on. Returns true when it was resting.
pub async fn wake(pane: &Pane, cdp: &Cdp, session: &str) -> bool {
    for _ in 0..TRIES {
        let reply = {
            let mut seats = pane.focus.seats.lock().unwrap();
            // a tab that closed is not put back in the table
            if pane.is_ended(session) {
                return false;
            }
            let seat = seats.entry(session.to_string()).or_default();
            if seat.awake {
                return false;
            }
            seat.awake = true;
            cdp.start("Emulation.setFocusEmulationEnabled", json!({"enabled": true}), Some(session))
        };
        match tokio::time::timeout(ANSWER_WAIT, reply).await {
            Ok(Err(_)) => {}
            _ => return true,
        }
        if let Some(seat) = pane.focus.seats.lock().unwrap().get_mut(session) {
            seat.awake = false;
        }
        tokio::time::sleep(PAUSE).await;
    }
    false
}

/// Lets a tab rest in a while, unless it is watched or used then.
pub fn rest_later(pane: &Arc<Pane>, cdp: &Cdp, chat: &str, session: &str, on: &Handle) {
    let mine = {
        let mut seats = pane.focus.seats.lock().unwrap();
        let Some(seat) = seats.get_mut(session) else { return };
        seat.use_no += 1;
        seat.use_no
    };
    let (pane, cdp, chat, session) = (pane.clone(), cdp.clone(), chat.to_string(), session.to_string());
    on.spawn(async move {
        tokio::time::sleep(REST_AFTER).await;
        for attempt in 0..TRIES {
            let reply = {
                let mut seats = pane.focus.seats.lock().unwrap();
                let Some(seat) = seats.get_mut(&session) else { return };
                let resting = attempt == 0 && !seat.awake;
                if resting || seat.use_no != mine || seat.acting > 0 || pane.watching(&chat) {
                    return;
                }
                seat.awake = false;
                cdp.start("Emulation.setFocusEmulationEnabled", json!({"enabled": false}), Some(&session))
            };
            if reply.await.is_ok() || cdp.closed() {
                break;
            }
            tokio::time::sleep(PAUSE).await;
        }
        // a window the page opened can have left this tab as the newest one, which is shown
        let home = pane.focus.home.lock().unwrap().clone();
        if let Some(home) = home {
            let _ = cdp.call("Target.activateTarget", json!({"targetId": home}), None).await;
        }
    });
}

/// Something acts in a tab: while this lives the tab stays awake.
pub struct Acting {
    pane: Arc<Pane>,
    cdp: Cdp,
    chat: String,
    session: String,
    on: Handle,
}

impl Acting {
    /// Wakes the tab. The second value is true when it was resting: its page has not drawn yet.
    pub async fn begin(pane: &Arc<Pane>, cdp: &Cdp, chat: &str, session: &str) -> (Acting, bool) {
        if !pane.is_ended(session) {
            let mut seats = pane.focus.seats.lock().unwrap();
            let seat = seats.entry(session.to_string()).or_default();
            seat.acting += 1;
            seat.use_no += 1;
        }
        let acting = Acting { pane: pane.clone(), cdp: cdp.clone(), chat: chat.into(), session: session.into(), on: Handle::current() };
        let woken = wake(pane, cdp, session).await;
        (acting, woken)
    }
}

impl Drop for Acting {
    fn drop(&mut self) {
        if let Some(seat) = self.pane.focus.seats.lock().unwrap().get_mut(&self.session) {
            seat.acting = seat.acting.saturating_sub(1);
        }
        // a watched tab stays awake; it rests after its last watcher left
        if !self.pane.watching(&self.chat) {
            rest_later(&self.pane, &self.cdp, &self.chat, &self.session, &self.on);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::{BrowserState, Tab};
    use crate::browser_pane::tests::{fake_cdp, fake_cdp_with};
    use serde_json::Value;

    fn state() -> BrowserState {
        let state = BrowserState::default();
        state.add_tab("chat", Tab { target: "T".into(), session: "S".into(), refs: HashMap::new() });
        state.pane().focus.set_home(Some("HOME".into()));
        state
    }

    /// What the browser was told, in order: on, off, or the tab brought to the front.
    fn told(seen: &Arc<StdMutex<Vec<Value>>>) -> Vec<String> {
        seen.lock()
            .unwrap()
            .iter()
            .filter_map(|m| match m["method"].as_str()? {
                "Emulation.setFocusEmulationEnabled" => Some(if m["params"]["enabled"] == true { "on".to_string() } else { "off".to_string() }),
                "Target.activateTarget" => Some(m["params"]["targetId"].as_str()?.to_string()),
                _ => None,
            })
            .collect()
    }

    async fn pass(d: Duration) {
        tokio::time::sleep(d).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_tab_rests_a_while_after_the_last_call_and_not_between_two() {
        let state = state();
        let (cdp, seen) = fake_cdp();
        let (first, woken) = Acting::begin(state.pane(), &cdp, "chat", "S").await;
        assert!(woken);
        drop(first);
        pass(REST_AFTER * 3 / 4).await;
        let (second, woken) = Acting::begin(state.pane(), &cdp, "chat", "S").await;
        assert!(!woken);
        // longer than the wait: a call that takes its time keeps the tab awake
        pass(REST_AFTER * 3).await;
        drop(second);
        pass(REST_AFTER * 3 / 4).await;
        assert_eq!(told(&seen), ["on"]);
        pass(REST_AFTER).await;
        assert_eq!(told(&seen), ["on", "off", "HOME"]);
        let (_third, woken) = Acting::begin(state.pane(), &cdp, "chat", "S").await;
        assert!(woken);
    }

    #[tokio::test(start_paused = true)]
    async fn a_watched_tab_stays_awake_after_a_call_and_rests_after_the_last_watcher() {
        let state = state();
        let (cdp, seen) = fake_cdp();
        crate::browser_pane::watch_with(&state, &cdp, "chat", "pane", true).await;
        crate::browser_pane::watch_with(&state, &cdp, "chat", "view", true).await;
        drop(Acting::begin(state.pane(), &cdp, "chat", "S").await);
        crate::browser_pane::watch_with(&state, &cdp, "chat", "view", false).await;
        pass(REST_AFTER * 3).await;
        assert_eq!(told(&seen), ["on"]);
        crate::browser_pane::watch_with(&state, &cdp, "chat", "pane", false).await;
        pass(REST_AFTER * 2).await;
        assert_eq!(told(&seen), ["on", "off", "HOME"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_wake_is_tried_again_and_a_closed_tab_is_left_alone() {
        let state = state();
        let (cdp, seen) = fake_cdp_with("", 0, json!({"Emulation.setFocusEmulationEnabled": {"refused": true}}));
        let pane = state.pane().clone();
        let waking = tokio::spawn({
            let cdp = cdp.clone();
            async move { wake(&pane, &cdp, "S").await }
        });
        pass(PAUSE * 5).await;
        assert!(told(&seen).len() >= 3, "{:?}", told(&seen));
        state.pane().forget_tabs(vec!["S".into()]);
        assert!(!waking.await.unwrap());
        assert!(state.pane().focus.seats.lock().unwrap().is_empty());
    }
}
