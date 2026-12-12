//! Minimal Chrome DevTools Protocol client for `--remote-debugging-pipe`.
//! Messages are JSON objects separated by NUL bytes. They are never logged,
//! because they can carry the user's keystrokes.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, Mutex};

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

struct Inner {
    write: Mutex<Box<dyn AsyncWrite + Send + Unpin>>,
    pending: StdMutex<Pending>,
    next_id: AtomicU64,
    closed: AtomicBool,
}

#[derive(Clone)]
pub struct Cdp {
    inner: Arc<Inner>,
}

impl Cdp {
    /// Starts the reader task. Events arrive on the returned receiver.
    pub fn new(
        write: impl AsyncWrite + Send + Unpin + 'static,
        read: impl AsyncRead + Send + Unpin + 'static,
    ) -> (Cdp, mpsc::UnboundedReceiver<Event>) {
        let inner = Arc::new(Inner {
            write: Mutex::new(Box::new(write)),
            pending: StdMutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
        });
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(read_loop(inner.clone(), read, tx));
        (Cdp { inner }, rx)
    }

    pub fn closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    /// Sends a command and waits for its reply (30 s timeout).
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value, String> {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.inner.pending.lock().unwrap();
            // Checked under the lock so a call cannot slip in after the
            // reader has drained the map on EOF.
            if self.closed() {
                return Err("browser pipe closed".into());
            }
            pending.insert(id, tx);
        }
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let written = {
            let mut w = self.inner.write.lock().await;
            match w.write_all(&frame(&msg)).await {
                Ok(()) => w.flush().await,
                Err(e) => Err(e),
            }
        };
        if let Err(e) = written {
            self.inner.pending.lock().unwrap().remove(&id);
            self.inner.closed.store(true, Ordering::SeqCst);
            return Err(format!("browser pipe write failed: {e}"));
        }
        match tokio::time::timeout(CALL_TIMEOUT, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("browser pipe closed".into()),
            Err(_) => {
                self.inner.pending.lock().unwrap().remove(&id);
                Err(format!("{method} timed out"))
            }
        }
    }
}

async fn read_loop(
    inner: Arc<Inner>,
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
            dispatch(&inner, &events, msg);
        }
    }
    // Mark closed and fail every waiting call under one lock.
    let mut pending = inner.pending.lock().unwrap();
    inner.closed.store(true, Ordering::SeqCst);
    for (_, tx) in pending.drain() {
        let _ = tx.send(Err("browser pipe closed".into()));
    }
}

fn dispatch(inner: &Inner, events: &mpsc::UnboundedSender<Event>, msg: Value) {
    if let Some(id) = msg.get("id").and_then(Value::as_u64) {
        let Some(tx) = inner.pending.lock().unwrap().remove(&id) else {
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
}
