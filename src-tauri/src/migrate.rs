//! One-time move of data written by builds that used the old bundle identifier
//! (`app.auri.terminal`, up to 0.2.0) into the current one. Runs in `setup`, before the main
//! window — and so its WebView storage — is created.
//!
//! Copied: app config/data (connections, history, Proxmox, MCP, AI settings) and the WebView
//! website data that holds localStorage (UI settings, workspaces, onboarding state; the
//! frontend then renames `auri.*` keys to `openterm.*`). Old files are left in place; a marker
//! file makes sure this runs once.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

const OLD_ID: &str = "app.auri.terminal";
const MARKER: &str = ".migrated-from-app.auri.terminal";

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else {
            fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

/// Same path with the identifier component swapped for the old one.
fn old_path(current: &Path, new_id: &str) -> Option<PathBuf> {
    let name = current.file_name()?.to_str()?;
    (name == new_id).then(|| current.with_file_name(OLD_ID))
}

pub fn run(app: &AppHandle) {
    let new_id = app.config().identifier.clone();
    if new_id == OLD_ID {
        return;
    }
    let Ok(config_dir) = app.path().app_config_dir() else { return };
    let marker = config_dir.join(MARKER);
    if marker.exists() {
        return;
    }
    let Some(old_config) = old_path(&config_dir, &new_id).filter(|p| p.is_dir()) else { return };

    // App config and data (on macOS both resolve to Application Support/<id>). Old files win:
    // the new folder only holds what a fresh first run created.
    let mut ok = copy_dir(&old_config, &config_dir).is_ok();
    if let Ok(data_dir) = app.path().app_data_dir() {
        if data_dir != config_dir {
            if let Some(old) = old_path(&data_dir, &new_id).filter(|p| p.is_dir()) {
                ok &= copy_dir(&old, &data_dir).is_ok();
            }
        }
    }

    // WebView website data (localStorage lives here, keyed by a per-folder salt, so the whole
    // folder is replaced rather than merged).
    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        let old = home.join("Library/WebKit").join(OLD_ID).join("WebsiteData");
        let new = home.join("Library/WebKit").join(&new_id).join("WebsiteData");
        if old.is_dir() {
            let _ = fs::remove_dir_all(&new);
            ok &= copy_dir(&old, &new).is_ok();
        }
    }

    if ok {
        let _ = fs::write(&marker, "migrated\n");
    } else {
        eprintln!("[migrate] copying data from {OLD_ID} was incomplete; will retry next launch");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_identifier_component() {
        let p = Path::new("/Users/x/Library/Application Support/app.openterm.terminal");
        assert_eq!(
            old_path(p, "app.openterm.terminal").unwrap(),
            Path::new("/Users/x/Library/Application Support/app.auri.terminal")
        );
        assert!(old_path(Path::new("/tmp/other"), "app.openterm.terminal").is_none());
    }

    #[test]
    fn copies_nested_files() {
        let base = std::env::temp_dir().join(format!("openterm-migrate-{}", std::process::id()));
        let (src, dst) = (base.join("src"), base.join("dst"));
        fs::create_dir_all(src.join("a/b")).unwrap();
        fs::write(src.join("a/b/f.txt"), "x").unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(dst.join("keep.txt"), "y").unwrap();
        copy_dir(&src, &dst).unwrap();
        assert_eq!(fs::read_to_string(dst.join("a/b/f.txt")).unwrap(), "x");
        assert!(dst.join("keep.txt").exists());
        let _ = fs::remove_dir_all(base);
    }
}
