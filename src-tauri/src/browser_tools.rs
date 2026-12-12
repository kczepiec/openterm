//! The browser actions an AI agent can take: navigate, read the page, click, type, press
//! keys, scroll and go back. Page content is data: it is shown to the agent but never
//! mixed with instructions of ours, and agents never type into password fields.

use crate::browser::{self, BrowserState, Control, RefInfo};
use crate::cdp::Cdp;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tokio::sync::broadcast;

pub const TOOL_MAX_CHARS: usize = 20_000;

const TAKEN_OVER: &str = "The user has taken over the browser. Wait for them or call browser_handoff.";
const PASSWORD: &str = "This is a password field. Call browser_handoff so the user types it.";
/// What an agent reads when the page is not the one the user approved an action for.
pub const CHANGED: &str = "The page changed after the user approved this. Call browser_snapshot and ask again.";
const TAB_GONE: &str = "The browser tab was closed. Try again.";
const NO_FIELD: &str = "No text field has the focus.";
const CHECK_FAILED: &str = "Could not check which field has the focus, so nothing was typed.";
const CUT: &str = "\n[cut: page too long]";
const FRAMES_NOTE: &str = "Framed content is not listed here: use browser_screenshot and browser_click with x,y to reach it.";
const LOAD_WAIT: Duration = Duration::from_secs(15);
const BACK_WAIT: Duration = Duration::from_secs(5);
/// Time for a click or scroll to take effect before the page is read again.
const SETTLE: Duration = Duration::from_millis(300);
const NAME_MAX: usize = 200;
/// How long reading the page for an approval box may take; without an answer there is no context.
const CONTEXT_WAIT: Duration = Duration::from_secs(2);
/// The longest page text (address, title, element) an approval carries.
const SHOWN_MAX: usize = 300;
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

/// True for a field that holds a password: `type=password`, an `autocomplete` that names one,
/// or a name or id that says so.
pub fn is_password(attrs: &[(String, String)]) -> bool {
    attrs.iter().any(|(name, value)| match name.to_ascii_lowercase().as_str() {
        "type" => value.trim().eq_ignore_ascii_case("password"),
        // A "show password" button turns the field into a text field, but not its name.
        "name" | "id" => {
            let value = value.to_ascii_lowercase();
            ["passw", "pwd", "passcode"].iter().any(|word| value.contains(word))
        }
        "autocomplete" => value.split_whitespace().any(|t| t.eq_ignore_ascii_case("current-password") || t.eq_ignore_ascii_case("new-password")),
        _ => false,
    })
}

/// The tag of a described node, without a namespace prefix: `<h:input>` in an XHTML page has the
/// node name `h:input` but is an `input`.
fn tag_name(node: &Value) -> String {
    node["localName"].as_str().filter(|n| !n.is_empty()).or(node["nodeName"].as_str()).unwrap_or("").to_ascii_lowercase()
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
    // The options of a drop-down sit below its combobox and are not its value.
    if node["role"]["value"].as_str() == Some("option") {
        return false;
    }
    let mut at = node;
    for _ in 0..by_id.len() {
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
#[cfg(test)]
pub fn snapshot_text(nodes: &[Value], refs: &mut HashMap<String, RefInfo>) -> String {
    snapshot_lines(nodes, refs, TOOL_MAX_CHARS)
}

/// `snapshot_text` with a limit on the length of the lines.
fn snapshot_lines(nodes: &[Value], refs: &mut HashMap<String, RefInfo>, limit: usize) -> String {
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
        let name = quoted(node["name"]["value"].as_str().unwrap_or(""));
        let name = name[1..name.len() - 1].to_string();
        if name.is_empty() && !INTERACTIVE.contains(&role) {
            continue;
        }
        let id = format!("e{}", refs.len() + 1);
        let line = if name.is_empty() { format!("[{id}] {role}") } else { format!("[{id}] {role} \"{name}\"") };
        let sep = usize::from(!out.is_empty());
        if out.len() + sep + line.len() > limit {
            out.push_str(CUT);
            return out;
        }
        if sep == 1 {
            out.push('\n');
        }
        out.push_str(&line);
        // the role and name as the line shows them, kept for the approval box
        refs.insert(id, RefInfo { node: backend, role: role.to_string(), name: one_line(node["name"]["value"].as_str().unwrap_or("")) });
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

/// The legacy key code of one key (a name such as `Enter`, or one character); 0 when it has none.
pub(crate) fn virtual_key(key: &str) -> u32 {
    parse_keys(key).map(|k| k.vk).unwrap_or(0)
}

/// True when pressing `keys` types a character (a key alone or with Shift).
pub fn printable(keys: &str) -> bool {
    parse_keys(keys).is_ok_and(|k| k.prints && k.modifiers & (CTRL | ALT | META) == 0)
}

/// True when `keys` is a named key (Enter, Tab, an arrow...) or a shortcut: pressing it types no
/// character, so it can be kept in a log. Anything else, or text that is no key, may be typed text.
pub fn names_no_typed_key(keys: &str) -> bool {
    parse_keys(keys).is_ok() && !printable(keys)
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

/// The address and title of a page as labelled, quoted lines: a title can then never pass as
/// a line of ours.
fn page_header(url: &str, title: &str) -> String {
    format!("url: {}\ntitle: {}", quoted(url), quoted(title))
}

/// The `ref` argument. A ref that is not text is an error, not a missing ref.
fn ref_arg(args: &Value) -> Result<Option<&str>, String> {
    match &args["ref"] {
        Value::Null => Ok(None),
        Value::String(r) => Ok(Some(r)),
        _ => Err("\"ref\" must be text such as \"e12\".".into()),
    }
}

/// Page text as a quoted, escaped string, so it cannot pass as a line of ours.
fn quoted(text: &str) -> String {
    format!("\"{}\"", one_line(text).replace('\\', "\\\\").replace('"', "\\\""))
}

fn unknown_ref(r: &str) -> String {
    format!("Unknown ref {r}: call browser_snapshot again.")
}

/// The page an approval was given for: the document (`loaderId`; a move inside the document, as
/// `pushState` does, keeps it), and for a ref the node behind the ref.
#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub loader_id: String,
    pub node: Option<i64>,
}

impl Binding {
    /// Whether the page now (this document, and `node` for a call that acts on one) is the page approved.
    pub fn holds(&self, loader: &str, node: Option<i64>) -> bool {
        !self.loader_id.is_empty() && self.loader_id == loader && self.node.map_or(true, |n| Some(n) == node)
    }
}

/// What the user's yes gives a browser call, as `browser_gate` takes it from the grant.
#[derive(Clone, Debug, PartialEq)]
pub enum Approval {
    /// A read, or the handoff: no approval was needed.
    NotNeeded,
    /// The user was asked with no page to read (no tab then): only `navigate` may use it.
    NoPage,
    Bound(Binding),
}

/// Where a `navigate` will really go, and its host on its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Opens {
    pub url: String,
    pub host: String,
}

/// What the approval box says an action is for, and what the grant holds the page to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    pub url: Option<String>,
    pub title: Option<String>,
    /// The element, as `role "name"` (or its tag): from the ref, the point, or the focus.
    pub target: Option<String>,
    pub opens: Option<Opens>,
    /// None without a page to read: then the grant serves `navigate` only.
    pub binding: Option<Binding>,
}

impl Context {
    /// The `browser` of the `approval-request` event. The address is whole: the box shows it.
    pub fn event(&self) -> Value {
        let mut v = json!({});
        for (key, text) in [("url", &self.url), ("title", &self.title), ("target", &self.target)] {
            if let Some(text) = text {
                v[key] = json!(text);
            }
        }
        if let Some(o) = &self.opens {
            v["opens"] = json!({"url": o.url, "host": o.host});
        }
        v
    }

    /// What the audit log keeps: the page address without its query and fragment (they can carry
    /// tokens), and the element as shown. None without a page.
    pub fn kept(&self) -> Option<(String, Option<String>)> {
        self.url.as_ref().map(|u| (strip_query(u), self.target.clone()))
    }
}

/// An address without its query and fragment.
pub fn strip_query(url: &str) -> String {
    url.split(['?', '#']).next().unwrap_or("").to_string()
}

/// Page text for a person to read: on one line, without control, direction or invisible
/// characters, and at most `SHOWN_MAX` characters.
pub(crate) fn shown(text: &str) -> String {
    let hidden = |c: &char| crate::board_mcp::is_bidi(*c) || (crate::board_mcp::is_invisible(*c) && !matches!(c, '\u{2028}' | '\u{2029}'));
    let spaced: String = text.chars().filter(|c| !hidden(c)).map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c }).collect();
    let joined = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= SHOWN_MAX {
        return joined;
    }
    let mut out: String = joined.chars().take(SHOWN_MAX - 1).collect();
    out.push('…');
    out
}

/// An element as one line: `role "name"`, or the role or tag alone when it has no name.
fn element_label(label: &str, name: &str) -> String {
    if name.trim().is_empty() { label.to_string() } else { format!("{label} {}", quoted(name)) }
}

/// The host (with its port) of an address that `check_url` accepted: not the user part before `@`.
fn host_of(url: &str) -> String {
    let authority = url.split_once("://").map(|(_, r)| r).unwrap_or(url).split(['/', '?', '#']).next().unwrap_or("");
    authority.rsplit('@').next().unwrap_or("").to_ascii_lowercase()
}

/// What an approval box for one of the six actions needs, read before the user is asked and
/// without starting a browser or making a tab. `Err` is a reason to refuse before any box: the
/// user holds the browser, the ref is unknown, or the address cannot be opened. Without a tab, or
/// when the page does not answer within two seconds, there is no page context (and no binding).
pub async fn approval_context(state: &BrowserState, cdp: Option<&Cdp>, chat: &str, tool: &str, args: &Value) -> Result<Context, String> {
    if state.control(chat) == Control::User {
        return Err(TAKEN_OVER.into());
    }
    let info = match ref_arg(args)? {
        Some(r) => Some(state.ref_info(chat, r).ok_or_else(|| unknown_ref(r))?),
        None => None,
    };
    let mut out = Context::default();
    if tool == "navigate" {
        let url = check_url(str_arg(args, "url")?)?;
        out.opens = Some(Opens { host: host_of(&url), url: shown(&url) });
    }
    let (Some(cdp), Some((target, session))) = (cdp, state.tab_ids(chat)) else { return Ok(out) };
    let ctx = Ctx { state, cdp, chat, target, session, bound: None, ref_name: None };
    if let Ok(Some((url, title, target, binding))) = tokio::time::timeout(CONTEXT_WAIT, ctx.read_context(tool, args, info.as_ref())).await {
        out.url = Some(url);
        out.title = Some(title);
        out.target = target;
        out.binding = Some(binding);
    }
    Ok(out)
}

/// Finds the deepest focused element: through open shadow roots and same-origin frames.
/// Returns that element, or null when it cannot look further (a frame of another origin, a
/// custom element without a readable shadow root). Runs in an isolated world, so a page
/// script cannot change what these DOM getters return.
const FOCUS_WALK: &str = r#"(() => {
  let el = document.activeElement;
  for (let i = 0; i < 64 && el; i++) {
    const tag = el.localName;
    if (tag === 'iframe' || tag === 'frame' || tag === 'object' || tag === 'embed' || tag === 'fencedframe') {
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

/// True when `this` is an editing host that holds the text selection. `isContentEditable` is
/// inherited, so a link or button inside an editor, or a page in design mode, has it too while
/// the selection (where text goes) can be elsewhere, such as in a password field.
const EDITING_HOST: &str = r#"function() {
  // The page can shadow properties of an element with named form fields, so everything is read
  // through the getters of the prototypes of this (isolated) world.
  const getter = (proto, name) => Object.getOwnPropertyDescriptor(proto, name).get;
  const ownerDocument = getter(Node.prototype, 'ownerDocument');
  const parentElement = getter(Node.prototype, 'parentElement');
  const editable = getter(HTMLElement.prototype, 'isContentEditable');
  const designMode = getter(Document.prototype, 'designMode');
  const body = getter(Document.prototype, 'body');
  const root = getter(Document.prototype, 'documentElement');
  const anchor = getter(Selection.prototype, 'anchorNode');
  const focus = getter(Selection.prototype, 'focusNode');
  const d = ownerDocument.call(this);
  if (designMode.call(d) === 'on') return false;
  if (this === body.call(d) || this === root.call(d)) return false;
  if (editable.call(this) !== true) return false;
  const parent = parentElement.call(this);
  if (parent && editable.call(parent) === true) return false;
  const top = Node.prototype.getRootNode.call(this);
  const sel = typeof top.getSelection === 'function' ? top.getSelection() : d.getSelection();
  if (!sel) return false;
  const inside = (node) => !!node && Node.prototype.contains.call(this, node);
  return inside(anchor.call(sel)) && inside(focus.call(sel));
}"#;

/// The node at one end of the text selection (`end` is `anchor` or `focus`) while `this` is
/// editable, else null. A caret inside a field or a shadow root is reported on the node around
/// it, as (node, index of the field or host), so this is the element the caret may be hidden in.
const CARET_NODE: &str = r#"function(end) {
  const getter = (proto, name) => Object.getOwnPropertyDescriptor(proto, name).get;
  // Editable by attribute, or by style alone, as an SVG element inside an editor is.
  let editable = getComputedStyle(this).webkitUserModify !== 'read-only';
  try { editable = editable || getter(HTMLElement.prototype, 'isContentEditable').call(this); } catch (e) {}
  if (!editable) return null;
  const top = Node.prototype.getRootNode.call(this);
  const sel = typeof top.getSelection === 'function' ? top.getSelection() : getter(Node.prototype, 'ownerDocument').call(this).getSelection();
  const node = sel && getter(Selection.prototype, end + 'Node').call(sel);
  if (!node) return null;
  return getter(Node.prototype, 'childNodes').call(node)[getter(Selection.prototype, end + 'Offset').call(sel)] || null;
}"#;

/// What has the focus, as far as typing is concerned.
#[derive(PartialEq)]
enum Focus {
    /// A password field, or something that cannot be looked into.
    Blocked,
    Editable,
    /// An editor, while the caret is or may be in a field inside it: text and keys go there.
    CaretInField,
    /// Anything else: the text selection may still sit in a field that lost the focus.
    Other,
}

struct Ctx<'a> {
    state: &'a BrowserState,
    cdp: &'a Cdp,
    chat: &'a str,
    target: String,
    session: String,
    /// The page the user approved this call for, when the call is bound to one.
    bound: Option<&'a Binding>,
    /// The `ref` this call names.
    ref_name: Option<String>,
}

impl Ctx<'_> {
    /// Stops when the user holds the browser. Called right before every input, because the
    /// user may take over while a tool runs.
    fn agent_may_act(&self) -> Result<(), String> {
        if self.state.control(self.chat) == Control::User {
            return Err(TAKEN_OVER.into());
        }
        match self.state.tab_ids(self.chat) {
            Some(_) => Ok(()),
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

    /// Waits until an event of this tab satisfies `done`, for at most `cap`. Giving up is not
    /// an error: the page may simply be slow.
    async fn wait_for(&self, mut rx: broadcast::Receiver<crate::cdp::Event>, done: impl Fn(&crate::cdp::Event) -> bool, cap: Duration) {
        let wait = async {
            loop {
                match rx.recv().await {
                    Ok(ev) if ev.session.as_deref() == Some(&self.session) && done(&ev) => break,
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
        // The user may have taken over while the page was read.
        self.agent_may_act()?;
        Ok(Output::Text(page_header(&url, &title)))
    }

    /// The viewport in CSS pixels.
    async fn viewport(&self) -> Result<(f64, f64), String> {
        let m = self.call("Page.getLayoutMetrics", json!({})).await?;
        let (w, h) = (m["cssLayoutViewport"]["clientWidth"].as_f64(), m["cssLayoutViewport"]["clientHeight"].as_f64());
        Ok((w.unwrap_or(browser::VIEWPORT.0 as f64), h.unwrap_or(browser::VIEWPORT.1 as f64)))
    }

    /// The role and name of an element (`by` is `{"backendNodeId": n}` or `{"objectId": id}`) as one
    /// line, or its tag when it has no role of its own. Best effort.
    async fn element_text(&self, by: Value) -> Option<String> {
        let mut params = by.clone();
        params["fetchRelatives"] = json!(false);
        let ax = self.call("Accessibility.getPartialAXTree", params).await.ok()?;
        let node = ax["nodes"].get(0);
        let role = node.and_then(|n| n["role"]["value"].as_str()).unwrap_or("");
        let name = node.and_then(|n| n["name"]["value"].as_str()).unwrap_or("");
        let label = if matches!(role, "" | "generic" | "none" | "ignored") { self.describe(by).await.ok()?.0 } else { role.to_string() };
        (!label.is_empty()).then(|| shown(&element_label(&label, name)))
    }

    /// The element at a point of the page.
    async fn element_at(&self, x: f64, y: f64) -> Option<String> {
        let at = self.call("DOM.getNodeForLocation", json!({"x": x.floor() as i64, "y": y.floor() as i64})).await.ok()?;
        self.element_text(json!({"backendNodeId": at["backendNodeId"].as_i64()?})).await
    }

    /// The element that has the focus: where text and keys would go.
    async fn focused_element(&self) -> Option<String> {
        let tree = self.call("Page.getFrameTree", json!({})).await.ok()?;
        let frame = tree["frameTree"]["frame"]["id"].as_str()?.to_string();
        let world = self.call("Page.createIsolatedWorld", json!({"frameId": frame, "worldName": "openterm-guard"})).await.ok()?;
        let found = self.call("Runtime.evaluate", json!({"expression": FOCUS_WALK, "contextId": world["executionContextId"], "returnByValue": false})).await.ok()?;
        self.element_text(json!({"objectId": found["result"]["objectId"].as_str()?})).await
    }

    /// The page, and the element an action is for, as the box shows them, and what the grant will
    /// hold the page to. None when the document changed while it was read.
    async fn read_context(&self, tool: &str, args: &Value, info: Option<&RefInfo>) -> Option<(String, String, Option<String>, Binding)> {
        let before = self.loader_id().await.ok().filter(|l| !l.is_empty())?;
        let page = self.cdp.call("Target.getTargetInfo", json!({"targetId": self.target}), None).await.ok()?;
        let target = match (tool, info) {
            (_, Some(i)) => Some(shown(&element_label(&i.role, &i.name))),
            ("click", None) => match (num_arg(args, "x"), num_arg(args, "y")) {
                (Ok(Some(x)), Ok(Some(y))) => self.element_at(x, y).await,
                _ => None,
            },
            ("type" | "key", None) => self.focused_element().await,
            _ => None,
        };
        if self.loader_id().await.ok()? != before {
            return None;
        }
        let text = |k: &str| shown(page["targetInfo"][k].as_str().unwrap_or(""));
        Some((text("url"), text("title"), target, Binding { loader_id: before, node: info.map(|i| i.node) }))
    }

    /// Stops unless the page is still the one the user approved this call for: the same document,
    /// and for a ref the same node (`node` is the one the call acts on). Called right before the
    /// call's first effect on the page, as late as the tools allow: the page can change after the
    /// user was asked, and until the action runs.
    async fn still_approved(&self, node: Option<i64>) -> Result<(), String> {
        let Some(b) = self.bound else { return Ok(()) };
        let loader = self.loader_id().await.map_err(|_| CHANGED.to_string())?;
        if b.holds(&loader, node) { Ok(()) } else { Err(CHANGED.into()) }
    }

    fn backend(&self, r: &str) -> Result<i64, String> {
        self.state.ref_node(self.chat, r).ok_or_else(|| unknown_ref(r))
    }

    /// The tag, attributes and kind of shadow root (or "") of a node. `by` is `{"backendNodeId": n}`
    /// or `{"objectId": id}`.
    async fn describe(&self, by: Value) -> Result<(String, Vec<(String, String)>, String), String> {
        let mut params = by;
        params["depth"] = json!(0);
        let described = self.call("DOM.describeNode", params).await?;
        let node = &described["node"];
        let flat: Vec<&str> = node["attributes"].as_array().map(|a| a.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default();
        let attrs = flat.chunks_exact(2).map(|p| (p[0].to_string(), p[1].to_string())).collect();
        let root = node["shadowRoots"][0]["shadowRootType"].as_str().unwrap_or("").to_string();
        Ok((tag_name(node), attrs, root))
    }

    /// Whether a node holds a password, or hides a closed shadow root that could.
    async fn node_is_password(&self, by: Value) -> Result<bool, String> {
        let (_, attrs, root) = self.describe(by).await?;
        Ok(root == "closed" || is_password(&attrs))
    }

    /// What the focused element is: a password field (or something that may be one) blocks
    /// text; `editable` says whether text can go into it.
    async fn focus_state(&self) -> Result<Focus, String> {
        let check = async {
            let tree = self.call("Page.getFrameTree", json!({})).await?;
            let frame = tree["frameTree"]["frame"]["id"].as_str().ok_or("no frame")?.to_string();
            let world = self.call("Page.createIsolatedWorld", json!({"frameId": frame, "worldName": "openterm-guard"})).await?;
            let found = self.call("Runtime.evaluate", json!({"expression": FOCUS_WALK, "contextId": world["executionContextId"], "returnByValue": false})).await?;
            if found.get("exceptionDetails").is_some() {
                return Err("walk failed".to_string());
            }
            // The walk reached something it cannot look into.
            let Some(id) = found["result"]["objectId"].as_str() else { return Ok(Focus::Blocked) };
            let (tag, attrs, root) = self.describe(json!({"objectId": id})).await?;
            if root == "closed" || is_password(&attrs) {
                return Ok(Focus::Blocked);
            }
            let kind = attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case("type")).map(|(_, v)| v.trim().to_ascii_lowercase()).unwrap_or_default();
            let text_input = tag == "input" && ["", "text", "search", "url", "tel", "email", "number"].contains(&kind.as_str());
            if tag == "textarea" || text_input {
                let locked = attrs.iter().any(|(k, _)| k.eq_ignore_ascii_case("readonly") || k.eq_ignore_ascii_case("disabled"));
                return Ok(if locked { Focus::Other } else { Focus::Editable });
            }
            // Asked of the DOM domain, because a page script's view has no closed shadow roots.
            for end in ["anchor", "focus"] {
                let at = self.call("Runtime.callFunctionOn", json!({"objectId": id, "functionDeclaration": CARET_NODE, "arguments": [{"value": end}]})).await?;
                if at.get("exceptionDetails").is_some() {
                    return Err("caret check failed".to_string());
                }
                if let Some(node) = at["result"]["objectId"].as_str() {
                    let (tag, _, root) = self.describe(json!({"objectId": node})).await?;
                    if tag == "input" || tag == "textarea" || root == "open" || root == "closed" {
                        return Ok(Focus::CaretInField);
                    }
                }
            }
            let editable = self.call("Runtime.callFunctionOn", json!({"objectId": id, "functionDeclaration": EDITING_HOST, "returnByValue": true})).await?;
            Ok(if editable["result"]["value"] == true { Focus::Editable } else { Focus::Other })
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
        // A move inside the same document sends no load event. Otherwise wait for the load of
        // this navigation's own document, not of one that was already on its way.
        if let Some(loader) = reply["loaderId"].as_str() {
            // A page that redirects itself before its load never finishes this document: once
            // it has committed, the load of a later document of the frame ends the wait too.
            let committed = AtomicBool::new(false);
            let frame = reply["frameId"].as_str().unwrap_or("");
            let loaded = |ev: &crate::cdp::Event| match ev.method.as_str() {
                "Page.frameNavigated" => {
                    if ev.params["frame"]["loaderId"] == loader {
                        committed.store(true, Ordering::SeqCst);
                    }
                    false
                }
                "Page.lifecycleEvent" => ev.params["name"] == "load" && (ev.params["loaderId"] == loader || (committed.load(Ordering::SeqCst) && ev.params["frameId"] == frame)),
                _ => false,
            };
            self.wait_for(rx, loaded, LOAD_WAIT).await;
        }
        self.page_text().await
    }

    /// The id of the main frame's current document.
    async fn loader_id(&self) -> Result<String, String> {
        let tree = self.call("Page.getFrameTree", json!({})).await?;
        Ok(tree["frameTree"]["frame"]["loaderId"].as_str().unwrap_or("").to_string())
    }

    async fn snapshot(&self) -> Result<Output, String> {
        let before = self.loader_id().await?;
        let tree = self.call("Accessibility.getFullAXTree", json!({})).await?;
        let nodes = tree["nodes"].as_array().cloned().unwrap_or_default();
        let (url, title) = self.page_info().await?;
        // Checked after everything else was read, so the refs match the page the lines show.
        if self.loader_id().await? != before {
            return Err("The page changed while it was read. Call browser_snapshot again.".into());
        }
        let note = if has_frames(&nodes) { format!("{FRAMES_NOTE}\n") } else { String::new() };
        let header = format!("{}\n{note}", page_header(&url, &title));
        let mut refs = HashMap::new();
        let lines = snapshot_lines(&nodes, &mut refs, TOOL_MAX_CHARS.saturating_sub(header.len()));
        self.agent_may_act()?;
        self.state.set_refs(self.chat, refs);
        Ok(Output::Text(format!("{header}{lines}")))
    }

    async fn screenshot(&self) -> Result<Output, String> {
        let shot = self.call("Page.captureScreenshot", json!({"format": "png"})).await?;
        let png_base64 = shot["data"].as_str().ok_or("The browser returned no image.")?.to_string();
        self.agent_may_act()?;
        Ok(Output::Image { png_base64 })
    }

    async fn click(&self, args: &Value) -> Result<Output, String> {
        let (width, height) = self.viewport().await?;
        let mut acting_on = None;
        let (x, y) = match ref_arg(args)? {
            Some(r) => {
                let backend = self.backend(r)?;
                acting_on = Some(backend);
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
        self.still_approved(acting_on).await?;
        self.input("Input.dispatchMouseEvent", json!({"type": "mouseMoved", "x": x, "y": y})).await?;
        let button = |kind: &str| json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1});
        self.input("Input.dispatchMouseEvent", button("mousePressed")).await?;
        // Once pressed, the button is always released, also when the user took over meanwhile.
        self.call("Input.dispatchMouseEvent", button("mouseReleased")).await?;
        tokio::time::sleep(SETTLE).await;
        self.page_text().await
    }

    async fn type_text(&self, args: &Value) -> Result<Output, String> {
        let text = str_arg(args, "text")?;
        let mut acting_on = None;
        if let Some(r) = ref_arg(args)? {
            let backend = self.backend(r)?;
            acting_on = Some(backend);
            let by = json!({"backendNodeId": backend});
            if self.node_is_password(by.clone()).await.map_err(|_| unknown_ref(r))? {
                return Err(PASSWORD.into());
            }
            self.agent_may_act()?;
            self.still_approved(acting_on).await?;
            self.call("DOM.focus", by).await.map_err(|_| format!("{r} cannot take the focus."))?;
        }
        // Whatever has the focus now, however it got it: a page script can move the focus.
        // `insertText` goes where the text selection is, which can be a field that lost the
        // focus. So text is only sent while the focus itself is on a field that takes text.
        match self.focus_state().await? {
            Focus::Blocked => return Err(PASSWORD.into()),
            Focus::CaretInField | Focus::Other => return Err(NO_FIELD.into()),
            Focus::Editable => {}
        }
        self.still_approved(acting_on).await?;
        self.input("Input.insertText", json!({"text": text})).await?;
        Ok(Output::Text(format!("Typed {} characters.", text.chars().count())))
    }

    async fn key(&self, args: &Value) -> Result<Output, String> {
        let keys = str_arg(args, "keys")?;
        let k = parse_keys(keys)?;
        if printable(keys) {
            match self.focus_state().await? {
                Focus::Blocked => return Err(PASSWORD.into()),
                Focus::CaretInField => return Err(NO_FIELD.into()),
                Focus::Editable | Focus::Other => {}
            }
        }
        let mut down = json!({"type": if k.text.is_some() { "keyDown" } else { "rawKeyDown" }, "modifiers": k.modifiers, "key": k.key, "code": k.code, "windowsVirtualKeyCode": k.vk});
        if let Some(text) = &k.text {
            down["text"] = json!(text);
        }
        // A headless browser has no menu to run a shortcut such as Meta+A, so the event names it.
        let commands = crate::browser_pane::editing_commands(&k.key, u32::from(k.modifiers));
        if !commands.is_empty() {
            down["commands"] = json!(commands);
        }
        self.still_approved(None).await?;
        self.input("Input.dispatchKeyEvent", down).await?;
        let up = json!({"type": "keyUp", "modifiers": k.modifiers, "key": k.key, "code": k.code, "windowsVirtualKeyCode": k.vk});
        // Once down, the key is always released.
        self.call("Input.dispatchKeyEvent", up).await?;
        Ok(Output::Text(format!("Pressed {keys}.")))
    }

    async fn scroll(&self, args: &Value) -> Result<Output, String> {
        let (dx, dy) = (num_arg(args, "dx")?.unwrap_or(0.0), num_arg(args, "dy")?.unwrap_or(0.0));
        let (width, height) = self.viewport().await?;
        self.still_approved(None).await?;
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
        self.still_approved(None).await?;
        let rx = self.state.subscribe();
        self.call("Page.navigateToHistoryEntry", json!({"entryId": id})).await?;
        self.wait_for(rx, |ev| ev.method == "Page.loadEventFired" || ev.method == "Page.navigatedWithinDocument", BACK_WAIT).await;
        self.page_text().await
    }
}

/// Runs one tool for a chat. `name` is the tool without the `browser_` prefix. `approval` is what
/// `browser_gate` took from the user's yes.
pub async fn run_tool(app: &AppHandle, chat_id: &str, name: &str, args: &Value, approval: &Approval) -> Result<Output, String> {
    let state = app.state::<BrowserState>();
    // Before a tab is made or a browser started for an agent the user has shut out.
    if state.control(chat_id) == Control::User {
        return Err(TAKEN_OVER.into());
    }
    // An approval for a page needs that page: no browser is started for one that is gone.
    if name != "navigate" && matches!(approval, Approval::Bound(_) | Approval::NoPage) && state.tab_ids(chat_id).is_none() {
        return Err(CHANGED.into());
    }
    let (cdp, _) = browser::tab(app, chat_id).await?;
    run_tool_on(&state, &cdp, chat_id, name, args, approval).await
}

/// `run_tool` for a browser that is already running.
pub(crate) async fn run_tool_on(state: &BrowserState, cdp: &Cdp, chat_id: &str, name: &str, args: &Value, approval: &Approval) -> Result<Output, String> {
    let (target, session) = state.tab_ids(chat_id).ok_or(TAB_GONE)?;
    // `navigate` is not bound to a document: it leaves it. An action approved without a page (no
    // tab then) is for no page that exists now.
    let bound = match approval {
        _ if name == "navigate" => None,
        Approval::NotNeeded => None,
        Approval::NoPage => return Err(CHANGED.into()),
        Approval::Bound(b) => Some(b),
    };
    let ref_name = args["ref"].as_str().map(str::to_string);
    let ctx = Ctx { state, cdp, chat: chat_id, target, session, bound, ref_name };
    ctx.agent_may_act()?;
    // An early refusal, before the tool does anything; each tool checks again before its first effect.
    ctx.still_approved(ctx.ref_name.as_deref().and_then(|r| state.ref_node(chat_id, r))).await?;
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
    fn tag_name_ignores_the_namespace_prefix() {
        assert_eq!(tag_name(&json!({"nodeName": "INPUT", "localName": "input"})), "input");
        assert_eq!(tag_name(&json!({"nodeName": "h:input", "localName": "input"})), "input");
        assert_eq!(tag_name(&json!({"nodeName": "H:TEXTAREA", "localName": ""})), "h:textarea");
        assert_eq!(tag_name(&json!({"nodeName": "#text"})), "#text");
        assert_eq!(tag_name(&json!({})), "");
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

    #[test]
    fn is_password_by_name_or_id_for_revealed_passwords() {
        // A "show password" button turns the field into type=text.
        for (k, v) in [("name", "user_Password"), ("id", "pwd"), ("name", "login[passwd]"), ("id", "PassCode"), ("name", "pass_word_confirm_passw")] {
            assert!(is_password(&attrs(&[("type", "text"), (k, v)])), "{k}={v}");
        }
        assert!(!is_password(&attrs(&[("type", "text"), ("name", "username"), ("id", "email"), ("class", "password")])));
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
        assert_eq!(refs["e1"], browser::RefInfo { node: 10, role: "button".into(), name: "Go".into() });
        assert_eq!(refs["e2"], browser::RefInfo { node: 12, role: "textbox".into(), name: String::new() });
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
    fn snapshot_keeps_the_options_of_a_drop_down() {
        let child = |id: &str, parent: &str, role: &str, name: &str, backend: i64| {
            let mut n = node(role, name, backend);
            n["nodeId"] = json!(id);
            n["parentId"] = json!(parent);
            n
        };
        let mut select = node("combobox", "Size", 1);
        select["nodeId"] = json!("1");
        let nodes = vec![select, child("2", "1", "MenuListPopup", "", 2), child("3", "2", "option", "Large", 3), child("4", "3", "StaticText", "Large", 4), child("5", "1", "StaticText", "Large", 5)];
        let mut refs = HashMap::new();
        assert_eq!(snapshot_text(&nodes, &mut refs), "[e1] combobox \"Size\"\n[e2] option \"Large\"");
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
    fn a_ref_that_is_not_text_is_an_error() {
        assert_eq!(ref_arg(&json!({})), Ok(None));
        assert_eq!(ref_arg(&json!({"ref": "e1"})), Ok(Some("e1")));
        assert!(ref_arg(&json!({"ref": 12})).is_err());
        assert!(ref_arg(&json!({"ref": ["e1"]})).is_err());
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
        state.add_tab("chat", browser::Tab { target: "t".into(), session: "s".into(), refs: HashMap::new() });
        state.set_control("chat", Control::User);
        let cdp = dead_cdp().await;
        for name in ["navigate", "snapshot", "screenshot", "click", "type", "key", "scroll", "back"] {
            let err = run_tool_on(&state, &cdp, "chat", name, &json!({"url": "example.com", "text": "x", "keys": "a", "x": 1, "y": 1}), &Approval::NotNeeded).await.err();
            assert_eq!(err.as_deref(), Some(TAKEN_OVER), "{name}");
        }
        // No tab: nothing to act on.
        assert_eq!(run_tool_on(&state, &cdp, "other", "snapshot", &json!({}), &Approval::NotNeeded).await.err().as_deref(), Some(TAB_GONE));
        state.set_control("chat", Control::Agent);
        assert!(run_tool_on(&state, &cdp, "chat", "nope", &json!({}), &Approval::NotNeeded).await.err().unwrap().contains("Unknown browser tool"));
    }

    // ----- What an approval is for: the page, the element, and holding only for them -----

    use std::sync::{Arc, Mutex as StdMutex};

    /// What the fake browser says about its page. A test can change it between calls, or have
    /// the page change while a given call is answered (`switch`: method, loader it then has).
    struct Fake {
        loader: String,
        url: String,
        title: String,
        switch: Option<(&'static str, String)>,
    }

    type Seen = Arc<StdMutex<Vec<Value>>>;

    fn page(loader: &str) -> Arc<StdMutex<Fake>> {
        Arc::new(StdMutex::new(Fake { loader: loader.into(), url: "https://shop.example/cart?token=abc#top".into(), title: "Cart".into(), switch: None }))
    }

    /// A browser that records every request and answers the ones an approval or a tool makes. A
    /// `hang` request is never answered.
    fn fake_page(page: &Arc<StdMutex<Fake>>, hang: &'static str) -> (Cdp, Seen) {
        let (client_w, mut browser_r) = tokio::io::duplex(1 << 20);
        let (mut browser_w, client_r) = tokio::io::duplex(1 << 20);
        let (cdp, _events) = Cdp::new(client_w, client_r);
        let seen = Seen::default();
        let (log, page) = (seen.clone(), page.clone());
        tokio::spawn(async move {
            let mut buf = Vec::new();
            while let Ok(b) = browser_r.read_u8().await {
                if b != 0 {
                    buf.push(b);
                    continue;
                }
                let msg: Value = serde_json::from_slice(&buf).unwrap();
                buf.clear();
                let method = msg["method"].as_str().unwrap_or("").to_string();
                log.lock().unwrap().push(msg.clone());
                if method == hang {
                    continue;
                }
                let result = {
                let mut p = page.lock().unwrap();
                let result = match method.as_str() {
                    "Target.getTargetInfo" => json!({"targetInfo": {"url": p.url, "title": p.title}}),
                    "Page.getFrameTree" => json!({"frameTree": {"frame": {"id": "main", "loaderId": p.loader}}}),
                    "Page.getLayoutMetrics" => json!({"cssLayoutViewport": {"clientWidth": 1280, "clientHeight": 800}, "cssVisualViewport": {"pageY": 0}, "cssContentSize": {"height": 800}}),
                    "DOM.getBoxModel" => json!({"model": {"content": [10, 10, 110, 10, 110, 40, 10, 40]}}),
                    "DOM.getNodeForLocation" => json!({"backendNodeId": 5}),
                    "Page.createIsolatedWorld" => json!({"executionContextId": 1}),
                    "Runtime.evaluate" => json!({"result": {"objectId": "focused"}}),
                    "DOM.describeNode" => json!({"node": {"localName": "input", "nodeName": "INPUT", "attributes": ["type", "text"]}}),
                    "Accessibility.getPartialAXTree" if msg["params"]["objectId"] == "focused" => json!({"nodes": [{"role": {"value": "textbox"}, "name": {"value": "Search"}}]}),
                    "Accessibility.getPartialAXTree" => json!({"nodes": [{"role": {"value": "link"}, "name": {"value": "Docs"}}]}),
                    "Page.getNavigationHistory" => json!({"currentIndex": 1, "entries": [{"id": 10}, {"id": 11}]}),
                    _ => json!({}),
                };
                if let Some((on, loader)) = p.switch.clone() {
                    if on == method {
                        p.loader = loader;
                    }
                }
                result
                };
                let _ = browser_w.write_all(&crate::cdp::frame(&json!({"id": msg["id"], "result": result}))).await;
            }
        });
        (cdp, seen)
    }

    fn methods(seen: &Seen) -> Vec<String> {
        seen.lock().unwrap().iter().map(|m| m["method"].as_str().unwrap_or("").to_string()).collect()
    }

    /// A state whose chat has a tab and these refs: (ref, node, role, name).
    fn tab_state(refs: &[(&str, i64, &str, &str)]) -> BrowserState {
        let state = BrowserState::default();
        let mut tab = browser::Tab { target: "t".into(), session: "s".into(), refs: HashMap::new() };
        for (r, node, role, name) in refs {
            tab.refs.insert(r.to_string(), browser::RefInfo { node: *node, role: role.to_string(), name: name.to_string() });
        }
        state.add_tab("chat", tab);
        state
    }

    async fn ask(state: &BrowserState, cdp: &Cdp, tool: &str, args: Value) -> Result<Context, String> {
        approval_context(state, Some(cdp), "chat", tool, &args).await
    }

    #[tokio::test]
    async fn an_unknown_ref_is_refused_before_a_box() {
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        let (cdp, seen) = fake_page(&page("L1"), "");
        for tool in ["click", "type"] {
            let err = ask(&state, &cdp, tool, json!({"ref": "e9", "text": "x"})).await.err();
            assert_eq!(err, Some(unknown_ref("e9")), "{tool}");
        }
        // no tab at all: no ref exists
        let none = BrowserState::default();
        assert_eq!(approval_context(&none, None, "chat", "click", &json!({"ref": "e1"})).await.err(), Some(unknown_ref("e1")));
        assert!(seen.lock().unwrap().is_empty(), "nothing was asked of the browser");
    }

    #[tokio::test]
    async fn takeover_is_refused_before_a_box_for_every_action() {
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        state.set_control("chat", Control::User);
        let (cdp, seen) = fake_page(&page("L1"), "");
        for tool in ["navigate", "click", "type", "key", "scroll", "back"] {
            let err = approval_context(&state, Some(&cdp), "chat", tool, &json!({"url": "example.com", "ref": "e1", "text": "x", "keys": "a"})).await.err();
            assert_eq!(err.as_deref(), Some(TAKEN_OVER), "{tool}");
        }
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn navigate_shows_the_address_it_will_really_open() {
        let state = BrowserState::default();
        let c = approval_context(&state, None, "chat", "navigate", &json!({"url": "example.com"})).await.unwrap();
        assert_eq!(c.opens, Some(Opens { url: "https://example.com".into(), host: "example.com".into() }));
        // no tab, no context: only what the address says
        assert_eq!((c.url, c.title, c.binding), (None, None, None));
        // the host is the host: not the user part, with its port
        let c = approval_context(&state, None, "chat", "navigate", &json!({"url": "https://paypal.com@evil.example:8443/x?y=1"})).await.unwrap();
        assert_eq!(c.opens.unwrap().host, "evil.example:8443");
        let c = approval_context(&state, None, "chat", "navigate", &json!({"url": "localhost:3000/a"})).await.unwrap();
        assert_eq!(c.opens, Some(Opens { url: "http://localhost:3000/a".into(), host: "localhost:3000".into() }));
    }

    #[tokio::test]
    async fn a_refused_address_is_refused_before_a_box() {
        let state = BrowserState::default();
        for bad in ["file:///x", "javascript:alert(1)", "about:blank", "", "https://"] {
            assert!(approval_context(&state, None, "chat", "navigate", &json!({"url": bad})).await.is_err(), "{bad}");
        }
        assert!(approval_context(&state, None, "chat", "navigate", &json!({"url": "file:///x"})).await.unwrap_err().contains("Only http and https"));
    }

    #[tokio::test]
    async fn the_context_names_the_page_and_the_element_behind_a_ref() {
        let state = tab_state(&[("e1", 7, "button", "Pay \"now\"")]);
        let (cdp, _) = fake_page(&page("L1"), "");
        let c = ask(&state, &cdp, "click", json!({"ref": "e1"})).await.unwrap();
        assert_eq!(c.url.as_deref(), Some("https://shop.example/cart?token=abc#top"));
        assert_eq!(c.title.as_deref(), Some("Cart"));
        assert_eq!(c.target.as_deref(), Some("button \"Pay \\\"now\\\"\""));
        assert_eq!(c.binding, Some(Binding { loader_id: "L1".into(), node: Some(7) }));
        // a type into a ref is for that element too
        let c = ask(&state, &cdp, "type", json!({"ref": "e1", "text": "x"})).await.unwrap();
        assert_eq!(c.binding, Some(Binding { loader_id: "L1".into(), node: Some(7) }));
        // actions that name no element are bound to the document alone
        for (tool, args) in [("scroll", json!({"dy": 5})), ("back", json!({}))] {
            let c = ask(&state, &cdp, tool, args).await.unwrap();
            assert_eq!((c.target, c.binding), (None, Some(Binding { loader_id: "L1".into(), node: None })), "{tool}");
        }
    }

    #[tokio::test]
    async fn a_click_at_a_point_names_the_element_there_and_a_key_the_focused_one() {
        let state = tab_state(&[]);
        let (cdp, seen) = fake_page(&page("L1"), "");
        let c = ask(&state, &cdp, "click", json!({"x": 20, "y": 30})).await.unwrap();
        assert_eq!(c.target.as_deref(), Some("link \"Docs\""));
        assert_eq!(c.binding, Some(Binding { loader_id: "L1".into(), node: None }));
        let at = seen.lock().unwrap().iter().find(|m| m["method"] == "DOM.getNodeForLocation").cloned().unwrap();
        assert_eq!((at["params"]["x"].as_f64(), at["params"]["y"].as_f64()), (Some(20.0), Some(30.0)));
        for (tool, args) in [("type", json!({"text": "hello"})), ("key", json!({"keys": "a"}))] {
            let c = ask(&state, &cdp, tool, args).await.unwrap();
            assert_eq!(c.target.as_deref(), Some("textbox \"Search\""), "{tool}");
        }
        // what was typed is never sent to the browser to find the element
        assert!(!seen.lock().unwrap().iter().any(|m| m.to_string().contains("hello")));
    }

    #[tokio::test]
    async fn the_page_text_in_the_context_is_one_clean_line_of_at_most_300_characters() {
        let name = format!("Say \"hi\"\nnow\u{202e}evil\u{200b}{}", "x".repeat(400));
        let state = tab_state(&[("e1", 7, "button", &name)]);
        let p = page("L1");
        p.lock().unwrap().title = format!("T\u{202e}itle\n{}", "y".repeat(400));
        let (cdp, _) = fake_page(&p, "");
        let c = ask(&state, &cdp, "click", json!({"ref": "e1"})).await.unwrap();
        for text in [c.target.unwrap(), c.title.unwrap()] {
            assert!(text.chars().count() <= 300, "{}", text.chars().count());
            assert!(!text.chars().any(|c| c.is_control() || crate::board_mcp::is_bidi(c) || crate::board_mcp::is_invisible(c)), "{text:?}");
        }
        assert_eq!(shown(&"a".repeat(1000)).chars().count(), 300);
        assert_eq!(shown("a\u{202e}b\u{200d}c\td\n e"), "abc d e");
    }

    #[tokio::test(start_paused = true)]
    async fn a_browser_that_does_not_answer_gives_no_context() {
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        let (cdp, _) = fake_page(&page("L1"), "Page.getFrameTree");
        let c = ask(&state, &cdp, "click", json!({"ref": "e1"})).await.unwrap();
        assert_eq!((c.url, c.title, c.target, c.binding), (None, None, None, None));
    }

    #[tokio::test]
    async fn the_event_and_the_audit_page_carry_no_query_or_fragment_where_they_are_kept() {
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        let (cdp, _) = fake_page(&page("L1"), "");
        let c = ask(&state, &cdp, "click", json!({"ref": "e1"})).await.unwrap();
        // the box shows the address whole
        assert_eq!(c.event(), json!({"url": "https://shop.example/cart?token=abc#top", "title": "Cart", "target": "button \"Go\""}));
        // what is kept (the audit log) does not
        assert_eq!(c.kept(), Some(("https://shop.example/cart".to_string(), Some("button \"Go\"".to_string()))));
        assert_eq!(strip_query("https://a.example/p?q=1#f"), "https://a.example/p");
        assert_eq!(strip_query("https://a.example/p#f?x"), "https://a.example/p");
        assert_eq!(strip_query("https://a.example"), "https://a.example");
        // no page, nothing kept; navigate shows where it goes
        let c = approval_context(&BrowserState::default(), None, "chat", "navigate", &json!({"url": "example.com"})).await.unwrap();
        assert_eq!(c.event(), json!({"opens": {"url": "https://example.com", "host": "example.com"}}));
        assert_eq!(c.kept(), None);
    }

    // The grant: it holds for the document it was given for, and for the node behind a ref.

    const CLICK_E1: &str = r#"{"ref": "e1"}"#;

    fn bound(loader: &str, node: Option<i64>) -> Approval {
        Approval::Bound(Binding { loader_id: loader.into(), node })
    }

    fn clicked(seen: &Seen) -> bool {
        methods(seen).iter().any(|m| m.starts_with("Input.dispatch"))
    }

    #[tokio::test]
    async fn an_approval_holds_for_the_same_document() {
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        let (cdp, seen) = fake_page(&page("L1"), "");
        let args: Value = serde_json::from_str(CLICK_E1).unwrap();
        run_tool_on(&state, &cdp, "chat", "click", &args, &bound("L1", Some(7))).await.unwrap();
        assert!(clicked(&seen));
        // the tools with no element: the document is enough
        for (tool, args) in [("scroll", json!({"dy": 5})), ("key", json!({"keys": "Enter"})), ("back", json!({}))] {
            run_tool_on(&state, &cdp, "chat", tool, &args, &bound("L1", None)).await.unwrap();
        }
        run_tool_on(&state, &cdp, "chat", "type", &json!({"text": "hi"}), &bound("L1", None)).await.unwrap();
        assert!(methods(&seen).contains(&"Input.insertText".to_string()));
        assert!(methods(&seen).contains(&"Page.navigateToHistoryEntry".to_string()));
    }

    #[tokio::test]
    async fn an_approval_is_refused_on_another_document_and_nothing_is_sent_to_the_page() {
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        let (cdp, seen) = fake_page(&page("L2"), "");
        let cases = [("click", json!({"ref": "e1"})), ("click", json!({"x": 5, "y": 5})), ("type", json!({"text": "hi"})), ("type", json!({"ref": "e1", "text": "hi"})), ("key", json!({"keys": "a"})), ("scroll", json!({"dy": 1})), ("back", json!({}))];
        for (tool, args) in cases {
            let err = run_tool_on(&state, &cdp, "chat", tool, &args, &bound("L1", args["ref"].is_string().then_some(7))).await.err();
            assert_eq!(err.as_deref(), Some(CHANGED), "{tool} {args}");
        }
        let sent = methods(&seen);
        assert!(!clicked(&seen) && !sent.contains(&"DOM.focus".to_string()) && !sent.contains(&"Page.navigateToHistoryEntry".to_string()), "{sent:?}");
    }

    #[tokio::test]
    async fn an_approval_is_refused_when_another_node_is_behind_the_ref() {
        // the approval was for node 7; a new snapshot gave e1 to node 9
        let state = tab_state(&[("e1", 9, "button", "Delete")]);
        let (cdp, seen) = fake_page(&page("L1"), "");
        for (tool, args) in [("click", json!({"ref": "e1"})), ("type", json!({"ref": "e1", "text": "x"}))] {
            let err = run_tool_on(&state, &cdp, "chat", tool, &args, &bound("L1", Some(7))).await.err();
            assert_eq!(err.as_deref(), Some(CHANGED), "{tool}");
        }
        let sent = methods(&seen);
        assert!(!clicked(&seen) && !sent.contains(&"DOM.focus".to_string()), "{sent:?}");
        // the refs were dropped (the document moved on): not the node either
        let state = tab_state(&[]);
        let err = run_tool_on(&state, &cdp, "chat", "click", &json!({"ref": "e1"}), &bound("L1", Some(7))).await.err();
        assert_eq!(err.as_deref(), Some(CHANGED));
    }

    #[tokio::test]
    async fn navigate_is_not_bound_to_a_document() {
        let state = tab_state(&[]);
        let (cdp, seen) = fake_page(&page("L2"), "");
        run_tool_on(&state, &cdp, "chat", "navigate", &json!({"url": "example.com"}), &bound("L1", None)).await.unwrap();
        run_tool_on(&state, &cdp, "chat", "navigate", &json!({"url": "example.com"}), &Approval::NoPage).await.unwrap();
        assert_eq!(methods(&seen).iter().filter(|m| *m == "Page.navigate").count(), 2);
    }

    #[tokio::test]
    async fn an_approval_given_without_a_page_runs_only_navigate() {
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        let (cdp, seen) = fake_page(&page("L1"), "");
        for (tool, args) in [("click", json!({"ref": "e1"})), ("click", json!({"x": 5, "y": 5})), ("type", json!({"text": "x"})), ("key", json!({"keys": "a"})), ("scroll", json!({})), ("back", json!({}))] {
            let err = run_tool_on(&state, &cdp, "chat", tool, &args, &Approval::NoPage).await.err();
            assert_eq!(err.as_deref(), Some(CHANGED), "{tool}");
        }
        assert!(seen.lock().unwrap().is_empty(), "nothing reached the browser");
    }

    #[tokio::test]
    async fn the_page_is_checked_again_right_before_the_first_input() {
        // the page moves on while the tool is at work, after the first check passed
        for (tool, args, at) in [
            ("click", json!({"ref": "e1"}), "DOM.getBoxModel"),
            ("click", json!({"x": 5, "y": 5}), "Page.getLayoutMetrics"),
            ("type", json!({"ref": "e1", "text": "x"}), "DOM.describeNode"),
            ("type", json!({"text": "x"}), "Page.createIsolatedWorld"),
            ("key", json!({"keys": "a"}), "Page.createIsolatedWorld"),
            ("scroll", json!({"dy": 1}), "Page.getLayoutMetrics"),
            ("back", json!({}), "Page.getNavigationHistory"),
        ] {
            let state = tab_state(&[("e1", 7, "button", "Go")]);
            let p = page("L1");
            p.lock().unwrap().switch = Some((at, "L2".into()));
            let (cdp, seen) = fake_page(&p, "");
            let node = args["ref"].is_string().then_some(7);
            let result = run_tool_on(&state, &cdp, "chat", tool, &args, &bound("L1", node)).await;
            let sent = methods(&seen);
            assert_eq!(result.err().as_deref(), Some(CHANGED), "{tool} {args}");
            assert!(!clicked(&seen) && !sent.contains(&"DOM.focus".to_string()) && !sent.contains(&"Page.navigateToHistoryEntry".to_string()), "{tool}: {sent:?}");
        }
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

    type Log = std::sync::Arc<std::sync::Mutex<Vec<(String, String, String)>>>;

    /// Serves on 127.0.0.1: `/` (a link that opens `/b` in a new window), `/x` (a link to
    /// `/b` on `localhost`), `/c` (sets a strict cookie) and `/b`. Returns the port and a log
    /// of (path, cookie header, sec-fetch-site header) per request.
    async fn serve() -> (u16, Log) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = Log::default();
        let shared = log.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let log = shared.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let header = |name: &str| request.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix(&format!("{name}:")).map(|v| v.trim().to_string())).unwrap_or_default();
                    log.lock().unwrap().push((path.clone(), header("cookie"), header("sec-fetch-site")));
                    let (body, extra) = match path.as_str() {
                        "/b" => ("<title>B</title>second page".to_string(), ""),
                        "/c" => ("<title>C</title>cookie".to_string(), "Set-Cookie: s=1; SameSite=Strict; Path=/\r\n"),
                        "/r" => ("<title>R</title><script>location.replace('/b')</script>".to_string(), ""),
                        "/x" => (format!("<title>X</title><a href=\"http://localhost:{port}/b\" target=\"_blank\">cross</a>"), ""),
                        _ => ("<title>A</title><a href=\"/b\" target=\"_blank\">go</a>".to_string(), ""),
                    };
                    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = sock.write_all(reply.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (port, log)
    }

    const PAGE: &str = r#"<title>start</title>
<button id="btn" onclick="document.title='clicked'">Go</button>
<div id="dv" tabindex="-1">plain</div>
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
            match run_tool_on(self.state, &self.cdp, "chat", name, &args, &Approval::NotNeeded).await? {
                Output::Text(t) => Ok(t),
                Output::Image { png_base64 } => Ok(format!("image:{}", png_base64.len())),
            }
        }

        /// Runs a script in the page itself (not the agent's own tools).
        async fn eval(&self, expression: &str) -> Value {
            let r = self.cdp.call("Runtime.evaluate", json!({"expression": expression, "returnByValue": true, "userGesture": true}), Some(&self.session)).await.unwrap();
            r["result"]["value"].clone()
        }

        /// The title and address of our tab, from the browser.
        async fn title_and_url(&self) -> (String, String) {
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
            let ctx = Ctx { state: self.state, cdp: &self.cdp, chat: "chat", target: String::new(), session: self.session.clone(), bound: None, ref_name: None };
            ctx.wait_for(rx, |ev| ev.method == "Page.loadEventFired", Duration::from_secs(10)).await;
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

    async fn boot() -> (BrowserState, Cleanup, Cdp, String) {
        let installed = browser::find_browser(&dirs::home_dir().unwrap(), |p| p.exists()).expect("no browser installed");
        let profile = std::env::temp_dir().join(format!("openterm-browser-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&profile).unwrap();
        let state = BrowserState::default();
        let mut cleanup = Cleanup { child: None, profile: profile.clone() };
        let cdp = browser::restart(&state, &installed, &profile).await.unwrap();
        cleanup.child = state.take_child();
        let (cdp, session) = browser::tab_on(&state, cdp, "chat").await.unwrap();
        (state, cleanup, cdp, session)
    }

    /// A page link to another site opens in the tab as a cross-site navigation: no cookie
    /// of the strict kind goes along, and the request says it came from another site.
    #[tokio::test]
    #[ignore]
    async fn real_popup_keeps_site_separation() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let (port, log) = serve().await;
        page.tool("navigate", json!({"url": format!("localhost:{port}/c")})).await.unwrap();
        page.tool("navigate", json!({"url": format!("127.0.0.1:{port}/x")})).await.unwrap();
        let link = page.ref_of("link \"cross\"").await;
        page.tool("click", json!({"ref": link})).await.unwrap();
        let mut landed = false;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if page.title_and_url().await.0 == "B" && page.popups().await == 0 {
                landed = true;
                break;
            }
        }
        assert!(landed, "the link did not land in the tab");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let seen: Vec<_> = log.lock().unwrap().iter().filter(|r| r.0 == "/b").cloned().collect();
        assert!(!seen.is_empty());
        for (_, cookie, site) in seen {
            assert!(!cookie.contains("s=1"), "a strict cookie was sent: {cookie}");
            assert_eq!(site, "cross-site");
        }
    }

    /// Needs an installed browser. Uses a temp profile and kills only what it starts.
    #[tokio::test]
    #[ignore]
    async fn real_click_and_type() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };

        // Click by ref changes the title; the snapshot lists names and roles only.
        page.open_page(PAGE).await;
        let snap = page.tool("snapshot", json!({})).await.unwrap();
        assert!(snap.starts_with("url: \"data:text/html"), "{snap}");
        assert!(snap.contains("button \"Go\"") && snap.contains("textbox \"Secret\""), "{snap}");
        assert!(snap.contains(FRAMES_NOTE), "{snap}");
        let go = page.ref_of("button \"Go\"").await;
        let after = page.tool("click", json!({"ref": go})).await.unwrap();
        assert!(after.ends_with("\ntitle: \"clicked\""), "{after}");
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

        // Text goes where the selection is, not where the focus is: a password field that lost the
        // focus must not take text, whatever the guard sees as focused.
        let no_field = Some("No text field has the focus.");
        page.eval("document.getElementById('pw').focus(); document.getElementById('pw').blur()").await;
        assert_eq!(page.tool("type", json!({"text": "pw"})).await.err().as_deref(), no_field);
        page.eval("document.getElementById('pw').focus(); document.getElementById('btn').focus()").await;
        assert_eq!(page.tool("type", json!({"text": "pw"})).await.err().as_deref(), no_field);
        page.eval("document.getElementById('pw').focus(); document.getElementById('dv').focus()").await;
        assert_eq!(page.tool("type", json!({"text": "pw"})).await.err().as_deref(), no_field);
        page.eval("const d = document.getElementById('same').contentDocument; d.querySelector('input').focus(); document.getElementById('txt').focus(); document.getElementById('same').contentWindow.focus()").await;
        assert_eq!(page.tool("type", json!({"text": "pw"})).await.err().as_deref(), no_field);
        let btn = page.ref_of("button \"Go\"").await;
        assert_eq!(page.tool("type", json!({"ref": btn, "text": "pw"})).await.err().as_deref(), no_field);
        assert_eq!(page.eval("document.getElementById('pw').value + document.getElementById('same').contentDocument.querySelector('input').value").await, json!(""));

        // Editing hosts: the selection decides where text goes, and focus inside an editor does
        // not move it.
        page.open_page(r##"<title>e</title><div id="ed" contenteditable><p id="k" tabindex="0">p</p><a id="l" href="#" tabindex="0">lnk</a><button id="b">bt</button><span id="s" contenteditable="true" tabindex="0">s</span></div>
<div id="plain" contenteditable>x</div><input id="pw" type="password" aria-label="Secret"><input id="ro" readonly value="r"><button id="out">out</button>"##).await;
        for inner in ["k", "l", "b", "s"] {
            page.eval(&format!("document.getElementById('pw').focus(); document.getElementById('{inner}').focus()")).await;
            assert_eq!(page.tool("type", json!({"text": "pw"})).await.err().as_deref(), no_field, "{inner}");
        }
        let link = page.ref_of("link \"lnk\"").await;
        page.eval("document.getElementById('pw').focus()").await;
        assert_eq!(page.tool("type", json!({"ref": link, "text": "pw"})).await.err().as_deref(), no_field);
        let button = page.ref_of("button \"bt\"").await;
        assert_eq!(page.tool("type", json!({"ref": button, "text": "pw"})).await.err().as_deref(), no_field);
        page.eval("document.designMode = 'on'; document.getElementById('pw').focus(); document.getElementById('pw').blur()").await;
        assert_eq!(page.tool("type", json!({"text": "pw"})).await.err().as_deref(), no_field);
        page.eval("document.designMode = 'off'; document.body.contentEditable = true; document.getElementById('pw').focus(); document.getElementById('pw').blur()").await;
        assert_eq!(page.tool("type", json!({"text": "pw"})).await.err().as_deref(), no_field);
        page.eval("document.body.contentEditable = false; document.getElementById('ro').focus()").await;
        assert_eq!(page.tool("type", json!({"text": "pw"})).await.err().as_deref(), no_field);
        assert_eq!(page.eval("document.getElementById('pw').value").await, json!(""));
        // A plain editor still takes text.
        page.eval("document.getElementById('plain').focus()").await;
        page.tool("type", json!({"text": "ok"})).await.unwrap();
        assert_eq!(page.eval("document.getElementById('plain').textContent.includes('ok')").await, json!(true));
        // An editor that holds the password field: the caret in the field is reported on the editor.
        page.open_page(r##"<title>e2</title><div id="k" tabindex="0">a<input id="pw" type="password"></div>"##).await;
        page.eval("document.getElementById('pw').focus(); document.getElementById('k').focus(); document.getElementById('k').contentEditable = 'true'").await;
        assert_eq!(page.tool("type", json!({"text": "pw"})).await.err().as_deref(), no_field);
        assert_eq!(page.eval("document.getElementById('pw').value").await, json!(""));
        page.open_page(r##"<title>e3</title><div contenteditable><form id="k" tabindex="0">a<input id="pw" type="password"><input name="parentElement" contenteditable="false"></form></div>"##).await;
        page.eval("document.getElementById('pw').focus(); document.getElementById('k').focus()").await;
        assert_eq!(page.tool("type", json!({"text": "pw"})).await.err().as_deref(), no_field);
        assert_eq!(page.eval("document.getElementById('pw').value").await, json!(""));
        // The same around fields in shadow roots, also closed ones that no script can see, and for keys.
        for (name, inner) in [("light", "a<input id=pw type=password>"), ("open", "a<span id=x></span>"), ("closed", "a<span id=x></span>"), ("closed", "<b><span id=x></span></b>")] {
            let script = if name == "light" { "window.pw = document.getElementById('pw')".to_string() } else { format!("const r = document.getElementById('x').attachShadow({{mode:'{name}'}}); r.innerHTML = '<input id=pw type=password>'; window.pw = r.getElementById('pw')") };
            page.open_page(&format!("<title>e5</title><div id=k tabindex=0>{inner}</div><script>{script}</script>")).await;
            page.eval("pw.focus(); document.getElementById('k').focus(); document.getElementById('k').contentEditable = 'true'").await;
            let typed = page.tool("type", json!({"text": "pw"})).await.err();
            let pressed = page.tool("key", json!({"keys": "a"})).await.err();
            assert_eq!(page.eval("pw.value").await, json!(""), "{name} {inner}");
            assert_eq!((typed.as_deref(), pressed.as_deref()), (no_field, no_field), "{name} {inner}");
        }
        // Select-all and empty editors take text, and a button takes keys after a password field.
        for inner in ["x<b>y</b>", "", "<p><br></p>"] {
            page.open_page(&format!("<title>e6</title><div id=k contenteditable>{inner}</div>")).await;
            page.eval("document.getElementById('k').focus(); getSelection().selectAllChildren(document.getElementById('k'))").await;
            page.tool("type", json!({"text": "ok"})).await.unwrap();
            page.tool("key", json!({"keys": "a"})).await.unwrap();
            assert_eq!(page.eval("document.getElementById('k').textContent").await, json!("oka"), "{inner}");
        }
        page.open_page("<title>e7</title><input id=pw type=password><button id=b onclick=\"document.title='pressed'\">b</button>").await;
        page.eval("document.getElementById('pw').focus(); document.getElementById('b').focus()").await;
        page.tool("key", json!({"keys": "Space"})).await.unwrap();
        assert_eq!(page.eval("document.title").await, json!("pressed"));
        // An editor inside an open shadow root takes text.
        page.open_page(r##"<title>e4</title><div id="h"></div><script>document.getElementById('h').attachShadow({mode:'open'}).innerHTML = '<div id="e" contenteditable>x</div>';</script>"##).await;
        page.eval("document.getElementById('h').shadowRoot.getElementById('e').focus()").await;
        page.tool("type", json!({"text": "ok"})).await.unwrap();
        assert_eq!(page.eval("document.getElementById('h').shadowRoot.getElementById('e').textContent.includes('ok')").await, json!(true));
        page.open_page(PAGE).await;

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
        let (port, _log) = serve().await;
        let first = page.tool("navigate", json!({"url": format!("localhost:{port}")})).await.unwrap();
        assert_eq!(first, format!("url: \"http://localhost:{port}/\"\ntitle: \"A\""));
        // A page that redirects by script before its own load does not stall the call.
        let started = std::time::Instant::now();
        let redirected = page.tool("navigate", json!({"url": format!("localhost:{port}/r")})).await.unwrap();
        assert!(redirected.ends_with("title: \"B\""), "{redirected}");
        assert!(started.elapsed() < Duration::from_secs(8), "took {:?}", started.elapsed());
        page.tool("navigate", json!({"url": format!("localhost:{port}")})).await.unwrap();
        // A ref does not survive a navigation, whatever element it would now point at.
        let stale = page.ref_of("link \"go\"").await;
        page.tool("navigate", json!({"url": format!("localhost:{port}/b")})).await.unwrap();
        assert_eq!(page.tool("click", json!({"ref": stale})).await.err(), Some(unknown_ref(&stale)));
        page.tool("navigate", json!({"url": format!("localhost:{port}")})).await.unwrap();
        let scrolled = page.tool("scroll", json!({"dy": 100})).await.unwrap();
        assert!(scrolled.starts_with("Scrolled."), "{scrolled}");

        // A link that opens a new window loads in the same tab, and the new window goes.
        let link = page.ref_of("link \"go\"").await;
        page.tool("click", json!({"ref": link})).await.unwrap();
        let mut landed = false;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if page.title_and_url().await.0 == "B" && page.popups().await == 0 {
                landed = true;
                break;
            }
        }
        assert!(landed, "the link did not land in the tab");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(page.popups().await, 0);
        let back = page.tool("back", json!({})).await.unwrap();
        assert!(back.ends_with("title: \"A\""), "{back}");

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

    // ----- Real browser: approvals -----

    const COUNTER_PAGE: &str = r#"<title>A</title><button id="b" onclick="window.clicks = (window.clicks || 0) + 1">Go</button><input id="t" aria-label="Name">"#;

    /// Runs one tool with the approval the user's yes would have given.
    async fn approved(page: &Real<'_>, name: &str, args: Value, approval: &Approval) -> Result<Output, String> {
        run_tool_on(page.state, &page.cdp, "chat", name, &args, approval).await
    }

    /// The binding the box would have been shown for.
    async fn bound_for(page: &Real<'_>, tool: &str, args: Value) -> Approval {
        let ctx = approval_context(page.state, Some(&page.cdp), "chat", tool, &args).await.unwrap();
        Approval::Bound(ctx.binding.expect("a page to bind to"))
    }

    #[tokio::test]
    #[ignore]
    async fn real_the_context_names_the_page_and_the_element() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        page.open_page(COUNTER_PAGE).await;
        let go = page.ref_of("button \"Go\"").await;
        let c = approval_context(&state, Some(&cdp), "chat", "click", &json!({"ref": go})).await.unwrap();
        assert_eq!((c.title.as_deref(), c.target.as_deref()), (Some("A"), Some("button \"Go\"")));
        assert!(c.url.as_deref().is_some_and(|u| u.starts_with("data:text/html")), "{:?}", c.url);
        let at = page.eval("(() => { const r = document.getElementById('b').getBoundingClientRect(); return [r.left + 5, r.top + 5]; })()").await;
        let c = approval_context(&state, Some(&cdp), "chat", "click", &json!({"x": at[0], "y": at[1]})).await.unwrap();
        assert_eq!(c.target.as_deref(), Some("button \"Go\""));
        // text and keys go to the focused element
        page.eval("document.getElementById('t').focus()").await;
        for (tool, args) in [("type", json!({"text": "x"})), ("key", json!({"keys": "a"}))] {
            let c = approval_context(&state, Some(&cdp), "chat", tool, &args).await.unwrap();
            assert_eq!(c.target.as_deref(), Some("textbox \"Name\""), "{tool}");
        }
        // nothing about the page is learned without a tab, and no tab is made for it
        let none = BrowserState::default();
        let c = approval_context(&none, Some(&cdp), "other", "scroll", &json!({"dy": 1})).await.unwrap();
        assert_eq!((c.url, c.binding), (None, None));
        assert!(none.tab_ids("other").is_none());
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_click_approved_on_one_page_is_refused_on_another_and_nothing_is_clicked() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        page.open_page(COUNTER_PAGE).await;
        let go = page.ref_of("button \"Go\"").await;
        let approval = bound_for(&page, "click", json!({"ref": go})).await;
        // the agent goes elsewhere, to a page with the same button in the same place
        page.open_page(&COUNTER_PAGE.replace("<title>A</title>", "<title>B</title>")).await;
        assert_eq!(approved(&page, "click", json!({"ref": go}), &approval).await.err().as_deref(), Some(CHANGED));
        let at = page.eval("(() => { const r = document.getElementById('b').getBoundingClientRect(); return [r.left + 5, r.top + 5]; })()").await;
        let by_point = bound_for(&page, "click", json!({"x": at[0], "y": at[1]})).await;
        page.open_page(COUNTER_PAGE).await;
        assert_eq!(approved(&page, "click", json!({"x": at[0], "y": at[1]}), &by_point).await.err().as_deref(), Some(CHANGED));
        assert_eq!(page.eval("window.clicks || 0").await, json!(0));
        // the same page, reloaded, is another document too
        let approval = bound_for(&page, "scroll", json!({"dy": 1})).await;
        page.eval("window.marker = 1; 0").await;
        cdp.call("Page.reload", json!({}), Some(&page.session)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(page.eval("window.marker || 0").await, json!(0), "the page did not reload");
        assert_eq!(approved(&page, "scroll", json!({"dy": 1}), &approval).await.err().as_deref(), Some(CHANGED));
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_move_inside_the_document_keeps_the_approval() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        page.open_page(COUNTER_PAGE).await;
        let go = page.ref_of("button \"Go\"").await;
        let approval = bound_for(&page, "click", json!({"ref": go})).await;
        // a single-page app moves to another address in the same document
        page.eval("history.pushState({}, '', '#next'); location.hash = 'more'; 0").await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        approved(&page, "click", json!({"ref": go}), &approval).await.unwrap();
        assert_eq!(page.eval("window.clicks || 0").await, json!(1));
    }

    #[tokio::test]
    #[ignore]
    async fn real_another_node_behind_the_same_ref_is_refused() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let two = r#"<title>T</title><button id="one" onclick="window.hit = 'one'">One</button><button id="two" onclick="window.hit = 'two'">Two</button>"#;
        page.open_page(two).await;
        let first = page.ref_of("button \"One\"").await;
        assert_eq!(first, "e1");
        let approval = bound_for(&page, "click", json!({"ref": first})).await;
        // the page puts the other button first; the agent's next snapshot gives e1 to it
        page.eval("document.body.insertBefore(document.getElementById('two'), document.getElementById('one')); 0").await;
        assert_eq!(page.ref_of("button \"Two\"").await, "e1");
        assert_eq!(approved(&page, "click", json!({"ref": "e1"}), &approval).await.err().as_deref(), Some(CHANGED));
        assert_eq!(page.eval("window.hit || null").await, json!(null));
    }
}
