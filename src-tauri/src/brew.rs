//! Homebrew: status, installed/outdated packages and search over the formulae.brew.sh catalogue
//! (downloaded once a day into the app cache, kept in memory).

use crate::util::run;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use tauri::{AppHandle, Manager};

#[derive(Serialize, Clone)]
pub struct Pkg {
    pub name: String,
    /// "formula" | "cask"
    pub kind: &'static str,
    pub desc: String,
    pub version: String,
    pub homepage: String,
}

#[derive(Default)]
pub struct BrewState {
    index: Mutex<Option<Vec<Pkg>>>,
}

#[derive(Serialize)]
pub struct BrewStatus {
    installed: bool,
    version: Option<String>,
    supported: bool,
}

#[derive(Serialize)]
pub struct Installed {
    name: String,
    kind: &'static str,
    version: String,
    latest: Option<String>,
    on_request: bool,
}

#[tauri::command]
pub fn brew_status() -> BrewStatus {
    let version = run("brew", &["--version"], None).and_then(|v| v.lines().next().map(|l| l.replace("Homebrew ", "")));
    BrewStatus { installed: version.is_some(), version, supported: !cfg!(windows) }
}

/// Installed formulae and casks with the newest available version when outdated.
#[tauri::command]
pub async fn brew_installed() -> Vec<Installed> {
    tauri::async_runtime::spawn_blocking(|| {
        let mut latest: HashMap<String, String> = HashMap::new();
        if let Some(j) = run("brew", &["outdated", "--json=v2"], None).and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
            for key in ["formulae", "casks"] {
                for p in j[key].as_array().into_iter().flatten() {
                    if let (Some(n), Some(v)) = (p["name"].as_str(), p["current_version"].as_str()) {
                        latest.insert(n.to_string(), v.to_string());
                    }
                }
            }
        }
        let leaves: Vec<String> = run("brew", &["leaves", "--installed-on-request"], None)
            .map(|t| t.lines().map(String::from).collect())
            .unwrap_or_default();
        let mut out = Vec::new();
        for (kind, flag) in [("formula", "--formula"), ("cask", "--cask")] {
            for line in run("brew", &["list", flag, "--versions"], None).unwrap_or_default().lines() {
                let mut it = line.split_whitespace();
                let Some(name) = it.next() else { continue };
                let version = it.last().unwrap_or("").to_string();
                out.push(Installed {
                    name: name.to_string(),
                    kind,
                    version,
                    latest: latest.get(name).cloned(),
                    on_request: kind == "cask" || leaves.iter().any(|l| l == name),
                });
            }
        }
        out
    })
    .await
    .unwrap_or_default()
}

fn cache_file(app: &AppHandle, name: &str) -> Option<PathBuf> {
    let dir = app.path().app_cache_dir().ok()?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join(name))
}

/// Cached catalogue JSON, refreshed when older than a day (falls back to the stale copy offline).
fn catalogue(app: &AppHandle, kind: &str) -> Option<Value> {
    let file = cache_file(app, &format!("brew-{kind}.json"))?;
    let fresh = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .map(|t| SystemTime::now().duration_since(t).unwrap_or_default() < Duration::from_secs(86_400))
        .unwrap_or(false);
    if !fresh {
        let url = format!("https://formulae.brew.sh/api/{kind}.json");
        let tmp = file.with_extension("part");
        if run("curl", &["-fsSL", "--max-time", "60", "-o", &tmp.to_string_lossy(), &url], None).is_some() {
            let _ = std::fs::rename(&tmp, &file);
        }
    }
    serde_json::from_slice(&std::fs::read(&file).ok()?).ok()
}

fn load_index(app: &AppHandle) -> Result<Vec<Pkg>, String> {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    let mut pkgs = Vec::new();
    if let Some(Value::Array(list)) = catalogue(app, "formula") {
        for f in &list {
            pkgs.push(Pkg {
                name: s(&f["name"]),
                kind: "formula",
                desc: s(&f["desc"]),
                version: s(&f["versions"]["stable"]),
                homepage: s(&f["homepage"]),
            });
        }
    }
    if let Some(Value::Array(list)) = catalogue(app, "cask") {
        for c in &list {
            let title = c["name"].as_array().and_then(|a| a.first()).map(s).unwrap_or_default();
            let desc = s(&c["desc"]);
            pkgs.push(Pkg {
                name: s(&c["token"]),
                kind: "cask",
                desc: if desc.is_empty() { title } else if title.is_empty() { desc } else { format!("{title} — {desc}") },
                version: s(&c["version"]),
                homepage: s(&c["homepage"]),
            });
        }
    }
    if pkgs.is_empty() {
        return Err(crate::i18n::tr("Could not download the Homebrew catalog (formulae.brew.sh). Check your internet connection.", "Nie udało się pobrać katalogu Homebrew (formulae.brew.sh). Sprawdź połączenie z internetem.").into());
    }
    Ok(pkgs)
}

fn with_index<T>(app: &AppHandle, f: impl FnOnce(&[Pkg]) -> T) -> Result<T, String> {
    let st = app.state::<BrewState>();
    let mut guard = st.index.lock().unwrap();
    if guard.is_none() {
        *guard = Some(load_index(app)?);
    }
    Ok(f(guard.as_deref().unwrap()))
}

/// Search by name (exact > prefix > contains) then by description.
pub fn search(app: &AppHandle, query: &str, kind: Option<&str>, limit: usize) -> Result<Vec<Pkg>, String> {
    let q = query.trim().to_lowercase();
    with_index(app, |idx| {
        let mut scored: Vec<(u8, &Pkg)> = idx
            .iter()
            .filter(|p| kind.is_none_or(|k| p.kind == k))
            .filter_map(|p| {
                let n = p.name.to_lowercase();
                let score = if q.is_empty() {
                    return None;
                } else if n == q {
                    0
                } else if n.starts_with(&q) {
                    1
                } else if n.contains(&q) {
                    2
                } else if p.desc.to_lowercase().contains(&q) {
                    3
                } else {
                    return None;
                };
                Some((score, p))
            })
            .collect();
        scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.name.len().cmp(&b.1.name.len())));
        scored.into_iter().take(limit).map(|(_, p)| p.clone()).collect()
    })
}

#[tauri::command]
pub async fn brew_search(app: AppHandle, query: String, kind: Option<String>) -> Result<Vec<Pkg>, String> {
    tauri::async_runtime::spawn_blocking(move || search(&app, &query, kind.as_deref(), 120))
        .await
        .map_err(|e| e.to_string())?
}

/// Catalogue entries for the given names (used for the recommended list and installed descriptions).
#[tauri::command]
pub async fn brew_lookup(app: AppHandle, names: Vec<String>) -> Result<Vec<Pkg>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        with_index(&app, |idx| {
            names
                .iter()
                .filter_map(|n| idx.iter().find(|p| &p.name == n).cloned())
                .collect()
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
