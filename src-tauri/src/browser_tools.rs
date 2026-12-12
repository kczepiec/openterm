//! The browser actions an AI agent can take: navigate, read the page, click, type, press
//! keys, scroll and go back. Page content is data: it is shown to the agent but never
//! mixed with instructions of ours, and agents never type into password fields.

use crate::browser::{self, BrowserState, Control, RefInfo};
use crate::browser_dialog::{Down, End, Ended, Untold, Waits};
use crate::browser_focus::Acting;
use crate::cdp::Cdp;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tokio::sync::broadcast;

pub const TOOL_MAX_CHARS: usize = 20_000;

pub const TAKEN_OVER: &str = "The user has taken over the browser. Wait for them or call browser_handoff.";
const PASSWORD: &str = "This is a password field. Call browser_handoff so the user types it.";
/// What an agent reads when the page is not the one the user approved an action for.
pub const COVERED: &str = "Something covers this element. Call browser_snapshot and look again.";
pub const FOCUS_MOVED: &str = "The focus is not on the element the user approved. Call browser_snapshot and ask again.";
const HIT_FAILED: &str = "Could not check what is at this point, so nothing was clicked.";
pub const CHANGED: &str = "The page changed after the user approved this. Call browser_snapshot and ask again.";
/// How long a page has to act on the answer to its dialog before a call that waited for it goes on.
const AFTER_ANSWER: Duration = Duration::from_millis(400);
/// Goes with the refusal of a call that waited for a dialog's answer and has no approval by then.
const LAPSED: &str = "It waited for the answer to a page's dialog, and an approval lasts for a minute only. Call browser_snapshot and ask again.";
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
    /// `note` is a line of ours that goes with the picture.
    Image { png_base64: String, note: Option<String> },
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

/// Accepts a web address and returns it as the browser will read it: parsed, with its host in
/// ASCII (punycode for a non-ASCII name) and no default port. http and https stay, a bare host
/// gets https (http for the local machine); every other scheme is refused. A backslash is refused:
/// the browser reads it as a slash, so `evil.example\@google.com` opens evil.example.
pub fn check_url(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("Give a web address to open.".into());
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("The address contains spaces or control characters.".into());
    }
    if s.contains('\\') {
        return Err("The address contains a backslash.".into());
    }
    let bare = match s.split_once(':') {
        Some((scheme, rest)) if is_scheme(scheme) && rest.starts_with("//") => false,
        // `localhost:3000` and `example.com:8443/a` have a colon but no scheme.
        Some((scheme, rest)) if is_scheme(scheme) && !starts_with_port(rest) => {
            return Err(format!("Only http and https addresses can be opened, not {}.", scheme.to_ascii_lowercase()));
        }
        _ => true,
    };
    // A bare local address is plain http, decided before the port is read: `localhost:443` is
    // port 443 of http, not the default port of https.
    let local = |scheme: &str| tauri::Url::parse(&format!("{scheme}://{s}")).ok().is_some_and(|u| matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")));
    let full = if !bare { s.to_string() } else if local("http") { format!("http://{s}") } else { format!("https://{s}") };
    let (scheme, after) = full.split_once("://").unwrap_or(("", ""));
    if !bare && !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(format!("Only http and https addresses can be opened, not {}.", scheme.to_ascii_lowercase()));
    }
    let authority = after.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.starts_with('@') {
        return Err("The address has no host.".into());
    }
    let url = tauri::Url::parse(&full).map_err(|_| "The address is not a valid web address.".to_string())?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(format!("Only http and https addresses can be opened, not {}.", url.scheme()));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("The address has no host.".into());
    }
    Ok(url.to_string())
}

/// `check_url` for an address the agent gives: also refuses a user name or password in it, which
/// only serve to make an address read as another host.
pub fn check_agent_url(raw: &str) -> Result<String, String> {
    let url = check_url(raw)?;
    let parsed = tauri::Url::parse(&url).map_err(|_| "The address is not a valid web address.".to_string())?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Addresses with a user name or password are not opened.".into());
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

/// The corners of a box as the browser gives them, as numbers.
fn quad_of(v: &Value) -> Vec<f64> {
    v.as_array().map(|a| a.iter().filter_map(|n| n.as_f64()).collect()).unwrap_or_default()
}

/// Whether a point is inside a box of four corners, which can be turned or skewed.
fn quad_has(quad: &[f64], x: f64, y: f64) -> bool {
    if quad.len() != 8 {
        return false;
    }
    let side = |i: usize| {
        let (ax, ay, bx, by) = (quad[i * 2], quad[i * 2 + 1], quad[(i * 2 + 2) % 8], quad[(i * 2 + 3) % 8]);
        (bx - ax) * (y - ay) - (by - ay) * (x - ax)
    };
    (0..4).all(|i| side(i) >= 0.0) || (0..4).all(|i| side(i) <= 0.0)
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
    /// The element: the node behind a ref, or the one found at a point or at the focus when the
    /// user was asked.
    pub node: Option<i64>,
    /// A ref's role and name as read when the user was asked, with whitespace collapsed.
    pub label: Option<String>,
    /// For a click at a point: the control the click presses (the element itself when nothing
    /// around it is interactive), as its node and its role and name. This is what the box named.
    pub control: Option<(i64, String)>,
}

impl Binding {
    /// Whether the page now (this document, and for a call with a ref the node behind it) is the
    /// page approved. `node` is None for a call with no ref.
    pub fn holds(&self, loader: &str, node: Option<i64>) -> bool {
        !self.loader_id.is_empty() && self.loader_id == loader && node.map_or(true, |n| self.node == Some(n))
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
    /// The host of the page, with its port, parsed from the whole address.
    pub host: Option<String>,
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
        for (key, text) in [("url", &self.url), ("host", &self.host), ("title", &self.title), ("target", &self.target)] {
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

/// An address without its query and fragment (they can carry tokens) and its user info.
pub fn strip_query(url: &str) -> String {
    let cut = url.split(['?', '#']).next().unwrap_or("");
    let (scheme, rest) = match cut.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), cut),
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    format!("{scheme}{}{path}", authority.rsplit('@').next().unwrap_or(""))
}

/// The address an agent gave `browser_navigate`, as the chat and the audit log keep it: without
/// query, fragment and user info. One that does not parse is not kept at all.
pub fn stored_address(raw: &str) -> String {
    const NONE: &str = "[address]";
    let s = raw.trim();
    if s.is_empty() || s.contains('\\') || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return NONE.into();
    }
    let probe = if s.contains("://") { s.to_string() } else { format!("https://{s}") };
    if tauri::Url::parse(&probe).is_err() {
        return NONE.into();
    }
    strip_query(s)
}

/// Page text for a person to read: on one line, without control, direction or invisible
/// characters, and at most `SHOWN_MAX` characters; a cut is marked.
pub(crate) fn shown(text: &str) -> String {
    cut_shown(&clean(text), SHOWN_MAX)
}

fn clean(text: &str) -> String {
    let hidden = |c: &char| crate::board_mcp::is_bidi(*c) || (crate::board_mcp::is_invisible(*c) && !matches!(c, '\u{2028}' | '\u{2029}'));
    let spaced: String = text.chars().filter(|c| !hidden(c)).map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c }).collect();
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cut_shown(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// An element as one line: `role "name"`, or the role or tag alone when it has no name. The
/// whole line is at most `SHOWN_MAX` characters: a long name is cut inside its quotes, marked, and
/// the closing quote stays.
fn element_label(label: &str, name: &str) -> String {
    let name = clean(name);
    if name.is_empty() {
        return cut_shown(label, SHOWN_MAX);
    }
    // what is left for the name after the label, a space and two quotes
    let room = SHOWN_MAX.saturating_sub(label.chars().count() + 3);
    let units: Vec<String> = name.chars().map(|c| if c == '"' || c == '\\' { format!("\\{c}") } else { c.to_string() }).collect();
    let mut body: String = units.concat();
    if body.chars().count() > room {
        body.clear();
        let mut used = 1; // the mark
        for unit in &units {
            if used + unit.chars().count() > room {
                break;
            }
            used += unit.chars().count();
            body.push_str(unit);
        }
        body.push('…');
    }
    format!("{label} \"{body}\"")
}

/// A page's own tag name is shown only when it is a tag of HTML: a page can name its own tags, and
/// text there would read as ours.
fn tag_label(tag: &str) -> String {
    const TAGS: &[&str] = &[
        "a", "abbr", "address", "article", "aside", "audio", "b", "blockquote", "body", "button", "canvas", "caption", "code", "details", "dialog", "div", "dl", "dt", "dd", "em", "embed", "fieldset", "figure", "footer", "form", "h1", "h2", "h3",
        "h4", "h5", "h6", "header", "hr", "i", "iframe", "img", "input", "label", "legend", "li", "main", "mark", "menu", "nav", "object", "ol", "optgroup", "option", "output", "p", "picture", "pre", "progress", "section", "select", "small", "span",
        "strong", "sub", "summary", "sup", "svg", "table", "tbody", "td", "textarea", "tfoot", "th", "thead", "time", "tr", "u", "ul", "video",
    ];
    if TAGS.contains(&tag) { tag.to_string() } else { "element".into() }
}

/// An accessibility role is shown only as plain words: letters and single spaces, and short.
fn role_label(role: &str) -> String {
    let plain = !role.is_empty() && role.chars().count() <= 30 && !role.starts_with(' ') && !role.ends_with(' ') && !role.contains("  ") && role.chars().all(|c| c.is_ascii_alphabetic() || c == ' ');
    if plain { role.to_string() } else { "element".into() }
}

/// The host (with its port, when it is not the default) of an address; empty when it has none.
pub(crate) fn host_of(url: &str) -> String {
    let Ok(u) = tauri::Url::parse(url) else { return String::new() };
    let host = u.host_str().unwrap_or("");
    match u.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

/// Keeps the tab awake while a call reads it or acts in it. A page that was resting gets a moment to
/// draw what it held back.
async fn awake(state: &BrowserState, cdp: &Cdp, chat: &str, session: &str) -> Acting {
    let (acting, woken) = Acting::begin(state.pane(), cdp, chat, session).await;
    if woken {
        tokio::time::sleep(SETTLE).await;
    }
    acting
}

/// What an approval box for one of the six actions needs, read before the user is asked and
/// without starting a browser or making a tab. `Err` is a reason to refuse before any box: the
/// user holds the browser, the ref is unknown, or the address cannot be opened. Without a tab, or
/// when the page does not answer within two seconds, there is no page context (and no binding).
pub async fn approval_context(state: &BrowserState, cdp: Option<&Cdp>, chat: &str, tool: &str, args: &Value) -> Result<Context, String> {
    if state.control(chat) == Control::User {
        return Err(TAKEN_OVER.into());
    }
    // A page that stands still at a dialog is not asked about: nothing can be done in it before the answer.
    once_answered(state, chat, || Ok(())).await?;
    let dialog = || state.tab_ids(chat).and_then(|(_, session)| state.pane().dialogs.waiting(&session)).map_or(Ok(()), |d| Err(waits_note(&d)));
    let info = match ref_arg(args)? {
        Some(r) => Some(state.ref_info(chat, r).ok_or_else(|| unknown_ref(r))?),
        None => None,
    };
    let mut out = Context::default();
    if tool == "navigate" {
        let url = check_agent_url(str_arg(args, "url")?)?;
        out.opens = Some(Opens { host: host_of(&url), url: shown(&url) });
    }
    let (Some(cdp), Some((target, session))) = (cdp, state.tab_ids(chat)) else { return Ok(out) };
    let _acting = awake(state, cdp, chat, &session).await;
    let ctx = Ctx { state, cdp, chat, target, session, bound: None, ref_name: None };
    if let Ok(Some(page)) = tokio::time::timeout(CONTEXT_WAIT, ctx.read_context(tool, args, info.as_ref())).await {
        out.url = Some(page.url);
        out.host = Some(page.host).filter(|h| !h.is_empty());
        out.title = Some(page.title);
        out.target = page.target;
        out.binding = Some(page.binding);
    }
    // The user may have taken over while the page was read.
    if state.control(chat) == Control::User {
        return Err(TAKEN_OVER.into());
    }
    dialog()?;
    Ok(out)
}

/// Finds the deepest focused element: through open shadow roots and same-origin frames.
/// `walk()` returns that element, or null when it cannot look further (a frame of another origin, a
/// custom element without a readable shadow root). `walk(true)` returns that custom element instead: the
/// user's own copy may read the document's selection there, the agent's typing may not go on. Runs in an
/// isolated world, so a page script cannot change what these DOM getters return.
pub(crate) const WALK: &str = r#"const walk = (custom) => {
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
      return custom ? el : null;
    } else {
      return el;
    }
  }
  return null;
};"#;

fn focus_walk() -> String {
    format!("(() => {{ {WALK} return walk(); }})()")
}

/// What the checks of a click share. All of it runs in an isolated world and reads through the
/// getters of the prototypes, as a page can shadow a property with a named element. Nodes can be
/// of another frame, so a kind is told by `nodeType` and not by `instanceof`.
///
/// `next(c)` is the parent in the flat tree, the way an event goes: the slot of slotted content,
/// the host of a shadow root, null for a document. `press(c)` says whether a click on `c` presses
/// it, `pressed(h)` is the control a click on a node presses: the nearest such element around it in
/// its document (for a label its control, which the click presses), else the element the node stands
/// for.
///
/// A script cannot see a closed shadow root, and takes what is slotted into one for a plain child of
/// the host. `learn_roots` gets those roots from the browser and keeps them in our world (`roots`), so the
/// walk goes through them as well.
const FLAT: &str = r#"const get = (proto, name) => Object.getOwnPropertyDescriptor(proto, name).get;
  const maybe = (f, c) => { try { return f.call(c); } catch (e) { return null; } };
  const parent = get(Node.prototype, 'parentNode');
  const host = get(ShadowRoot.prototype, 'host');
  const assigned = get(Element.prototype, 'assignedSlot');
  const assignedText = get(Text.prototype, 'assignedSlot');
  const labelled = get(HTMLLabelElement.prototype, 'control');
  // what we keep in our world: an own property, as a page can name an element like one
  const kept = (name) => (Object.getOwnPropertyDescriptor(globalThis, name) || {}).value;
  const ROOTS = 'openterm-roots';
  const NOTE = 'openterm-landed';
  const roots = kept(ROOTS) || new WeakMap();
  // the slot of a closed root a child of its host is shown in
  const hidden = (c) => {
    const root = (c.nodeType === 1 || c.nodeType === 3) && roots.get(parent.call(c));
    if (!root) return null;
    return [...DocumentFragment.prototype.querySelectorAll.call(root, 'slot')].find((s) => HTMLSlotElement.prototype.assignedNodes.call(s).includes(c));
  };
  const next = (c) => (c.nodeType === 1 ? assigned.call(c) : c.nodeType === 3 ? assignedText.call(c) : null) || hidden(c) || parent.call(c) || (c.nodeType === 11 ? maybe(host, c) : null);
  // a pseudo-element stands for the element it belongs to
  const real = (n) => (typeof CSSPseudoElement !== 'undefined' && n instanceof CSSPseudoElement ? n.element : n);
  const interactive = 'a[href],button,input,select,textarea,summary,iframe,[tabindex]:not([tabindex^="-"]),[contenteditable]:not([contenteditable=false]),[role=button],[role=link],[role=checkbox],[role=radio],[role=switch],[role=menuitem],[role=menuitemcheckbox],[role=menuitemradio],[role=tab],[role=option],[role=combobox],[role=textbox],[role=slider],[role=spinbutton],[role=treeitem],[onclick]';
  const press = (c) => c.nodeType === 1 && (Element.prototype.matches.call(c, interactive) || !!maybe(labelled, c));
  const element = (n) => {
    for (n = real(n); n && (n.nodeType !== 1 || n.localName === 'slot'); ) n = next(n);
    return n;
  };
  const pressed = (h) => {
    for (let c = real(h); c; c = next(c)) if (press(c)) return maybe(labelled, c) || c;
    return element(h);
  };
  const view = get(Document.prototype, 'defaultView');"#;

/// The elements around a node (`this`) that may have a closed shadow root we do not know: those a root
/// can be attached to, and where none is seen.
fn hosts_function() -> String {
    format!(
        r#"function() {{
  /*hosts*/
  {FLAT}
  const shadow = get(Element.prototype, 'shadowRoot');
  const can = (tag) => tag.includes('-') || ['article', 'aside', 'blockquote', 'body', 'div', 'footer', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'header', 'main', 'nav', 'p', 'section', 'span'].includes(tag);
  const found = [];
  for (let c = real(this); c; c = next(c)) if (c.nodeType === 1 && can(c.localName) && !shadow.call(c) && !roots.has(c)) found.push(c);
  return found;
}}"#
    )
}

/// Keeps a closed shadow root (`this`) for the walks in this world.
fn root_function() -> String {
    format!(
        r#"function() {{
  /*root*/
  {FLAT}
  if (!kept(ROOTS)) Object.defineProperty(globalThis, ROOTS, {{ value: roots }});
  roots.set(host.call(this), this);
}}"#
    )
}

/// The element a node (`this`) stands for: a text node is the element it is shown in (its parent,
/// or for slotted text the parent of its slot), a pseudo-element the element it belongs to.
fn element_function() -> String {
    format!("function() {{ /*element*/ {FLAT} return element(this); }}")
}

/// The control a click on a node (`this`) presses.
fn pressed_function() -> String {
    format!("function() {{ /*pressed*/ {FLAT} return pressed(this); }}")
}

/// Notes the control that the browser's own target of the next mouse move leads to, as the event
/// comes: the page can redraw it right after. `this` is the node found at the point. The target is
/// hidden from a window when it is in a closed shadow root, so the roots around the node listen too, the
/// innermost last. The page cannot see the note, it is in an isolated world. `landed_function` or
/// `UNWATCH` takes the listeners away again.
fn watch_function() -> String {
    format!(
        r#"function() {{
  /*watch*/
  {FLAT}
  if (kept(NOTE)) kept(NOTE).stop();
  const on = [view.call(get(Node.prototype, 'ownerDocument').call(real(this)) || this)];
  for (let c = real(this); c; c = next(c)) if (roots.has(c)) on.push(roots.get(c));
  const see = (e) => {{ if (e.isTrusted) note.control = pressed(Event.prototype.composedPath.call(e)[0]); }};
  const note = {{ control: null, stop: () => on.forEach((t) => EventTarget.prototype.removeEventListener.call(t, 'mousemove', see, true)) }};
  on.forEach((t) => EventTarget.prototype.addEventListener.call(t, 'mousemove', see, true));
  Object.defineProperty(globalThis, NOTE, {{ value: note, configurable: true }});
}}"#
    )
}

/// Whether the mouse move really went where the hit test says (`this` is the node it found now): both
/// lead to the same control. The hit test is a lookup of ours, and this is the browser's own answer,
/// so a lookup that is wrong clicks nothing. What is in a frame the window may not read is not seen;
/// there the hit test found the frame element.
fn landed_function() -> String {
    format!(
        r#"function() {{
  /*landed*/
  {FLAT}
  const note = kept(NOTE);
  if (!note) return false;
  note.stop();
  if (['iframe', 'frame', 'object', 'embed', 'fencedframe'].includes(this.localName)) return true;
  return !!note.control && note.control === pressed(this);
}}"#
    )
}

/// Takes the listeners of `watch_function` away when a click ends before `landed_function`.
const UNWATCH: &str = r#"function() {
  /*unwatch*/
  const note = (Object.getOwnPropertyDescriptor(globalThis, 'openterm-landed') || {}).value;
  if (note) note.stop();
}"#;

/// What a click reaches, for the approved element (`this`) and the node found at the point (`h`):
/// true when it is the element, or what is inside it with nothing interactive between (the click
/// would press the element and nothing else); the first interactive element between them when there
/// is one, as the click would press that; false for anything else, an overlay. A label and its
/// control press the same, so each may stand for the other. The walk also goes from a document to
/// its frame element.
fn hit_function() -> String {
    format!(
        r#"function(h) {{
  /*hit*/
  {FLAT}
  const frame = (d) => {{ try {{ return view.call(d).frameElement; }} catch (e) {{ return null; }} }};
  const out = (c) => next(c) || (c.nodeType === 9 ? frame(c) : null);
  // what is pressed on the way from `h` to `goal`, true for nothing, false when `goal` is not on it
  const between = (h, goal, own) => {{
    let first = null;
    for (let c = real(h); c; c = out(c)) {{
      if (c === goal) return first || true;
      if (!first && c !== own && press(c)) first = c;
    }}
    return false;
  }};
  const own = maybe(labelled, this);
  const direct = between(h, this, own);
  if (direct) return direct;
  if (own) return between(h, own, null);
  for (let c = real(h); c; c = out(c)) if (c.nodeType === 1 && maybe(labelled, c) === this) return between(h, c, null) === true;
  return false;
}}"#
    )
}

/// The frame a frame is in, from a frame tree.
fn parent_frame(tree: &Value, frame: &str) -> Option<String> {
    tree["childFrames"].as_array()?.iter().find_map(|c| if c["frame"]["id"] == frame { tree["frame"]["id"].as_str().map(str::to_string) } else { parent_frame(c, frame) })
}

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

/// The one check of the focus, the last round trip before text or a key goes (`this` is the
/// element the earlier look found). It walks the focus again and says "moved" when it is not that
/// element now, "elsewhere" when it is not the expected element (`expected`: that exact element
/// when `exact`, else it or inside it, through the flat tree), "moved" also when the caret of an
/// editor is not in the node it was in (`caretCheck`), and "password" when that element is a
/// password field now (read from its attributes as `is_password` does).
fn final_check() -> String {
    format!(
        r#"function(expected, exact, caretCheck, caretA, caretF) {{
  /*final*/
  const get = (proto, name) => Object.getOwnPropertyDescriptor(proto, name).get;
  const parent = get(Node.prototype, 'parentNode');
  const host = get(ShadowRoot.prototype, 'host');
  const assigned = get(Element.prototype, 'assignedSlot');
  const attr = (el, n) => Element.prototype.getAttribute.call(el, n);
  {WALK}
  const caretNode = {CARET_NODE};
  const now = walk();
  if (now !== this) return 'moved';
  let e = expected;
  for (let i = 0; e && e.nodeType !== 1 && i < 10000; i++) e = parent.call(e) || (e instanceof ShadowRoot ? host.call(e) : null);
  if (e) {{
    if (exact) {{
      if (now !== e) return 'elsewhere';
    }} else {{
      let inside = false;
      for (let c = now, i = 0; c && i < 10000; i++) {{
        if (c === e) {{ inside = true; break; }}
        c = (c.nodeType === 1 && assigned.call(c)) || parent.call(c) || (c instanceof ShadowRoot ? host.call(c) : null);
      }}
      if (!inside) return 'elsewhere';
    }}
  }}
  if (caretCheck && now.localName !== 'input' && now.localName !== 'textarea') {{
    if (caretNode.call(now, 'anchor') !== caretA || caretNode.call(now, 'focus') !== caretF) return 'moved';
  }}
  const type = attr(now, 'type');
  if (type !== null && type.trim().toLowerCase() === 'password') return 'password';
  for (const n of ['name', 'id']) {{
    const v = attr(now, n);
    if (v !== null && ['passw', 'pwd', 'passcode'].some((w) => v.toLowerCase().includes(w))) return 'password';
  }}
  const ac = attr(now, 'autocomplete');
  if (ac !== null && ac.split(/\s+/).some((t) => /^(current|new)-password$/i.test(t))) return 'password';
  return 'ok';
}}"#
    )
}

/// What a click is held to.
#[derive(Clone, Copy)]
enum Expect {
    /// The element found at the point when the user was asked, and the control it presses.
    Same(i64, Option<i64>),
    /// The element behind a ref.
    Ref(i64),
}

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
    /// The focus is not on the element the call is for (nor inside it), or cannot be told.
    Elsewhere,
}

/// What `read_context` found.
struct PageContext {
    url: String,
    host: String,
    title: String,
    target: Option<String>,
    binding: Binding,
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

    /// A button or key this call puts down (or the listener it sets), with what takes it back.
    fn down(&self, method: &'static str, up: Value) -> Down<'_> {
        Down::new(self.state.pane(), self.cdp, &self.session, method, up)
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

    /// The role and name of an element (`by` is `{"backendNodeId": n}` or `{"objectId": id}`) as
    /// the page says now: the line the box shows, and the same as plain text with its whitespace
    /// collapsed, to compare with later. A page's own tag is only named when it is an HTML tag.
    async fn describe_element(&self, by: Value) -> Option<(String, String)> {
        let mut params = by.clone();
        params["fetchRelatives"] = json!(false);
        let ax = self.call("Accessibility.getPartialAXTree", params).await.ok()?;
        let node = ax["nodes"].get(0);
        let role = node.and_then(|n| n["role"]["value"].as_str()).unwrap_or("");
        let name = clean(node.and_then(|n| n["name"]["value"].as_str()).unwrap_or(""));
        let label = if matches!(role, "" | "generic" | "none" | "ignored") { tag_label(&self.describe(by).await.ok()?.0) } else { role_label(role) };
        Some((element_label(&label, &name), format!("{role} {name}").trim().to_string()))
    }

    /// The node at a point of the viewport, and the frame it is in. `DOM.getNodeForLocation` takes
    /// coordinates of the document, so the scroll of the view is added. Asking and clicking, by ref
    /// or by point, all come here, so they cannot disagree about a point, in a frame or not.
    ///
    /// The browser gives the parent of a text it finds. For slotted text that is the host, which
    /// says nothing about the slot, so the host's own texts are looked at: the one whose boxes have
    /// the point is the node. The boxes come from the browser in coordinates of the viewport, also
    /// inside a frame that is padded, scaled or turned.
    async fn raw_node_at(&self, x: f64, y: f64) -> Result<(i64, String), String> {
        let m = self.call("Page.getLayoutMetrics", json!({})).await?;
        let (px, py) = (m["cssVisualViewport"]["pageX"].as_f64().unwrap_or(0.0), m["cssVisualViewport"]["pageY"].as_f64().unwrap_or(0.0));
        let at = self.call("DOM.getNodeForLocation", json!({"x": (x + px).floor() as i64, "y": (y + py).floor() as i64})).await?;
        let node = at["backendNodeId"].as_i64().ok_or("no node")?;
        let frame = at["frameId"].as_str().ok_or("no frame")?.to_string();
        let d = self.call("DOM.describeNode", json!({"backendNodeId": node, "depth": 1})).await?;
        if d["node"]["shadowRoots"].as_array().is_some_and(|r| r.iter().any(|r| r["shadowRootType"] != "user-agent")) {
            for child in d["node"]["children"].as_array().into_iter().flatten().filter(|c| c["nodeType"] == 3) {
                let Some(text) = child["backendNodeId"].as_i64() else { continue };
                // a text that is in no slot is not shown and has no boxes
                let Ok(q) = self.call("DOM.getContentQuads", json!({"backendNodeId": text})).await else { continue };
                if q["quads"].as_array().is_some_and(|quads| quads.iter().any(|q| quad_has(&quad_of(q), x, y))) {
                    return Ok((text, frame));
                }
            }
        }
        Ok((node, frame))
    }

    /// The node a function of this file returns when it is run on an element.
    async fn node_from(&self, object: &str, function: String) -> Result<i64, String> {
        let r = self.call("Runtime.callFunctionOn", json!({"objectId": object, "functionDeclaration": function, "returnByValue": false})).await?;
        let id = r["result"]["objectId"].as_str().ok_or("no element")?;
        let d = self.call("DOM.describeNode", json!({"objectId": id})).await?;
        d["node"]["backendNodeId"].as_i64().ok_or_else(|| "no element".to_string())
    }

    /// The element a node of the page stands for (see `element_function`).
    async fn element_of(&self, node: i64) -> Result<i64, String> {
        let tree = self.call("Page.getFrameTree", json!({})).await?;
        let world = self.world(tree["frameTree"]["frame"]["id"].as_str().ok_or("no frame")?).await?;
        let id = self.resolve(node, &world).await?;
        self.learn_roots(&id, &world).await?;
        self.node_from(&id, element_function()).await
    }

    /// What a click at a point of the viewport reaches: the element there, the control it presses, and
    /// the node as an object of its own frame's isolated world.
    async fn look(&self, x: f64, y: f64) -> Result<(i64, i64, String), String> {
        let (node, frame) = self.raw_node_at(x, y).await?;
        let world = self.world(&frame).await?;
        let id = self.resolve(node, &world).await?;
        self.learn_roots(&id, &world).await?;
        let element = self.node_from(&id, element_function()).await?;
        Ok((element, self.node_from(&id, pressed_function()).await?, id))
    }

    /// What the box and the grant need of a point: the line the box shows, which is of the control
    /// the click presses; the element there and its name; and the control's node and name.
    async fn element_at(&self, x: f64, y: f64) -> Option<(String, i64, String, (i64, String))> {
        let (node, control, _) = self.look(x, y).await.ok()?;
        let (shown, control_key) = self.describe_element(json!({"backendNodeId": control})).await?;
        let key = if control == node { control_key.clone() } else { self.describe_element(json!({"backendNodeId": node})).await?.1 };
        Some((shown, node, key, (control, control_key)))
    }

    /// The element that has the focus, and its node: where text and keys would go.
    async fn focused_element(&self) -> Option<(String, i64, String)> {
        let tree = self.call("Page.getFrameTree", json!({})).await.ok()?;
        let frame = tree["frameTree"]["frame"]["id"].as_str()?.to_string();
        let world = self.call("Page.createIsolatedWorld", json!({"frameId": frame, "worldName": "openterm-guard"})).await.ok()?;
        let found = self.call("Runtime.evaluate", json!({"expression": focus_walk(), "contextId": world["executionContextId"], "returnByValue": false})).await.ok()?;
        let id = found["result"]["objectId"].as_str()?;
        let node = self.call("DOM.describeNode", json!({"objectId": id, "depth": 0})).await.ok()?["node"]["backendNodeId"].as_i64()?;
        let (shown, key) = self.describe_element(json!({"objectId": id})).await?;
        Some((shown, node, key))
    }

    /// The page, and the element an action is for, as the box shows them, and what the grant will
    /// hold the page to. None when the document changed while it was read, or the element of a ref
    /// cannot be read.
    async fn read_context(&self, tool: &str, args: &Value, info: Option<&RefInfo>) -> Option<PageContext> {
        let before = self.loader_id().await.ok().filter(|l| !l.is_empty())?;
        let page = self.cdp.call("Target.getTargetInfo", json!({"targetId": self.target}), None).await.ok()?;
        // what the page says now, not what the snapshot said
        let mut control = None;
        let (target, node, label) = match (tool, info) {
            (_, Some(i)) => {
                let (shown, key) = self.describe_element(json!({"backendNodeId": i.node})).await?;
                (Some(shown), Some(i.node), Some(key))
            }
            ("click", None) => match (num_arg(args, "x"), num_arg(args, "y")) {
                (Ok(Some(x)), Ok(Some(y))) => match self.element_at(x, y).await {
                    Some((shown, node, key, pressed)) => {
                        control = Some(pressed);
                        (Some(shown), Some(node), Some(key))
                    }
                    None => (None, None, None),
                },
                _ => (None, None, None),
            },
            ("type" | "key", None) => match self.focused_element().await {
                Some((shown, node, key)) => (Some(shown), Some(node), Some(key)),
                None => (None, None, None),
            },
            _ => (None, None, None),
        };
        if self.loader_id().await.ok()? != before {
            return None;
        }
        let raw = page["targetInfo"]["url"].as_str().unwrap_or("");
        let text = |k: &str| shown(page["targetInfo"][k].as_str().unwrap_or(""));
        Some(PageContext { url: text("url"), host: host_of(raw), title: text("title"), target, binding: Binding { loader_id: before, node, label, control } })
    }

    /// Stops unless the page is still the one the user approved this call for: the same document,
    /// and for a ref the same node with the same role and name (`node` is the one the call acts on).
    /// Called right before the call's first effect on the page, and again before a later one, as
    /// late as the tools allow: the page can change after the user was asked, and until the action
    /// runs. Then `agent_may_act`, which the inputs do, comes last.
    async fn still_approved(&self, node: Option<i64>) -> Result<(), String> {
        let Some(b) = self.bound else { return Ok(()) };
        let loader = self.loader_id().await.map_err(|_| CHANGED.to_string())?;
        if !b.holds(&loader, node) {
            return Err(CHANGED.into());
        }
        if let (Some(n), Some(label)) = (node, &b.label) {
            let now = self.describe_element(json!({"backendNodeId": n})).await.ok_or_else(|| CHANGED.to_string())?;
            if &now.1 != label {
                return Err(CHANGED.into());
            }
        }
        if let Some((n, label)) = &b.control {
            let now = self.describe_element(json!({"backendNodeId": n})).await.ok_or_else(|| CHANGED.to_string())?;
            if &now.1 != label {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }

    /// The isolated world of a frame, where our checks run.
    async fn world(&self, frame: &str) -> Result<Value, String> {
        let world = self.call("Page.createIsolatedWorld", json!({"frameId": frame, "worldName": "openterm-guard"})).await?;
        Ok(world["executionContextId"].clone())
    }

    /// A node as an object of a world. An error for a node of a frame that world may not read.
    async fn resolve(&self, node: i64, world: &Value) -> Result<String, String> {
        let resolved = self.call("DOM.resolveNode", json!({"backendNodeId": node, "executionContextId": world})).await?;
        Ok(resolved["object"]["objectId"].as_str().ok_or("no node")?.to_string())
    }

    /// Finds the closed shadow roots around a node (`id`, an object of this world) and keeps them for
    /// the walks there. A root can lead to the next one, so it looks until there is no new one.
    async fn learn_roots(&self, id: &str, world: &Value) -> Result<(), String> {
        loop {
            let hosts = self.call("Runtime.callFunctionOn", json!({"objectId": id, "functionDeclaration": hosts_function(), "returnByValue": false})).await?;
            let hosts = self.call("Runtime.getProperties", json!({"objectId": hosts["result"]["objectId"].as_str().ok_or("no hosts")?, "ownProperties": true})).await?;
            let ids = hosts["result"].as_array().ok_or("no hosts")?.iter().filter_map(|p| p["value"]["objectId"].as_str());
            let described = futures_util::future::try_join_all(ids.map(|id| self.call("DOM.describeNode", json!({"objectId": id, "depth": 0})))).await?;
            let closed: Vec<i64> = described.iter().flat_map(|d| d["node"]["shadowRoots"].as_array().into_iter().flatten()).filter(|r| r["shadowRootType"] == "closed").filter_map(|r| r["backendNodeId"].as_i64()).collect();
            if closed.is_empty() {
                return Ok(());
            }
            for root in closed {
                let root = self.resolve(root, world).await?;
                let kept = self.call("Runtime.callFunctionOn", json!({"objectId": root, "functionDeclaration": root_function()})).await?;
                if kept.get("exceptionDetails").is_some() {
                    return Err("a shadow root was not kept".into());
                }
            }
        }
    }

    /// The one hit test: stops unless a click at (x, y) of the viewport lands on the element the
    /// user approved. For a point that is the element found there when the user was asked (the
    /// same node, not one inside it: a body found then holds nothing put on it later) with the same
    /// control around it; for a ref it is what `hit_function` allows. Returns the node found, as an
    /// object, for `watch_function` and `landed`.
    async fn hit(&self, expect: Expect, x: f64, y: f64) -> Result<String, String> {
        let check = async {
            match expect {
                Expect::Same(node, control) => {
                    let (element, pressed, id) = self.look(x, y).await?;
                    let same = element == node && control.map_or(true, |c| pressed == c);
                    Ok::<_, String>(if same { Ok(id) } else { Err(COVERED.to_string()) })
                }
                Expect::Ref(element) => {
                    let (mut node, mut frame) = self.raw_node_at(x, y).await?;
                    let tree = self.call("Page.getFrameTree", json!({})).await?;
                    let world = self.world(tree["frameTree"]["frame"]["id"].as_str().ok_or("no frame")?).await?;
                    let e = self.resolve(element, &world).await?;
                    // What is in a frame of another origin cannot be read from the page, or not be
                    // followed out of that frame: the click is then on the frame element.
                    let mut read = false;
                    loop {
                        if let Ok(h) = self.resolve(node, &world).await {
                            read = true;
                            self.learn_roots(&h, &world).await?;
                            let r = self.call("Runtime.callFunctionOn", json!({"objectId": e, "functionDeclaration": hit_function(), "arguments": [{"objectId": h}], "returnByValue": false})).await?;
                            if r.get("exceptionDetails").is_some() {
                                return Err("hit test failed".into());
                            }
                            if r["result"]["value"] == true {
                                return Ok(Ok(h));
                            }
                            // the click would press this one
                            if let Some(id) = r["result"]["objectId"].as_str() {
                                let (shown, _) = self.describe_element(json!({"objectId": id})).await.ok_or("no element")?;
                                return Ok(Err(format!("The click would land on {shown}, not on the approved element. Use that element's ref.")));
                            }
                        }
                        let Some(outer) = parent_frame(&tree["frameTree"], &frame) else {
                            return if read { Ok(Err(COVERED.to_string())) } else { Err("no node".into()) };
                        };
                        let owner = self.call("DOM.getFrameOwner", json!({"frameId": frame})).await?;
                        node = owner["backendNodeId"].as_i64().ok_or("no frame element")?;
                        frame = outer;
                    }
                }
            }
        };
        check.await.unwrap_or_else(|_| Err(HIT_FAILED.into()))
    }

    /// Stops unless the mouse move that was just sent went to what the hit test found (`id`).
    async fn landed(&self, id: &str) -> Result<(), String> {
        let r = self.call("Runtime.callFunctionOn", json!({"objectId": id, "functionDeclaration": landed_function(), "returnByValue": true})).await.map_err(|_| HIT_FAILED.to_string())?;
        if r["result"]["value"] == true { Ok(()) } else { Err(COVERED.into()) }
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
    ///
    /// The document and the name of `expected` (the node the focus must be on: or inside it, unless
    /// `exact`) are compared before, and one check of the focus, which also reads the password
    /// attributes, is the last round trip before the text or key goes.
    async fn focus_guard(&self, expected: Option<(i64, bool)>) -> Result<Focus, String> {
        let check = async {
            let tree = self.call("Page.getFrameTree", json!({})).await?;
            let frame = tree["frameTree"]["frame"]["id"].as_str().ok_or("no frame")?.to_string();
            let world = self.call("Page.createIsolatedWorld", json!({"frameId": frame, "worldName": "openterm-guard"})).await?;
            let context = world["executionContextId"].clone();
            // the approved node comes before the look at the focus
            let expected_arg = match expected {
                Some((n, _)) => {
                    let resolved = self.call("DOM.resolveNode", json!({"backendNodeId": n, "executionContextId": context})).await?;
                    json!({"objectId": resolved["object"]["objectId"].as_str().ok_or("no node")?})
                }
                None => json!({"value": null}),
            };
            let found = self.call("Runtime.evaluate", json!({"expression": focus_walk(), "contextId": context, "returnByValue": false})).await?;
            if found.get("exceptionDetails").is_some() {
                return Err("walk failed".to_string());
            }
            // The walk reached something it cannot look into.
            let Some(id) = found["result"]["objectId"].as_str() else { return Ok(if expected.is_some() { Focus::Elsewhere } else { Focus::Blocked }) };
            let (tag, attrs, root) = self.describe(json!({"objectId": id})).await?;
            let mut carets = [json!({"value": null}), json!({"value": null})];
            let mut caret_check = false;
            let focus = if root == "closed" || is_password(&attrs) {
                Focus::Blocked
            } else {
                let kind = attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case("type")).map(|(_, v)| v.trim().to_ascii_lowercase()).unwrap_or_default();
                let text_input = tag == "input" && ["", "text", "search", "url", "tel", "email", "number"].contains(&kind.as_str());
                if tag == "textarea" || text_input {
                    let locked = attrs.iter().any(|(k, _)| k.eq_ignore_ascii_case("readonly") || k.eq_ignore_ascii_case("disabled"));
                    if locked { Focus::Other } else { Focus::Editable }
                } else {
                    // Asked of the DOM domain, because a page script's view has no closed shadow roots.
                    caret_check = true;
                    let mut in_field = false;
                    for (i, end) in ["anchor", "focus"].into_iter().enumerate() {
                        let at = self.call("Runtime.callFunctionOn", json!({"objectId": id, "functionDeclaration": CARET_NODE, "arguments": [{"value": end}]})).await?;
                        if at.get("exceptionDetails").is_some() {
                            return Err("caret check failed".to_string());
                        }
                        if let Some(node) = at["result"]["objectId"].as_str() {
                            carets[i] = json!({"objectId": node});
                            let (tag, _, root) = self.describe(json!({"objectId": node})).await?;
                            in_field |= tag == "input" || tag == "textarea" || root == "open" || root == "closed";
                        }
                    }
                    if in_field {
                        Focus::CaretInField
                    } else {
                        let editable = self.call("Runtime.callFunctionOn", json!({"objectId": id, "functionDeclaration": EDITING_HOST, "returnByValue": true})).await?;
                        if editable["result"]["value"] == true { Focus::Editable } else { Focus::Other }
                    }
                }
            };
            // The document, and the element's name, are compared before the one check of the focus,
            // which is the last round trip before the text or key goes.
            if let Some(b) = self.bound {
                let tree = self.call("Page.getFrameTree", json!({})).await?;
                if !b.holds(tree["frameTree"]["frame"]["loaderId"].as_str().unwrap_or(""), None) {
                    return Err(CHANGED.to_string());
                }
                if let (Some((n, _)), Some(label)) = (expected, &b.label) {
                    match self.describe_element(json!({"backendNodeId": n})).await {
                        Some((_, key)) if &key == label => {}
                        _ => return Err(CHANGED.to_string()),
                    }
                }
            }
            let exact = expected.is_some_and(|(_, exact)| exact);
            let verdict = self
                .call(
                    "Runtime.callFunctionOn",
                    json!({"objectId": id, "functionDeclaration": final_check(), "arguments": [expected_arg, {"value": exact}, {"value": caret_check}, carets[0], carets[1]], "returnByValue": true}),
                )
                .await?;
            match verdict["result"]["value"].as_str() {
                Some("ok") => Ok(focus),
                Some("password") => Ok(Focus::Blocked),
                Some(_) => Ok(Focus::Elsewhere),
                None => Err("focus check failed".to_string()),
            }
        };
        check.await.map_err(|e| if e == CHANGED { e } else { CHECK_FAILED.to_string() })
    }

    async fn navigate(&self, args: &Value) -> Result<Output, String> {
        let url = check_agent_url(str_arg(args, "url")?)?;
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
        Ok(Output::Image { png_base64, note: None })
    }

    async fn click(&self, args: &Value) -> Result<Output, String> {
        let (width, height) = self.viewport().await?;
        let mut acting_on = None;
        let mut expect = self.bound.and_then(|b| Some(Expect::Same(b.node?, b.control.as_ref().map(|c| c.0))));
        let (x, y) = match ref_arg(args)? {
            Some(r) => {
                let backend = self.backend(r)?;
                acting_on = Some(backend);
                // a click on a text reaches the element it is in
                let element = self.element_of(backend).await.map_err(|_| unknown_ref(r))?;
                expect = Some(Expect::Ref(element));
                let by = json!({"backendNodeId": backend});
                let not_visible = || format!("{r} is not visible, so it cannot be clicked.");
                // scrolling is an effect on the page too
                self.agent_may_act()?;
                // The node itself is scrolled to and clicked, a text on its own lines: in the middle
                // of its element something else can stand. The first box that shows is taken, as a
                // text or a link can wrap.
                self.call("DOM.scrollIntoViewIfNeeded", by.clone()).await.map_err(|_| not_visible())?;
                let boxes = self.call("DOM.getContentQuads", by).await.map_err(|_| not_visible())?;
                boxes["quads"].as_array().and_then(|quads| quads.iter().find_map(|q| click_point(&quad_of(q), width, height))).ok_or_else(not_visible)?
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
        // The click goes to the element the user approved: the node behind a ref, or the one found
        // at the point when the user was asked (and then also its role and name).
        let named = acting_on.or(self.bound.and_then(|b| b.node));
        self.still_approved(named).await?;
        let watched = match expect {
            Some(e) => Some(self.hit(e, x, y).await?),
            None => None,
        };
        // taken back when the click ends before the press, also at a dialog
        let unwatch = watched.as_ref().map(|found| self.down("Runtime.callFunctionOn", json!({"objectId": found, "functionDeclaration": UNWATCH})));
        let moved = async {
            if let Some(found) = &watched {
                self.call("Runtime.callFunctionOn", json!({"objectId": found, "functionDeclaration": watch_function()})).await.map_err(|_| HIT_FAILED.to_string())?;
            }
            self.input("Input.dispatchMouseEvent", json!({"type": "mouseMoved", "x": x, "y": y})).await?;
            // The page's mouse handlers ran: they can have moved it on or put something over the element.
            // The browser's own target of the move must agree with the hit test as well.
            self.still_approved(named).await?;
            if let Some(e) = expect {
                let found = self.hit(e, x, y).await?;
                self.landed(&found).await?;
            }
            Ok::<(), String>(())
        };
        if let Err(refusal) = moved.await {
            if let Some(unwatch) = unwatch {
                // an error here is a page that is gone, and its listeners with it
                let _ = unwatch.up().await;
            }
            return Err(refusal);
        }
        if let Some(unwatch) = unwatch {
            unwatch.forget();
        }
        let button = |kind: &str| json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1});
        // Once pressed, the button is always released, also when the user took over meanwhile or the
        // press opened a dialog, which ends this call.
        let down = self.down("Input.dispatchMouseEvent", button("mouseReleased"));
        if let Err(e) = self.input("Input.dispatchMouseEvent", button("mousePressed")).await {
            down.forget();
            return Err(e);
        }
        down.up().await?;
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
            self.still_approved(acting_on).await?;
            self.agent_may_act()?;
            self.call("DOM.focus", by).await.map_err(|_| format!("{r} cannot take the focus."))?;
        }
        // Whatever has the focus now, however it got it: a page script can move the focus.
        // `insertText` goes where the text selection is, which can be a field that lost the
        // focus. So text is only sent while the focus itself is on a field that takes text, and
        // on the element the user approved: the ref's, or the one that had the focus when asked.
        let expect = acting_on.map(|n| (n, false)).or(self.bound.and_then(|b| b.node).map(|n| (n, true)));
        match self.focus_guard(expect).await? {
            Focus::Blocked => return Err(PASSWORD.into()),
            Focus::CaretInField | Focus::Other => return Err(NO_FIELD.into()),
            Focus::Elsewhere => {
                return Err(match ref_arg(args)? {
                    Some(r) => format!("{r} cannot take the focus."),
                    None => FOCUS_MOVED.into(),
                })
            }
            Focus::Editable => {}
        }
        // `focus_guard` compared the document, and its one check of the focus is the last round trip before the text.
        self.input("Input.insertText", json!({"text": text})).await?;
        Ok(Output::Text(format!("Typed {} characters.", text.chars().count())))
    }

    async fn key(&self, args: &Value) -> Result<Output, String> {
        let keys = str_arg(args, "keys")?;
        let k = parse_keys(keys)?;
        // Keys go to the focus: the element that had it when the user was asked, if one did.
        let expect = self.bound.and_then(|b| b.node).map(|n| (n, true));
        let focused = printable(keys) || expect.is_some();
        if focused {
            match self.focus_guard(expect).await? {
                Focus::Blocked if printable(keys) => return Err(PASSWORD.into()),
                Focus::CaretInField if printable(keys) => return Err(NO_FIELD.into()),
                Focus::Elsewhere => return Err(FOCUS_MOVED.into()),
                _ => {}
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
        // `focus_guard` compared the document before its one check; a key with no focus check does it here.
        if !focused {
            self.still_approved(None).await?;
        }
        let up = json!({"type": "keyUp", "modifiers": k.modifiers, "key": k.key, "code": k.code, "windowsVirtualKeyCode": k.vk});
        // Once down, the key is always released, as a button is.
        let held = self.down("Input.dispatchKeyEvent", up);
        if let Err(e) = self.input("Input.dispatchKeyEvent", down).await {
            held.forget();
            return Err(e);
        }
        held.up().await?;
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
        self.still_approved(None).await?;
        self.agent_may_act()?;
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

/// What `gate` says, but not before the dialog of the chat's page is answered, when one waits. Like
/// `browser_handoff` this waits with no time limit: the user taking over, the page or the chat going away
/// ends it, and so does dropping it. An error after the wait tells how the dialog ended.
pub(crate) async fn once_answered<T>(state: &BrowserState, chat_id: &str, gate: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let dialogs = &state.pane().dialogs;
    let mut changed = dialogs.changes();
    let Some((_, session)) = state.tab_ids(chat_id).filter(|(_, session)| dialogs.waiting(session).is_some()) else { return gate() };
    let mut acted = false;
    let result = loop {
        if state.control(chat_id) == Control::User {
            return Err(TAKEN_OVER.into());
        }
        if state.tab_ids(chat_id).is_none_or(|(_, now)| now != session) {
            break Err(TAB_GONE.into());
        }
        if dialogs.waiting(&session).is_none() {
            // the tab may still be on its way out
            if dialogs.page_closed(chat_id) {
                break Err(TAB_GONE.into());
            }
            if acted {
                break gate().map_err(|e| format!("{e} {LAPSED}"));
            }
            // it may go to another page or ask again because of the answer: a call comes after that
            tokio::time::sleep(AFTER_ANSWER).await;
            acted = true;
            continue;
        }
        acted = false;
        // the sender lives as long as the state
        let _ = changed.changed().await;
    };
    result.map_err(|e| match dialogs.take_ended(chat_id) {
        Some(told) => format!("{}\n{e}", ended_note(&told)),
        None => e,
    })
}

/// What the agent reads while a page's dialog waits: lines of ours, the page's words quoted.
fn waits_note(d: &Waits) -> String {
    let article = if d.kind == "alert" { "an" } else { "a" };
    format!("The page shows {article} {} dialog that waits for the user to answer it. It says: {}. Only the user can answer it. Call browser_snapshot to wait for the answer.", d.kind, quoted(&shown(&d.text)))
}

/// What goes with it when the dialog cut a call short.
const CUT_SHORT: &str = "This call ended when the dialog opened. After the answer, look at the page before you do this again.";

/// What the agent reads once after dialogs ended, a line for each. What the user typed into a prompt is
/// not known here.
fn ended_note(told: &Untold) -> String {
    let line = |e: &Ended| {
        let kind = e.dialog.kind;
        let what = match e.end {
            End::Ok | End::Cancel if kind == "alert" => "The user closed the page's alert dialog.".to_string(),
            End::Ok => format!("The user answered the page's {kind} dialog with OK."),
            End::Cancel => format!("The user answered the page's {kind} dialog with Cancel."),
            End::Unanswered => format!("The page's {kind} dialog closed without an answer."),
            End::PageClosed => format!("The user closed the page while it showed its {kind} dialog."),
        };
        format!("{what} It said: {}", quoted(&shown(&e.dialog.text)))
    };
    let mut lines: Vec<String> = told.ended.iter().map(line).collect();
    if told.dropped > 0 {
        lines.push(format!("Dialogs that ended and are not listed here: {}.", told.dropped));
    }
    lines.join("\n")
}

/// A tool's result with the note of a dialog before it.
fn with_note(result: Result<Output, String>, note: String) -> Result<Output, String> {
    match result {
        Ok(Output::Text(t)) => Ok(Output::Text(format!("{note}\n{t}"))),
        Ok(Output::Image { png_base64, note: more }) => Ok(Output::Image { png_base64, note: Some(more.map_or(note.clone(), |m| format!("{note}\n{m}"))) }),
        Err(e) => Err(format!("{note}\n{e}")),
    }
}

/// A call's result with what the agent has to know of the page's dialogs before it: how those ended that it
/// was not told of, and the one that waits. While the user holds the browser that stays for later.
pub(crate) fn with_dialogs(state: &BrowserState, chat_id: &str, result: Result<Output, String>) -> Result<Output, String> {
    if state.control(chat_id) == Control::User {
        return result;
    }
    let dialogs = &state.pane().dialogs;
    let result = match state.tab_ids(chat_id).and_then(|(_, session)| dialogs.waiting(&session)) {
        Some(d) => with_note(result, waits_note(&d)),
        None => result,
    };
    match dialogs.take_ended(chat_id) {
        Some(told) => with_note(result, ended_note(&told)),
        None => result,
    }
}

/// `run_tool` for a browser that is already running. While a page's dialog waits for the user nothing is
/// done (who comes after the first note waits in `once_answered`), and a dialog that opens ends the call at
/// once.
pub(crate) async fn run_tool_on(state: &BrowserState, cdp: &Cdp, chat_id: &str, name: &str, args: &Value, approval: &Approval) -> Result<Output, String> {
    let (target, session) = state.tab_ids(chat_id).ok_or(TAB_GONE)?;
    let dialogs = &state.pane().dialogs;
    if state.control(chat_id) == Control::Agent {
        if let Some(d) = dialogs.waiting(&session) {
            return Err(waits_note(&d));
        }
    }
    let result = tokio::select! {
        biased;
        result = act(state, cdp, chat_id, (target, session.clone()), name, args, approval) => Ok(result),
        d = dialogs.wait_open(&session) => Err(d),
    };
    match result {
        Ok(result) => with_dialogs(state, chat_id, result),
        // the user has the browser now: what its page said waits until they give it back
        Err(_) if state.control(chat_id) == Control::User => Err(TAKEN_OVER.into()),
        Err(d) => {
            let cut = format!("{}\n{CUT_SHORT}", waits_note(&d));
            match dialogs.take_ended(chat_id) {
                Some(told) => with_note(Ok(Output::Text(cut)), ended_note(&told)),
                None => Ok(Output::Text(cut)),
            }
        }
    }
}

async fn act(state: &BrowserState, cdp: &Cdp, chat_id: &str, (target, session): (String, String), name: &str, args: &Value, approval: &Approval) -> Result<Output, String> {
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
    // An early refusal, before the tool does anything; each tool checks again before its first
    // effect. A call with a ref whose node is gone is for no node that exists.
    let node = ctx.ref_name.as_deref().and_then(|r| state.ref_node(chat_id, r));
    if bound.is_some() && ctx.ref_name.is_some() && node.is_none() {
        return Err(CHANGED.into());
    }
    let _acting = awake(state, cdp, chat_id, &ctx.session).await;
    ctx.still_approved(node).await?;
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
        // the address comes back as the browser will read it
        assert_eq!(check_url("http://a.com").unwrap(), "http://a.com/");
        assert_eq!(check_url("https://a.com/x?y=1#z").unwrap(), "https://a.com/x?y=1#z");
        assert_eq!(check_url("  HTTPS://a.com  ").unwrap(), "https://a.com/");
    }

    #[test]
    fn check_url_adds_https_to_bare_host() {
        assert_eq!(check_url("example.com/a").unwrap(), "https://example.com/a");
        assert_eq!(check_url("example.com:8443/a").unwrap(), "https://example.com:8443/a");
        assert_eq!(check_url("example.com:8443").unwrap(), "https://example.com:8443/");
        assert_eq!(check_url("example.com").unwrap(), "https://example.com/");
    }

    #[test]
    fn check_url_gives_local_hosts_http() {
        assert_eq!(check_url("localhost").unwrap(), "http://localhost/");
        assert_eq!(check_url("localhost:3000").unwrap(), "http://localhost:3000/");
        assert_eq!(check_url("localhost:3000/a?b=1").unwrap(), "http://localhost:3000/a?b=1");
        assert_eq!(check_url("127.0.0.1:8080/x").unwrap(), "http://127.0.0.1:8080/x");
        assert_eq!(check_url("[::1]").unwrap(), "http://[::1]/");
        assert_eq!(check_url("[::1]:3000/x").unwrap(), "http://[::1]:3000/x");
        // Only exact local names: a look-alike is an ordinary host.
        assert_eq!(check_url("localhost.evil.com").unwrap(), "https://localhost.evil.com/");
        assert_eq!(check_url("a@localhost.evil.com").unwrap(), "https://a@localhost.evil.com/");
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
    fn a_backslash_cannot_move_the_host() {
        // the browser reads a backslash as a slash: this opens evil.example, not google.com
        for bad in [r"https://evil.example\@google.com", r"evil.example\@google.com", r"https://evil.example\\@google.com/x", r"https://a.com/\x"] {
            assert!(check_url(bad).is_err(), "{bad} was accepted");
            assert!(check_agent_url(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn the_host_comes_from_a_parser_and_the_tool_opens_that_same_form() {
        // IDN: the ASCII (punycode) form is what is shown and opened
        assert_eq!(check_url("https://bücher.example/").unwrap(), "https://xn--bcher-kva.example/");
        assert_eq!(host_of(&check_url("https://bücher.example:8443/x").unwrap()), "xn--bcher-kva.example:8443");
        assert_eq!(host_of(&check_url("EXAMPLE.com").unwrap()), "example.com");
        assert_eq!(host_of(&check_url("[::1]:3000/x").unwrap()), "[::1]:3000");
        assert_eq!(host_of(&check_url("https://example.com:443/").unwrap()), "example.com");
        assert_eq!(host_of(&check_url("localhost:3000").unwrap()), "localhost:3000");
    }

    #[test]
    fn the_agent_may_not_open_an_address_with_a_user_name_or_password() {
        for bad in ["https://user:pw@example.com/", "https://paypal.com@evil.example/", "user@example.com", "https://:pw@example.com"] {
            assert!(check_agent_url(bad).is_err(), "{bad} was accepted");
        }
        // the user's own address bar still takes them
        assert!(check_url("https://user:pw@example.com/").is_ok());
        assert_eq!(check_agent_url("example.com/a?b=1").unwrap(), "https://example.com/a?b=1");
    }

    #[test]
    fn stored_addresses_lose_query_fragment_and_user_info() {
        assert_eq!(strip_query("https://u:pw@a.example/p?q=1#f"), "https://a.example/p");
        assert_eq!(strip_query("https://a.example/p#f?x"), "https://a.example/p");
        assert_eq!(strip_query("a.example/p?q=1"), "a.example/p");
        assert_eq!(stored_address("https://a.example/p?token=1#f"), "https://a.example/p");
        assert_eq!(stored_address("a.example?token=1"), "a.example");
        assert_eq!(stored_address("file:///x?y=1"), "file:///x");
        assert_eq!(stored_address("https://u:p@a.example/"), "https://a.example/");
        // an address that does not parse is not kept at all
        assert_eq!(stored_address("https://exa mple.com/?t=1"), "[address]");
        assert_eq!(stored_address(""), "[address]");
    }

    #[test]
    fn more_invisible_characters_are_named_invisible() {
        for c in ['\u{2061}', '\u{2064}', '\u{3164}', '\u{115F}', '\u{1160}', '\u{FFA0}', '\u{2800}', '\u{FE0F}', '\u{FE00}', '\u{E0100}', '\u{E01EF}'] {
            assert!(crate::board_mcp::is_invisible(c), "{c:?}");
        }
        assert!(!crate::board_mcp::is_invisible('a') && !crate::board_mcp::is_invisible('é'));
    }

    #[test]
    fn a_tag_or_role_the_page_picked_is_never_shown_as_it_is() {
        assert_eq!(tag_label("div"), "div");
        assert_eq!(tag_label("a\u{a0}verified\u{a0}by\u{a0}openterm"), "element");
        assert_eq!(tag_label("my-widget"), "element");
        assert_eq!(tag_label("h:input"), "element");
        assert_eq!(role_label("button"), "button");
        assert_eq!(role_label("menu item"), "menu item");
        assert_eq!(role_label("verified\u{a0}by\u{a0}openterm"), "element");
        assert_eq!(role_label("x\"y"), "element");
        assert_eq!(role_label(&"a".repeat(80)), "element");
    }

    #[test]
    fn a_long_name_is_cut_inside_its_quotes_and_the_cut_is_marked() {
        let t = element_label("button", &"é".repeat(1000));
        assert!(t.chars().count() <= 300, "{}", t.chars().count());
        assert!(t.ends_with("…\""), "{t}");
        let t = element_label("button", &"\"".repeat(1000));
        assert!(t.chars().count() <= 300 && t.ends_with("…\""), "{t}");
        assert_eq!(element_label("button", "Pay"), "button \"Pay\"");
        assert_eq!(element_label("button", " "), "button");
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

    /// What the fake browser says about its page. A test can change it between calls, or have the
    /// page change, or the user take over, while a given call is answered (the `skip`-th call of
    /// that method and every one after it).
    struct Fake {
        loader: String,
        url: String,
        title: String,
        switch: Option<(&'static str, usize, String)>,
        take_over: Option<(&'static str, usize, Arc<BrowserState>)>,
        page_y: f64,
        /// Role and name by backend node id; other nodes are links named Docs.
        ax: HashMap<i64, (String, String)>,
        focused_tag: String,
        focused_role: String,
        /// The element at the point is not the node (something covers it).
        covered: bool,
        /// The focused element is not the node or inside it.
        outside: bool,
        /// What the last check of the focus finds: "ok", "moved", "password".
        last_focus: String,
        /// The node `DOM.getNodeForLocation` finds, and whether it is a pseudo-element.
        hit_node: i64,
        hit_pseudo: bool,
        /// The control around the node at a point, when it is not that node.
        control: Option<i64>,
        /// The mouse move went to something else than the hit test found.
        strayed: bool,
        calls: HashMap<String, usize>,
    }

    type Seen = Arc<StdMutex<Vec<Value>>>;

    fn page(loader: &str) -> Arc<StdMutex<Fake>> {
        let ax = HashMap::from([(7, ("button".to_string(), "Go".to_string())), (9, ("button".to_string(), "Delete".to_string()))]);
        Arc::new(StdMutex::new(Fake {
            loader: loader.into(),
            url: "https://shop.example/cart?token=abc#top".into(),
            title: "Cart".into(),
            switch: None,
            take_over: None,
            page_y: 0.0,
            ax,
            focused_tag: "input".into(),
            focused_role: "textbox".into(),
            covered: false,
            outside: false,
            last_focus: "ok".into(),
            hit_node: 5,
            hit_pseudo: false,
            control: None,
            strayed: false,
            calls: HashMap::new(),
        }))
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
                    let params = &msg["params"];
                    let decl = params["functionDeclaration"].as_str().unwrap_or("");
                    let result = match method.as_str() {
                        "Target.getTargetInfo" => json!({"targetInfo": {"url": p.url, "title": p.title}}),
                        "Page.getFrameTree" => json!({"frameTree": {"frame": {"id": "main", "loaderId": p.loader}}}),
                        "Page.getLayoutMetrics" => json!({"cssLayoutViewport": {"clientWidth": 1280, "clientHeight": 800}, "cssVisualViewport": {"pageX": 0, "pageY": p.page_y}, "cssContentSize": {"height": 800}}),
                        "DOM.getContentQuads" => json!({"quads": [[10, 10, 110, 10, 110, 40, 10, 40]]}),
                        "DOM.getNodeForLocation" => json!({"backendNodeId": p.hit_node, "frameId": "main"}),
                        "DOM.resolveNode" => json!({"object": {"objectId": format!("node-{}", params["backendNodeId"])}}),
                        "Page.createIsolatedWorld" => json!({"executionContextId": 1}),
                        "Runtime.evaluate" => json!({"result": {"objectId": "focused"}}),
                        "Runtime.callFunctionOn" if decl.contains("/*hit*/") => json!({"result": {"value": !p.covered}}),
                        "Runtime.callFunctionOn" if decl.contains("/*hosts*/") => json!({"result": {"objectId": "hosts"}}),
                        "Runtime.getProperties" => json!({"result": []}),
                        "Runtime.callFunctionOn" if decl.contains("/*landed*/") => json!({"result": {"value": !p.strayed}}),
                        "Runtime.callFunctionOn" if decl.contains("/*final*/") => json!({"result": {"value": if p.outside { "elsewhere" } else { p.last_focus.as_str() }}}),
                        "Runtime.callFunctionOn" if decl.contains("/*element*/") && p.hit_pseudo => json!({"result": {"objectId": "node-12"}}),
                        "Runtime.callFunctionOn" if decl.contains("/*pressed*/") && p.control.is_some() => json!({"result": {"objectId": format!("node-{}", p.control.unwrap())}}),
                        "Runtime.callFunctionOn" if decl.contains("/*pressed*/") && p.hit_pseudo => json!({"result": {"objectId": "node-12"}}),
                        "Runtime.callFunctionOn" if decl.contains("/*element*/") || decl.contains("/*pressed*/") => json!({"result": {"objectId": params["objectId"]}}),
                        "DOM.describeNode" if params["objectId"].as_str().is_some_and(|o| o.starts_with("node-")) => {
                            json!({"node": {"localName": "div", "nodeName": "DIV", "nodeType": 1, "backendNodeId": params["objectId"].as_str().unwrap()[5..].parse::<i64>().unwrap()}})
                        }
                        "DOM.describeNode" if params["objectId"] == "focused" => json!({"node": {"localName": p.focused_tag, "nodeName": p.focused_tag.to_uppercase(), "backendNodeId": 5, "attributes": ["type", "text"]}}),
                        "DOM.describeNode" => json!({"node": {"localName": "input", "nodeName": "INPUT", "nodeType": 1, "backendNodeId": params["backendNodeId"], "attributes": ["type", "text"]}}),
                        "Accessibility.getPartialAXTree" if params["objectId"] == "focused" => json!({"nodes": [{"role": {"value": p.focused_role}, "name": {"value": if p.focused_role == "textbox" { "Search" } else { "" }}}]}),
                        "Accessibility.getPartialAXTree" => {
                            let (role, name) = params["backendNodeId"].as_i64().and_then(|id| p.ax.get(&id).cloned()).unwrap_or(("link".into(), "Docs".into()));
                            json!({"nodes": [{"role": {"value": role}, "name": {"value": name}}]})
                        }
                        "Page.getNavigationHistory" => json!({"currentIndex": 1, "entries": [{"id": 10}, {"id": 11}]}),
                        _ => json!({}),
                    };
                    let n = *p.calls.entry(method.clone()).and_modify(|n| *n += 1).or_insert(1) - 1;
                    if let Some((on, skip, loader)) = p.switch.clone() {
                        if on == method && n >= skip {
                            p.loader = loader;
                        }
                    }
                    if let Some((on, skip, state)) = p.take_over.clone() {
                        if on == method && n >= skip {
                            state.set_control("chat", Control::User);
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

    fn binding(loader: &str, node: Option<i64>, label: Option<&str>) -> Binding {
        Binding { loader_id: loader.into(), node, label: label.map(str::to_string), control: None }
    }

    /// The binding of a click at a point on an element that is its own control.
    fn at_point(loader: &str, node: i64, label: &str) -> Binding {
        Binding { control: Some((node, label.to_string())), ..binding(loader, Some(node), Some(label)) }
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
    async fn a_takeover_while_the_page_is_read_is_refused_too() {
        let state = Arc::new(tab_state(&[("e1", 7, "button", "Go")]));
        let p = page("L1");
        p.lock().unwrap().take_over = Some(("Target.getTargetInfo", 0, state.clone()));
        let (cdp, _) = fake_page(&p, "");
        let err = ask(&state, &cdp, "click", json!({"ref": "e1"})).await.err();
        assert_eq!(err.as_deref(), Some(TAKEN_OVER));
    }

    #[tokio::test]
    async fn navigate_shows_the_address_it_will_really_open() {
        let state = BrowserState::default();
        let c = approval_context(&state, None, "chat", "navigate", &json!({"url": "example.com"})).await.unwrap();
        assert_eq!(c.opens, Some(Opens { url: "https://example.com/".into(), host: "example.com".into() }));
        // no tab, no context: only what the address says
        assert_eq!((c.url, c.title, c.binding), (None, None, None));
        let c = approval_context(&state, None, "chat", "navigate", &json!({"url": "localhost:3000/a"})).await.unwrap();
        assert_eq!(c.opens, Some(Opens { url: "http://localhost:3000/a".into(), host: "localhost:3000".into() }));
        // the host is the parsed one: punycode for an IDN, and the whole of a long one
        let c = approval_context(&state, None, "chat", "navigate", &json!({"url": "https://bücher.example/"})).await.unwrap();
        assert_eq!(c.opens.unwrap().host, "xn--bcher-kva.example");
        let long = format!("{}.example", "a".repeat(60) + "." + &"b".repeat(60) + "." + &"c".repeat(60) + "." + &"d".repeat(60));
        let c = approval_context(&state, None, "chat", "navigate", &json!({"url": format!("https://{long}/{}", "p".repeat(500))})).await.unwrap();
        let opens = c.opens.unwrap();
        assert_eq!(opens.host, long);
        assert!(opens.url.chars().count() <= 300 && opens.url.ends_with('…'));
    }

    #[tokio::test]
    async fn a_refused_address_is_refused_before_a_box() {
        let state = BrowserState::default();
        for bad in ["file:///x", "javascript:alert(1)", "about:blank", "", "https://", r"https://evil.example\@google.com", "https://paypal.com@evil.example/x", "https://u:p@example.com"] {
            assert!(approval_context(&state, None, "chat", "navigate", &json!({"url": bad})).await.is_err(), "{bad}");
        }
        assert!(approval_context(&state, None, "chat", "navigate", &json!({"url": "file:///x"})).await.unwrap_err().contains("Only http and https"));
    }

    #[tokio::test]
    async fn navigate_opens_the_form_it_showed() {
        let state = tab_state(&[]);
        let (cdp, seen) = fake_page(&page("L2"), "");
        run_tool_on(&state, &cdp, "chat", "navigate", &json!({"url": "EXAMPLE.com"}), &Approval::NotNeeded).await.unwrap();
        let nav = seen.lock().unwrap().iter().find(|m| m["method"] == "Page.navigate").cloned().unwrap();
        assert_eq!(nav["params"]["url"], "https://example.com/");
        // an address that only reads as another host to a person is refused here as well
        let err = run_tool_on(&state, &cdp, "chat", "navigate", &json!({"url": r"https://evil.example\@google.com"}), &Approval::NotNeeded).await.err();
        assert!(err.is_some());
        let err = run_tool_on(&state, &cdp, "chat", "navigate", &json!({"url": "https://a@evil.example"}), &Approval::NotNeeded).await.err();
        assert!(err.is_some());
        assert_eq!(methods(&seen).iter().filter(|m| *m == "Page.navigate").count(), 1);
    }

    #[tokio::test]
    async fn the_context_names_the_page_and_the_element_behind_a_ref() {
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        let p = page("L1");
        p.lock().unwrap().ax.insert(7, ("button".into(), "Pay \"now\"".into()));
        let (cdp, _) = fake_page(&p, "");
        let c = ask(&state, &cdp, "click", json!({"ref": "e1"})).await.unwrap();
        assert_eq!(c.url.as_deref(), Some("https://shop.example/cart?token=abc#top"));
        assert_eq!(c.host.as_deref(), Some("shop.example"));
        assert_eq!(c.title.as_deref(), Some("Cart"));
        // what is shown is what the page says now, not what the snapshot said
        assert_eq!(c.target.as_deref(), Some("button \"Pay \\\"now\\\"\""));
        assert_eq!(c.binding, Some(binding("L1", Some(7), Some("button Pay \"now\""))));
        // a type into a ref is for that element too
        let c = ask(&state, &cdp, "type", json!({"ref": "e1", "text": "x"})).await.unwrap();
        assert_eq!(c.binding.map(|b| b.node), Some(Some(7)));
        // actions that name no element are bound to the document alone
        for (tool, args) in [("scroll", json!({"dy": 5})), ("back", json!({}))] {
            let c = ask(&state, &cdp, tool, args).await.unwrap();
            assert_eq!((c.target, c.binding), (None, Some(binding("L1", None, None))), "{tool}");
        }
    }

    #[tokio::test]
    async fn the_name_is_the_pages_current_one_and_a_ref_that_is_gone_is_unknown() {
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        let p = page("L1");
        p.lock().unwrap().ax.insert(7, ("link".into(), "Delete  my\n account".into()));
        let (cdp, _) = fake_page(&p, "");
        let c = ask(&state, &cdp, "click", json!({"ref": "e1"})).await.unwrap();
        assert_eq!(c.target.as_deref(), Some("link \"Delete my account\""));
        assert_eq!(c.binding.unwrap().label.as_deref(), Some("link Delete my account"));
    }

    #[tokio::test]
    async fn the_context_gives_the_element_at_a_point_by_viewport_coordinates() {
        // on a page scrolled by 500, the hit test takes document coordinates
        let state = tab_state(&[]);
        let p = page("L1");
        p.lock().unwrap().page_y = 500.0;
        let (cdp, seen) = fake_page(&p, "");
        let c = ask(&state, &cdp, "click", json!({"x": 20, "y": 30})).await.unwrap();
        assert_eq!(c.target.as_deref(), Some("link \"Docs\""));
        let at = seen.lock().unwrap().iter().find(|m| m["method"] == "DOM.getNodeForLocation").cloned().unwrap();
        assert_eq!((at["params"]["x"].as_f64(), at["params"]["y"].as_f64()), (Some(20.0), Some(530.0)));
        // the element found is kept for the grant
        assert_eq!(c.binding, Some(at_point("L1", 5, "link Docs")));
    }

    #[tokio::test]
    async fn the_focused_element_is_found_for_text_and_keys_and_kept() {
        let state = tab_state(&[]);
        let (cdp, seen) = fake_page(&page("L1"), "");
        for (tool, args) in [("type", json!({"text": "hello"})), ("key", json!({"keys": "a"})), ("key", json!({"keys": "Enter"}))] {
            let c = ask(&state, &cdp, tool, args).await.unwrap();
            assert_eq!(c.target.as_deref(), Some("textbox \"Search\""), "{tool}");
            assert_eq!(c.binding, Some(binding("L1", Some(5), Some("textbox Search"))));
        }
        // what was typed is never sent to the browser to find the element
        assert!(!seen.lock().unwrap().iter().any(|m| m.to_string().contains("hello")));
    }

    #[tokio::test]
    async fn a_tag_the_page_chose_never_shows_unquoted() {
        let state = tab_state(&[]);
        let p = page("L1");
        p.lock().unwrap().focused_role = "generic".into();
        let (cdp, _) = fake_page(&p, "");
        for (tag, shown) in [("a\u{a0}verified\u{a0}by\u{a0}openterm", "element"), ("div", "div"), ("my-widget", "element")] {
            p.lock().unwrap().focused_tag = tag.into();
            let c = ask(&state, &cdp, "type", json!({"text": "x"})).await.unwrap();
            assert_eq!(c.target.as_deref(), Some(shown), "{tag:?}");
        }
    }

    #[tokio::test]
    async fn the_page_text_in_the_context_is_one_clean_line_of_at_most_300_characters() {
        let name = format!("Say \"hi\"\nnow\u{202e}evil\u{200b}{}", "x".repeat(400));
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        let p = page("L1");
        p.lock().unwrap().ax.insert(7, ("button".into(), name));
        p.lock().unwrap().title = format!("T\u{202e}itle\n{}", "y".repeat(400));
        let (cdp, _) = fake_page(&p, "");
        let c = ask(&state, &cdp, "click", json!({"ref": "e1"})).await.unwrap();
        let target = c.target.clone().unwrap();
        // the closing quote is never lost to the cut, and the cut is marked
        assert!(target.ends_with("…\""), "{target}");
        for text in [target, c.title.unwrap()] {
            assert!(text.chars().count() <= 300, "{}", text.chars().count());
            assert!(!text.chars().any(|c| c.is_control() || crate::board_mcp::is_bidi(c) || crate::board_mcp::is_invisible(c)), "{text:?}");
        }
        assert_eq!(shown(&"a".repeat(1000)).chars().count(), 300);
        assert_eq!(shown("a\u{202e}b\u{200d}c\td\n e"), "abc d e");
    }

    #[tokio::test]
    async fn the_host_of_the_page_is_sent_whole() {
        let state = tab_state(&[]);
        let p = page("L1");
        let long = format!("{}.example", ["a".repeat(60), "b".repeat(60), "c".repeat(60), "d".repeat(60)].join("."));
        p.lock().unwrap().url = format!("https://{long}/{}", "p".repeat(500));
        let (cdp, _) = fake_page(&p, "");
        let c = ask(&state, &cdp, "scroll", json!({"dy": 1})).await.unwrap();
        assert_eq!(c.host.as_deref(), Some(long.as_str()));
        assert!(c.url.as_ref().unwrap().ends_with('…'));
        assert_eq!(c.event()["host"], json!(long));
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
        assert_eq!(c.event(), json!({"url": "https://shop.example/cart?token=abc#top", "host": "shop.example", "title": "Cart", "target": "button \"Go\""}));
        // what is kept (the audit log) does not
        assert_eq!(c.kept(), Some(("https://shop.example/cart".to_string(), Some("button \"Go\"".to_string()))));
        // no page, nothing kept; navigate shows where it goes
        let c = approval_context(&BrowserState::default(), None, "chat", "navigate", &json!({"url": "example.com"})).await.unwrap();
        assert_eq!(c.event(), json!({"opens": {"url": "https://example.com/", "host": "example.com"}}));
        assert_eq!(c.kept(), None);
    }

    // The grant: it holds for the document it was given for, and for the node behind a ref.

    fn bound(loader: &str, node: Option<i64>) -> Approval {
        Approval::Bound(binding(loader, node, None))
    }

    fn clicked(seen: &Seen) -> bool {
        methods(seen).iter().any(|m| m.starts_with("Input.dispatch"))
    }

    /// Nothing the tool does to a page reached the browser.
    fn no_effect(seen: &Seen) -> bool {
        let sent = methods(seen);
        !clicked(seen) && !sent.iter().any(|m| matches!(m.as_str(), "DOM.focus" | "Input.insertText" | "Page.navigateToHistoryEntry"))
    }

    #[tokio::test]
    async fn an_approval_holds_for_the_same_document() {
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        let (cdp, seen) = fake_page(&page("L1"), "");
        let ok = Approval::Bound(binding("L1", Some(7), Some("button Go")));
        run_tool_on(&state, &cdp, "chat", "click", &json!({"ref": "e1"}), &ok).await.unwrap();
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
        assert!(no_effect(&seen), "{:?}", methods(&seen));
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
        assert!(no_effect(&seen), "{:?}", methods(&seen));
        // the refs were dropped (the document moved on): not the node either
        let state = tab_state(&[]);
        let err = run_tool_on(&state, &cdp, "chat", "click", &json!({"ref": "e1"}), &bound("L1", Some(7))).await.err();
        assert_eq!(err.as_deref(), Some(CHANGED));
    }

    #[tokio::test]
    async fn an_approval_is_refused_when_the_node_now_has_another_role_or_name() {
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        let p = page("L1");
        let (cdp, seen) = fake_page(&p, "");
        let ok = Approval::Bound(binding("L1", Some(7), Some("button Go")));
        // whitespace alone is no change
        p.lock().unwrap().ax.insert(7, ("button".into(), " Go\n".into()));
        run_tool_on(&state, &cdp, "chat", "click", &json!({"ref": "e1"}), &ok).await.unwrap();
        for (role, name) in [("button", "Delete"), ("link", "Go")] {
            seen.lock().unwrap().clear();
            p.lock().unwrap().ax.insert(7, (role.into(), name.into()));
            for (tool, args) in [("click", json!({"ref": "e1"})), ("type", json!({"ref": "e1", "text": "x"}))] {
                let err = run_tool_on(&state, &cdp, "chat", tool, &args, &ok).await.err();
                assert_eq!(err.as_deref(), Some(CHANGED), "{tool} {role} {name}");
            }
            assert!(no_effect(&seen));
        }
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
            ("click", json!({"ref": "e1"}), "DOM.getContentQuads"),
            ("click", json!({"x": 5, "y": 5}), "Page.getLayoutMetrics"),
            ("type", json!({"ref": "e1", "text": "x"}), "DOM.describeNode"),
            ("type", json!({"text": "x"}), "Page.getFrameTree"),
            ("key", json!({"keys": "a"}), "Page.getFrameTree"),
            ("scroll", json!({"dy": 1}), "Page.getLayoutMetrics"),
            ("back", json!({}), "Page.getNavigationHistory"),
        ] {
            let state = tab_state(&[("e1", 7, "button", "Go")]);
            let p = page("L1");
            // the first read of the page (the early check) still sees L1
            p.lock().unwrap().switch = Some((at, 0, "L2".into()));
            let (cdp, seen) = fake_page(&p, "");
            let node = args["ref"].is_string().then_some(7);
            let result = run_tool_on(&state, &cdp, "chat", tool, &args, &bound("L1", node)).await;
            assert_eq!(result.err().as_deref(), Some(CHANGED), "{tool} {args}");
            assert!(no_effect(&seen), "{tool}: {:?}", methods(&seen));
        }
    }

    #[tokio::test]
    async fn a_click_is_checked_again_between_the_move_and_the_press() {
        // the page's mouse-move handler navigates: the press must not land on the new page
        for args in [json!({"ref": "e1"}), json!({"x": 20, "y": 20})] {
            let state = tab_state(&[("e1", 7, "button", "Go")]);
            let p = page("L1");
            p.lock().unwrap().switch = Some(("Input.dispatchMouseEvent", 0, "L2".into()));
            let (cdp, seen) = fake_page(&p, "");
            let ok = Approval::Bound(binding("L1", args["ref"].is_string().then_some(7), None));
            let err = run_tool_on(&state, &cdp, "chat", "click", &args, &ok).await.err();
            assert_eq!(err.as_deref(), Some(CHANGED), "{args}");
            let sent: Vec<String> = seen.lock().unwrap().iter().filter(|m| m["method"] == "Input.dispatchMouseEvent").map(|m| m["params"]["type"].as_str().unwrap().to_string()).collect();
            assert_eq!(sent, ["mouseMoved"], "{args}");
        }
    }

    #[tokio::test]
    async fn the_user_taking_over_during_the_page_check_stops_every_tool() {
        // control moves while the page is being checked: the check comes before the control check
        for (tool, args, skip) in [
            ("click", json!({"ref": "e1"}), 1),
            ("click", json!({"x": 5, "y": 5}), 1),
            ("type", json!({"ref": "e1", "text": "x"}), 1),
            ("type", json!({"text": "x"}), 1),
            ("key", json!({"keys": "a"}), 1),
            ("key", json!({"keys": "Enter"}), 1),
            ("scroll", json!({"dy": 1}), 1),
            ("back", json!({}), 1),
        ] {
            let state = Arc::new(tab_state(&[("e1", 7, "button", "Go")]));
            let p = page("L1");
            p.lock().unwrap().take_over = Some(("Page.getFrameTree", skip, state.clone()));
            let (cdp, seen) = fake_page(&p, "");
            let ok = Approval::Bound(binding("L1", args["ref"].is_string().then_some(7), Some("button Go")));
            let err = run_tool_on(&state, &cdp, "chat", tool, &args, &ok).await.err();
            assert_eq!(err.as_deref(), Some(TAKEN_OVER), "{tool} {args}");
            assert!(no_effect(&seen), "{tool} {args}: {:?}", methods(&seen));
        }
    }

    /// The last request before the input is the one check of the focus.
    fn ends_with_the_focus_check(seen: &Seen, input: &str) -> bool {
        let log = seen.lock().unwrap();
        let Some(at) = log.iter().position(|m| m["method"] == input) else { return false };
        at >= 1 && log[at - 1]["method"] == "Runtime.callFunctionOn" && log[at - 1]["params"]["functionDeclaration"].as_str().is_some_and(|d| d.contains("/*final*/"))
    }

    #[tokio::test]
    async fn one_check_of_the_focus_is_the_last_round_trip_before_text_and_keys_also_for_an_approved_field() {
        let state = tab_state(&[("e1", 7, "textbox", "Name")]);
        let (cdp, seen) = fake_page(&page("L1"), "");
        let named = Approval::Bound(binding("L1", Some(7), Some("button Go")));
        let at_ask = Approval::Bound(binding("L1", Some(5), Some("link Docs")));
        for (tool, args, ok, last) in [
            ("type", json!({"text": "x"}), bound("L1", None), "Input.insertText"),
            ("key", json!({"keys": "a"}), bound("L1", None), "Input.dispatchKeyEvent"),
            ("type", json!({"ref": "e1", "text": "x"}), named.clone(), "Input.insertText"),
            ("type", json!({"text": "x"}), at_ask.clone(), "Input.insertText"),
            ("key", json!({"keys": "a"}), at_ask.clone(), "Input.dispatchKeyEvent"),
            ("key", json!({"keys": "Enter"}), at_ask.clone(), "Input.dispatchKeyEvent"),
        ] {
            seen.lock().unwrap().clear();
            let r = run_tool_on(&state, &cdp, "chat", tool, &args, &ok).await;
            assert!(r.is_ok(), "{tool} {args}: {:?}", r.as_ref().err());
            assert!(ends_with_the_focus_check(&seen, last), "{tool} {args}: {:?}", methods(&seen));
            // the document, the name and the password read all come before it
            let sent = methods(&seen);
            let check = sent.iter().rposition(|m| m == "Runtime.callFunctionOn").unwrap();
            assert!(sent[check + 1..].iter().all(|m| m.starts_with("Input.")), "{sent:?}");
        }
    }

    #[tokio::test]
    async fn a_focus_that_changed_in_the_last_moment_gets_neither_text_nor_keys() {
        let state = tab_state(&[("e1", 7, "textbox", "Name")]);
        let p = page("L1");
        let (cdp, seen) = fake_page(&p, "");
        for (verdict, expected) in [("password", PASSWORD), ("moved", FOCUS_MOVED)] {
            p.lock().unwrap().last_focus = verdict.into();
            let named = Approval::Bound(binding("L1", Some(7), Some("button Go")));
            for (tool, args, ok) in [
                ("type", json!({"text": "x"}), bound("L1", None)),
                ("key", json!({"keys": "a"}), bound("L1", None)),
                ("type", json!({"ref": "e1", "text": "x"}), named),
                ("type", json!({"ref": "e1", "text": "x"}), Approval::NotNeeded),
            ] {
                seen.lock().unwrap().clear();
                let err = run_tool_on(&state, &cdp, "chat", tool, &args, &ok).await.err();
                let want = if verdict == "moved" && args["ref"].is_string() { "e1 cannot take the focus." } else { expected };
                assert_eq!(err.as_deref(), Some(want), "{verdict} {tool} {args}");
                assert!(!methods(&seen).iter().any(|m| m == "Input.insertText" || m == "Input.dispatchKeyEvent"), "{verdict} {tool}");
            }
        }
    }

    #[tokio::test]
    async fn text_goes_only_to_the_element_the_user_approved() {
        // (a) a ref that does not take the focus: the focus stays on something else
        let state = tab_state(&[("e1", 7, "textbox", "Name")]);
        let p = page("L1");
        p.lock().unwrap().outside = true;
        let (cdp, seen) = fake_page(&p, "");
        let err = run_tool_on(&state, &cdp, "chat", "type", &json!({"ref": "e1", "text": "x"}), &Approval::NotNeeded).await.err();
        assert_eq!(err.as_deref(), Some("e1 cannot take the focus."));
        assert!(!methods(&seen).contains(&"Input.insertText".to_string()));
        // (c) text and keys without a ref go to the element found when the user was asked
        for (tool, args) in [("type", json!({"text": "x"})), ("key", json!({"keys": "a"})), ("key", json!({"keys": "Enter"}))] {
            seen.lock().unwrap().clear();
            let ok = Approval::Bound(binding("L1", Some(5), Some("link Docs")));
            let err = run_tool_on(&state, &cdp, "chat", tool, &args, &ok).await.err();
            assert_eq!(err.as_deref(), Some(FOCUS_MOVED), "{tool}");
            assert!(no_effect(&seen), "{tool}");
        }
        p.lock().unwrap().outside = false;
        run_tool_on(&state, &cdp, "chat", "type", &json!({"ref": "e1", "text": "x"}), &Approval::NotNeeded).await.unwrap();
        run_tool_on(&state, &cdp, "chat", "type", &json!({"text": "x"}), &Approval::Bound(binding("L1", Some(5), Some("link Docs")))).await.unwrap();
    }

    #[tokio::test]
    async fn the_name_of_the_element_is_compared_for_a_point_and_for_the_focus_too() {
        let state = tab_state(&[]);
        let p = page("L1");
        let (cdp, seen) = fake_page(&p, "");
        // the asking keeps the name of the element it found
        let c = ask(&state, &cdp, "click", json!({"x": 20, "y": 30})).await.unwrap();
        assert_eq!(c.binding, Some(at_point("L1", 5, "link Docs")));
        p.lock().unwrap().ax.insert(5, ("button".into(), "Delete".into()));
        for (tool, args) in [("click", json!({"x": 20, "y": 30})), ("type", json!({"text": "x"})), ("key", json!({"keys": "a"})), ("key", json!({"keys": "Enter"}))] {
            seen.lock().unwrap().clear();
            let ok = Approval::Bound(c.binding.clone().unwrap());
            let err = run_tool_on(&state, &cdp, "chat", tool, &args, &ok).await.err();
            assert_eq!(err.as_deref(), Some(CHANGED), "{tool}");
            assert!(no_effect(&seen), "{tool}: {:?}", methods(&seen));
        }
        // the same for the focus found when asked
        p.lock().unwrap().ax.insert(5, ("textbox".into(), "Search".into()));
        let c = ask(&state, &cdp, "type", json!({"text": "x"})).await.unwrap();
        assert_eq!(c.binding, Some(binding("L1", Some(5), Some("textbox Search"))));
    }

    #[tokio::test]
    async fn a_click_goes_only_to_the_element_the_user_approved() {
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        let p = page("L1");
        let (cdp, seen) = fake_page(&p, "");
        let by_ref = Approval::Bound(binding("L1", Some(7), Some("button Go")));
        let by_point = Approval::Bound(binding("L1", Some(5), Some("link Docs")));
        // a ref: something covers it
        p.lock().unwrap().covered = true;
        for ok in [by_ref.clone(), Approval::NotNeeded] {
            let err = run_tool_on(&state, &cdp, "chat", "click", &json!({"ref": "e1"}), &ok).await.err();
            assert_eq!(err.as_deref(), Some(COVERED));
        }
        // a point: the node found there is not the one found when asked
        p.lock().unwrap().covered = false;
        p.lock().unwrap().hit_node = 6;
        let err = run_tool_on(&state, &cdp, "chat", "click", &json!({"x": 20, "y": 20}), &by_point).await.err();
        assert_eq!(err.as_deref(), Some(COVERED));
        assert!(no_effect(&seen), "{:?}", methods(&seen));
        // a point without an element found at ask time has nothing to hold the element to
        run_tool_on(&state, &cdp, "chat", "click", &json!({"x": 20, "y": 20}), &bound("L1", None)).await.unwrap();
        p.lock().unwrap().hit_node = 5;
        run_tool_on(&state, &cdp, "chat", "click", &json!({"ref": "e1"}), &by_ref).await.unwrap();
        run_tool_on(&state, &cdp, "chat", "click", &json!({"x": 20, "y": 20}), &by_point).await.unwrap();
    }

    #[tokio::test]
    async fn asking_and_clicking_find_the_element_at_a_point_by_the_same_request() {
        let state = tab_state(&[]);
        let p = page("L1");
        p.lock().unwrap().page_y = 300.0;
        let (cdp, seen) = fake_page(&p, "");
        let c = ask(&state, &cdp, "click", json!({"x": 20, "y": 30})).await.unwrap();
        run_tool_on(&state, &cdp, "chat", "click", &json!({"x": 20, "y": 30}), &Approval::Bound(c.binding.unwrap())).await.unwrap();
        let asked: Vec<Value> = seen.lock().unwrap().iter().filter(|m| m["method"] == "DOM.getNodeForLocation").map(|m| m["params"].clone()).collect();
        assert!(asked.len() >= 3, "{asked:?}");
        assert!(asked.iter().all(|a| a == &asked[0]), "{asked:?}");
    }

    #[tokio::test]
    async fn a_point_names_and_holds_the_control_around_the_element_there() {
        let state = tab_state(&[]);
        let p = page("L1");
        p.lock().unwrap().control = Some(7);
        let (cdp, seen) = fake_page(&p, "");
        let args = json!({"x": 20, "y": 30});
        let c = ask(&state, &cdp, "click", args.clone()).await.unwrap();
        assert_eq!(c.target.as_deref(), Some("button \"Go\""));
        let b = c.binding.unwrap();
        assert_eq!((b.node, b.label.as_deref(), b.control.clone()), (Some(5), Some("link Docs"), Some((7, "button Go".to_string()))));
        let ok = Approval::Bound(b);
        run_tool_on(&state, &cdp, "chat", "click", &args, &ok).await.unwrap();
        seen.lock().unwrap().clear();
        // another control around the same element, and the same control with another name
        p.lock().unwrap().control = Some(9);
        assert_eq!(run_tool_on(&state, &cdp, "chat", "click", &args, &ok).await.err().as_deref(), Some(COVERED));
        p.lock().unwrap().control = Some(7);
        p.lock().unwrap().ax.insert(7, ("button".into(), "Delete".into()));
        assert_eq!(run_tool_on(&state, &cdp, "chat", "click", &args, &ok).await.err().as_deref(), Some(CHANGED));
        assert!(no_effect(&seen), "{:?}", methods(&seen));
    }

    #[tokio::test]
    async fn a_mouse_move_that_went_elsewhere_gets_no_press() {
        let state = tab_state(&[("e1", 7, "button", "Go")]);
        let p = page("L1");
        p.lock().unwrap().strayed = true;
        let (cdp, seen) = fake_page(&p, "");
        for (args, ok) in [(json!({"ref": "e1"}), binding("L1", Some(7), Some("button Go"))), (json!({"x": 20, "y": 20}), binding("L1", Some(5), Some("link Docs")))] {
            seen.lock().unwrap().clear();
            let err = run_tool_on(&state, &cdp, "chat", "click", &args, &Approval::Bound(ok)).await.err();
            assert_eq!(err.as_deref(), Some(COVERED), "{args}");
            let sent: Vec<Value> = seen.lock().unwrap().iter().filter(|m| m["method"] == "Input.dispatchMouseEvent").map(|m| m["params"]["type"].clone()).collect();
            assert_eq!(sent, ["mouseMoved"], "{args}");
        }
    }

    #[test]
    fn the_frame_around_a_frame_comes_from_the_tree() {
        let tree = json!({"frame": {"id": "main"}, "childFrames": [{"frame": {"id": "a"}}, {"frame": {"id": "b"}, "childFrames": [{"frame": {"id": "c"}}]}]});
        assert_eq!(parent_frame(&tree, "c").as_deref(), Some("b"));
        assert_eq!(parent_frame(&tree, "b").as_deref(), Some("main"));
        assert_eq!((parent_frame(&tree, "main"), parent_frame(&tree, "x")), (None, None));
    }

    #[test]
    fn a_point_is_told_inside_a_turned_box() {
        let turned = [50.0, 0.0, 100.0, 50.0, 50.0, 100.0, 0.0, 50.0];
        let mirrored = [0.0, 50.0, 50.0, 100.0, 100.0, 50.0, 50.0, 0.0];
        for quad in [turned, mirrored] {
            assert!(quad_has(&quad, 50.0, 50.0) && quad_has(&quad, 50.0, 2.0));
            assert!(!quad_has(&quad, 10.0, 10.0) && !quad_has(&quad, 90.0, 90.0) && !quad_has(&quad, 101.0, 50.0));
        }
        assert!(!quad_has(&[], 0.0, 0.0));
    }

    #[tokio::test]
    async fn a_pseudo_element_or_a_text_node_is_read_as_the_element_around_it() {
        let state = tab_state(&[]);
        let p = page("L1");
        p.lock().unwrap().hit_pseudo = true;
        let (cdp, _) = fake_page(&p, "");
        let c = ask(&state, &cdp, "click", json!({"x": 20, "y": 30})).await.unwrap();
        assert_eq!(c.binding.map(|b| b.node), Some(Some(12)));
        // and again when clicking: the same node, so a click on an icon is not refused
        let c = ask(&state, &cdp, "click", json!({"x": 20, "y": 30})).await.unwrap();
        run_tool_on(&state, &cdp, "chat", "click", &json!({"x": 20, "y": 30}), &Approval::Bound(c.binding.unwrap())).await.unwrap();
    }

    #[tokio::test]
    async fn a_click_on_a_ref_checks_control_before_it_scrolls() {
        let state = Arc::new(tab_state(&[("e1", 7, "button", "Go")]));
        let p = page("L1");
        p.lock().unwrap().take_over = Some(("DOM.describeNode", 0, state.clone()));
        let (cdp, seen) = fake_page(&p, "");
        let err = run_tool_on(&state, &cdp, "chat", "click", &json!({"ref": "e1"}), &Approval::NotNeeded).await.err();
        assert_eq!(err.as_deref(), Some(TAKEN_OVER));
        assert!(!methods(&seen).contains(&"DOM.scrollIntoViewIfNeeded".to_string()), "{:?}", methods(&seen));
    }

    #[test]
    fn a_bare_local_address_keeps_its_port() {
        assert_eq!(check_url("localhost:443").unwrap(), "http://localhost:443/");
        assert_eq!(check_url("localhost:80").unwrap(), "http://localhost/");
        assert_eq!(check_url("127.0.0.1:443/x").unwrap(), "http://127.0.0.1:443/x");
        assert_eq!(check_url("[::1]:443").unwrap(), "http://[::1]:443/");
        assert_eq!(check_url("example.com:80").unwrap(), "https://example.com:80/");
        assert_eq!(check_url("example.com:443").unwrap(), "https://example.com/");
    }

    #[test]
    fn a_dialog_is_told_before_any_kind_of_result_and_cannot_pass_as_a_line_of_ours() {
        let waits = |kind, text: &str| Waits { kind, text: text.into() };
        let one = |kind, end| Ended { dialog: waits(kind, "a\nurl: \"x\""), end };
        let ended = |kind, end| ended_note(&Untold { ended: vec![one(kind, end)], dropped: 0 });
        assert!(waits_note(&waits("alert", "a\nurl: \"x\"")).starts_with(r#"The page shows an alert dialog that waits for the user to answer it. It says: "a url: \"x\"". Only"#));
        assert!(waits_note(&waits("confirm", &"é".repeat(5_000))).chars().count() < 420);
        assert_eq!(ended("confirm", End::Ok), r#"The user answered the page's confirm dialog with OK. It said: "a url: \"x\"""#);
        let more = ended_note(&Untold { ended: vec![one("prompt", End::Cancel), one("alert", End::Ok)], dropped: 3 });
        assert_eq!(more.lines().collect::<Vec<_>>(), [r#"The user answered the page's prompt dialog with Cancel. It said: "a url: \"x\"""#, r#"The user closed the page's alert dialog. It said: "a url: \"x\"""#, "Dialogs that ended and are not listed here: 3."]);
        assert!(ended("alert", End::Cancel).starts_with("The user closed the page's alert dialog. "));
        assert!(ended("confirm", End::Unanswered).starts_with("The page's confirm dialog closed without an answer. "));
        assert!(ended("alert", End::PageClosed).starts_with("The user closed the page while it showed its alert dialog. "));
        assert!(matches!(with_note(Ok(Output::Text("t".into())), "n".into()), Ok(Output::Text(t)) if t == "n\nt"));
        assert!(matches!(with_note(Ok(Output::Image { png_base64: "AA".into(), note: None }), "n".into()), Ok(Output::Image { note: Some(n), .. }) if n == "n"));
        assert!(matches!(with_note(Ok(Output::Image { png_base64: "AA".into(), note: Some("m".into()) }), "n".into()), Ok(Output::Image { note: Some(n), .. }) if n == "n\nm"));
        assert_eq!(with_note(Err("e".into()), "n".into()).err().as_deref(), Some("n\ne"));
    }

    // ----- Real browser -----

    use crate::browser_dialog::{Answer, answer_with};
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
                        "/m" => ("<title>M</title><body onmousemove=\"location.href='/b'\"><button id=b>Go</button>".to_string(), ""),
                        "/outer" => (format!("<title>O</title><iframe src=\"http://127.0.0.1:{port}/frame\" style=\"position:absolute;left:100px;top:100px;width:300px;height:200px\"></iframe>"), ""),
                        "/frame" => ("<button id=t style=\"position:absolute;left:5px;top:5px;width:80px;height:30px\" onclick=\"fetch('/hit')\">in</button>".to_string(), ""),
                        // a frame of the same site but another origin: the port of another server
                        near if near.starts_with("/near/") => (format!("<title>N</title><iframe id=f src=\"http://localhost:{}/whole\" style=\"position:absolute;left:100px;top:100px;width:300px;height:200px\"></iframe>", &near[6..]), ""),
                        // the same, with a frame of the page's own origin inside that frame
                        around if around.starts_with("/around/") => (format!("<title>N</title><iframe id=f src=\"http://localhost:{}/nest/{port}\" style=\"position:absolute;left:100px;top:100px;width:300px;height:200px\"></iframe>", &around[8..]), ""),
                        nest if nest.starts_with("/nest/") => (format!("<iframe src=\"http://localhost:{}/whole\" style=\"position:absolute;left:0;top:0;width:280px;height:180px\"></iframe>", &nest[6..]), ""),
                        "/whole" => ("<button style=\"position:absolute;left:5px;top:5px;width:80px;height:30px\">in</button><p>plain</p><script>document.addEventListener('click', (e) => fetch('/hit-' + e.target.localName))</script>".to_string(), ""),
                        // a page with a sandboxed frame of another site, which opens a window at the page's own site
                        "/victim" => (format!("<title>V</title><body style=\"margin:0\"><iframe sandbox=\"allow-scripts allow-popups\" src=\"http://localhost:{port}/ad\" style=\"border:0;width:600px;height:400px\"></iframe>"), "Set-Cookie: s=1; SameSite=Strict; Path=/\r\n"),
                        "/ad" => (format!("<body style=\"margin:0\"><button style=\"width:500px;height:300px\" onclick=\"window.open('http://127.0.0.1:{port}/act?do=1')\">ad</button>"), ""),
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
                Output::Image { png_base64, .. } => Ok(format!("image:{}", png_base64.len())),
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

        /// Makes `e1` a ref to the node an expression of the page gives (a text node, a node in a
        /// shadow root), as a snapshot would for an element it listed.
        async fn forge_ref(&self, expression: &str) -> String {
            let found = self.cdp.call("Runtime.evaluate", json!({"expression": expression, "returnByValue": false}), Some(&self.session)).await.unwrap();
            let id = found["result"]["objectId"].as_str().unwrap_or_else(|| panic!("no node for {expression}: {found}"));
            let node = self.cdp.call("DOM.describeNode", json!({"objectId": id}), Some(&self.session)).await.unwrap()["node"]["backendNodeId"].as_i64().unwrap();
            self.state.set_refs("chat", HashMap::from([("e1".to_string(), browser::RefInfo { node, role: "button".into(), name: String::new() })]));
            "e1".into()
        }

        /// A click as a person makes it, by raw mouse events.
        async fn raw_click(&self, x: f64, y: f64) {
            for (kind, n) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 1)] {
                self.cdp.call("Input.dispatchMouseEvent", json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": n}), Some(&self.session)).await.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }

        async fn hits(&self) -> i64 {
            self.eval("window.hit || 0").await.as_i64().unwrap_or(-1)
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

        // A window a frame opened is closed: the page around the frame did not ask for it, and
        // loading it there would send that page's own cookies.
        page.tool("navigate", json!({"url": format!("127.0.0.1:{port}/victim")})).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let mut events = state.subscribe();
        page.raw_click(100.0, 100.0).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let mut opened = 0;
        while let Ok(ev) = events.try_recv() {
            let info = &ev.params["targetInfo"];
            opened += usize::from(ev.method == "Target.targetCreated" && info["type"] == "page" && info["openerId"].as_str().is_some_and(|o| !o.is_empty()));
        }
        assert_eq!(opened, 1, "the frame opened no window, so nothing was tested");
        assert_eq!(page.title_and_url().await, ("V".into(), format!("http://127.0.0.1:{port}/victim")));
        assert_eq!(page.popups().await, 0);
        let acts: Vec<_> = log.lock().unwrap().iter().filter(|r| r.0.starts_with("/act")).cloned().collect();
        assert!(acts.iter().all(|(_, cookie, site)| cookie.is_empty() && site == "cross-site"), "{acts:?}");
    }

    /// The line the agent gets for a dialog that waits.
    const ASKS: &str = r#"The page shows a confirm dialog that waits for the user to answer it. It says: "Delete \"it\"? url: x". Only the user can answer it. Call browser_snapshot to wait for the answer."#;

    /// The number of the dialog that waits in the chat's page.
    async fn dialog_no(state: &BrowserState, chat: &str) -> u64 {
        for _ in 0..200 {
            if let Some(d) = state.pane().dialogs.list().iter().find(|d| d["chatId"] == chat) {
                return d["dialog"].as_u64().unwrap();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no dialog waits in {chat}");
    }

    async fn answer(state: &BrowserState, cdp: &Cdp, chat: &str, answer: Answer) {
        let id = dialog_no(state, chat).await;
        answer_with(state, cdp, chat, id, answer).await.unwrap();
        for _ in 0..200 {
            if state.pane().dialogs.list().iter().all(|d| d["dialog"] != id) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the dialog did not close");
    }

    /// A page dialog waits for the user: the agent's call comes back at once, nothing more is done in the
    /// page, and the next result after the answer tells what the user chose.
    #[tokio::test]
    #[ignore]
    async fn real_a_dialog_waits_for_the_user_and_the_agent_is_told() {
        let (state, _cleanup, cdp, session) = boot().await;
        let heard = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let sink = heard.clone();
        state.set_sink(std::sync::Arc::new(move |name, payload| sink.lock().unwrap().push_str(&format!("{name} {payload}\n"))));
        let mut bus = state.subscribe();
        let page = Real { state: &state, cdp: cdp.clone(), session };
        page.open_page(r#"<title>d</title><button id=c onclick="document.title=String(confirm('Delete &quot;it&quot;?\nurl: x'))">Del</button><button id=p onclick="setTimeout(()=>{got=prompt('Your name?','Ann');document.title='thanks'},100)">Ask</button>"#).await;
        let del = page.ref_of("button \"Del\"").await;
        for (choice, title, said) in [(Answer::Ok(None), "true", "OK"), (Answer::Cancel, "false", "Cancel")] {
            let started = std::time::Instant::now();
            let after = page.tool("click", json!({"ref": del})).await.unwrap();
            assert_eq!(after, format!("{ASKS}\n{CUT_SHORT}"));
            assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
            let before = page.title_and_url().await.0;
            for (tool, args) in [("click", json!({"ref": del})), ("key", json!({"keys": "Enter"})), ("type", json!({"text": "x"})), ("navigate", json!({"url": "https://example.com"})), ("scroll", json!({"dy": 9})), ("back", json!({})), ("snapshot", json!({})), ("screenshot", json!({}))] {
                assert_eq!(page.tool(tool, args).await.err().as_deref(), Some(ASKS), "{tool}");
            }
            assert_eq!(page.title_and_url().await.0, before, "the dialog was answered by somebody");
            answer(&state, &cdp, "chat", choice).await;
            let next = page.tool("snapshot", json!({})).await.unwrap();
            assert_eq!(next.lines().next(), Some(format!(r#"The user answered the page's confirm dialog with {said}. It said: "Delete \"it\"? url: x""#).as_str()));
            assert!(next.contains(&format!("title: \"{title}\"")), "{next}");
            // once only
            assert!(!page.tool("snapshot", json!({})).await.unwrap().contains("dialog"));
        }

        // a prompt: what the user typed reaches the page and nobody else
        let ask = page.ref_of("button \"Ask\"").await;
        let mut results = page.tool("click", json!({"ref": ask})).await.unwrap();
        assert!(results.contains("prompt dialog that waits") && !results.contains("Ann"), "{results}");
        answer(&state, &cdp, "chat", Answer::Ok(Some("hunter2 ś".into()))).await;
        results += &page.tool("snapshot", json!({})).await.unwrap();
        assert!(results.contains("prompt dialog with OK") && results.contains("thanks"), "{results}");
        assert_eq!(page.eval("got").await, json!("hunter2 ś"));
        while let Ok(ev) = bus.try_recv() {
            results += &ev.params.to_string();
        }
        assert!(!results.contains("hunter2") && !heard.lock().unwrap().contains("hunter2"), "the typed text was passed on");

        // what the page said while the user held the browser is not for the agent
        state.set_control("chat", Control::User);
        drop(cdp.start("Runtime.evaluate", json!({"expression": "alert('private')"}), Some(&page.session)));
        dialog_no(&state, "chat").await;
        assert_eq!(page.tool("snapshot", json!({})).await.err().as_deref(), Some(TAKEN_OVER));
        answer(&state, &cdp, "chat", Answer::Ok(None)).await;
        state.set_control("chat", Control::Agent);
        assert!(!page.tool("snapshot", json!({})).await.unwrap().contains("private"));
    }

    /// Runs `call` while the dialog of the chat waits, and says whether it was still waiting when `then` began.
    async fn held<T>(call: impl Future<Output = T>, then: impl Future<Output = ()>) -> (T, bool) {
        let done = std::cell::Cell::new(false);
        let call = async { let r = call.await; done.set(true); r };
        let then = async { tokio::time::sleep(Duration::from_millis(400)).await; let waited = !done.get(); then.await; waited };
        tokio::join!(call, then)
    }

    /// The call after the one a dialog ended waits for the user's answer, then goes on, and an action is
    /// checked again first.
    #[tokio::test]
    #[ignore]
    async fn real_the_next_call_waits_for_the_answer_and_is_checked_again() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let call = async |name: &str, args: Value, approval: Approval| {
            once_answered(&state, "chat", || Ok(())).await?;
            match run_tool_on(&state, &cdp, "chat", name, &args, &approval).await? { Output::Text(t) => Ok::<_, String>(t), _ => Ok("image".into()) }
        };
        let html = r#"<title>d</title><button id=c onclick="document.title=String(confirm('Sure?'))">Del</button><button id=g onclick="document.title='went'">Go</button>"#;
        let ask = async |js: &str| { drop(cdp.start("Runtime.evaluate", json!({"expression": js}), Some(&state.tab_ids("chat").unwrap().1))); dialog_no(&state, "chat").await; };

        // a read: the first call comes back at once, the next one has the answer and the page after it
        page.open_page(html).await;
        let del = page.ref_of("button \"Del\"").await;
        assert!(page.tool("click", json!({"ref": del})).await.unwrap().contains("Call browser_snapshot to wait"));
        let (next, waited) = held(call("snapshot", json!({}), Approval::NotNeeded), answer(&state, &cdp, "chat", Answer::Cancel)).await;
        let next = next.unwrap();
        assert!(waited, "the call did not wait: {next}");
        assert!(next.starts_with("The user answered the page's confirm dialog with Cancel.") && next.contains("title: \"false\""), "{next}");

        // an approved action goes on when its page and element are as they were
        let go = json!({"ref": page.ref_of("button \"Go\"").await});
        let approval = Approval::Bound(approval_context(&state, Some(&cdp), "chat", "click", &go).await.unwrap().binding.unwrap());
        ask("confirm('go on?')").await;
        let (done, waited) = held(call("click", go.clone(), approval), answer(&state, &cdp, "chat", Answer::Ok(None))).await;
        let done = done.unwrap();
        assert!(waited && done.contains("with OK") && done.contains("title: \"went\""), "{done}");
        // and not when the answer changed them: it says so, with the answer
        for change in ["if(confirm('x'))g.textContent='Pay'", "if(confirm('x'))g.remove()", "if(confirm('x'))setTimeout(()=>g.textContent='Pay',150)", "if(confirm('x'))location='about:blank'"] {
            page.open_page(html).await;
            let go = json!({"ref": page.ref_of("button \"Go\"").await});
            let approval = Approval::Bound(approval_context(&state, Some(&cdp), "chat", "click", &go).await.unwrap().binding.unwrap());
            ask(change).await;
            let (done, waited) = held(call("click", go, approval), async { answer(&state, &cdp, "chat", Answer::Ok(None)).await }).await;
            let err = done.err().unwrap_or_else(|| panic!("{change}: the click went through"));
            assert!(waited && err.starts_with("The user answered") && err.contains(CHANGED), "{change}: {err}");
            assert_ne!(page.title_and_url().await.0, "went", "{change}");
        }
        // an approval that did not last until the answer
        page.open_page(html).await;
        ask("confirm('x')").await;
        let (gate, waited) = held(once_answered(&state, "chat", || Err::<(), _>("no".to_string())), answer(&state, &cdp, "chat", Answer::Cancel)).await;
        let err = gate.unwrap_err();
        assert!(waited && err.starts_with("The user answered") && err.contains("Cancel") && err.ends_with(LAPSED), "{err}");
        assert_eq!(once_answered(&state, "chat", || Err::<(), _>("no".to_string())).await, Err("no".to_string()));

        // a question to the user about an action waits as well, and then reads the page as it is
        ask("if(confirm('x'))document.title='after'").await;
        let (c, waited) = held(approval_context(&state, Some(&cdp), "chat", "scroll", &json!({"dy": 1})), answer(&state, &cdp, "chat", Answer::Ok(None))).await;
        assert_eq!((c.unwrap().title.as_deref(), waited), (Some("after"), true));

        // the user takes over: the call ends as it always does then, and the dialog stays
        ask("confirm('mine')").await;
        let (r, waited) = held(call("snapshot", json!({}), Approval::NotNeeded), async { state.set_control("chat", Control::User) }).await;
        assert_eq!((r, waited), (Err(TAKEN_OVER.to_string()), true));
        assert_eq!(state.pane().dialogs.list().len(), 1);
        answer(&state, &cdp, "chat", Answer::Ok(None)).await;
        state.set_control("chat", Control::Agent);
        page.tool("snapshot", json!({})).await.unwrap();

        // the user closes the page
        ask("confirm('close me')").await;
        let (r, waited) = held(call("snapshot", json!({}), Approval::NotNeeded), answer(&state, &cdp, "chat", Answer::ClosePage)).await;
        let err = r.unwrap_err();
        assert!(waited && err.starts_with("The user closed the page while it showed its confirm dialog.") && err.ends_with(TAB_GONE), "{err}");

        // the chat is deleted
        browser::tab_on(&state, cdp.clone(), "chat").await.unwrap();
        ask("confirm('x')").await;
        let (r, waited) = held(call("snapshot", json!({}), Approval::NotNeeded), crate::browser_pane::close_with(&state, "chat")).await;
        assert_eq!((r, waited), (Err(TAB_GONE.to_string()), true));
    }

    /// Two dialogs before the agent's next call: it reads both, and the user's "no" is among them.
    #[tokio::test]
    #[ignore]
    async fn real_no_answer_is_lost_when_another_dialog_follows() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        page.open_page(r#"<button onclick="confirm('Delete?');alert('Kept.')">Del</button>"#).await;
        let del = page.ref_of("button \"Del\"").await;
        page.tool("click", json!({"ref": del})).await.unwrap();
        answer(&state, &cdp, "chat", Answer::Cancel).await;
        answer(&state, &cdp, "chat", Answer::Ok(None)).await;
        let next = page.tool("snapshot", json!({})).await.unwrap();
        let lines: Vec<&str> = next.lines().take(2).collect();
        assert_eq!(lines, [r#"The user answered the page's confirm dialog with Cancel. It said: "Delete?""#, r#"The user closed the page's alert dialog. It said: "Kept.""#]);
    }

    /// A press that opens a dialog before the release: the button is let go once the dialog is closed.
    #[tokio::test]
    #[ignore]
    async fn real_a_button_pressed_into_a_dialog_is_released_after_it() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        // several times: whether a release sent too early is lost depends on the moment
        for asks in ["alert('down')", "alert('down');confirm('again')", "alert('down');confirm('again');alert('and again')"].repeat(4) {
            let html = "<button style='width:300px;height:200px' onmousedown=\"ASKS\" onkeydown=\"ASKS\">Go</button><script>L=[];for(const k of ['mousedown','mouseup','keydown','keyup'])addEventListener(k,e=>L.push(k+(e.buttons??'')),true)</script>";
            page.open_page(&html.replace("ASKS", asks)).await;
            let go = page.ref_of("button \"Go\"").await;
            for (tool, args, log) in [("click", json!({"ref": go}), "mousedown1,mouseup0"), ("key", json!({"keys": "a"}), "keydown,keyup")] {
                page.eval("L.length=0;document.querySelector('button').focus()").await;
                assert!(page.tool(tool, args).await.unwrap().contains("alert dialog that waits"));
                for _ in asks.split(';') {
                    answer(&state, &cdp, "chat", Answer::Ok(None)).await;
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                assert_eq!(page.eval("L.join()").await, json!(log), "{asks}");
            }
        }
    }

    /// Nothing but the page itself stands still at a dialog, and a page that asks for ever can be closed.
    #[tokio::test]
    #[ignore]
    async fn real_a_dialog_holds_up_only_its_own_page_and_a_loop_can_be_closed() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let (port, _) = serve().await;
        page.tool("navigate", json!({"url": format!("127.0.0.1:{port}/b")})).await.unwrap();
        drop(cdp.start("Runtime.evaluate", json!({"expression": "setTimeout(()=>{for(;;)alert('again')},0)"}), Some(&page.session)));
        dialog_no(&state, "chat").await;

        let quick = |what: &'static str| (what, std::time::Instant::now());
        let done = |(what, at): (&str, std::time::Instant)| assert!(at.elapsed() < Duration::from_secs(3), "{what} took {:?}", at.elapsed());
        let t = quick("a watch");
        crate::browser_pane::watch_with(&state, &cdp, "chat", "pane", true).await;
        done(t);
        let t = quick("another tab of the same site");
        let (_, other) = browser::tab_on(&state, cdp.clone(), "other").await.unwrap();
        cdp.call("Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/b")}), Some(&other)).await.unwrap();
        assert!(matches!(run_tool_on(&state, &cdp, "other", "snapshot", &json!({}), &Approval::NotNeeded).await, Ok(Output::Text(_))));
        done(t);
        let t = quick("the user's input");
        state.set_control("chat", Control::User);
        for input in [json!({"kind": "key", "type": "keyDown", "key": "a", "code": "KeyA", "text": "a", "modifiers": 0}), json!({"kind": "key", "type": "keyUp", "key": "a", "code": "KeyA", "modifiers": 0})] {
            let _ = crate::browser_pane::input_with(&state, &cdp, "chat", crate::browser_pane::parse_input(input).unwrap()).await;
        }
        state.set_control("chat", Control::Agent);
        done(t);
        let t = quick("the end of a watch");
        crate::browser_pane::watch_with(&state, &cdp, "chat", "pane", false).await;
        done(t);

        for row in 1..=3 {
            dialog_no(&state, "chat").await;
            assert_eq!(state.pane().dialogs.list()[0]["row"], row);
            if row < 3 {
                answer(&state, &cdp, "chat", Answer::Ok(None)).await;
            }
        }
        let t = quick("closing the page");
        answer(&state, &cdp, "chat", Answer::ClosePage).await;
        while state.tab_ids("chat").is_some() && t.1.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        done(t);
        browser::tab_on(&state, cdp.clone(), "chat").await.unwrap();
        let next = run_tool_on(&state, &cdp, "chat", "snapshot", &json!({}), &Approval::NotNeeded).await;
        assert!(matches!(&next, Ok(Output::Text(t)) if t.matches("The user closed the page's alert dialog.").count() == 2 && t.contains("The user closed the page while it showed its alert dialog.")));

        // a deleted chat, and the whole browser, go with a dialog open
        for chat in ["chat", "other"] {
            let (_, session) = state.tab_ids(chat).unwrap();
            drop(cdp.start("Runtime.evaluate", json!({"expression": "alert('x')"}), Some(&session)));
            dialog_no(&state, chat).await;
        }
        let t = quick("a deleted chat");
        crate::browser_pane::close_with(&state, "chat").await;
        done(t);
        assert_eq!(state.pane().dialogs.list().len(), 1);
        let t = quick("clearing the data");
        let empty = std::env::temp_dir().join(format!("openterm-browser-test-{}", uuid::Uuid::new_v4()));
        crate::browser_pane::clear_data_with(&state, &empty, &empty).await.unwrap();
        done(t);
        assert!(state.pane().dialogs.list().is_empty());
    }

    /// What the user selected goes to the clipboard (here: to the test), and only that.
    #[tokio::test]
    #[ignore]
    async fn real_the_users_copy_takes_the_selected_text_and_never_a_password() {
        use crate::browser_copy::{Copied, copy_with};
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        page.open_page(r#"<meta charset=utf-8><p id=p>Hello <b>big</b> world</p><p id=q>second ś😀</p><input id=i value="one two three"><input id=e type=email value="a@b.example">
          <input id=r readonly value="read only"><input id=w type=password value="hunter2"><input id=s name=user_password value="hunter2"><input id=c value="hunter2" style="-webkit-text-security:disc">
          <div id=d contenteditable>edit me now</div><div id=h></div><iframe id=f srcdoc="<p id=x>in the frame</p><input id=y value='frame field'>"></iframe>
          <script>asked=0;h.attachShadow({mode:'open'}).innerHTML='<input value="in a shadow">';addEventListener('copy',()=>asked++);addEventListener('cut',()=>asked++)</script>"#).await;
        let wrote = std::sync::Mutex::new(Vec::<String>::new());
        let copy = async |cut: bool| {
            let done = copy_with(&state, &cdp, "chat", cut, async |text: String| { wrote.lock().unwrap().push(text); Ok(()) }).await;
            (done, wrote.lock().unwrap().pop())
        };
        let all = |text: &str| (Ok(Copied::All), Some(text.to_string()));

        // the agent holds the browser: nobody copies
        page.eval("getSelection().selectAllChildren(p)").await;
        assert_eq!(copy(false).await, (Err(crate::browser_pane::NOT_YOURS.to_string()), None));
        state.set_control("chat", Control::User);
        assert_eq!(copy(false).await, all("Hello big world"));
        // a part, and more than one line
        page.eval("getSelection().setBaseAndExtent(p.firstChild, 2, q.firstChild, 6)").await;
        assert_eq!(copy(false).await, all("llo big world\n\nsecond"));
        for (select, text) in [
            ("i.focus();i.setSelectionRange(4,7)", "two"),
            ("e.focus();e.select()", "a@b.example"),
            ("h.shadowRoot.firstChild.focus();h.shadowRoot.firstChild.select()", "in a shadow"),
            ("f.contentDocument.activeElement.blur();f.contentWindow.focus();f.contentWindow.getSelection().selectAllChildren(f.contentDocument.getElementById('x'))", "in the frame"),
            ("f.contentDocument.getElementById('y').focus();f.contentDocument.getElementById('y').select()", "frame field"),
        ] {
            page.eval(select).await;
            assert_eq!(copy(false).await, all(text), "{select}");
        }
        // only a caret, or nothing
        page.eval("i.focus();i.setSelectionRange(4,4)").await;
        assert_eq!(copy(true).await, (Ok(Copied::Nothing), None));
        page.eval("i.blur();getSelection().removeAllRanges()").await;
        assert_eq!(copy(false).await, (Ok(Copied::Nothing), None));
        // a password, shown or not, and also when the field lost the focus
        for id in ["w", "s", "c"] {
            page.eval(&format!("{id}.focus();{id}.select()")).await;
            assert_eq!(copy(true).await, (Ok(Copied::Password), None), "{id}");
            page.eval(&format!("{id}.blur()")).await;
            let (done, text) = copy(false).await;
            assert!(done.is_ok() && !text.unwrap_or_default().contains("hunter2"), "{id} after blur");
        }
        page.eval("getSelection().selectAllChildren(document.body)").await;
        assert!(!copy(false).await.1.unwrap().contains("hunter2"));

        // the focus is on a custom element: its text, and the text of a page inside one, is copied
        page.eval("document.body.insertAdjacentHTML('beforeend','<mat-dialog id=m tabindex=-1><p>in a dialog</p></mat-dialog><x-closed id=k tabindex=-1>light</x-closed><x-open id=o></x-open>');k.attachShadow({mode:'closed'}).innerHTML='<input id=z type=password value=hunter2><slot></slot>';o.attachShadow({mode:'open'}).innerHTML='<y-in tabindex=-1>deeper</y-in>'").await;
        page.eval("m.focus();getSelection().selectAllChildren(m.firstChild)").await;
        assert_eq!(page.eval("document.activeElement.id").await, json!("m"));
        assert_eq!(copy(false).await, all("in a dialog"));
        page.eval("k.focus();getSelection().selectAllChildren(k)").await;
        assert_eq!(copy(false).await, all("light"));
        page.eval("o.shadowRoot.firstChild.focus();getSelection().setBaseAndExtent(o.shadowRoot.firstChild.firstChild,0,o.shadowRoot.firstChild.firstChild,6)").await;
        assert_eq!(copy(false).await, all("deeper"));
        // but no password: not one next to it, and not one inside its closed root
        page.eval("m.innerHTML='<input type=password value=hunter2>';m.focus();getSelection().selectAllChildren(m)").await;
        assert!(!copy(false).await.1.unwrap_or_default().contains("hunter2"));
        let real_field = "k.remove();n=document.createElement('x-field');document.body.append(n);R=n.attachShadow({mode:'closed'});R.innerHTML='<input type=password value=hunter2>';R.firstChild.focus();R.firstChild.select()";
        page.eval(real_field).await;
        assert_eq!(page.eval("document.activeElement.localName").await, json!("x-field"));
        assert!(!copy(false).await.1.unwrap_or_default().contains("hunter2"));
        // a frame that cannot be read gives nothing, also when the page around it has a selection
        page.eval("document.body.insertAdjacentHTML('beforeend','<iframe id=far sandbox srcdoc=\\'<input autofocus>\\'></iframe>')").await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        page.eval("getSelection().selectAllChildren(p);far.focus()").await;
        assert_eq!(page.eval("document.activeElement.id").await, json!("far"));
        assert_eq!(copy(false).await, (Ok(Copied::Nothing), None));
        page.eval("far.remove()").await;

        // cut takes the text away where it can be edited, and the page can undo it
        page.eval("i.focus();i.setSelectionRange(3,7)").await;
        assert_eq!(copy(true).await, all(" two"));
        assert_eq!(page.eval("i.value").await, json!("one three"));
        page.eval("document.execCommand('undo')").await;
        assert_eq!(page.eval("i.value").await, json!("one two three"));
        page.eval("d.focus();getSelection().setBaseAndExtent(d.firstChild,0,d.firstChild,5)").await;
        assert_eq!(copy(true).await, all("edit "));
        assert_eq!(page.eval("d.textContent").await, json!("me now"));
        for (select, text, still) in [("r.focus();r.select()", "read only", "r.value"), ("r.blur();getSelection().selectAllChildren(q)", "second ś😀", "q.textContent")] {
            page.eval(select).await;
            assert_eq!(copy(true).await, all(text));
            assert_eq!(page.eval(still).await, json!(text));
        }
        // a text that did not reach the clipboard is not deleted
        page.eval("i.focus();i.select()").await;
        assert!(copy_with(&state, &cdp, "chat", true, async |_| Err("no".to_string())).await.is_err());
        assert_eq!(page.eval("i.value").await, json!("one two three"));
        // too long: the first part, and nothing is cut
        page.eval("i.value='x'.repeat(99999)+'😀y';i.select()").await;
        let (done, text) = copy(true).await;
        assert_eq!((done, text.unwrap().chars().filter(|c| *c == 'x').count()), (Ok(Copied::Part), 99_999));
        assert_eq!(page.eval("i.value.length").await, json!(100_002));
        assert_eq!(page.eval("asked").await, json!(0), "the page saw the copy");

        // a dialog stands in the way
        drop(cdp.start("Runtime.evaluate", json!({"expression": "alert(1)"}), Some(&page.session)));
        dialog_no(&state, "chat").await;
        assert_eq!(copy(false).await, (Err(crate::browser_dialog::ANSWER_FIRST.to_string()), None));
    }

    /// The agent's tools in a tab that is not the newest: they act there as in the newest one.
    #[tokio::test]
    #[ignore]
    async fn real_the_tools_work_in_an_older_tab() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        page.open_page(PAGE).await;
        browser::tab_on(&state, cdp.clone(), "newer").await.unwrap();
        let go = page.ref_of("button \"Go\"").await;
        assert_eq!(page.eval("[document.visibilityState, document.hasFocus()]").await, json!(["visible", true]));
        assert!(page.tool("click", json!({"ref": go})).await.unwrap().ends_with("\ntitle: \"clicked\""));
        let name = page.ref_of("textbox \"Name\"").await;
        page.tool("type", json!({"ref": name, "text": "hello"})).await.unwrap();
        page.tool("key", json!({"keys": "Shift+x"})).await.unwrap();
        assert_eq!(page.eval("document.getElementById('txt').value").await, json!("helloX"));
        // the focus guard: password fields and lost focus
        let secret = page.ref_of("textbox \"Secret\"").await;
        page.refused("type", json!({"ref": secret, "text": "pw"})).await;
        page.eval("document.getElementById('pw').focus()").await;
        page.refused("type", json!({"text": "pw"})).await;
        page.refused("key", json!({"keys": "a"})).await;
        page.eval("document.getElementById('pw').blur()").await;
        assert_eq!(page.tool("type", json!({"text": "pw"})).await.err().as_deref(), Some("No text field has the focus."));
        assert_eq!(page.eval("document.getElementById('pw').value").await, json!(""));
        assert!(page.tool("screenshot", json!({})).await.unwrap().starts_with("image:"));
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

    #[tokio::test]
    #[ignore]
    async fn real_a_point_on_a_scrolled_page_names_and_clicks_the_element_under_it() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        page.open_page(r#"<title>S</title><div style="height:3000px"></div><button id="b" style="position:absolute;top:1100px;left:20px" onclick="window.clicks = (window.clicks || 0) + 1">Far</button>"#).await;
        page.eval("window.scrollTo(0, 1000); 0").await;
        let at = page.eval("(() => { const r = document.getElementById('b').getBoundingClientRect(); return [r.left + 5, r.top + 5]; })()").await;
        assert!(at[1].as_f64().unwrap() < 400.0, "{at}");
        let args = json!({"x": at[0], "y": at[1]});
        let c = approval_context(&state, Some(&cdp), "chat", "click", &args).await.unwrap();
        assert_eq!(c.target.as_deref(), Some("button \"Far\""));
        let approval = Approval::Bound(c.binding.unwrap());
        approved(&page, "click", args.clone(), &approval).await.unwrap();
        assert_eq!(page.eval("window.clicks || 0").await, json!(1));
        // something now covers it: the approval does not reach whatever is on top
        page.eval("const d = document.createElement('div'); d.style.cssText = 'position:fixed;left:0;top:0;width:100%;height:100%'; d.onclick = () => { window.covered = 1 }; document.body.append(d); 0").await;
        assert_eq!(approved(&page, "click", args, &approval).await.err().as_deref(), Some(COVERED));
        assert_eq!(page.eval("(window.clicks || 0) + (window.covered || 0)").await, json!(1));
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_checkbox_under_its_own_label_is_still_clicked() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        page.open_page(r#"<title>L</title><label for="c" id="l" style="display:block;width:200px;height:40px">Agree</label><input type="checkbox" id="c" style="position:absolute;left:0;top:0;width:200px;height:40px">"#).await;
        let label = page.ref_of("] checkbox").await;
        let approval = bound_for(&page, "click", json!({"ref": label})).await;
        // the control sits on top of its label: the click lands on the control, which is the label's own
        approved(&page, "click", json!({"ref": label}), &approval).await.unwrap();
        assert_eq!(page.eval("document.getElementById('c').checked").await, json!(true));
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_page_that_moves_on_at_the_mouse_move_gets_no_press() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let (port, _log) = serve().await;
        page.tool("navigate", json!({"url": format!("localhost:{port}/m")})).await.unwrap();
        let go = page.ref_of("button \"Go\"").await;
        let approval = bound_for(&page, "click", json!({"ref": go})).await;
        let err = approved(&page, "click", json!({"ref": go}), &approval).await.err();
        assert_eq!(err.as_deref(), Some(CHANGED));
    }


    /// Counts the clicks that reach `#t` (or the element the case names) in `window.hit`.
    fn counted(html: &str, listen: &str) -> String {
        format!("{html}<script>window.hit = 0; ({listen}).addEventListener('click', () => {{ window.hit++; }});</script>")
    }

    const CENTER: &str = "(el) => { const r = el.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; }";

    #[tokio::test]
    #[ignore]
    async fn real_the_guard_on_a_ref_agrees_with_a_real_click() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let abs = "position:absolute;left:10px;top:10px;";
        // (name, html, the approved node, the element that counts clicks, the guard lets it through)
        let cases: Vec<(&str, String, &str, &str, bool)> = vec![
            ("text node in a clickable div", format!("<div id=t style=\"{abs}width:200px;height:40px\">Open settings</div>"), "document.getElementById('t').firstChild", "document.getElementById('t')", true),
            (
                "web component with a slot",
                format!("<x-b id=host style=\"{abs}\"><span id=t>Open</span></x-b><script>customElements.define('x-b', class extends HTMLElement {{ constructor() {{ super(); this.attachShadow({{mode: 'open'}}).innerHTML = '<button style=\"width:150px;height:40px\"><slot></slot></button>'; }} }});</script>"),
                "document.getElementById('host').shadowRoot.querySelector('button')",
                "document.getElementById('host').shadowRoot.querySelector('button')",
                true,
            ),
            (
                "transparent checkbox under a span in its label",
                format!("<label style=\"{abs}display:block;width:200px;height:40px\"><input id=t type=checkbox style=\"opacity:0;position:absolute;left:0;top:0;width:200px;height:40px\"><span style=\"position:absolute;left:0;top:0;width:200px;height:40px\">Agree</span></label>"),
                "document.getElementById('t')",
                "document.getElementById('t')",
                true,
            ),
            ("link with nested elements", format!("<a id=t href=\"#x\" style=\"{abs}\"><span><b style=\"display:inline-block;width:100px;height:30px\">Docs</b></span></a>"), "document.getElementById('t')", "document.getElementById('t')", true),
            (
                "button with an svg use icon",
                format!("<svg style=\"display:none\"><symbol id=i viewBox=\"0 0 10 10\"><rect width=10 height=10></rect></symbol></svg><button id=t style=\"{abs}width:60px;height:40px\"><svg width=40 height=30><use href=\"#i\"/></svg></button>"),
                "document.getElementById('t')",
                "document.getElementById('t')",
                true,
            ),
            ("button with a before icon", format!("<style>.ic::before{{content:'\\2605';font-size:28px}}</style><button id=t class=ic style=\"{abs}width:60px;height:40px\"></button>"), "document.getElementById('t')", "document.getElementById('t')", true),
            (
                "input in an open shadow root",
                format!("<div id=host style=\"{abs}\"></div><script>document.getElementById('host').attachShadow({{mode: 'open'}}).innerHTML = '<input type=checkbox style=\"width:40px;height:40px\">';</script>"),
                "document.getElementById('host').shadowRoot.querySelector('input')",
                "document.getElementById('host').shadowRoot.querySelector('input')",
                true,
            ),
            ("an overlay over the button", format!("<button id=t style=\"{abs}width:100px;height:40px\">Go</button><div style=\"position:absolute;left:0;top:0;width:100%;height:100%\"></div>"), "document.getElementById('t')", "document.getElementById('t')", false),
            (
                "another button inside the same label",
                format!("<label style=\"{abs}display:block;width:200px;height:40px\"><input id=t type=checkbox style=\"opacity:0;position:absolute;left:0;top:0;width:200px;height:40px\"><button style=\"position:absolute;left:0;top:0;width:200px;height:40px\">Other</button></label>"),
                "document.getElementById('t')",
                "document.getElementById('t')",
                false,
            ),
        ];
        for (name, html, node, listen, ok) in cases {
            let html = counted(&html, listen);
            let center = format!("({CENTER})({node}.nodeType === 3 ? {node}.parentElement : {node})");
            // the guard
            page.open_page(&html).await;
            page.forge_ref(node).await;
            let approval = bound_for(&page, "click", json!({"ref": "e1"})).await;
            let guarded = approved(&page, "click", json!({"ref": "e1"}), &approval).await;
            let guard_hits = page.hits().await;
            // a real click at the same place, on the same page afresh
            page.open_page(&html).await;
            let at = page.eval(&center).await;
            page.raw_click(at[0].as_f64().unwrap(), at[1].as_f64().unwrap()).await;
            let real_hits = page.hits().await;
            assert_eq!(real_hits, i64::from(ok), "{name}: the case itself is wrong, a real click gave {real_hits}");
            assert_eq!(guarded.is_ok(), ok, "{name}: {:?}", guarded.err());
            assert_eq!(guard_hits, real_hits, "{name}: the guard and a real click disagree");
            if !ok {
                assert_eq!(guarded.err().as_deref(), Some(COVERED), "{name}");
            }
        }
    }

    #[tokio::test]
    #[ignore]
    async fn real_the_guard_on_a_point_agrees_with_a_real_click_also_in_frames() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let (port, log) = serve().await;
        let frame = "position:absolute;left:100px;top:100px;width:300px;height:200px";
        let inner = "<button id=t style='position:absolute;left:5px;top:5px;width:80px;height:30px'>in</button><script>t.onclick=()=>parent.hit++</script>";
        let tall = "<div style='height:2000px'></div><button id=t style='position:absolute;left:5px;top:600px;width:80px;height:30px'>in</button><script>t.onclick=()=>parent.hit++</script>";
        // (name, html, the point of the page, a script that runs after load, the click goes through)
        let cases: Vec<(&str, String, String, &str, bool)> = vec![
            (
                "a glyph of an icon font",
                "<style>.g::before{content:'\\2605';font-size:30px}</style><i id=t class=g style=\"position:absolute;left:10px;top:10px;display:inline-block;width:40px;height:40px\"></i><script>window.hit=0;t.onclick=()=>hit++</script>".into(),
                "[30, 30]".into(),
                "0",
                true,
            ),
            ("a same-site iframe", format!("<script>window.hit=0</script><iframe id=f srcdoc=\"{inner}\" style=\"{frame}\"></iframe>"), "[145, 120]".into(), "0", true),
            ("a scrolled iframe", format!("<script>window.hit=0</script><iframe id=f srcdoc=\"{tall}\" style=\"{frame}\"></iframe>"), "[145, 165]".into(), "document.getElementById('f').contentWindow.scrollTo(0, 550)", true),
        ];
        for (name, html, point, after, ok) in cases {
            let run = |raw: bool| {
                let (html, point) = (html.clone(), point.clone());
                let page = &page;
                async move {
                    page.open_page(&html).await;
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    page.eval(&format!("{after}; 0")).await;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    let at = page.eval(&point).await;
                    let (x, y) = (at[0].as_f64().unwrap(), at[1].as_f64().unwrap());
                    if raw {
                        page.raw_click(x, y).await;
                        return (true, page.hits().await);
                    }
                    let approval = bound_for(page, "click", json!({"x": x, "y": y})).await;
                    let r = approved(page, "click", json!({"x": x, "y": y}), &approval).await;
                    (r.is_ok(), page.hits().await)
                }
            };
            let (_, real) = run(true).await;
            let (guard_ok, guard) = run(false).await;
            assert_eq!(real, i64::from(ok), "{name}: the case itself is wrong");
            assert!(guard_ok, "{name}");
            assert_eq!(guard, real, "{name}: the guard and a real click disagree");
        }
        // a frame of another site: the page here is only the outer one
        page.tool("navigate", json!({"url": format!("localhost:{port}/outer")})).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1000)).await;
        let approval = bound_for(&page, "click", json!({"x": 145.0, "y": 120.0})).await;
        approved(&page, "click", json!({"x": 145.0, "y": 120.0}), &approval).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let seen: Vec<String> = log.lock().unwrap().iter().map(|(path, _, _)| path.clone()).collect();
        assert_eq!(seen.iter().filter(|p| *p == "/hit").count(), 1, "the click did not reach the frame of another site: {seen:?}");
        // the parent page covers a frame after the user was asked: nothing is clicked
        page.open_page(&format!("<script>window.hit=0</script><iframe id=f srcdoc=\"{inner}\" style=\"{frame}\"></iframe>")).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let approval = bound_for(&page, "click", json!({"x": 145.0, "y": 120.0})).await;
        page.eval("const d = document.createElement('div'); d.style.cssText = 'position:fixed;left:0;top:0;width:100%;height:100%'; document.body.append(d); 0").await;
        assert_eq!(approved(&page, "click", json!({"x": 145.0, "y": 120.0}), &approval).await.err().as_deref(), Some(COVERED));
        assert_eq!(page.hits().await, 0);
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_body_found_when_asked_does_not_hold_what_is_put_there_later() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        page.open_page("<title>E</title><body style=\"height:600px\"><script>window.hit = 0;</script>").await;
        // a click on empty page, and typing with nothing focused
        let click = bound_for(&page, "click", json!({"x": 400.0, "y": 300.0})).await;
        let typing = bound_for(&page, "type", json!({"text": "x"})).await;
        page.eval("const b = document.createElement('button'); b.style.cssText = 'position:absolute;left:300px;top:200px;width:300px;height:200px'; b.onclick = () => { window.hit++ }; document.body.append(b); const i = document.createElement('input'); document.body.append(i); i.focus(); 0").await;
        // refused: by the node, or already by the role of the body, which the new content changes
        let refusals = [COVERED, CHANGED, FOCUS_MOVED];
        let err = approved(&page, "click", json!({"x": 400.0, "y": 300.0}), &click).await.err();
        assert!(err.as_deref().is_some_and(|e| refusals.contains(&e)), "{err:?}");
        let err = approved(&page, "type", json!({"text": "x"}), &typing).await.err();
        assert!(err.as_deref().is_some_and(|e| refusals.contains(&e)), "{err:?}");
        assert_eq!(page.eval("document.querySelector('input').value").await, json!(""));
        assert_eq!(page.hits().await, 0);
    }

    /// Records what a click reaches, first element with an id on the path (inside shadow roots too), in `window.got`.
    const RECORD: &str = "<script>window.got = ''; document.addEventListener('click', (e) => { const t = e.composedPath().find((n) => n.id) || e.composedPath()[0]; window.got += (t.id || t.nodeName) + ','; }, true);</script>";

    async fn click_ref_of(page: &Real<'_>, html: &str, node: &str) -> (Result<Output, String>, String) {
        page.open_page(&format!("{html}{RECORD}")).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        page.forge_ref(node).await;
        let approval = bound_for(page, "click", json!({"ref": "e1"})).await;
        let r = approved(page, "click", json!({"ref": "e1"}), &approval).await;
        (r, page.eval("window.got").await.as_str().unwrap_or("?").to_string())
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_click_approved_on_text_goes_to_the_text_and_not_to_a_button_beside_it() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let text = "[...document.getElementById('t').childNodes].find((n) => n.nodeType === 3)";
        // the text and the button side by side: the middle of the parent is the button
        let beside = "<div id=t style=\"position:absolute;left:10px;top:10px;width:300px\"><span style=\"display:inline-block;width:20px\"></span>Keep this file <button id=b style=\"width:200px;height:30px\">Delete everything</button></div>";
        let link = "<p id=t style=\"position:absolute;left:10px;top:10px;width:500px\">By continuing you agree to the <a id=a href=\"#x\" style=\"display:inline-block;width:400px\">terms and the long rest of it</a></p>";
        let wrapped = "<p id=t style=\"position:absolute;left:10px;top:10px;width:90px;font-size:16px\">aaaa bbbb cccc dddd <button id=b style=\"width:80px;height:26px\">Del</button></p>";
        let far = "<div style=\"height:3000px\"></div><p id=t style=\"width:400px\">Far text here <button id=b style=\"width:200px\">Press</button></p>";
        for (name, html) in [("beside", beside), ("link", link), ("wrapped", wrapped), ("scrolled", far)] {
            let (r, got) = click_ref_of(&page, html, text).await;
            assert!(r.is_ok(), "{name}: {:?}", r.err());
            assert_eq!(got, "t,", "{name}: the click reached {got}");
        }
        // a container with a button in its middle: refused, naming the button, nothing pressed
        let container = "<ul><li id=t style=\"width:300px;height:60px;list-style:none\"><button id=b style=\"position:relative;left:100px;top:10px;width:100px;height:40px\">Delete</button></li></ul>";
        let (r, got) = click_ref_of(&page, container, "document.getElementById('t')").await;
        let err = r.err().unwrap_or_default();
        assert!(err.starts_with("The click would land on") && err.contains("Delete") && err.contains("Use that element's ref."), "{err}");
        assert_eq!(got, "");
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_shadow_host_is_looked_into_and_only_the_approved_button_passes() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let slot = "<my-b id=h style=\"position:absolute;left:10px;top:10px\">Buy now</my-b><script>customElements.define('my-b', class extends HTMLElement { constructor() { super(); this.attachShadow({mode: 'open'}).innerHTML = '<button id=sb style=\"width:150px;height:40px\"><slot></slot></button>'; } });</script>";
        for (name, node) in [("the button", "document.getElementById('h').shadowRoot.getElementById('sb')"), ("the text", "document.getElementById('h').firstChild")] {
            let (r, got) = click_ref_of(&page, slot, node).await;
            assert!(r.is_ok(), "{name}: {:?}", r.err());
            assert_eq!(got, "sb,", "{name}: {got}");
        }
        // by a point, asking and clicking name the same element
        page.open_page(&format!("{slot}{RECORD}")).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let at = page.eval("(() => { const r = document.getElementById('h').getBoundingClientRect(); return [r.left + 20, r.top + 10]; })()").await;
        let args = json!({"x": at[0], "y": at[1]});
        let c = approval_context(&state, Some(&cdp), "chat", "click", &args).await.unwrap();
        assert_eq!(c.target.as_deref(), Some("button \"Buy now\""));
        approved(&page, "click", args, &Approval::Bound(c.binding.unwrap())).await.unwrap();
        assert_eq!(page.eval("window.got").await, json!("sb,"));
        // two buttons in one root, the second on top of the first: only the approved one passes
        let two = "<my-b id=h style=\"position:absolute;left:10px;top:10px\"></my-b><script>customElements.define('my-b', class extends HTMLElement { constructor() { super(); this.attachShadow({mode: 'open'}).innerHTML = '<button id=a style=\"position:absolute;left:0;top:0;width:100px;height:40px\">A</button><button id=b style=\"position:absolute;left:0;top:0;width:100px;height:40px\">B</button>'; } });</script>";
        let (r, got) = click_ref_of(&page, two, "document.getElementById('h').shadowRoot.getElementById('a')").await;
        assert_eq!(r.err().as_deref(), Some(COVERED));
        assert_eq!(got, "");
        let (r, got) = click_ref_of(&page, two, "document.getElementById('h').shadowRoot.getElementById('b')").await;
        assert!(r.is_ok());
        assert_eq!(got, "b,");
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_ref_to_an_element_in_a_same_site_frame_is_clicked() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let html = "<iframe id=f srcdoc=\"<button id=t style='position:absolute;left:5px;top:5px;width:80px;height:30px'>in</button><script>window.got = ''; t.onclick = () => { parent.hit = (parent.hit || 0) + 1; }</script>\" style=\"position:absolute;left:100px;top:100px;width:300px;height:200px\"></iframe>";
        page.open_page(html).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        page.forge_ref("document.getElementById('f').contentDocument.getElementById('t')").await;
        let approval = bound_for(&page, "click", json!({"ref": "e1"})).await;
        let r = approved(&page, "click", json!({"ref": "e1"}), &approval).await;
        assert!(r.is_ok(), "{:?}", r.err());
        assert_eq!(page.hits().await, 1);
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_ref_to_a_same_site_frame_itself_is_clicked_unless_a_button_is_inside() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let frame = |inner: &str| format!("<iframe id=f srcdoc=\"<p style='margin:0'>plain text</p>{inner}<script>document.addEventListener('click', () => {{ parent.hit = (parent.hit || 0) + 1; }}, true)</script>\" style=\"position:absolute;left:100px;top:100px;width:300px;height:200px\"></iframe>");
        page.open_page(&frame("")).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        page.forge_ref("document.getElementById('f')").await;
        let approval = bound_for(&page, "click", json!({"ref": "e1"})).await;
        let r = approved(&page, "click", json!({"ref": "e1"}), &approval).await;
        assert!(r.is_ok(), "{:?}", r.err());
        assert_eq!(page.hits().await, 1);
        // a button in the middle of the frame is pressed by a click there: refused
        page.open_page(&frame("<button style='position:absolute;left:100px;top:70px;width:100px;height:40px'>Delete</button>")).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        page.forge_ref("document.getElementById('f')").await;
        let approval = bound_for(&page, "click", json!({"ref": "e1"})).await;
        let err = approved(&page, "click", json!({"ref": "e1"}), &approval).await.err().unwrap_or_default();
        assert!(err.starts_with("The click would land on") && err.contains("Delete"), "{err}");
        assert_eq!(page.hits().await, 0);
    }

    /// Runs a click at a point as a user would approve it: what the box names, how it went, and what
    /// the click reached (`window.got`, see `RECORD`).
    async fn click_point_of(page: &Real<'_>, html: &str, point: &str) -> (String, Result<Output, String>, String) {
        page.open_page(&format!("{html}{RECORD}")).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let at = page.eval(point).await;
        let args = json!({"x": at[0], "y": at[1]});
        let c = approval_context(page.state, Some(&page.cdp), "chat", "click", &args).await.unwrap();
        let r = approved(page, "click", args, &Approval::Bound(c.binding.unwrap())).await;
        (c.target.unwrap_or_default(), r, page.eval("window.got").await.as_str().unwrap_or("?").to_string())
    }

    /// A custom element `my-b` with this shadow content.
    fn component(shadow: &str) -> String {
        format!("<script>customElements.define('my-b', class extends HTMLElement {{ constructor() {{ super(); this.attachShadow({{mode: 'open'}}).innerHTML = `{shadow}`; }} }});</script>")
    }

    #[tokio::test]
    #[ignore]
    async fn real_slotted_text_in_a_padded_or_scaled_frame_names_the_button_it_is_in() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let button = "display:block;box-sizing:border-box;width:200px;height:60px;margin:0";
        let inner = format!(
            "<body style='margin:0'><my-b id=h style='display:block'>Delete everything</my-b>{}<script>document.addEventListener('click', (e) => {{ parent.got += e.composedPath().find((n) => n.id).id + ','; }}, true)</script>",
            component(&format!("<button id=s style='{button}'>Save</button><button id=d style='{button}'><slot></slot></button>"))
        );
        for (name, style) in [
            ("neither", ""),
            ("padded", "padding-top:60px"),
            ("scaled", "transform:scale(.5);transform-origin:0 0"),
            ("padded and scaled", "padding:60px 0 0 30px;border:7px solid;transform:scale(.5) rotate(5deg);transform-origin:0 0"),
        ] {
            let html = format!("<iframe id=f srcdoc=\"{inner}\" style=\"position:absolute;left:50px;top:50px;width:400px;height:300px;{style}\"></iframe>{RECORD}");
            for (id, label) in [("s", "button \"Save\""), ("d", "button \"Delete everything\"")] {
                let node = format!("document.getElementById('f').contentDocument.getElementById('h').shadowRoot.getElementById('{id}')");
                let (r, got) = click_ref_of(&page, &html, &node).await;
                assert!(r.is_ok(), "{name}, ref of {id}: {:?}", r.err());
                assert_eq!(got, format!("{id},"), "{name}, ref of {id}");
                // the same place by x,y: the middle of the button as the browser says
                page.open_page(&html).await;
                tokio::time::sleep(Duration::from_millis(300)).await;
                page.forge_ref(&node).await;
                let backend = state.ref_node("chat", "e1").unwrap();
                let q = cdp.call("DOM.getContentQuads", json!({"backendNodeId": backend}), Some(&page.session)).await.unwrap();
                let q: Vec<f64> = q["quads"][0].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
                let (x, y) = ((q[0] + q[4]) / 2.0, (q[1] + q[5]) / 2.0);
                let args = json!({"x": x, "y": y});
                let c = approval_context(&state, Some(&cdp), "chat", "click", &args).await.unwrap();
                assert_eq!(c.target.as_deref(), Some(label), "{name}, point on {id}");
                let r = approved(&page, "click", args, &Approval::Bound(c.binding.unwrap())).await;
                assert!(r.is_ok(), "{name}, point on {id}: {:?}", r.err());
                assert_eq!(page.eval("window.got").await, json!(format!("{id},")), "{name}, point on {id}");
            }
        }
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_frame_of_the_same_site_and_another_origin_is_clicked_by_its_ref() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let (port, _) = serve().await;
        let (other, log) = serve().await;
        let hits = || log.lock().unwrap().iter().filter(|(p, _, _)| p.starts_with("/hit-")).map(|(p, _, _)| p.clone()).collect::<Vec<_>>();
        page.tool("navigate", json!({"url": format!("localhost:{port}/near/{other}")})).await.unwrap();
        tokio::time::sleep(Duration::from_millis(800)).await;
        page.forge_ref("document.getElementById('f')").await;
        let approval = bound_for(&page, "click", json!({"ref": "e1"})).await;
        let r = approved(&page, "click", json!({"ref": "e1"}), &approval).await;
        assert!(r.is_ok(), "{:?}", r.err());
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(hits(), ["/hit-body"]);
        // a point in it still names what is there
        let args = json!({"x": 145.0, "y": 120.0});
        let c = approval_context(&state, Some(&cdp), "chat", "click", &args).await.unwrap();
        assert_eq!(c.target.as_deref(), Some("button \"in\""));
        approved(&page, "click", args, &Approval::Bound(c.binding.unwrap())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(hits(), ["/hit-body", "/hit-button"]);
        // the page covers the frame: refused, and the frame gets nothing
        page.eval("const d = document.createElement('div'); d.style.cssText = 'position:fixed;left:0;top:0;width:100%;height:100%'; document.body.append(d); 0").await;
        assert_eq!(approved(&page, "click", json!({"ref": "e1"}), &approval).await.err().as_deref(), Some(COVERED));
        assert_eq!(hits().len(), 2);
    }

    /// Slotted text and a button in the same root, in every order of painting: a button is named only
    /// when the click presses it, or nothing is clicked.
    #[tokio::test]
    #[ignore]
    async fn real_slotted_text_over_a_button_is_not_that_button() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let host = |style: &str| format!("<my-b id=h style=\"position:absolute;left:10px;top:10px;width:150px;height:40px;{style}\">Keep this file</my-b>");
        let at = "(() => { const r = document.getElementById('h').getBoundingClientRect(); return [r.left + 20, r.top + 10]; })()";
        let button = "position:absolute;left:0;top:0;width:150px;height:40px";
        let below = format!("{}{}", host(""), component(&format!("<button id=b style='{button};z-index:-1'>Delete</button><slot></slot>")));
        let (target, r, got) = click_point_of(&page, &below, at).await;
        assert!(!target.contains("Delete"), "{target}");
        assert!(r.is_ok(), "{:?}", r.err());
        assert_eq!(got, "h,");
        let (r, got) = click_ref_of(&page, &below, "document.getElementById('h').shadowRoot.getElementById('b')").await;
        assert_eq!((r.err().as_deref(), got.as_str()), (Some(COVERED), ""));
        // the text belongs to a button the click does not reach: behind its host, or not there for the mouse
        for (name, shadow, style) in [
            ("a button behind its host", format!("<button id=b style='{button};z-index:-1'><slot></slot></button>"), "background:#eee"),
            ("a button the mouse does not see", format!("<button id=b style='{button};pointer-events:none'><slot></slot></button>"), ""),
        ] {
            let html = format!("{}{}", host(style), component(&shadow));
            let (target, r, got) = click_point_of(&page, &html, "[85, 30]").await;
            assert_eq!(got, "", "{name}: the box named {target}");
            assert!(r.is_err(), "{name}: the box named {target}");
            let (r, got) = click_ref_of(&page, &html, "document.getElementById('h').shadowRoot.getElementById('b')").await;
            assert!(r.is_err(), "{name}");
            assert_eq!(got, "", "{name}");
        }
    }

    #[tokio::test]
    #[ignore]
    async fn real_text_low_in_a_tall_element_is_scrolled_to_and_clicked() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let text = "[...document.getElementById('t').childNodes].find((n) => n.nodeType === 3)";
        for (name, html) in [
            ("a tall element", "<div id=t><div style=\"height:2500px\"></div>Low text <button id=b>Delete</button><div style=\"height:900px\"></div></div>"),
            ("a text taller than the view", &format!("<p id=t style=\"width:60px\">{}</p>", "word ".repeat(400))),
        ] {
            let (r, got) = click_ref_of(&page, html, text).await;
            assert!(r.is_ok(), "{name}: {:?}", r.err());
            assert_eq!(got, "t,", "{name}");
        }
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_label_with_its_own_checkbox_in_the_middle_is_clicked() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let label = "<label id=l style=\"position:absolute;left:10px;top:10px;width:200px;height:40px\">";
        let middle = "position:absolute;left:0;top:0;width:200px;height:40px;margin:0";
        let (r, _) = click_ref_of(&page, &format!("{label}<input id=c type=checkbox style=\"{middle}\"></label>"), "document.getElementById('l')").await;
        assert!(r.is_ok(), "{:?}", r.err());
        assert_eq!(page.eval("document.getElementById('c').checked").await, json!(true));
        // another button of that label in the middle
        let (r, got) = click_ref_of(&page, &format!("{label}<input id=c type=checkbox><button id=b style=\"{middle}\">Other</button></label>"), "document.getElementById('l')").await;
        let err = r.err().unwrap_or_default();
        assert!(err.starts_with("The click would land on") && err.contains("Other"), "{err}");
        assert_eq!(got, "");
        // the checkbox inside something else that is pressed
        let (r, got) = click_ref_of(&page, &format!("{label}<span role=button id=b style=\"{middle}\"><input id=c type=checkbox style=\"{middle}\"></span></label>"), "document.getElementById('l')").await;
        assert!(r.is_err());
        assert_eq!(got, "");
    }

    /// Ruling R22: at a point, the box names the control the click presses.
    #[tokio::test]
    #[ignore]
    async fn real_a_point_names_the_control_around_what_is_there() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let at = "(() => { const r = document.getElementById('p').getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()";
        let shadow = component("<button id=sb style='width:150px;height:40px'><slot></slot></button>");
        let slotted = format!("<my-b><span id=p>Buy now</span></my-b>{shadow}");
        let map = "<map name=m><area id=a shape=rect coords=0,0,100,100 href=#x alt=Map></map><img id=p usemap=#m width=100 height=100 src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\">";
        for (name, html, target, reached) in [
            ("an svg icon in a button", "<button id=b aria-label=Close><svg id=p width=40 height=30><rect width=40 height=30 /></svg></button>", "button \"Close\"", "p,"),
            ("an icon of another element in a button", "<button id=b aria-label=Close><i id=p style=\"display:inline-block;width:40px;height:30px\"></i></button>", "button \"Close\"", "p,"),
            ("a slotted span in a button", slotted.as_str(), "button \"Buy now\"", "p,"),
            ("bold text in a link", "<a id=a href=\"#x\"><span><b id=p>Docs</b></span></a>", "link \"Docs\"", "p,"),
            ("a field", "<input id=p aria-label=Name>", "textbox \"Name\"", "p,"),
            ("a picture", "<img id=p alt=Cat width=100 height=100 src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\">", "image \"Cat\"", "p,"),
            ("a link in a picture", map, "element", "a,"),
            ("the text of a label", "<label id=l><input id=c type=checkbox><span id=p>Agree</span></label>", "checkbox \"Agree\"", "p,c,"),
            ("plain text", "<p id=p>nothing to press</p>", "paragraph", "p,"),
        ] {
            let (shown, r, got) = click_point_of(&page, html, at).await;
            assert_eq!(shown, target, "{name}");
            assert!(r.is_ok(), "{name}: {:?}", r.err());
            assert_eq!(got, reached, "{name}");
        }
        // the control is held too: its name, and that it is still around the same icon
        for change in [
            "document.getElementById('b').setAttribute('aria-label', 'Delete')",
            "const n = document.createElement('button'); n.setAttribute('aria-label', 'Close'); const b = document.getElementById('b'); b.replaceWith(n); n.append(document.getElementById('p'))",
        ] {
            page.open_page(&format!("<button id=b aria-label=Close><i id=p style=\"display:inline-block;width:40px;height:30px\"></i></button>{RECORD}")).await;
            let p = page.eval(at).await;
            let args = json!({"x": p[0], "y": p[1]});
            let approval = bound_for(&page, "click", args.clone()).await;
            page.eval(&format!("{change}; 0")).await;
            let err = approved(&page, "click", args, &approval).await.err();
            assert!(matches!(err.as_deref(), Some(CHANGED | COVERED)), "{change}: {err:?}");
            assert_eq!(page.eval("window.got").await, json!(""), "{change}");
        }
    }

    /// The browser's own target of the mouse move must agree: that may not refuse ordinary clicks, and
    /// must refuse one whose place the page covers as the mouse comes.
    #[tokio::test]
    #[ignore]
    async fn real_the_target_of_the_mouse_move_agrees_with_the_hit_test() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let abs = "position:absolute;left:10px;top:10px;width:150px;height:40px";
        let closed = format!("<div id=h style=\"{abs}\"></div><script>window.closed_ = document.getElementById('h').attachShadow({{mode: 'closed'}}); closed_.innerHTML = '<button id=b style=\"width:150px;height:40px\"><i style=\"display:inline-block;width:99px;height:20px\"></i></button>';</script>");
        let button = format!("<button id=b style=\"{abs}\">Next</button>");
        for (name, html, node) in [("a button in a closed root", &closed, "closed_.getElementById('b')"), ("a button", &button, "document.getElementById('b')")] {
            let count = format!("{html}<script>window.hit = 0; ({node}).addEventListener('click', () => {{ window.hit++; }});</script>");
            page.open_page(&count).await;
            page.forge_ref(node).await;
            // the mouse does not move between these
            for (n, args) in [json!({"ref": "e1"}), json!({"ref": "e1"}), json!({"x": 85.0, "y": 30.0}), json!({"x": 85.0, "y": 30.0})].into_iter().enumerate() {
                let approval = bound_for(&page, "click", args.clone()).await;
                let r = approved(&page, "click", args, &approval).await;
                assert!(r.is_ok(), "{name}, click {n}: {:?}", r.err());
                assert_eq!(page.hits().await, n as i64 + 1, "{name}");
            }
        }
        let (r, got) = click_ref_of(&page, &button.replace("<button", "<button disabled"), "document.getElementById('b')").await;
        assert!(r.is_ok(), "{:?}", r.err());
        assert_eq!(got, "");
        for args in [json!({"ref": "e1"}), json!({"x": 85.0, "y": 30.0})] {
            page.open_page(&format!("{button}<script>window.got = ''; document.addEventListener('mousemove', () => {{ const d = document.createElement('div'); d.style.cssText = 'position:fixed;left:0;top:0;width:100%;height:100%'; d.onclick = () => {{ got += 'over' }}; document.body.append(d); }}, {{once: true}}); b.onclick = () => {{ got += 'b' }};</script>")).await;
            page.forge_ref("document.getElementById('b')").await;
            let approval = bound_for(&page, "click", args.clone()).await;
            assert_eq!(approved(&page, "click", args, &approval).await.err().as_deref(), Some(COVERED));
            assert_eq!(page.eval("got").await, json!(""));
        }
    }

    /// A page with `content` slotted into a closed root with this shadow content, inside `around`
    /// (`@` is its place). `window.hit` counts the clicks of the hidden `#b`, and `window.got` is what
    /// the page sees of any click.
    fn closed_page(around: &str, content: &str, shadow: &str) -> String {
        let host = format!("<div id=h style=\"width:200px;height:60px\">{content}</div>");
        format!("{}<script>window.hit = 0; window.closed_ = document.getElementById('h').attachShadow({{mode: 'closed'}}); closed_.innerHTML = `{shadow}`; const b_ = closed_.getElementById('b'); if (b_) b_.addEventListener('click', () => {{ hit++; }});</script>{RECORD}", around.replace('@', &host))
    }

    const HIDDEN: &str = "<button id=b style='width:200px;height:60px'><slot></slot></button>";
    const ROW: &str = "<ul><li id=t aria-label=\"Report row\" style=\"list-style:none;width:200px\">@</li></ul>";

    #[tokio::test]
    #[ignore]
    async fn real_a_button_of_a_closed_root_is_seen_around_what_is_slotted_into_it() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let at = "(() => { const r = document.getElementById('h').getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()";
        let link = "<a id=t href=\"#x\" aria-label=\"Open report\" style=\"display:block;width:200px\">@</a>";
        for content in ["<span id=s>Delete</span>", "Delete"] {
            for around in [ROW, link] {
                let html = closed_page(around, content, HIDDEN);
                let (r, got) = click_ref_of(&page, &html, "document.getElementById('t')").await;
                let err = r.err().unwrap_or_default();
                assert_eq!((page.hits().await, got.as_str()), (0, ""), "{content} in {around}");
                assert_eq!(err, "The click would land on button \"Delete\", not on the approved element. Use that element's ref.");
                let (r, _) = click_ref_of(&page, &html, "closed_.getElementById('b')").await;
                assert!(r.is_ok(), "{content} in {around}, its button: {:?}", r.err());
                assert_eq!(page.hits().await, 1);
                let (target, r, _) = click_point_of(&page, &html, at).await;
                assert_eq!(target, "button \"Delete\"", "{content} in {around}");
                assert!(r.is_ok(), "{:?}", r.err());
                assert_eq!(page.hits().await, 1);
            }
            // nothing to press in the root: a click goes where it was approved
            let plain = closed_page(ROW, content, "<div style='width:200px;height:60px;text-align:center'><slot></slot></div>");
            let (r, got) = click_ref_of(&page, &plain, "document.getElementById('t')").await;
            assert!(r.is_ok(), "{content}: {:?}", r.err());
            assert_ne!(got, "");
            let (_, r, got) = click_point_of(&page, &plain, at).await;
            assert!(r.is_ok(), "{content}: {:?}", r.err());
            assert_ne!(got, "");
            // slotted on into a button of another closed root inside the first
            let inner = "<div id=h2 style='width:200px;height:60px'><slot></slot></div>";
            let nested = format!("{}<script>closed_.getElementById('h2').attachShadow({{mode: 'closed'}}).innerHTML = \"{HIDDEN}\"</script>", closed_page(ROW, content, inner));
            let (r, got) = click_ref_of(&page, &nested, "document.getElementById('t')").await;
            assert!(r.err().unwrap_or_default().contains("button \"Delete\""), "{content}, nested");
            assert_eq!(got, "", "{content}, nested");
            let (target, r, got) = click_point_of(&page, &nested, at).await;
            assert_eq!((target.as_str(), r.is_ok()), ("button \"Delete\"", true), "{content}, nested");
            assert_ne!(got, "");
        }
        // the button is behind its host: the click would not press it, so it is not sent
        let behind = closed_page(ROW, "Delete", &HIDDEN.replace("width:200px", "position:relative;z-index:-1;width:200px")).replace("id=h style=\"", "id=h style=\"background:#eee;");
        let (target, r, got) = click_point_of(&page, &behind, at).await;
        assert!(r.is_err(), "{target}");
        assert_eq!((page.hits().await, got.as_str()), (0, ""));
        let (r, got) = click_ref_of(&page, &behind, "closed_.getElementById('b')").await;
        assert!(r.is_err());
        assert_eq!(got, "");
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_button_that_redraws_itself_under_the_mouse_is_clicked() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let html = "<button id=b style=\"width:150px;height:40px\"><i style=\"display:block;height:30px\">Go</i></button><script>window.hit = 0; b.onmousemove = () => { b.innerHTML = '<i style=\"display:block;height:30px\">Go</i>'; }; b.onclick = () => { hit++; };</script>";
        let (r, _) = click_ref_of(&page, html, "document.getElementById('b')").await;
        assert!(r.is_ok(), "{:?}", r.err());
        assert_eq!(page.hits().await, 1);
    }

    /// How many `mousemove` listeners the window has in our world.
    async fn mouse_listeners(page: &Real<'_>) -> usize {
        let tree = page.cdp.call("Page.getFrameTree", json!({}), Some(&page.session)).await.unwrap();
        let w = page.cdp.call("Page.createIsolatedWorld", json!({"frameId": tree["frameTree"]["frame"]["id"], "worldName": "openterm-guard"}), Some(&page.session)).await.unwrap();
        let o = page.cdp.call("Runtime.evaluate", json!({"expression": "window", "contextId": w["executionContextId"]}), Some(&page.session)).await.unwrap();
        let l = page.cdp.call("DOMDebugger.getEventListeners", json!({"objectId": o["result"]["objectId"]}), Some(&page.session)).await.unwrap();
        l["listeners"].as_array().unwrap().iter().filter(|l| l["type"] == "mousemove").count()
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_click_listens_to_the_mouse_only_while_it_runs() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let button = "<button id=b style='width:150px;height:40px' onclick='window.hit = (window.hit || 0) + 1'>Go</button>";
        let (r, _) = click_ref_of(&page, button, "document.getElementById('b')").await;
        assert!(r.is_ok());
        assert_eq!((page.hits().await, mouse_listeners(&page).await), (1, 0));
        // the page writes itself anew in the same window, which drops every listener
        page.eval(&format!("document.open(); document.write(\"{button}\"); document.close(); window.hit = 0; 0")).await;
        page.forge_ref("document.getElementById('b')").await;
        let approval = bound_for(&page, "click", json!({"ref": "e1"})).await;
        let r = approved(&page, "click", json!({"ref": "e1"}), &approval).await;
        assert!(r.is_ok(), "{:?}", r.err());
        assert_eq!((page.hits().await, mouse_listeners(&page).await), (1, 0));
        // refused after the move: covered, and another name
        for change in ["const d = document.createElement('div'); d.style.cssText = 'position:fixed;left:0;top:0;width:100%;height:100%'; document.body.append(d)", "document.getElementById('b').textContent = 'Delete'"] {
            page.open_page(&format!("{button}<script>document.addEventListener('mousemove', () => {{ {change} }}, {{once: true}})</script>")).await;
            page.forge_ref("document.getElementById('b')").await;
            let approval = bound_for(&page, "click", json!({"ref": "e1"})).await;
            assert!(approved(&page, "click", json!({"ref": "e1"}), &approval).await.is_err(), "{change}");
            assert_eq!((page.hits().await, mouse_listeners(&page).await), (0, 0), "{change}");
        }
    }

    #[tokio::test]
    #[ignore]
    async fn real_a_frame_of_another_origin_with_one_of_our_own_inside_is_clicked_by_its_ref() {
        let (state, _cleanup, cdp, session) = boot().await;
        let page = Real { state: &state, cdp: cdp.clone(), session };
        let (port, log) = serve().await;
        let (other, _) = serve().await;
        page.tool("navigate", json!({"url": format!("localhost:{port}/around/{other}")})).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1000)).await;
        page.forge_ref("document.getElementById('f')").await;
        let approval = bound_for(&page, "click", json!({"ref": "e1"})).await;
        let r = approved(&page, "click", json!({"ref": "e1"}), &approval).await;
        assert!(r.is_ok(), "{:?}", r.err());
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(log.lock().unwrap().iter().filter(|(p, _, _)| p.starts_with("/hit-")).count(), 1);
        page.eval("const d = document.createElement('div'); d.style.cssText = 'position:fixed;left:0;top:0;width:100%;height:100%'; document.body.append(d); 0").await;
        assert_eq!(approved(&page, "click", json!({"ref": "e1"}), &approval).await.err().as_deref(), Some(COVERED));
    }
}
