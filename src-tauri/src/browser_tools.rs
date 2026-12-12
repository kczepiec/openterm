//! The browser actions an AI agent can take: navigate, read the page, click, type, press
//! keys, scroll and go back. Page content is data: it is shown to the agent but never
//! mixed with instructions of ours, and agents never type into password fields.

use crate::browser::{self, BrowserState, Control};
use crate::cdp::Cdp;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tokio::sync::broadcast;

pub const TOOL_MAX_CHARS: usize = 20_000;

const TAKEN_OVER: &str = "The user has taken over the browser. Wait for them or call browser_handoff.";
const PASSWORD: &str = "This is a password field. Call browser_handoff so the user types it.";
const TAB_GONE: &str = "The browser tab was closed. Try again.";
const CHECK_FAILED: &str = "Could not check which field has the focus, so nothing was typed.";
const CUT: &str = "\n[cut: page too long]";
const FRAMES_NOTE: &str = "Framed content is not listed here: use browser_screenshot and browser_click with x,y to reach it.";
const LOAD_WAIT: Duration = Duration::from_secs(15);
const BACK_WAIT: Duration = Duration::from_secs(5);
/// Time for a click or scroll to take effect before the page is read again.
const SETTLE: Duration = Duration::from_millis(300);
const NAME_MAX: usize = 200;
const KEY_NAMES: &str = "Enter, Tab, Escape, Backspace, Delete, ArrowUp, ArrowDown, ArrowLeft, ArrowRight, Home, End, PageUp, PageDown, Space, or one character, with optional Ctrl+, Alt+, Shift+, Meta+ before it";
const INTERACTIVE: [&str; 12] = ["button", "link", "textbox", "checkbox", "radio", "combobox", "menuitem", "tab", "option", "searchbox", "switch", "slider"];

pub enum Output {
    Text(String),
    Image { png_base64: String },
}

fn is_scheme(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
}

/// True when `rest` (the text after a first colon) is a port: digits, then the end or a path.
fn starts_with_port(rest: &str) -> bool {
    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    digits > 0 && matches!(rest[digits..].chars().next(), None | Some('/' | '?' | '#'))
}

/// Accepts a web address and returns it with a scheme: http and https stay, a bare host gets
/// https (http for the local machine). Every other scheme is refused.
pub fn check_url(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("Give a web address to open.".into());
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("The address contains spaces or control characters.".into());
    }
    let url = match s.split_once(':') {
        Some((scheme, rest)) if is_scheme(scheme) && rest.starts_with("//") => {
            let scheme = scheme.to_ascii_lowercase();
            if scheme != "http" && scheme != "https" {
                return Err(format!("Only http and https addresses can be opened, not {scheme}."));
            }
            format!("{scheme}:{rest}")
        }
        // `localhost:3000` and `example.com:8443/a` have a colon but no scheme.
        Some((scheme, rest)) if is_scheme(scheme) && !starts_with_port(rest) => {
            return Err(format!("Only http and https addresses can be opened, not {}.", scheme.to_ascii_lowercase()));
        }
        _ => {
            let authority = s.split(['/', '?', '#']).next().unwrap_or("");
            let host = authority.rsplit('@').next().unwrap_or("");
            let host = match host.strip_prefix('[') {
                Some(_) => host.split_inclusive(']').next().unwrap_or(""),
                None => host.split(':').next().unwrap_or(""),
            };
            let local = ["localhost", "127.0.0.1", "[::1]"].contains(&host.to_ascii_lowercase().as_str());
            format!("{}://{s}", if local { "http" } else { "https" })
        }
    };
    let authority = url.split_once("://").map(|(_, r)| r).unwrap_or("").split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.starts_with('@') {
        return Err("The address has no host.".into());
    }
    Ok(url)
}

/// True for a field that holds a password: `type=password`, or an `autocomplete` that names one.
pub fn is_password(attrs: &[(String, String)]) -> bool {
    attrs.iter().any(|(name, value)| match name.to_ascii_lowercase().as_str() {
        "type" => value.trim().eq_ignore_ascii_case("password"),
        "autocomplete" => value.split_whitespace().any(|t| t.eq_ignore_ascii_case("current-password") || t.eq_ignore_ascii_case("new-password")),
        _ => false,
    })
}

/// Page-provided text on one line, so it can never pass as a line of ours.
fn one_line(text: &str) -> String {
    let spaced: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let joined = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = joined.chars().take(NAME_MAX).collect();
    if joined.chars().count() > NAME_MAX {
        out.push('…');
    }
    out
}

/// True for the text inside an editable field: that text is the field's value, which is
/// never listed.
fn inside_field(node: &Value, by_id: &HashMap<&str, &Value>) -> bool {
    let mut at = node;
    for _ in 0..8 {
        let Some(parent) = at["parentId"].as_str().and_then(|id| by_id.get(id)) else { return false };
        if matches!(parent["role"]["value"].as_str(), Some("textbox" | "searchbox" | "combobox" | "spinbutton")) {
            return true;
        }
        at = parent;
    }
    false
}

/// Turns the accessibility tree into lines like `[e12] button "Sign in"`. `refs` is replaced
/// by the refs of these lines. Names and roles only: field values are never listed.
pub fn snapshot_text(nodes: &[Value], refs: &mut HashMap<String, i64>) -> String {
    refs.clear();
    let by_id: HashMap<&str, &Value> = nodes.iter().filter_map(|n| Some((n["nodeId"].as_str()?, n))).collect();
    let mut out = String::new();
    for node in nodes {
        if node["ignored"].as_bool() == Some(true) || inside_field(node, &by_id) {
            continue;
        }
        let Some(backend) = node["backendDOMNodeId"].as_i64() else { continue };
        let role = node["role"]["value"].as_str().unwrap_or("");
        // The page title is shown on top, and text boxes of text repeat their text.
        if role.is_empty() || role == "RootWebArea" || role == "InlineTextBox" {
            continue;
        }
        let name = one_line(node["name"]["value"].as_str().unwrap_or("")).replace('\\', "\\\\").replace('"', "\\\"");
        if name.is_empty() && !INTERACTIVE.contains(&role) {
            continue;
        }
        let id = format!("e{}", refs.len() + 1);
        let line = if name.is_empty() { format!("[{id}] {role}") } else { format!("[{id}] {role} \"{name}\"") };
        let sep = usize::from(!out.is_empty());
        if out.len() + sep + line.len() > TOOL_MAX_CHARS {
            out.push_str(CUT);
            return out;
        }
        if sep == 1 {
            out.push('\n');
        }
        out.push_str(&line);
        refs.insert(id, backend);
    }
    out
}

/// True when the tree has framed documents, which the snapshot does not enter.
fn has_frames(nodes: &[Value]) -> bool {
    nodes.iter().any(|n| matches!(n["role"]["value"].as_str(), Some("Iframe" | "IframePresentational")))
}

const ALT: u8 = 1;
const CTRL: u8 = 2;
const META: u8 = 4;
const SHIFT: u8 = 8;

struct KeySpec {
    modifiers: u8,
    key: String,
    code: String,
    vk: u32,
    text: Option<String>,
    // A key that types a character.
    prints: bool,
}

fn modifier(name: &str) -> Option<u8> {
    match name.to_ascii_lowercase().as_str() {
        "alt" | "option" => Some(ALT),
        "ctrl" | "control" => Some(CTRL),
        "meta" | "cmd" | "command" => Some(META),
        "shift" => Some(SHIFT),
        _ => None,
    }
}

/// Parses `Ctrl+Shift+a`, `Enter`, `+`: modifiers joined by `+`, then one key.
fn parse_keys(keys: &str) -> Result<KeySpec, String> {
    let mut modifiers = 0u8;
    let mut rest = keys.trim();
    while let Some((head, tail)) = rest.split_once('+') {
        match modifier(head) {
            Some(m) if !tail.is_empty() => {
                modifiers |= m;
                rest = tail;
            }
            _ => break,
        }
    }
    let named = |key: &str, code: &str, vk: u32, text: Option<&str>| KeySpec { modifiers, key: key.into(), code: code.into(), vk, text: text.map(String::from), prints: key == " " };
    let spec = match rest.to_ascii_lowercase().as_str() {
        "enter" => named("Enter", "Enter", 13, Some("\r")),
        "tab" => named("Tab", "Tab", 9, None),
        "escape" => named("Escape", "Escape", 27, None),
        "backspace" => named("Backspace", "Backspace", 8, None),
        "delete" => named("Delete", "Delete", 46, None),
        "arrowleft" => named("ArrowLeft", "ArrowLeft", 37, None),
        "arrowup" => named("ArrowUp", "ArrowUp", 38, None),
        "arrowright" => named("ArrowRight", "ArrowRight", 39, None),
        "arrowdown" => named("ArrowDown", "ArrowDown", 40, None),
        "home" => named("Home", "Home", 36, None),
        "end" => named("End", "End", 35, None),
        "pageup" => named("PageUp", "PageUp", 33, None),
        "pagedown" => named("PageDown", "PageDown", 34, None),
        "space" => named(" ", "Space", 32, Some(" ")),
        _ => {
            let mut chars = rest.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                return Err(format!("Unknown key \"{keys}\". Valid keys: {KEY_NAMES}."));
            };
            let key = if modifiers & SHIFT != 0 { c.to_uppercase().collect::<String>() } else { c.to_string() };
            let upper = c.to_ascii_uppercase();
            let (code, vk) = if c.is_ascii_alphabetic() {
                (format!("Key{upper}"), upper as u32)
            } else if c.is_ascii_digit() {
                (format!("Digit{c}"), c as u32)
            } else {
                (String::new(), 0)
            };
            // With Ctrl, Alt or Meta held, a key is a shortcut and types nothing.
            let text = (modifiers & (CTRL | ALT | META) == 0).then(|| key.clone());
            KeySpec { modifiers, key, code, vk, text, prints: true }
        }
    };
    Ok(spec)
}

/// True when pressing `keys` types a character (a key alone or with Shift).
pub fn printable(keys: &str) -> bool {
    parse_keys(keys).is_ok_and(|k| k.prints && k.modifiers & (CTRL | ALT | META) == 0)
}

/// The point to click for a box of four corners (x1,y1,...,x4,y4): the centre of the part
/// inside the viewport, or none when no part is visible.
fn click_point(quad: &[f64], width: f64, height: f64) -> Option<(f64, f64)> {
    if quad.len() != 8 {
        return None;
    }
    let range = |offset: usize, limit: f64| {
        let values = || quad.iter().skip(offset).step_by(2);
        let lo = values().cloned().fold(f64::INFINITY, f64::min).max(0.0);
        let hi = values().cloned().fold(f64::NEG_INFINITY, f64::max).min(limit);
        (hi > lo).then(|| (lo + hi) / 2.0)
    };
    Some((range(0, width)?, range(1, height)?))
}

fn str_arg<'a>(args: &'a Value, name: &str) -> Result<&'a str, String> {
    args[name].as_str().ok_or_else(|| format!("Missing text argument \"{name}\"."))
}

fn num_arg(args: &Value, name: &str) -> Result<Option<f64>, String> {
    match &args[name] {
        Value::Null => Ok(None),
        v => v.as_f64().filter(|n| n.is_finite()).map(Some).ok_or_else(|| format!("\"{name}\" must be a number.")),
    }
}

fn unknown_ref(r: &str) -> String {
    format!("Unknown ref {r}: call browser_snapshot again.")
}

/// Finds the deepest focused element: through open shadow roots and same-origin frames.
/// Returns that element, or null when it cannot look further (a frame of another origin, a
/// custom element without a readable shadow root). Runs in an isolated world, so a page
/// script cannot change what these DOM getters return.
const FOCUS_WALK: &str = r#"(() => {
  let el = document.activeElement;
  for (let i = 0; i < 64 && el; i++) {
    const tag = el.localName;
    if (tag === 'iframe' || tag === 'frame' || tag === 'object' || tag === 'embed') {
      let inner = null;
      try { inner = el.contentDocument; } catch (e) {}
      if (!inner) return null;
      el = inner.activeElement;
    } else if (el.shadowRoot) {
      const inner = el.shadowRoot.activeElement;
      if (!inner) return el;
      el = inner;
    } else if (tag.includes('-')) {
      return null;
    } else {
      return el;
    }
  }
  return null;
})()"#;

struct Ctx<'a> {
    state: &'a BrowserState,
    cdp: &'a Cdp,
    chat: &'a str,
    target: String,
    session: String,
}

impl Ctx<'_> {
    /// Stops when the user holds the browser. Called right before every input, because the
    /// user may take over while a tool runs.
    fn agent_may_act(&self) -> Result<(), String> {
        match self.state.control(self.chat) {
            Some(Control::Agent) => Ok(()),
            Some(Control::User) => Err(TAKEN_OVER.into()),
            None => Err(TAB_GONE.into()),
        }
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.cdp.call(method, params, Some(&self.session)).await
    }

    /// An input event for the page, sent only while the agent holds the browser.
    async fn input(&self, method: &str, params: Value) -> Result<Value, String> {
        self.agent_may_act()?;
        self.call(method, params).await
    }

    /// Waits until the tab reports one of `methods`, for at most `cap`. Giving up is not an
    /// error: the page may simply be slow.
    async fn wait_for(&self, mut rx: broadcast::Receiver<crate::cdp::Event>, methods: &[&str], cap: Duration) {
        let wait = async {
            loop {
                match rx.recv().await {
                    Ok(ev) if ev.session.as_deref() == Some(&self.session) && methods.contains(&ev.method.as_str()) => break,
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        };
        let _ = tokio::time::timeout(cap, wait).await;
    }

    /// The tab's address and title.
    async fn page_info(&self) -> Result<(String, String), String> {
        let info = self.cdp.call("Target.getTargetInfo", json!({"targetId": self.target}), None).await?;
        let url = one_line(info["targetInfo"]["url"].as_str().unwrap_or(""));
        let title = one_line(info["targetInfo"]["title"].as_str().unwrap_or(""));
        Ok((url, title))
    }

    async fn page_text(&self) -> Result<Output, String> {
        let (url, title) = self.page_info().await?;
        Ok(Output::Text(format!("{url}\n{title}")))
    }

    /// The viewport in CSS pixels.
    async fn viewport(&self) -> Result<(f64, f64), String> {
        let m = self.call("Page.getLayoutMetrics", json!({})).await?;
        let (w, h) = (m["cssLayoutViewport"]["clientWidth"].as_f64(), m["cssLayoutViewport"]["clientHeight"].as_f64());
        Ok((w.unwrap_or(browser::VIEWPORT.0 as f64), h.unwrap_or(browser::VIEWPORT.1 as f64)))
    }

    fn backend(&self, r: &str) -> Result<i64, String> {
        self.state.ref_node(self.chat, r).ok_or_else(|| unknown_ref(r))
    }

    /// Whether a node holds a password, or hides a closed shadow root that could. `by` is
    /// `{"backendNodeId": n}` or `{"objectId": id}`.
    async fn node_is_password(&self, by: Value) -> Result<bool, String> {
        let mut params = by;
        params["depth"] = json!(0);
        let described = self.call("DOM.describeNode", params).await?;
        let node = &described["node"];
        let flat: Vec<&str> = node["attributes"].as_array().map(|a| a.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default();
        let attrs: Vec<(String, String)> = flat.chunks_exact(2).map(|p| (p[0].to_string(), p[1].to_string())).collect();
        let closed_root = node["shadowRoots"].as_array().is_some_and(|roots| roots.iter().any(|r| r["shadowRootType"] == "closed"));
        Ok(closed_root || is_password(&attrs))
    }

    /// Whether the focused element is, or may be, a password field.
    async fn focus_is_password(&self) -> Result<bool, String> {
        let check = async {
            let tree = self.call("Page.getFrameTree", json!({})).await?;
            let frame = tree["frameTree"]["frame"]["id"].as_str().ok_or("no frame")?.to_string();
            let world = self.call("Page.createIsolatedWorld", json!({"frameId": frame, "worldName": "openterm-guard"})).await?;
            let found = self.call("Runtime.evaluate", json!({"expression": FOCUS_WALK, "contextId": world["executionContextId"], "returnByValue": false})).await?;
            if found.get("exceptionDetails").is_some() {
                return Err("walk failed".to_string());
            }
            match found["result"]["objectId"].as_str() {
                Some(id) => self.node_is_password(json!({"objectId": id})).await,
                // The walk reached something it cannot look into.
                None => Ok(true),
            }
        };
        check.await.map_err(|_| CHECK_FAILED.to_string())
    }

    async fn navigate(&self, args: &Value) -> Result<Output, String> {
        let url = check_url(str_arg(args, "url")?)?;
        self.agent_may_act()?;
        let rx = self.state.subscribe();
        let reply = self.call("Page.navigate", json!({"url": url})).await?;
        if let Some(error) = reply["errorText"].as_str() {
            return Err(format!("Could not load {url}: {error}"));
        }
        // A move inside the same document sends no load event.
        if reply["loaderId"].is_string() {
            self.wait_for(rx, &["Page.loadEventFired"], LOAD_WAIT).await;
        }
        self.page_text().await
    }

    async fn snapshot(&self) -> Result<Output, String> {
        let tree = self.call("Accessibility.getFullAXTree", json!({})).await?;
        let nodes = tree["nodes"].as_array().cloned().unwrap_or_default();
        let mut refs = HashMap::new();
        let lines = snapshot_text(&nodes, &mut refs);
        self.state.set_refs(self.chat, refs);
        let (url, title) = self.page_info().await?;
        let note = if has_frames(&nodes) { format!("{FRAMES_NOTE}\n") } else { String::new() };
        Ok(Output::Text(format!("{url}\n{title}\n{note}{lines}")))
    }

    async fn screenshot(&self) -> Result<Output, String> {
        let shot = self.call("Page.captureScreenshot", json!({"format": "png"})).await?;
        let png_base64 = shot["data"].as_str().ok_or("The browser returned no image.")?.to_string();
        Ok(Output::Image { png_base64 })
    }

    async fn click(&self, args: &Value) -> Result<Output, String> {
        let (width, height) = self.viewport().await?;
        let (x, y) = match args["ref"].as_str() {
            Some(r) => {
                let backend = self.backend(r)?;
                let by = json!({"backendNodeId": backend});
                self.call("DOM.describeNode", by.clone()).await.map_err(|_| unknown_ref(r))?;
                let not_visible = |_| format!("{r} is not visible, so it cannot be clicked.");
                self.call("DOM.scrollIntoViewIfNeeded", by.clone()).await.map_err(not_visible)?;
                let model = self.call("DOM.getBoxModel", by).await.map_err(not_visible)?;
                let quad: Vec<f64> = model["model"]["content"].as_array().map(|a| a.iter().filter_map(|v| v.as_f64()).collect()).unwrap_or_default();
                click_point(&quad, width, height).ok_or_else(|| format!("{r} is not visible, so it cannot be clicked."))?
            }
            None => match (num_arg(args, "x")?, num_arg(args, "y")?) {
                (Some(x), Some(y)) => {
                    if x < 0.0 || y < 0.0 || x >= width || y >= height {
                        return Err(format!("The point ({x}, {y}) is outside the viewport ({width} x {height})."));
                    }
                    (x, y)
                }
                _ => return Err("Give a ref, or both x and y.".into()),
            },
        };
        self.input("Input.dispatchMouseEvent", json!({"type": "mouseMoved", "x": x, "y": y})).await?;
        for kind in ["mousePressed", "mouseReleased"] {
            self.input("Input.dispatchMouseEvent", json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1})).await?;
        }
        tokio::time::sleep(SETTLE).await;
        self.page_text().await
    }

    async fn type_text(&self, args: &Value) -> Result<Output, String> {
        let text = str_arg(args, "text")?;
        if let Some(r) = args["ref"].as_str() {
            let by = json!({"backendNodeId": self.backend(r)?});
            if self.node_is_password(by.clone()).await.map_err(|_| unknown_ref(r))? {
                return Err(PASSWORD.into());
            }
            self.agent_may_act()?;
            self.call("DOM.focus", by).await.map_err(|_| format!("{r} cannot take the focus."))?;
        }
        // Whatever has the focus now, however it got it: a page script can move the focus.
        if self.focus_is_password().await? {
            return Err(PASSWORD.into());
        }
        self.input("Input.insertText", json!({"text": text})).await?;
        Ok(Output::Text(format!("Typed {} characters.", text.chars().count())))
    }

    async fn key(&self, args: &Value) -> Result<Output, String> {
        let keys = str_arg(args, "keys")?;
        let k = parse_keys(keys)?;
        if printable(keys) && self.focus_is_password().await? {
            return Err(PASSWORD.into());
        }
        let mut down = json!({"type": if k.text.is_some() { "keyDown" } else { "rawKeyDown" }, "modifiers": k.modifiers, "key": k.key, "code": k.code, "windowsVirtualKeyCode": k.vk});
        if let Some(text) = &k.text {
            down["text"] = json!(text);
        }
        self.input("Input.dispatchKeyEvent", down).await?;
        let up = json!({"type": "keyUp", "modifiers": k.modifiers, "key": k.key, "code": k.code, "windowsVirtualKeyCode": k.vk});
        self.input("Input.dispatchKeyEvent", up).await?;
        Ok(Output::Text(format!("Pressed {keys}.")))
    }

    async fn scroll(&self, args: &Value) -> Result<Output, String> {
        let (dx, dy) = (num_arg(args, "dx")?.unwrap_or(0.0), num_arg(args, "dy")?.unwrap_or(0.0));
        let (width, height) = self.viewport().await?;
        self.input("Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": width / 2.0, "y": height / 2.0, "deltaX": dx, "deltaY": dy})).await?;
        tokio::time::sleep(SETTLE).await;
        let m = self.call("Page.getLayoutMetrics", json!({})).await?;
        let (at, total) = (m["cssVisualViewport"]["pageY"].as_f64().unwrap_or(0.0), m["cssContentSize"]["height"].as_f64().unwrap_or(0.0));
        Ok(Output::Text(format!("Scrolled. The view is at y={at:.0} of {total:.0}.")))
    }

    async fn back(&self) -> Result<Output, String> {
        let history = self.call("Page.getNavigationHistory", json!({})).await?;
        let entries = history["entries"].as_array().cloned().unwrap_or_default();
        let previous = history["currentIndex"].as_u64().and_then(|i| i.checked_sub(1)).and_then(|i| entries.get(i as usize));
        let id = previous.and_then(|e| e["id"].as_i64()).ok_or("No page to go back to.")?;
        self.agent_may_act()?;
        let rx = self.state.subscribe();
        self.call("Page.navigateToHistoryEntry", json!({"entryId": id})).await?;
        self.wait_for(rx, &["Page.loadEventFired", "Page.navigatedWithinDocument"], BACK_WAIT).await;
        self.page_text().await
    }
}

/// Runs one tool for a chat. `name` is the tool without the `browser_` prefix.
pub async fn run_tool(app: &AppHandle, chat_id: &str, name: &str, args: &Value) -> Result<Output, String> {
    let (cdp, _) = browser::tab(app, chat_id).await?;
    let state = app.state::<BrowserState>();
    run_tool_on(&state, &cdp, chat_id, name, args).await
}

/// `run_tool` for a browser that is already running.
pub(crate) async fn run_tool_on(state: &BrowserState, cdp: &Cdp, chat_id: &str, name: &str, args: &Value) -> Result<Output, String> {
    let (target, session) = state.tab_ids(chat_id).ok_or(TAB_GONE)?;
    let ctx = Ctx { state, cdp, chat: chat_id, target, session };
    ctx.agent_may_act()?;
    match name {
        "navigate" => ctx.navigate(args).await,
        "snapshot" => ctx.snapshot().await,
        "screenshot" => ctx.screenshot().await,
        "click" => ctx.click(args).await,
        "type" => ctx.type_text(args).await,
        "key" => ctx.key(args).await,
        "scroll" => ctx.scroll(args).await,
        "back" => ctx.back().await,
        other => Err(format!("Unknown browser tool: {other}.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attrs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn check_url_accepts_http_and_https() {
        assert_eq!(check_url("http://a.com").unwrap(), "http://a.com");
        assert_eq!(check_url("https://a.com/x?y=1#z").unwrap(), "https://a.com/x?y=1#z");
        assert_eq!(check_url("  HTTPS://a.com  ").unwrap(), "https://a.com");
    }

    #[test]
    fn check_url_adds_https_to_bare_host() {
        assert_eq!(check_url("example.com/a").unwrap(), "https://example.com/a");
        assert_eq!(check_url("example.com:8443/a").unwrap(), "https://example.com:8443/a");
        assert_eq!(check_url("example.com:8443").unwrap(), "https://example.com:8443");
    }

    #[test]
    fn check_url_gives_local_hosts_http() {
        assert_eq!(check_url("localhost").unwrap(), "http://localhost");
        assert_eq!(check_url("localhost:3000").unwrap(), "http://localhost:3000");
        assert_eq!(check_url("localhost:3000/a?b=1").unwrap(), "http://localhost:3000/a?b=1");
        assert_eq!(check_url("127.0.0.1:8080/x").unwrap(), "http://127.0.0.1:8080/x");
        assert_eq!(check_url("[::1]").unwrap(), "http://[::1]");
        assert_eq!(check_url("[::1]:3000/x").unwrap(), "http://[::1]:3000/x");
        // Only exact local names: a look-alike is an ordinary host.
        assert_eq!(check_url("localhost.evil.com").unwrap(), "https://localhost.evil.com");
        assert_eq!(check_url("a@localhost.evil.com").unwrap(), "https://a@localhost.evil.com");
    }

    #[test]
    fn check_url_refuses_other_schemes() {
        for bad in ["file:///etc/passwd", "chrome://settings", "javascript:alert(1)", "data:text/html,x", "about:blank", "ftp://x", "view-source:https://a.com", "blob:https://a.com/x"] {
            assert!(check_url(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn check_url_refuses_empty_and_broken() {
        for bad in ["", "   ", "https://", "http:///x", "https:// a.com", "a.com/\nb"] {
            assert!(check_url(bad).is_err(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn is_password_cases() {
        assert!(is_password(&attrs(&[("type", "password")])));
        assert!(is_password(&attrs(&[("type", "text"), ("autocomplete", "current-password")])));
        assert!(is_password(&attrs(&[("type", "text"), ("autocomplete", "new-password")])));
        assert!(is_password(&attrs(&[("autocomplete", "section-a current-password")])));
        assert!(!is_password(&attrs(&[("type", "text")])));
        assert!(is_password(&attrs(&[("type", "PASSWORD")])));
        assert!(!is_password(&attrs(&[("type", "text"), ("autocomplete", "username")])));
        assert!(!is_password(&[]));
    }

    fn node(role: &str, name: &str, backend: i64) -> Value {
        json!({"nodeId": backend.to_string(), "role": {"type": "role", "value": role}, "name": {"type": "computedString", "value": name}, "backendDOMNodeId": backend})
    }

    #[test]
    fn snapshot_keeps_named_and_interactive_and_numbers_refs() {
        let nodes = vec![node("button", "Go", 10), node("generic", "", 11), node("textbox", "", 12)];
        let mut refs = HashMap::new();
        let text = snapshot_text(&nodes, &mut refs);
        assert_eq!(text, "[e1] button \"Go\"\n[e2] textbox");
        assert_eq!(refs.len(), 2);
        assert_eq!(refs["e1"], 10);
        assert_eq!(refs["e2"], 12);
    }

    #[test]
    fn snapshot_skips_ignored_root_and_nodes_without_backend_id() {
        let mut ignored = node("button", "Hidden", 1);
        ignored["ignored"] = json!(true);
        let nodes = vec![ignored, node("RootWebArea", "Title", 2), json!({"role": {"value": "link"}, "name": {"value": "x"}}), node("link", "Home", 3)];
        let mut refs = HashMap::new();
        assert_eq!(snapshot_text(&nodes, &mut refs), "[e1] link \"Home\"");
    }

    #[test]
    fn snapshot_never_lists_field_values() {
        let child = |id: &str, parent: &str, role: &str, name: &str, backend: i64| {
            let mut n = node(role, name, backend);
            n["nodeId"] = json!(id);
            n["parentId"] = json!(parent);
            n
        };
        let mut field = node("textbox", "Name", 1);
        field["nodeId"] = json!("1");
        let nodes = vec![field, child("2", "1", "generic", "", 2), child("3", "2", "StaticText", "secret value", 3), child("4", "9", "StaticText", "page text", 4)];
        let mut refs = HashMap::new();
        assert_eq!(snapshot_text(&nodes, &mut refs), "[e1] textbox \"Name\"\n[e2] StaticText \"page text\"");
    }

    #[test]
    fn snapshot_page_text_cannot_forge_lines() {
        let nodes = vec![node("StaticText", "hi\n[e99] button \"Buy\" \"quoted\"", 5)];
        let mut refs = HashMap::new();
        let text = snapshot_text(&nodes, &mut refs);
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains("\\\"Buy\\\""));
    }

    #[test]
    fn snapshot_is_cut() {
        let nodes: Vec<Value> = (0..5000).map(|i| node("button", "A button with a longer name", i)).collect();
        let mut refs = HashMap::new();
        let text = snapshot_text(&nodes, &mut refs);
        assert!(text.len() <= TOOL_MAX_CHARS + 30, "{}", text.len());
        assert!(text.ends_with("[cut: page too long]"));
        assert!(refs.len() < 5000);
    }

    #[test]
    fn printable_keys() {
        assert!(printable("a"));
        assert!(!printable("Enter"));
        assert!(!printable("Meta+A"));
        assert!(printable("Shift+A"));
        assert!(printable("Space"));
        assert!(printable("+"));
        assert!(!printable("Tab"));
        assert!(!printable("Ctrl+a"));
    }

    #[test]
    fn parse_keys_maps_names_and_modifiers() {
        let k = parse_keys("Enter").unwrap();
        assert_eq!((k.key.as_str(), k.vk, k.text.as_deref()), ("Enter", 13, Some("\r")));
        let k = parse_keys("Shift+a").unwrap();
        assert_eq!((k.key.as_str(), k.code.as_str(), k.modifiers, k.text.as_deref()), ("A", "KeyA", SHIFT, Some("A")));
        let k = parse_keys("Ctrl+Shift+a").unwrap();
        assert_eq!((k.modifiers, k.text), (CTRL | SHIFT, None));
        let k = parse_keys("Shift++").unwrap();
        assert_eq!((k.key.as_str(), k.modifiers), ("+", SHIFT));
        assert_eq!(parse_keys("arrowdown").unwrap().vk, 40);
        assert_eq!(parse_keys("Space").unwrap().text.as_deref(), Some(" "));
    }

    #[test]
    fn parse_keys_lists_valid_names_for_unknown_ones() {
        for bad in ["Foo", "Foo+a", "ab", "", "Ctrl+"] {
            let err = parse_keys(bad).err().unwrap_or_else(|| panic!("{bad:?} was accepted"));
            assert!(err.contains("PageDown") && err.contains("Ctrl+"), "{err}");
        }
    }

    #[test]
    fn click_point_is_the_visible_centre() {
        let quad = |x0: f64, y0: f64, x1: f64, y1: f64| [x0, y0, x1, y0, x1, y1, x0, y1];
        assert_eq!(click_point(&quad(10.0, 20.0, 30.0, 40.0), 1280.0, 800.0), Some((20.0, 30.0)));
        // Partly below the viewport: aim at the part that shows.
        assert_eq!(click_point(&quad(0.0, 700.0, 100.0, 1000.0), 1280.0, 800.0), Some((50.0, 750.0)));
        assert_eq!(click_point(&quad(0.0, 900.0, 100.0, 1000.0), 1280.0, 800.0), None);
        assert_eq!(click_point(&quad(5.0, 5.0, 5.0, 9.0), 1280.0, 800.0), None);
        assert_eq!(click_point(&[1.0, 2.0], 1280.0, 800.0), None);
    }

    async fn dead_cdp() -> Cdp {
        let (a, b) = tokio::io::duplex(64);
        drop(b);
        let (r, w) = tokio::io::split(a);
        Cdp::new(w, r).0
    }

    #[tokio::test]
    async fn every_tool_refuses_while_the_user_holds_the_browser() {
        let state = BrowserState::default();
        state.add_tab("chat", browser::Tab { target: "t".into(), session: "s".into(), control: Control::User, refs: HashMap::new() });
        let cdp = dead_cdp().await;
        for name in ["navigate", "snapshot", "screenshot", "click", "type", "key", "scroll", "back"] {
            let err = run_tool_on(&state, &cdp, "chat", name, &json!({"url": "example.com", "text": "x", "keys": "a", "x": 1, "y": 1})).await.err();
            assert_eq!(err.as_deref(), Some(TAKEN_OVER), "{name}");
        }
        // No tab: nothing to act on.
        assert_eq!(run_tool_on(&state, &cdp, "other", "snapshot", &json!({})).await.err().as_deref(), Some(TAB_GONE));
        state.set_control("chat", Control::Agent);
        assert!(run_tool_on(&state, &cdp, "chat", "nope", &json!({})).await.err().unwrap().contains("Unknown browser tool"));
    }

    // ----- Real browser -----

    use std::path::PathBuf;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Kills the browser and removes its temp profile, also when a test fails.
    struct Cleanup {
        child: Option<tokio::process::Child>,
        profile: PathBuf,
    }

    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Some(child) = self.child.as_mut() {
                browser::kill(child);
            }
            let _ = std::fs::remove_dir_all(&self.profile);
        }
    }

    fn data_url(html: &str) -> String {
        let mut out = String::from("data:text/html,");
        for b in html.bytes() {
            if b.is_ascii_alphanumeric() {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    /// Serves `/` (a link that opens `/b` in a new window) and `/b` on 127.0.0.1.
    async fn serve() -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]);
                    let body = match request.split_whitespace().nth(1) {
                        Some("/b") => "<title>B</title>second page",
                        _ => "<title>A</title><a href=\"/b\" target=\"_blank\">go</a>",
                    };
                    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = sock.write_all(reply.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        port
    }

    const PAGE: &str = r#"<title>start</title>
<button onclick="document.title='clicked'">Go</button>
<input id="pw" type="password" aria-label="Secret">
<input id="txt" type="text" aria-label="Name">
<div id="open"></div><div id="closed"></div>
<iframe id="same" srcdoc="<input type=password>"></iframe>
<iframe id="cross" src="data:text/html,%3Cinput%20type%3Dpassword%20style%3D%22width%3A90%25%3Bheight%3A80%25%22%3E" style="position:absolute;left:600px;top:300px;width:300px;height:100px"></iframe>
<script>
document.getElementById('open').attachShadow({mode:'open'}).innerHTML = '<input type=password>';
document.getElementById('closed').attachShadow({mode:'closed'}).innerHTML = '<input type=password>';
</script>"#;

    struct Real<'a> {
        state: &'a BrowserState,
        cdp: Cdp,
        session: String,
    }

    impl Real<'_> {
        async fn tool(&self, name: &str, args: Value) -> Result<String, String> {
            match run_tool_on(self.state, &self.cdp, "chat", name, &args).await? {
                Output::Text(t) => Ok(t),
                Output::Image { png_base64 } => Ok(format!("image:{}", png_base64.len())),
            }
        }

        /// Runs a script in the page itself (not the agent's own tools).
        async fn eval(&self, expression: &str) -> Value {
            let r = self.cdp.call("Runtime.evaluate", json!({"expression": expression, "returnByValue": true, "userGesture": true}), Some(&self.session)).await.unwrap();
            r["result"]["value"].clone()
        }

        /// The address and title of our tab, from the browser.
        async fn page_info(&self) -> (String, String) {
            let (target, _) = self.state.tab_ids("chat").unwrap();
            let info = self.cdp.call("Target.getTargetInfo", json!({"targetId": target}), None).await.unwrap();
            (info["targetInfo"]["title"].as_str().unwrap().to_string(), info["targetInfo"]["url"].as_str().unwrap().to_string())
        }

        /// How many windows opened by a page exist.
        async fn popups(&self) -> usize {
            let info = self.cdp.call("Target.getTargets", json!({}), None).await.unwrap();
            info["targetInfos"].as_array().unwrap().iter().filter(|t| t["type"] == "page" && t["openerId"].as_str().is_some_and(|o| !o.is_empty())).count()
        }

        async fn open_page(&self, html: &str) {
            let rx = self.state.subscribe();
            self.cdp.call("Page.navigate", json!({"url": data_url(html)}), Some(&self.session)).await.unwrap();
            let ctx = Ctx { state: self.state, cdp: &self.cdp, chat: "chat", target: String::new(), session: self.session.clone() };
            ctx.wait_for(rx, &["Page.loadEventFired"], Duration::from_secs(10)).await;
        }

        async fn ref_of(&self, needle: &str) -> String {
            let snap = self.tool("snapshot", json!({})).await.unwrap();
            let line = snap.lines().find(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle} not in:\n{snap}"));
            line[1..line.find(']').unwrap()].to_string()
        }

        async fn refused(&self, name: &str, args: Value) {
            assert_eq!(self.tool(name, args).await.err().as_deref(), Some(PASSWORD));
        }
    }

    /// Needs an installed browser. Uses a temp profile and kills only what it starts.
    #[tokio::test]
    #[ignore]
    async fn real_click_and_type() {
        let installed = browser::find_browser(&dirs::home_dir().unwrap(), |p| p.exists()).expect("no browser installed");
        let profile = std::env::temp_dir().join(format!("openterm-browser-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&profile).unwrap();
        let state = BrowserState::default();
        let mut cleanup = Cleanup { child: None, profile: profile.clone() };
        let cdp = browser::restart(&state, &installed, &profile).await.unwrap();
        cleanup.child = state.take_child();
        let (cdp, session) = browser::tab_on(&state, cdp, "chat").await.unwrap();
        let page = Real { state: &state, cdp: cdp.clone(), session };

        // Click by ref changes the title; the snapshot lists names and roles only.
        page.open_page(PAGE).await;
        let snap = page.tool("snapshot", json!({})).await.unwrap();
        assert!(snap.starts_with("data:text/html"), "{snap}");
        assert!(snap.contains("button \"Go\"") && snap.contains("textbox \"Secret\""), "{snap}");
        assert!(snap.contains(FRAMES_NOTE), "{snap}");
        let go = page.ref_of("button \"Go\"").await;
        let after = page.tool("click", json!({"ref": go})).await.unwrap();
        assert!(after.ends_with("\nclicked"), "{after}");
        assert_eq!(page.tool("click", json!({"ref": "e999"})).await.err().as_deref(), Some("Unknown ref e999: call browser_snapshot again."));
        let err = page.tool("click", json!({"x": 5000, "y": 5})).await.err().unwrap();
        assert!(err.contains("outside the viewport"), "{err}");

        // The screenshot is a real PNG and its pixels are CSS pixels.
        let shot = page.tool("screenshot", json!({})).await.unwrap();
        assert!(shot.starts_with("image:"), "{shot}");
        let size = page.eval("[innerWidth, innerHeight, devicePixelRatio]").await;
        assert_eq!(size, json!([1280, 800, 1]));

        // A normal field takes text and keys; the text does not come back in the snapshot.
        let name = page.ref_of("textbox \"Name\"").await;
        page.tool("type", json!({"ref": name, "text": "hello"})).await.unwrap();
        page.tool("key", json!({"keys": "Shift+x"})).await.unwrap();
        page.tool("key", json!({"keys": "Space"})).await.unwrap();
        assert_eq!(page.eval("document.getElementById('txt').value").await, json!("helloX "));
        let snap = page.tool("snapshot", json!({})).await.unwrap();
        assert!(!snap.contains("hello"), "{snap}");
        assert!(page.tool("key", json!({"keys": "Foo"})).await.err().unwrap().contains("Valid keys"));

        // Password fields refuse text and printable keys, however the focus got there.
        let secret = page.ref_of("textbox \"Secret\"").await;
        page.refused("type", json!({"ref": secret, "text": "pw"})).await;
        page.eval("document.getElementById('pw').focus()").await;
        page.refused("type", json!({"text": "pw"})).await;
        page.refused("key", json!({"keys": "a"})).await;
        page.refused("key", json!({"keys": "Shift+A"})).await;
        page.tool("key", json!({"keys": "Enter"})).await.unwrap();
        // A page script that replaces the DOM getters cannot hide the field.
        page.eval("Object.defineProperty(Document.prototype, 'activeElement', {get(){ return document.body }}); document.getElementById('pw').focus()").await;
        page.refused("type", json!({"text": "pw"})).await;
        page.eval("document.getElementById('open').shadowRoot.querySelector('input').focus()").await;
        page.refused("type", json!({"text": "pw"})).await;
        page.eval("document.getElementById('same').contentDocument.querySelector('input').focus()").await;
        page.refused("type", json!({"text": "pw"})).await;
        page.refused("key", json!({"keys": "a"})).await;
        // A closed shadow root: found through the DOM domain.
        let rect = page.eval("(() => { const r = document.getElementById('closed').getBoundingClientRect(); return [r.left + 20, r.top + r.height / 2]; })()").await;
        page.tool("click", json!({"x": rect[0], "y": rect[1]})).await.unwrap();
        page.refused("type", json!({"text": "pw"})).await;
        // A frame of another origin cannot be looked into.
        page.tool("click", json!({"x": 700, "y": 340})).await.unwrap();
        page.refused("type", json!({"text": "pw"})).await;
        page.refused("key", json!({"keys": "a"})).await;
        assert_eq!(page.eval("document.getElementById('pw').value").await, json!(""));

        // The user taking over stops every tool.
        state.set_control("chat", Control::User);
        assert_eq!(page.tool("click", json!({"x": 5, "y": 5})).await.err().as_deref(), Some(TAKEN_OVER));
        state.set_control("chat", Control::Agent);

        // A failed load is an error; a good one reports address and title.
        let err = page.tool("navigate", json!({"url": "http://nonexistent.invalid/"})).await.err().unwrap();
        assert!(err.contains("net::ERR_"), "{err}");
        let port = serve().await;
        let first = page.tool("navigate", json!({"url": format!("localhost:{port}")})).await.unwrap();
        assert_eq!(first, format!("http://localhost:{port}/\nA"));
        let scrolled = page.tool("scroll", json!({"dy": 100})).await.unwrap();
        assert!(scrolled.starts_with("Scrolled."), "{scrolled}");

        // A link that opens a new window loads in the same tab, and the new window goes.
        let link = page.ref_of("link \"go\"").await;
        page.tool("click", json!({"ref": link})).await.unwrap();
        let mut landed = false;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if page.page_info().await.0 == "B" && page.popups().await == 0 {
                landed = true;
                break;
            }
        }
        assert!(landed, "the link did not land in the tab");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(page.popups().await, 0);
        let back = page.tool("back", json!({})).await.unwrap();
        assert!(back.ends_with("\nA"), "{back}");

        // A window left blank is closed after a while.
        page.eval("window.open('about:blank'); 0").await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(page.popups().await, 1);
        let mut closed = false;
        for _ in 0..120 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if page.popups().await == 0 {
                closed = true;
                break;
            }
        }
        assert!(closed, "the blank window was not closed");

        // A tab that is closed leaves the map, so the next request opens a new one.
        let (target, _) = state.tab_ids("chat").unwrap();
        cdp.call("Target.closeTarget", json!({"targetId": target}), None).await.unwrap();
        for _ in 0..50 {
            if state.tab_ids("chat").is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(state.tab_ids("chat").is_none());
        browser::tab_on(&state, cdp.clone(), "chat").await.unwrap();
        assert!(state.tab_ids("chat").is_some_and(|(t, _)| t != target));
    }
}
