//! Minimal Chrome DevTools Protocol client for `--remote-debugging-pipe`.
//! Messages are JSON objects separated by NUL bytes. They are never logged,
//! because they can carry the user's keystrokes.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// Serializes a message as JSON followed by the NUL separator.
pub fn frame(msg: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(msg).unwrap_or_default();
    bytes.push(0);
    bytes
}

/// Splits a byte stream into NUL-separated JSON messages.
#[derive(Default)]
pub struct Splitter {
    buf: Vec<u8>,
}

impl Splitter {
    /// Returns the messages completed by `bytes`; a partial tail is kept for
    /// the next push. Frames that are not valid JSON are skipped.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Value> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == 0) {
            let rest = self.buf.split_off(pos + 1);
            let msg = &self.buf[..pos];
            if let Ok(v) = serde_json::from_slice::<Value>(msg) {
                out.push(v);
            }
            self.buf = rest;
        }
        out
    }
}

/// A CDP event (a message without an id).
#[derive(Debug, Clone)]
pub struct Event {
    pub method: String,
    pub params: Value,
    pub session: Option<String>,
}

type Pending = HashMap<u64, oneshot::Sender<Result<Value, String>>>;

struct State {
    pending: StdMutex<Pending>,
    next_id: AtomicU64,
    closed: AtomicBool,
}

impl State {
    /// Marks the pipe closed and fails every waiting call. Both steps happen
    /// under the pending lock, so a new call cannot slip in between them.
    fn fail_all(&self, reason: &str) {
        let mut pending = self.pending.lock().unwrap();
        self.closed.store(true, Ordering::SeqCst);
        for (_, tx) in pending.drain() {
            let _ = tx.send(Err(reason.to_string()));
        }
    }
}

/// Removes a call's pending entry on every exit path, including when the
/// caller drops the future.
struct PendingGuard {
    state: Arc<State>,
    id: u64,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.state.pending.lock().unwrap().remove(&self.id);
    }
}

#[derive(Clone)]
pub struct Cdp {
    state: Arc<State>,
    // Frames go through one writer task, so a cancelled caller can never
    // leave half a frame on the pipe.
    out: mpsc::UnboundedSender<Vec<u8>>,
}

impl Cdp {
    /// Starts the reader and writer tasks. Events arrive on the returned
    /// receiver.
    pub fn new(
        write: impl AsyncWrite + Send + Unpin + 'static,
        read: impl AsyncRead + Send + Unpin + 'static,
    ) -> (Cdp, mpsc::UnboundedReceiver<Event>) {
        let state = Arc::new(State {
            pending: StdMutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
        });
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let (out, out_rx) = mpsc::unbounded_channel();
        tokio::spawn(read_loop(state.clone(), read, events_tx));
        tokio::spawn(write_loop(state.clone(), write, out_rx));
        (Cdp { state, out }, events_rx)
    }

    /// Whether both are the same connection.
    pub fn same(&self, other: &Cdp) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }

    pub fn closed(&self) -> bool {
        self.state.closed.load(Ordering::SeqCst)
    }

    /// Sends a command and waits for its reply (30 s timeout).
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value, String> {
        self.start(method, params, session).await
    }

    /// Sends a command now, so commands go out in the order of these calls; the returned future
    /// waits for the reply (30 s timeout) and may be dropped.
    pub fn start(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> impl Future<Output = Result<Value, String>> + Send + use<> {
        let id = self.state.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        let open = {
            let mut pending = self.state.pending.lock().unwrap();
            let open = !self.closed();
            if open {
                pending.insert(id, tx);
            }
            open
        };
        let guard = PendingGuard { state: self.state.clone(), id };
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let sent = open && self.out.send(frame(&msg)).is_ok();
        let method = method.to_string();
        async move {
            let _guard = guard;
            if !sent {
                return Err("browser pipe closed".into());
            }
            match tokio::time::timeout(CALL_TIMEOUT, rx).await {
                Ok(Ok(res)) => res,
                Ok(Err(_)) => Err("browser pipe closed".into()),
                Err(_) => Err(format!("{method} timed out")),
            }
        }
    }
}

async fn write_loop(
    state: Arc<State>,
    mut write: impl AsyncWrite + Send + Unpin,
    mut frames: mpsc::UnboundedReceiver<Vec<u8>>,
) {
    while let Some(bytes) = frames.recv().await {
        let res = match write.write_all(&bytes).await {
            Ok(()) => write.flush().await,
            Err(e) => Err(e),
        };
        if res.is_err() {
            state.fail_all("browser pipe write failed");
            return;
        }
    }
}

async fn read_loop(
    state: Arc<State>,
    mut read: impl AsyncRead + Send + Unpin,
    events: mpsc::UnboundedSender<Event>,
) {
    let mut splitter = Splitter::default();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = match read.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for msg in splitter.push(&chunk[..n]) {
            dispatch(&state, &events, msg);
        }
    }
    state.fail_all("browser pipe closed");
}

fn dispatch(state: &State, events: &mpsc::UnboundedSender<Event>, msg: Value) {
    if let Some(id) = msg.get("id").and_then(Value::as_u64) {
        let Some(tx) = state.pending.lock().unwrap().remove(&id) else {
            return;
        };
        let res = match msg.get("error") {
            Some(e) => Err(e
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown CDP error")
                .to_string()),
            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = tx.send(res);
    } else if let Some(method) = msg.get("method").and_then(Value::as_str) {
        let _ = events.send(Event {
            method: method.to_string(),
            params: msg.get("params").cloned().unwrap_or(Value::Null),
            session: msg.get("sessionId").and_then(Value::as_str).map(String::from),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

    /// Reads one NUL-terminated frame from the fake browser side.
    async fn read_frame(r: &mut (impl AsyncReadExt + Unpin)) -> Value {
        let mut buf = Vec::new();
        loop {
            let b = r.read_u8().await.unwrap();
            if b == 0 {
                return serde_json::from_slice(&buf).unwrap();
            }
            buf.push(b);
        }
    }

    #[test]
    fn frame_ends_with_nul() {
        let bytes = frame(&json!({"id": 1}));
        assert_eq!(*bytes.last().unwrap(), 0);
        let v: Value = serde_json::from_slice(&bytes[..bytes.len() - 1]).unwrap();
        assert_eq!(v, json!({"id": 1}));
    }

    #[test]
    fn splitter_handles_partial_and_multiple() {
        let mut s = Splitter::default();
        assert_eq!(s.push(b"{\"id\":1}\0{\"id\""), vec![json!({"id": 1})]);
        assert_eq!(s.push(b":2}\0"), vec![json!({"id": 2})]);
        // Unparsable frames are skipped, later ones still arrive.
        assert_eq!(s.push(b"nope\0{\"id\":3}\0"), vec![json!({"id": 3})]);
    }

    #[tokio::test]
    async fn call_matches_reply_by_id_and_routes_events() {
        let (client_w, mut browser_r) = duplex(4096);
        let (mut browser_w, client_r) = duplex(4096);
        let (cdp, mut events) = Cdp::new(client_w, client_r);
        tokio::spawn(async move {
            let req = read_frame(&mut browser_r).await;
            assert_eq!(req["method"], "Page.navigate");
            assert_eq!(req["sessionId"], "S");
            let ev = json!({"method":"Page.loadEventFired","params":{},"sessionId":"S"});
            browser_w.write_all(&frame(&ev)).await.unwrap();
            let reply = json!({"id": req["id"], "result": {"ok": true}});
            browser_w.write_all(&frame(&reply)).await.unwrap();
            // Keep the pipe open until the test is done.
            std::future::pending::<()>().await;
        });
        let res = cdp.call("Page.navigate", json!({}), Some("S")).await.unwrap();
        assert_eq!(res, json!({"ok": true}));
        let ev = events.recv().await.unwrap();
        assert_eq!(ev.method, "Page.loadEventFired");
        assert_eq!(ev.session.as_deref(), Some("S"));
        assert!(!cdp.closed());
    }

    #[tokio::test]
    async fn call_returns_cdp_error_message() {
        let (client_w, mut browser_r) = duplex(4096);
        let (mut browser_w, client_r) = duplex(4096);
        let (cdp, _events) = Cdp::new(client_w, client_r);
        tokio::spawn(async move {
            let req = read_frame(&mut browser_r).await;
            let reply = json!({"id": req["id"], "error": {"message": "No node"}});
            browser_w.write_all(&frame(&reply)).await.unwrap();
            std::future::pending::<()>().await;
        });
        let err = cdp.call("DOM.focus", json!({}), None).await.unwrap_err();
        assert_eq!(err, "No node");
    }

    #[tokio::test]
    async fn call_fails_when_pipe_closes() {
        let (client_w, browser_r) = duplex(4096);
        let (browser_w, client_r) = duplex(4096);
        let (cdp, _events) = Cdp::new(client_w, client_r);
        drop(browser_r);
        drop(browser_w);
        assert!(cdp.call("Page.enable", json!({}), None).await.is_err());
        assert!(cdp.closed());
    }

    fn pending_len(cdp: &Cdp) -> usize {
        cdp.state.pending.lock().unwrap().len()
    }

    #[tokio::test]
    async fn cancelled_call_leaves_no_pending_entry() {
        let (client_w, _browser_r) = duplex(4096);
        let (_browser_w, client_r) = duplex(4096);
        let (cdp, _events) = Cdp::new(client_w, client_r);
        let res = tokio::time::timeout(
            Duration::from_millis(50),
            cdp.call("Page.enable", json!({}), None),
        )
        .await;
        assert!(res.is_err(), "browser never replies, so the call is cut off");
        assert_eq!(pending_len(&cdp), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn call_times_out_when_browser_never_reads() {
        // Tiny pipe buffer and a large message: the write blocks for good.
        let (client_w, _browser_r) = duplex(8);
        let (_browser_w, client_r) = duplex(4096);
        let (cdp, _events) = Cdp::new(client_w, client_r);
        let big = json!({"data": "x".repeat(10_000)});
        let a = cdp.call("Runtime.evaluate", big.clone(), None).await;
        assert_eq!(a.unwrap_err(), "Runtime.evaluate timed out");
        let b = cdp.call("Runtime.evaluate", big, None).await;
        assert_eq!(b.unwrap_err(), "Runtime.evaluate timed out");
        assert_eq!(pending_len(&cdp), 0);
    }

    #[tokio::test]
    async fn concurrent_calls_get_their_own_replies() {
        let (client_w, mut browser_r) = duplex(4096);
        let (mut browser_w, client_r) = duplex(4096);
        let (cdp, _events) = Cdp::new(client_w, client_r);
        tokio::spawn(async move {
            let first = read_frame(&mut browser_r).await;
            let second = read_frame(&mut browser_r).await;
            // Answer in reverse order, echoing each method name.
            for req in [second, first] {
                let reply = json!({"id": req["id"], "result": {"m": req["method"]}});
                browser_w.write_all(&frame(&reply)).await.unwrap();
            }
            std::future::pending::<()>().await;
        });
        let (a, b) = tokio::join!(
            cdp.call("A.one", json!({}), None),
            cdp.call("B.two", json!({}), None)
        );
        assert_eq!(a.unwrap(), json!({"m": "A.one"}));
        assert_eq!(b.unwrap(), json!({"m": "B.two"}));
    }

    #[tokio::test]
    async fn write_failure_fails_other_waiting_calls() {
        let (client_w, mut browser_r) = duplex(4096);
        let (_browser_w, client_r) = duplex(4096);
        let (cdp, _events) = Cdp::new(client_w, client_r);
        let waiting = tokio::spawn({
            let cdp = cdp.clone();
            async move { cdp.call("A.wait", json!({}), None).await }
        });
        // The first frame is written fine; the browser never replies.
        read_frame(&mut browser_r).await;
        // The read side stays open, so only the write error can fail the wait.
        drop(browser_r);
        assert!(cdp.call("B.fail", json!({}), None).await.is_err());
        let res = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("waiting call must fail promptly")
            .unwrap();
        assert!(res.is_err());
        assert!(cdp.closed());
    }
}
