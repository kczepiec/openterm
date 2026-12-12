//! Cmd+C and Cmd+X in the pane: the text the user selected in the page goes to the Mac's clipboard, at
//! the user's own key press only. The page's own copy command is not used: a page could put other things
//! into the clipboard with it. So the text is read here, in an isolated world, never from a password
//! field, and it goes to the clipboard and nowhere else: not to a log, an error or OpenTerm's page.

use crate::browser::{self, BrowserState, Control};
use crate::browser_dialog::ANSWER_FIRST;
use crate::browser_focus::Acting;
use crate::browser_pane::{NO_PAGE, NOT_YOURS};
use crate::browser_tools::WALK;
use crate::cdp::Cdp;
use serde::Serialize;
use serde_json::{Value, json};
use std::time::Duration;
use tauri::{AppHandle, Manager};

/// The longest text one copy takes, in UTF-16 units.
const TEXT_MAX: usize = 100_000;
const READ_WAIT: Duration = Duration::from_secs(3);
const NOT_READ: &str = "The selected text could not be read.";
const NOT_COPIED: &str = "The text could not be copied to the clipboard.";

/// What became of a copy.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Copied {
    All,
    /// The text was too long: its first part was copied, and nothing was cut.
    Part,
    /// Nothing is selected, or it is in a frame of another site.
    Nothing,
    Password,
}

/// Reads the selection where the focus is: `text`, or `password` when it is in a password field. With
/// `cut` it also deletes the selection, if it is still that text and can be edited.
fn script(cut: Option<&str>) -> String {
    format!(
        r#"((cut) => {{
  /*copy*/
  {WALK}
  const get = (proto, name) => Object.getOwnPropertyDescriptor(proto, name).get;
  const attr = (el, n) => (Element.prototype.getAttribute.call(el, n) || '').trim().toLowerCase();
  // the same signs as `is_password`, and a field that only looks like one
  const secret = (el) => attr(el, 'type') === 'password'
    || ['name', 'id'].some((n) => ['passw', 'pwd', 'passcode'].some((w) => attr(el, n).includes(w)))
    || attr(el, 'autocomplete').split(/\s+/).some((t) => t === 'current-password' || t === 'new-password')
    || !['none', ''].includes(getComputedStyle(el).webkitTextSecurity || '');
  // a custom element is no reason to stop: what is selected in it is the document's, and checked below
  const at = walk(true);
  if (!at && get(Document.prototype, 'activeElement').call(document)) return {{}};
  const doc = at ? get(Node.prototype, 'ownerDocument').call(at) : document;
  const root = at ? Node.prototype.getRootNode.call(at) : document;
  const sel = root instanceof ShadowRoot && typeof root.getSelection === 'function' ? root.getSelection() : Document.prototype.getSelection.call(doc);
  const kind = at ? at.localName : '';
  const field = kind === 'input' ? HTMLInputElement.prototype : kind === 'textarea' ? HTMLTextAreaElement.prototype : null;
  let text = '';
  let editable = false;
  if (field) {{
    if (secret(at)) return {{ password: true }};
    const from = get(field, 'selectionStart').call(at);
    // an email or number field does not tell its range
    text = from === null ? (sel ? Selection.prototype.toString.call(sel) : '') : get(field, 'value').call(at).slice(from, get(field, 'selectionEnd').call(at));
    editable = !get(field, 'readOnly').call(at) && !get(field, 'disabled').call(at);
  }} else if (sel) {{
    // a selection that stayed in a field without the focus is reported on the node around the field
    for (const end of ['anchor', 'focus']) {{
      const node = get(Selection.prototype, end + 'Node').call(sel);
      if (!node) return {{}};
      const inner = get(Node.prototype, 'childNodes').call(node)[get(Selection.prototype, end + 'Offset').call(sel)];
      const around = node.nodeType === 1 ? node : get(Node.prototype, 'parentElement').call(node);
      for (const el of [inner, around]) if (el && el.nodeType === 1 && secret(el)) return {{ password: true }};
    }}
    text = Selection.prototype.toString.call(sel);
    try {{ editable = get(HTMLElement.prototype, 'isContentEditable').call(at); }} catch (e) {{}}
  }}
  const part = text.length > {TEXT_MAX};
  text = text.slice(0, {TEXT_MAX}).toWellFormed();
  if (cut !== null && editable && !part && text === cut) Document.prototype.execCommand.call(doc, 'delete');
  return {{ text, part }};
}})({})"#,
        json!(cut)
    )
}

/// Plain text: lines and tabs stay, other control characters (which a terminal would obey) go.
fn plain(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

/// Copies the selection of the chat's page with `write`, only while the user holds the browser. With
/// `cut` the text is deleted from the page after it was written.
pub async fn copy_with<W>(state: &BrowserState, cdp: &Cdp, chat: &str, cut: bool, write: impl FnOnce(String) -> W) -> Result<Copied, String>
where
    W: Future<Output = Result<(), String>>,
{
    let allowed = || if state.control(chat) == Control::User { Ok(()) } else { Err(NOT_YOURS.to_string()) };
    allowed()?;
    let (_, session) = state.tab_ids(chat).ok_or(NO_PAGE)?;
    let dialogs = &state.pane().dialogs;
    if dialogs.waiting(&session).is_some() {
        return Err(ANSWER_FIRST.into());
    }
    let _acting = Acting::begin(state.pane(), cdp, chat, &session).await;
    // The error of the browser is not passed on: it could quote the page.
    let run = async |expression: String| -> Result<Value, String> {
        let read = async {
            let tree = cdp.call("Page.getFrameTree", json!({}), Some(&session)).await.ok()?;
            let world = cdp.call("Page.createIsolatedWorld", json!({"frameId": tree["frameTree"]["frame"]["id"], "worldName": "openterm-guard"}), Some(&session)).await.ok()?;
            let params = json!({"expression": expression, "contextId": world["executionContextId"], "returnByValue": true});
            let out = cdp.call("Runtime.evaluate", params, Some(&session)).await.ok()?;
            Some(out["result"]["value"].clone()).filter(Value::is_object)
        };
        tokio::select! {
            found = tokio::time::timeout(READ_WAIT, read) => found.ok().flatten().ok_or_else(|| NOT_READ.to_string()),
            _ = dialogs.wait_open(&session) => Err(ANSWER_FIRST.into()),
        }
    };
    let found = run(script(None)).await?;
    if found["password"] == true {
        return Ok(Copied::Password);
    }
    let Some(text) = found["text"].as_str().filter(|t| !t.is_empty()) else { return Ok(Copied::Nothing) };
    // The agent may have the browser by now.
    allowed()?;
    write(plain(text)).await?;
    if found["part"] == true {
        return Ok(Copied::Part);
    }
    if cut && allowed().is_ok() {
        // a page that answers the change with a dialog has taken it
        let _ = run(script(Some(text))).await;
    }
    Ok(Copied::All)
}

/// Writes text to the clipboard with the system's own tool. It takes the text from its input, so the
/// text is in no argument list.
#[cfg(target_os = "macos")]
async fn to_clipboard(text: String) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let failed = |_| NOT_COPIED.to_string();
    // an app started from the Finder has no locale, and pbcopy would not read UTF-8 then
    let mut tool = tokio::process::Command::new("/usr/bin/pbcopy")
        .env("LC_CTYPE", "UTF-8")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(failed)?;
    let mut input = tool.stdin.take().ok_or(NOT_COPIED)?;
    input.write_all(text.as_bytes()).await.map_err(failed)?;
    drop(input);
    if tool.wait().await.map_err(failed)?.success() { Ok(()) } else { Err(NOT_COPIED.into()) }
}

#[cfg(not(target_os = "macos"))]
async fn to_clipboard(_text: String) -> Result<(), String> {
    Err(NOT_COPIED.into())
}

/// The user pressed Cmd+C (or Cmd+X with `cut`) in the pane.
#[tauri::command]
pub async fn browser_copy(app: AppHandle, chat_id: String, cut: bool) -> Result<Copied, String> {
    let state = app.state::<BrowserState>();
    let (cdp, _) = browser::existing_tab(&state, &chat_id).ok_or(NO_PAGE)?;
    copy_with(&state, &cdp, &chat_id, cut, to_clipboard).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_plain_text() {
        assert_eq!(plain("a\tb\n\u{1b}[31mc\u{0}\r\u{85} ś😀"), "a\tb\n[31mc ś😀");
    }
}
