//! Secrets in the OS credential store (macOS Keychain, Windows Credential Manager, Secret Service).
//!
//! Everything lives in ONE credential item ("vault", a JSON document) that is read once per
//! app run and then served from memory, so the OS asks for access at most once per launch
//! instead of once per secret per call. Two kinds of content:
//! - `system`: app-internal secrets (AI API keys, Proxmox tokens), addressed by key;
//! - `items`: the user's Vault (tokens, logins, notes). The AI only ever sees their NAMES;
//!   `ai_exec` injects the values as environment variables and scrubs them from the output.
//! Secret values never go back to the UI.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

const SERVICE: &str = "app.openterm.terminal";
/// Keychain service used before the rename to OpenTerm (0.2.0 and older); migrated on first read.
const OLD_SERVICE: &str = "app.auri.terminal";
const VAULT_KEY: &str = "vault";

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Token,
    Login,
    Note,
}

#[derive(Serialize, Deserialize, Clone)]
struct Item {
    id: String,
    /// Environment-variable style name, e.g. GITHUB_TOKEN.
    name: String,
    kind: Kind,
    #[serde(default)]
    username: Option<String>,
    secret: String,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    updated: u64,
}

/// What the UI may see of a Vault item: everything except the secret.
#[derive(Serialize)]
pub struct VaultEntry {
    id: String,
    name: String,
    kind: Kind,
    username: Option<String>,
    note: Option<String>,
    updated: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct Data {
    #[serde(default)]
    system: HashMap<String, String>,
    #[serde(default)]
    items: Vec<Item>,
}

enum State {
    Unloaded,
    Ready(Data),
    /// Access refused or the stored document is unreadable. Nothing is written in this
    /// state, so a refused prompt can never wipe the stored vault.
    Locked(String),
}

static STATE: Mutex<State> = Mutex::new(State::Unloaded);
/// Legacy per-key items already looked up during migration (each is tried once per run).
static TRIED_LEGACY: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn entry(key: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, key).map_err(|e| e.to_string())
}

fn old_entry(key: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(OLD_SERVICE, key).map_err(|e| e.to_string())
}

/// Moves the vault written under the pre-rename service to the current one. `Ok(None)` when
/// there is nothing to move. The old item is deleted only after the new one is written.
fn migrate_old_vault() -> Result<Option<Data>, String> {
    let old = old_entry(VAULT_KEY)?;
    let json = match old.get_password() {
        Ok(j) => j,
        Err(keyring::Error::NoEntry) => return Ok(None),
        Err(err) => return Err(err.to_string()),
    };
    let d: Data = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    persist(&d)?;
    let _ = old.delete_credential();
    Ok(Some(d))
}

fn read_store() -> State {
    let e = match entry(VAULT_KEY) {
        Ok(e) => e,
        Err(m) => return State::Locked(m),
    };
    match e.get_password() {
        Ok(json) => match serde_json::from_str(&json) {
            Ok(d) => State::Ready(d),
            Err(err) => State::Locked(crate::t!("Corrupted vault in Keychain: {err}", "Uszkodzony sejf w Pęku kluczy: {err}")),
        },
        Err(keyring::Error::NoEntry) => match migrate_old_vault() {
            Ok(d) => State::Ready(d.unwrap_or_default()),
            Err(err) => State::Locked(crate::t!("No access to Keychain: {err}", "Brak dostępu do Pęku kluczy: {err}")),
        },
        Err(err) => State::Locked(crate::t!("No access to Keychain: {err}", "Brak dostępu do Pęku kluczy: {err}")),
    }
}

fn lock() -> MutexGuard<'static, State> {
    let mut g = STATE.lock().unwrap_or_else(|p| p.into_inner());
    if matches!(*g, State::Unloaded) {
        *g = read_store();
    }
    g
}

fn persist(d: &Data) -> Result<(), String> {
    let json = serde_json::to_string(d).map_err(|e| e.to_string())?;
    entry(VAULT_KEY)?.set_password(&json).map_err(|e| e.to_string())
}

fn locked_err(msg: &str) -> String {
    crate::t!("{msg}. Unlock the vault in Settings → Vault.", "{msg}. Odblokuj sejf w Ustawieniach → Vault.")
}

/// Loads the vault now (this is where the OS may ask for access). Retries after a refusal.
pub fn unlock() -> Result<(), String> {
    let mut g = STATE.lock().unwrap_or_else(|p| p.into_inner());
    if !matches!(*g, State::Ready(_)) {
        *g = read_store();
    }
    match &*g {
        State::Ready(_) => Ok(()),
        State::Locked(m) => Err(m.clone()),
        State::Unloaded => unreachable!(),
    }
}

/// Reads an app-internal secret. `None` when it is not set or the vault is locked.
pub fn get(key: &str) -> Option<String> {
    let mut g = lock();
    let State::Ready(d) = &mut *g else { return None };
    if let Some(v) = d.system.get(key) {
        return Some(v.clone()).filter(|s| !s.is_empty());
    }
    // One-time migration from the old one-item-per-secret layout.
    let mut tried = TRIED_LEGACY.lock().unwrap_or_else(|p| p.into_inner());
    if !tried.get_or_insert_with(HashSet::new).insert(key.to_string()) {
        return None;
    }
    // Legacy items may sit under the current or the pre-rename service.
    for ent in [entry(key), old_entry(key)] {
        let Ok(e) = ent else { continue };
        let Some(old) = e.get_password().ok().filter(|s| !s.is_empty()) else { continue };
        d.system.insert(key.to_string(), old.clone());
        if persist(d).is_ok() {
            let _ = e.delete_credential();
        }
        return Some(old);
    }
    None
}

pub fn set(key: &str, value: &str) -> Result<(), String> {
    let mut g = lock();
    match &mut *g {
        State::Ready(d) => {
            d.system.insert(key.to_string(), value.to_string());
            persist(d)
        }
        State::Locked(m) => Err(locked_err(m)),
        State::Unloaded => unreachable!(),
    }
}

pub fn delete(key: &str) -> Result<(), String> {
    let mut g = lock();
    match &mut *g {
        State::Ready(d) => {
            if d.system.remove(key).is_some() {
                persist(d)?;
            }
            Ok(())
        }
        State::Locked(m) => Err(locked_err(m)),
        State::Unloaded => unreachable!(),
    }
}

// ---------- user Vault: names for the AI, values only inside ai_exec ----------

fn valid_name(n: &str) -> bool {
    let mut c = n.chars();
    matches!(c.next(), Some('A'..='Z' | '_')) && c.all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')
}

fn refers_to(command: &str, name: &str) -> bool {
    let bytes = command.as_bytes();
    let mut i = 0;
    while let Some(pos) = command[i..].find('$') {
        let s = i + pos + 1;
        let rest = &command[s..];
        let (inner, _) = if let Some(r) = rest.strip_prefix('{') { (r, true) } else { (rest, false) };
        let id: String = inner.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        if id == name || id.strip_prefix(name).is_some_and(|t| t == "_USER" || t == "_PASSWORD") {
            return true;
        }
        i = s;
        if i >= bytes.len() {
            break;
        }
    }
    false
}

/// Names (and kinds/notes) of the user's Vault items, for the AI's system prompt.
pub fn vault_names() -> Vec<(String, Kind, Option<String>)> {
    match &*lock() {
        State::Ready(d) => d.items.iter().map(|i| (i.name.clone(), i.kind, i.note.clone())).collect(),
        _ => vec![],
    }
}

/// Environment variables for the Vault items a command refers to (`$NAME`, `${NAME}`,
/// `$NAME_USER`, `$NAME_PASSWORD`), plus the secret strings to scrub from its output.
pub fn exec_env(command: &str) -> (Vec<(String, String)>, Vec<(String, String)>, Vec<String>) {
    let mut env = vec![];
    let mut scrub = vec![];
    let mut used = vec![];
    if let State::Ready(d) = &*lock() {
        for it in d.items.iter().filter(|i| refers_to(command, &i.name)) {
            env.push((it.name.clone(), it.secret.clone()));
            if it.kind == Kind::Login {
                env.push((format!("{}_PASSWORD", it.name), it.secret.clone()));
                if let Some(u) = &it.username {
                    env.push((format!("{}_USER", it.name), u.clone()));
                }
            }
            scrub.push((it.name.clone(), it.secret.clone()));
            used.push(it.name.clone());
        }
    }
    (env, scrub, used)
}

fn b64(s: &str) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b = s.as_bytes();
    let mut out = String::new();
    for ch in b.chunks(3) {
        let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= ch.len() {
                out.push(T[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Replaces secret values (plain and base64) with `[vault:NAME]`.
pub fn scrub(text: &str, secrets: &[(String, String)]) -> String {
    let mut s = text.to_string();
    for (name, v) in secrets.iter().filter(|(_, v)| v.len() >= 4) {
        let mark = format!("[vault:{name}]");
        s = s.replace(v.as_str(), &mark);
        let enc = b64(v);
        s = s.replace(enc.trim_end_matches('='), &mark);
    }
    s
}

// ---------- commands (async: keep keychain I/O off the main thread) ----------

#[tauri::command]
pub async fn secret_set(key: String, value: String) -> Result<(), String> {
    if value.is_empty() { delete(&key) } else { set(&key, &value) }
}

#[tauri::command]
pub async fn secret_has(key: String) -> bool {
    get(&key).is_some()
}

#[tauri::command]
pub async fn secret_delete(key: String) -> Result<(), String> {
    delete(&key)
}

#[tauri::command]
pub async fn vault_unlock() -> Result<(), String> {
    unlock()
}

#[tauri::command]
pub async fn vault_list() -> Result<Vec<VaultEntry>, String> {
    match &*lock() {
        State::Ready(d) => Ok(d
            .items
            .iter()
            .map(|i| VaultEntry { id: i.id.clone(), name: i.name.clone(), kind: i.kind, username: i.username.clone(), note: i.note.clone(), updated: i.updated })
            .collect()),
        State::Locked(m) => Err(m.clone()),
        State::Unloaded => unreachable!(),
    }
}

#[derive(Deserialize)]
pub struct VaultInput {
    id: Option<String>,
    name: String,
    kind: Kind,
    username: Option<String>,
    note: Option<String>,
}

/// Creates or updates an item. `secret` None/empty keeps the stored one (required for new items).
#[tauri::command]
pub async fn vault_save(item: VaultInput, secret: Option<String>) -> Result<(), String> {
    let name = item.name.trim().to_uppercase().replace([' ', '-'], "_");
    if !valid_name(&name) {
        return Err(crate::i18n::tr("Name: uppercase letters, digits and _, e.g. GITHUB_TOKEN", "Nazwa: wielkie litery, cyfry i _, np. GITHUB_TOKEN").into());
    }
    let secret = secret.filter(|s| !s.is_empty());
    let mut g = lock();
    let d = match &mut *g {
        State::Ready(d) => d,
        State::Locked(m) => return Err(locked_err(m)),
        State::Unloaded => unreachable!(),
    };
    if d.items.iter().any(|i| i.name == name && Some(&i.id) != item.id.as_ref()) {
        return Err(crate::t!("{name} already exists", "{name} już istnieje"));
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|t| t.as_secs()).unwrap_or(0);
    let clean = |s: Option<String>| s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    match item.id.as_ref().and_then(|id| d.items.iter_mut().find(|i| &i.id == id)) {
        Some(it) => {
            it.name = name;
            it.kind = item.kind;
            it.username = clean(item.username);
            it.note = clean(item.note);
            if let Some(s) = secret {
                it.secret = s;
            }
            it.updated = now;
        }
        None => {
            let secret = secret.ok_or(crate::i18n::tr("Enter the secret value", "Podaj wartość sekretu"))?;
            d.items.push(Item { id: uuid::Uuid::new_v4().to_string(), name, kind: item.kind, username: clean(item.username), secret, note: clean(item.note), updated: now });
        }
    }
    persist(d)
}

#[tauri::command]
pub async fn vault_delete(id: String) -> Result<(), String> {
    let mut g = lock();
    match &mut *g {
        State::Ready(d) => {
            d.items.retain(|i| i.id != id);
            persist(d)
        }
        State::Locked(m) => Err(locked_err(m)),
        State::Unloaded => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_references() {
        assert!(refers_to("curl -H \"Authorization: Bearer $GITHUB_TOKEN\" x", "GITHUB_TOKEN"));
        assert!(refers_to("echo ${DB}", "DB"));
        assert!(refers_to("psql -U $DB_USER", "DB"));
        assert!(!refers_to("echo $GITHUB_TOKENX", "GITHUB_TOKEN"));
        assert!(!refers_to("echo GITHUB_TOKEN", "GITHUB_TOKEN"));
    }

    #[test]
    fn scrubs_plain_and_base64() {
        let s = vec![("T".to_string(), "hunter22".to_string())];
        assert_eq!(scrub("x hunter22 y", &s), "x [vault:T] y");
        assert_eq!(scrub(&b64("hunter22"), &s), "[vault:T]=");
        assert!(valid_name("GITHUB_TOKEN") && !valid_name("github") && !valid_name("1A"));
    }
}
