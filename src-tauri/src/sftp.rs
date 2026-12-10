//! Remote file manager over SSH: listing, mkdir/rename/delete, scp transfers and a small text editor backend.
//! Everything goes through `crate::remote` (system ssh/scp, BatchMode, keys only).

use crate::remote::{self, sh_quote, ExecResult};
use crate::ssh::SshConn;
use serde::Serialize;
use serde_json::{json, Value};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::AppHandle;

const MAX_TEXT: u64 = 2 * 1024 * 1024;
const T_CMD: Duration = Duration::from_secs(30);
const T_XFER: Duration = Duration::from_secs(3600);

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    /// "d" directory, "f" file, "l" symlink
    pub kind: String,
    /// What a symlink points at: "d", "f" or "?" (unknown). Equals `kind` for non-links.
    pub target: String,
    pub size: u64,
    pub mtime: i64,
    /// Octal permissions, e.g. "755"
    pub mode: String,
}

// ---------- parsing ----------

/// Parses `find -printf '%y\t%Y\t%s\t%T@\t%m\t%f\n'` output.
fn parse_find(out: &str) -> Vec<Entry> {
    out.lines()
        .filter_map(|l| {
            let mut p = l.splitn(6, '\t');
            let kind = p.next()?;
            let tgt = p.next()?;
            let size = p.next()?.parse::<u64>().ok()?;
            let mtime = p.next()?.parse::<f64>().ok()? as i64;
            let mode = p.next()?.to_string();
            let name = p.next()?.to_string();
            let kind = match kind {
                "d" => "d",
                "l" => "l",
                _ => "f",
            };
            let target = if kind == "l" {
                match tgt {
                    "d" => "d",
                    "f" => "f",
                    _ => "?",
                }
            } else {
                kind
            };
            Some(Entry { name, kind: kind.into(), target: target.into(), size, mtime, mode })
        })
        .collect()
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_year(now: i64) -> i64 {
    // inverse of days_from_civil, year only
    let z = now.div_euclid(86400) + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    yoe + era * 400 + if m <= 2 { 1 } else { 0 }
}

/// `ls -l` date ("Jan  5 12:34" or "Jan  5  2023") to epoch seconds (UTC, approximate).
fn parse_ls_date(mon: &str, day: &str, t: &str, now: i64) -> i64 {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (Some(m), Ok(d)) = (MONTHS.iter().position(|x| *x == mon), day.parse::<i64>()) else { return 0 };
    let m = m as i64 + 1;
    if let Some((h, mi)) = t.split_once(':') {
        let (h, mi) = (h.parse::<i64>().unwrap_or(0), mi.parse::<i64>().unwrap_or(0));
        let mut y = civil_year(now);
        let mut ts = days_from_civil(y, m, d) * 86400 + h * 3600 + mi * 60;
        if ts > now + 86400 {
            y -= 1;
            ts = days_from_civil(y, m, d) * 86400 + h * 3600 + mi * 60;
        }
        ts
    } else {
        days_from_civil(t.parse().unwrap_or(1970), m, d) * 86400
    }
}

fn rwx_to_octal(s: &str) -> String {
    let b: Vec<char> = s.chars().skip(1).take(9).collect();
    if b.len() < 9 {
        return String::new();
    }
    let mut out = String::new();
    let mut special = 0;
    let mut digits = String::new();
    for (i, g) in b.chunks(3).enumerate() {
        let mut v = 0;
        if g[0] == 'r' { v += 4 }
        if g[1] == 'w' { v += 2 }
        if matches!(g[2], 'x' | 's' | 't') { v += 1 }
        if matches!(g[2], 's' | 'S') && i < 2 { special += if i == 0 { 4 } else { 2 } }
        if matches!(g[2], 't' | 'T') && i == 2 { special += 1 }
        digits.push_str(&v.to_string());
    }
    if special != 0 {
        out.push_str(&special.to_string());
    }
    out.push_str(&digits);
    out
}

/// Parses `LC_ALL=C ls -lAn` output (GNU, BSD, BusyBox).
fn parse_ls(out: &str, now: i64) -> Vec<Entry> {
    out.lines()
        .filter_map(|line| {
            let first = line.chars().next()?;
            if !matches!(first, '-' | 'd' | 'l') {
                return None; // "total N", device nodes, sockets, pipes
            }
            let mut rest = line;
            let mut f: Vec<&str> = Vec::with_capacity(8);
            for _ in 0..8 {
                rest = rest.trim_start();
                let i = rest.find(char::is_whitespace)?;
                f.push(&rest[..i]);
                rest = &rest[i..];
            }
            let mut name = rest.trim_start().to_string();
            let kind = match first {
                'd' => "d",
                'l' => "l",
                _ => "f",
            };
            if kind == "l" {
                if let Some((n, _)) = name.split_once(" -> ") {
                    name = n.to_string();
                }
            }
            if name.is_empty() {
                return None;
            }
            Some(Entry {
                name,
                kind: kind.into(),
                target: if kind == "l" { "?".into() } else { kind.into() },
                size: f[4].parse().unwrap_or(0),
                mtime: parse_ls_date(f[5], f[6], f[7], now),
                mode: rwx_to_octal(f[0]),
            })
        })
        .collect()
}

fn parse_listing(out: &str, now: i64) -> Vec<Entry> {
    let (head, body) = out.split_once('\n').unwrap_or((out, ""));
    match head.trim() {
        "#find" => parse_find(body),
        "#ls" => parse_ls(body, now),
        _ => vec![],
    }
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---------- helpers ----------

fn conn_of(app: &AppHandle, conn: &str) -> Result<SshConn, String> {
    remote::find(app, conn).ok_or_else(|| crate::t!("no saved connection \"{conn}\"", "nie ma zapisanego połączenia „{conn}”"))
}

fn fail_msg(r: &ExecResult) -> String {
    let e = r.stderr.trim();
    if r.code == 255 && e.contains("Permission denied") {
        return crate::i18n::tr("host requires a password — add an SSH key", "host wymaga hasła — dodaj klucz SSH").into();
    }
    if e.is_empty() { crate::t!("command exited with code {}", "polecenie zakończone kodem {}", r.code) } else { e.to_string() }
}

async fn run(c: &SshConn, cmd: &str) -> Result<String, String> {
    let r = remote::exec(c, cmd, T_CMD).await?;
    if r.code != 0 {
        return Err(fail_msg(&r));
    }
    Ok(r.stdout)
}

fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

fn base_name(p: &str) -> String {
    std::path::Path::new(p).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

// ---------- operations ----------

pub async fn list_impl(c: &SshConn, path: &str) -> Result<Vec<Entry>, String> {
    let script = format!(
        "d={q}\n[ -d \"$d\" ] || {{ echo \"{not_dir}: $d\" >&2; exit 4; }}\n\
         if find \"$d\" -maxdepth 0 -printf '' >/dev/null 2>&1; then\n\
         echo '#find'; find \"$d\" -mindepth 1 -maxdepth 1 -printf '%y\\t%Y\\t%s\\t%T@\\t%m\\t%f\\n'\n\
         else echo '#ls'; LC_ALL=C ls -lAn \"$d\"; fi",
        q = sh_quote(path),
        not_dir = crate::i18n::tr("not a directory", "to nie jest katalog")
    );
    let r = remote::exec(c, &script, T_CMD).await?;
    let entries = parse_listing(&r.stdout, now_secs());
    if r.code != 0 && entries.is_empty() {
        return Err(fail_msg(&r));
    }
    Ok(entries)
}

pub async fn read_impl(c: &SshConn, path: &str) -> Result<String, String> {
    let script = format!(
        "f={q}\n[ -f \"$f\" ] || {{ echo \"{not_file}\" >&2; exit 4; }}\n\
         n=$(wc -c < \"$f\" | tr -d ' ')\n\
         [ \"$n\" -le {MAX_TEXT} ] || {{ echo \"{too_big}\" >&2; exit 5; }}\n\
         cat \"$f\"",
        q = sh_quote(path),
        not_file = crate::i18n::tr("not a regular file", "to nie jest zwykły plik"),
        too_big = crate::i18n::tr("file is larger than 2 MB", "plik jest większy niż 2 MB")
    );
    let out = run(c, &script).await?;
    if out.contains('\0') || out.contains('\u{FFFD}') {
        return Err(crate::i18n::tr("file is binary or not UTF-8", "plik jest binarny lub nie jest w UTF-8").into());
    }
    Ok(out)
}

/// Uploads to a temp file in /tmp, then `cat tmp > path`: this rewrites the existing inode, so owner,
/// permissions and hard links of the file stay intact (scp straight onto the path would too, but
/// fails on read-only parents and truncates on aborted transfers).
pub async fn write_impl(c: &SshConn, path: &str, content: &str) -> Result<(), String> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let local = std::env::temp_dir().join(format!("openterm-{id}"));
    std::fs::write(&local, content).map_err(|e| e.to_string())?;
    let tmp = format!("/tmp/.openterm-{id}");
    let up = remote::upload(c, &local.to_string_lossy(), &tmp, T_XFER).await;
    let _ = std::fs::remove_file(&local);
    let r = up?;
    if r.code != 0 {
        return Err(fail_msg(&r));
    }
    let script = format!("cat {t} > {p} && rm -f {t} || {{ rm -f {t}; exit 1; }}", t = sh_quote(&tmp), p = sh_quote(path));
    run(c, &script).await.map(|_| ())
}

#[tauri::command]
pub async fn sftp_home(app: AppHandle, conn: String) -> Result<String, String> {
    let c = conn_of(&app, &conn)?;
    let out = run(&c, "pwd").await?;
    Ok(out.trim().to_string())
}

#[tauri::command]
pub async fn sftp_list(app: AppHandle, conn: String, path: String) -> Result<Vec<Entry>, String> {
    list_impl(&conn_of(&app, &conn)?, &path).await
}

#[tauri::command]
pub async fn sftp_mkdir(app: AppHandle, conn: String, path: String) -> Result<(), String> {
    run(&conn_of(&app, &conn)?, &format!("mkdir -- {}", sh_quote(&path))).await.map(|_| ())
}

#[tauri::command]
pub async fn sftp_rename(app: AppHandle, conn: String, from: String, to: String) -> Result<(), String> {
    run(&conn_of(&app, &conn)?, &format!("mv -- {} {}", sh_quote(&from), sh_quote(&to))).await.map(|_| ())
}

#[tauri::command]
pub async fn sftp_delete(app: AppHandle, conn: String, path: String, is_dir: bool) -> Result<(), String> {
    if path.trim_matches('/').is_empty() || path == "~" {
        return Err(crate::i18n::tr("refused: will not delete the root directory", "odmowa: nie usuwam katalogu głównego").into());
    }
    let flag = if is_dir { "-r" } else { "" };
    run(&conn_of(&app, &conn)?, &format!("rm {flag} -- {}", sh_quote(&path))).await.map(|_| ())
}

#[tauri::command]
pub async fn sftp_download(app: AppHandle, conn: String, remote_path: String, local: String) -> Result<(), String> {
    let c = conn_of(&app, &conn)?;
    let r = remote::download(&c, &remote_path, &local, T_XFER).await?;
    if r.code != 0 {
        return Err(fail_msg(&r));
    }
    Ok(())
}

#[tauri::command]
pub async fn sftp_upload(app: AppHandle, conn: String, local: String, remote_dir: String) -> Result<(), String> {
    let c = conn_of(&app, &conn)?;
    if std::fs::metadata(&local).map(|m| m.is_dir()).unwrap_or(false) {
        return Err(crate::t!("{}: uploading folders is not supported", "{}: wysyłanie folderów nie jest obsługiwane", base_name(&local)));
    }
    let dest = join(&remote_dir, &base_name(&local));
    let r = remote::upload(&c, &local, &dest, T_XFER).await?;
    if r.code != 0 {
        return Err(fail_msg(&r));
    }
    Ok(())
}

#[tauri::command]
pub async fn sftp_read_text(app: AppHandle, conn: String, path: String) -> Result<String, String> {
    read_impl(&conn_of(&app, &conn)?, &path).await
}

#[tauri::command]
pub async fn sftp_write_text(app: AppHandle, conn: String, path: String, content: String) -> Result<(), String> {
    write_impl(&conn_of(&app, &conn)?, &path, &content).await
}

// ---------- MCP ----------

pub fn mcp_tools() -> Vec<Value> {
    let conn = json!({"type":"string","description":"Saved SSH connection id or name"});
    vec![
        json!({"name":"files_list","description":"List a directory on a remote SSH host (name, type d/f/l, size, mtime epoch, octal mode). Default path: home.",
            "inputSchema":{"type":"object","properties":{"conn":conn,"path":{"type":"string"}},"required":["conn"]}}),
        json!({"name":"files_read","description":"Read a remote UTF-8 text file (max 2 MB).",
            "inputSchema":{"type":"object","properties":{"conn":conn,"path":{"type":"string"}},"required":["conn","path"]}}),
        json!({"name":"files_write","description":"Overwrite a remote text file with the given content (keeps owner and permissions of an existing file).",
            "inputSchema":{"type":"object","properties":{"conn":conn,"path":{"type":"string"},"content":{"type":"string"}},"required":["conn","path","content"]}}),
    ]
}

pub async fn mcp_call(app: &AppHandle, name: &str, args: &Value) -> Option<Result<String, String>> {
    if !matches!(name, "files_list" | "files_read" | "files_write") {
        return None;
    }
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(str::to_string);
    Some(async {
        let c = conn_of(app, &s("conn").ok_or(crate::i18n::tr("missing parameter conn", "brak parametru conn"))?)?;
        match name {
            "files_list" => {
                let path = match s("path") {
                    Some(p) => p,
                    None => run(&c, "pwd").await?.trim().to_string(),
                };
                let e = list_impl(&c, &path).await?;
                serde_json::to_string_pretty(&json!({"path": path, "entries": e})).map_err(|e| e.to_string())
            }
            "files_read" => read_impl(&c, &s("path").ok_or(crate::i18n::tr("missing parameter path", "brak parametru path"))?).await,
            _ => {
                let path = s("path").ok_or(crate::i18n::tr("missing parameter path", "brak parametru path"))?;
                let content = s("content").ok_or(crate::i18n::tr("missing parameter content", "brak parametru content"))?;
                write_impl(&c, &path, &content).await?;
                Ok(crate::t!("wrote {} bytes to {path}", "zapisano {} bajtów do {path}", content.len()))
            }
        }
    }
    .await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_output() {
        let out = "#find\nd\td\t4096\t1700000000.5000000000\t755\tmy dir\nf\tf\t12\t1700000100.0\t644\ta b.txt\nl\td\t9\t1700000200.0\t777\tlink\nl\tN\t9\t1.0\t777\tbroken\n";
        let e = parse_listing(out, 0);
        assert_eq!(e.len(), 4);
        assert_eq!(e[0], Entry { name: "my dir".into(), kind: "d".into(), target: "d".into(), size: 4096, mtime: 1700000000, mode: "755".into() });
        assert_eq!(e[1].name, "a b.txt");
        assert_eq!(e[2].kind, "l");
        assert_eq!(e[2].target, "d");
        assert_eq!(e[3].target, "?");
    }

    #[test]
    fn ls_output() {
        let now = 1_700_000_000; // 2023-11-14
        let out = "#ls\ntotal 12\n\
drwxr-xr-x  2 0 0 4096 Nov  2 10:15 some dir\n\
-rw-r--r--  1 1000 1000 1234 Mar  5  2021 old file.txt\n\
lrwxrwxrwx  1 0 0 9 Jan  1 00:00 ln -> /etc/hosts\n\
-rwsr-xr-x  1 0 0 55 Dec 30 23:00 suid\n\
crw-rw-rw-  1 0 0 1, 3 Nov  2 10:15 null\n";
        let e = parse_listing(out, now);
        assert_eq!(e.len(), 4);
        assert_eq!(e[0].name, "some dir");
        assert_eq!(e[0].kind, "d");
        assert_eq!(e[0].mode, "755");
        assert_eq!(e[0].mtime, days_from_civil(2023, 11, 2) * 86400 + 10 * 3600 + 15 * 60);
        assert_eq!(e[1].size, 1234);
        assert_eq!(e[1].mtime, days_from_civil(2021, 3, 5) * 86400);
        assert_eq!(e[2].name, "ln");
        assert_eq!(e[2].kind, "l");
        assert_eq!(e[3].mode, "4755");
        // Dec 30 is in the future relative to "now" (Nov 14 2023): must fall back to the previous year
        assert!(e[3].mtime < now);
    }

    #[test]
    fn date_math() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11017);
        assert_eq!(civil_year(1_700_000_000), 2023);
    }

    #[test]
    fn bad_listing() {
        assert!(parse_listing("garbage", 0).is_empty());
    }
}
