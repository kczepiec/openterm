//! OpenTerm's own copy of the Codex CLI: downloaded from OpenAI's GitHub releases once a ChatGPT
//! (Codex) provider is saved, and kept up to date. A Codex the user installed wins over it and is
//! never changed. macOS only.
//!
//! Each release file is checked against its size and sha256 first, then against OpenAI's Apple
//! signature. The digest comes from the same place as the file, so the signature is what counts.
//! Files are prepared in `.tmp/` and the finished version folder is moved into place in one step;
//! `state.json` says which version is current. A lock file beside the folder keeps a second OpenTerm
//! process out while one works on it.

use futures_util::future::BoxFuture;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

pub const SUPPORTED: bool = cfg!(target_os = "macos");

const API: &str = "https://api.github.com/repos/openai/codex/releases/latest";
const DOWNLOADS: &str = "https://github.com/openai/codex/releases/download";
/// What one version consists of; each file is a release archive of its own. Codex looks for the
/// second one beside itself and current models run every tool through it, so without it an agent
/// could only talk.
const FILES: [&str; 2] = ["codex", "codex-code-mode-host"];
/// OpenAI's Apple Developer Team ID.
const TEAM: &str = "2DC432GLL2";

const CODESIGN: &str = "/usr/bin/codesign";

const MAX_ARCHIVE: u64 = 400 << 20;
const MAX_FILE: u64 = 1 << 30;
const MAX_JSON: usize = 8 << 20;
/// Long enough for a line of a few KB/s; a stalled one ends after a minute (`read_timeout`).
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(12 * 3600);
/// The first start of a new binary is slow while macOS checks it.
const START_LIMIT: Duration = Duration::from_secs(180);

const DAY: i64 = 24 * 3600;
const RETRY: i64 = 3600;

/// When to check next, after a check that ended like this. `cuts` counts the downloads that broke
/// off in a row: each new try costs their bytes again, so the delay doubles up to a day.
fn next_check(now: i64, r: &Result<(), Fail>, cuts: &mut u32) -> i64 {
    now + match r {
        Err(Fail::Offline | Fail::RateLimited) => RETRY,
        Err(Fail::Cut) => {
            *cuts += 1;
            (RETRY << (*cuts - 1).min(5)).min(DAY)
        }
        // the rest would only cost another download each hour
        _ => {
            *cuts = 0;
            DAY
        }
    }
}

fn is_due(now: i64, due: i64) -> bool {
    // further away than any delay: the clock was set back
    now >= due || due - now > DAY
}

/// A release version, `X.Y.Z` only: a tag with anything more (alpha, beta) is not taken.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
struct Version([u64; 3]);

impl Version {
    fn parse(s: &str) -> Option<Self> {
        let n: Vec<u64> = s.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
        let v = Version(n.try_into().ok()?);
        // it names a folder and a URL, so only the one plain spelling counts
        (v.to_string() == s).then_some(v)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a}.{b}.{c}")
    }
}

/// Why a release or file was refused, or does not start. Kept in `state.json`, put into words only
/// when shown, in the language of the app.
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
enum Why {
    NotStable,
    NotARelease,
    /// The release is older than the copy, whose files are damaged.
    Older,
    Missing(String),
    Size(String),
    NoDigest(String),
    Digest(String),
    Redirect,
    Damaged,
    OddArchive,
    Signature(String),
    NotHardened(String),
    /// Not a plain program for this Mac's processor.
    Format(String),
    OtherVersion(String),
    Exit(String),
    System(String),
}

impl Why {
    fn text(&self) -> String {
        match self {
            Why::NotStable => crate::t!("not a stable release", "to nie jest stabilne wydanie"),
            Why::NotARelease => crate::t!("GitHub's answer is not a release", "odpowiedź GitHuba nie jest wydaniem"),
            Why::Older => crate::t!("the latest release is older than the installed version, whose files are damaged", "najnowsze wydanie jest starsze niż zainstalowana wersja, której pliki są uszkodzone"),
            Why::Missing(f) => crate::t!("the release has no {}", "w wydaniu brakuje pliku {}", f),
            Why::Size(f) => crate::t!("{} has the wrong size", "{} ma zły rozmiar", f),
            Why::NoDigest(f) => crate::t!("{} has no SHA-256", "{} nie ma sumy SHA-256", f),
            Why::Digest(f) => crate::t!("{} has the wrong SHA-256", "{} ma złą sumę SHA-256", f),
            Why::Redirect => crate::t!("the download was redirected to an unsafe address", "pobieranie przekierowano na niebezpieczny adres"),
            Why::Damaged => crate::t!("the archive is damaged", "archiwum jest uszkodzone"),
            Why::OddArchive => crate::t!("the archive holds something unexpected", "archiwum zawiera coś nieoczekiwanego"),
            Why::Signature(f) => crate::t!("{} is not signed by OpenAI", "{} nie ma podpisu OpenAI", f),
            Why::NotHardened(f) => crate::t!("{} is signed without Apple's hardened runtime", "{} podpisano bez zabezpieczenia hardened runtime firmy Apple", f),
            Why::Format(f) => crate::t!("{} is not a program for this Mac", "{} nie jest programem dla tego Maca", f),
            Why::OtherVersion(f) => crate::t!("{} is of another version", "{} jest w innej wersji", f),
            Why::Exit(code) => crate::t!("it stops with code {}", "kończy się kodem {}", code),
            Why::System(e) => e.clone(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
enum Fail {
    /// No answer: worth another try later.
    Offline,
    /// The download broke off after it had begun, so a new try costs its bytes again.
    Cut,
    /// GitHub allows 60 questions an hour from one address.
    RateLimited,
    /// The release or a file failed a check.
    Refused(Why),
    /// Installed files that don't run.
    Start(Why),
    Disk(String),
    /// A check that could not be finished says nothing about the file.
    Later,
    /// The last ChatGPT account went away meanwhile, or a Codex of the user's own appeared.
    Unneeded,
}

impl Fail {
    fn text(&self) -> String {
        match self {
            Fail::Offline => crate::t!("GitHub could not be reached. OpenTerm tries again later.", "Nie udało się połączyć z GitHubem. OpenTerm spróbuje ponownie później."),
            Fail::Cut => crate::t!("The download broke off. OpenTerm tries again later.", "Pobieranie zostało przerwane. OpenTerm spróbuje ponownie później."),
            Fail::RateLimited => crate::t!("GitHub's hourly limit for this network is used up. OpenTerm tries again later.", "Godzinny limit GitHuba dla tej sieci jest wyczerpany. OpenTerm spróbuje ponownie później."),
            Fail::Refused(why) => crate::t!("Not installed, a check failed: {}", "Nie zainstalowano, kontrola nie przeszła: {}", why.text()),
            Fail::Start(why) => crate::t!("The new version does not start: {}", "Nowa wersja się nie uruchamia: {}", why.text()),
            Fail::Later => crate::t!("The check could not be finished. OpenTerm tries again later.", "Nie udało się dokończyć kontroli. OpenTerm spróbuje ponownie później."),
            Fail::Disk(why) => crate::t!("Could not save Codex: {}", "Nie udało się zapisać Codeksa: {}", why),
            Fail::Unneeded => crate::t!("Codex is no longer needed", "Codex nie jest już potrzebny"),
        }
    }
}

fn disk(e: impl fmt::Display) -> Fail {
    Fail::Disk(e.to_string())
}

#[derive(Clone, PartialEq, Debug)]
enum Phase {
    Idle,
    Checking,
    /// Another OpenTerm process is at it.
    Elsewhere,
    /// Percent of all files together.
    Downloading(u8),
    Verifying,
    Failed(Fail),
}

/// `state.json`. Versions are text here and parsed on use, since they name folders.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
struct State {
    current: Option<String>,
    previous: Option<String>,
    /// A version that failed, and how: not fetched again until the user asks or a newer one is out.
    /// One that can't be read (written by a newer OpenTerm) counts as none.
    #[serde(deserialize_with = "lenient")]
    skip: Option<(String, Fail)>,
}

fn lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<(String, Fail)>, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).ok())
}

impl State {
    /// Versions name folders, so anything else in their place makes the whole file unreadable.
    fn parse(s: &[u8]) -> Option<Self> {
        let st: State = serde_json::from_slice(s).ok()?;
        let plain = [&st.current, &st.previous].into_iter().flatten().all(|v| Version::parse(v).is_some());
        plain.then_some(st)
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize, Clone)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
}

/// The file inside a release archive, and the archive's name without `.tar.gz`.
fn entry_name(file: &str) -> String {
    format!("{file}-{}-apple-darwin", std::env::consts::ARCH)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The version of a stable release, or why it is not one.
fn release_version(rel: &Release) -> Result<Version, Fail> {
    if rel.draft || rel.prerelease {
        return Err(Fail::Refused(Why::NotStable));
    }
    rel.tag_name.strip_prefix("rust-v").and_then(Version::parse).ok_or_else(|| Fail::Refused(Why::NotStable))
}

/// One archive per file in `FILES`, by exact name, with a size and a sha256.
fn release_assets(rel: &Release) -> Result<Vec<(&'static str, Asset, String)>, Fail> {
    FILES
        .iter()
        .map(|file| {
            let name = format!("{}.tar.gz", entry_name(file));
            let a = rel.assets.iter().find(|a| a.name == name).ok_or_else(|| Fail::Refused(Why::Missing(name.clone())))?;
            if a.size == 0 || a.size > MAX_ARCHIVE {
                return Err(Fail::Refused(Why::Size(name)));
            }
            let digest = a
                .digest
                .as_deref()
                .and_then(|d| d.strip_prefix("sha256:"))
                .filter(|d| d.len() == 64 && d.chars().all(|c| c.is_ascii_hexdigit()))
                .ok_or_else(|| Fail::Refused(Why::NoDigest(name.clone())))?;
            Ok((*file, a.clone(), digest.to_ascii_lowercase()))
        })
        .collect()
}

/// `https`: refuse plain http from the first request on (off only for the tests' local server). A
/// redirect to http is refused either way.
fn client(https: bool) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent("OpenTerm")
        .https_only(https)
        .redirect(reqwest::redirect::Policy::custom(|a| {
            if a.url().scheme() != "https" {
                a.error("redirect away from https")
            } else if a.previous().len() > 5 {
                a.error("too many redirects")
            } else {
                a.follow()
            }
        }))
        .referer(false)
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())
}

fn net(e: reqwest::Error) -> Fail {
    if e.is_redirect() { Fail::Refused(Why::Redirect) } else { Fail::Offline }
}

/// Takes the one expected file out of a release archive. Any other entry, path or link refuses the
/// whole archive.
fn unpack(archive: &Path, name: &str, to: &Path, max: u64) -> Result<(), Fail> {
    let odd = |_| Fail::Refused(Why::Damaged);
    let file = std::fs::File::open(archive).map_err(disk)?;
    // nothing in the archive can unpack to more than the one file it should hold
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file).take(max + (1 << 20)));
    let mut found = false;
    // raw: long-name headers come as entries and are refused, instead of being read into memory
    for entry in tar.entries().map_err(odd)?.raw(true) {
        let mut entry = entry.map_err(odd)?;
        if found || entry.header().entry_type() != tar::EntryType::Regular || *entry.path_bytes() != *name.as_bytes() || entry.size() > max {
            return Err(Fail::Refused(Why::OddArchive));
        }
        let size = entry.size();
        let mut out = std::fs::File::create_new(to).map_err(disk)?;
        let mut buf = vec![0u8; 1 << 16];
        let mut done = 0;
        loop {
            let n = entry.read(&mut buf).map_err(odd)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(disk)?;
            done += n as u64;
        }
        if done != size {
            return Err(Fail::Refused(Why::Damaged));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            out.set_permissions(std::fs::Permissions::from_mode(0o755)).map_err(disk)?;
        }
        out.sync_all().map_err(disk)?;
        found = true;
    }
    if found { Ok(()) } else { Err(Fail::Refused(Why::Damaged)) }
}

/// Runs `codesign` and returns its exit code and what it printed. No answer is `Later`: that says
/// nothing about the file.
async fn codesign(program: &str, args: &[&str], file: &Path) -> Result<(i32, String), Fail> {
    let mut c = tokio::process::Command::new(program);
    c.args(args).arg(file).stdin(Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(START_LIMIT, c.output()).await {
        Ok(Ok(o)) => Ok((o.status.code().ok_or(Fail::Later)?, String::from_utf8_lossy(&o.stderr).into_owned())),
        _ => Err(Fail::Later),
    }
}

/// Whether the file is signed with the hardened runtime, as Apple requires for notarization. The
/// requirement language can't ask for it.
async fn hardened(program: &str, file: &Path) -> Result<bool, Fail> {
    const RUNTIME: u32 = 0x10000;
    let (code, text) = codesign(program, &["-d", "-vv"], file).await?;
    if code != 0 {
        return Err(Fail::Later);
    }
    let flags = text.lines().find(|l| l.starts_with("CodeDirectory ")).and_then(|l| l.split_once(" flags=0x")).map(|(_, f)| f);
    let hex: String = flags.unwrap_or_default().chars().take_while(char::is_ascii_hexdigit).collect();
    Ok(u32::from_str_radix(&hex, 16).is_ok_and(|f| f & RUNTIME != 0))
}

/// Apple's check that the file is whole and was signed by OpenAI's Developer ID as this program.
/// Whether Apple revoked the certificate since is not asked.
async fn signed_by_openai(program: &str, file: &Path, identifier: &str) -> Result<(), Fail> {
    // the binary's own designated requirement: Apple's root, the Developer ID intermediate and
    // leaf markers, and OpenAI's team
    let req = format!(
        "=identifier \"{identifier}\" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"{TEAM}\""
    );
    match codesign(program, &["--verify", "--strict", "-R", &req], file).await?.0 {
        0 => {}
        // 1: the signature is bad or missing, 3: it is someone else's
        1 | 3 => return Err(Fail::Refused(Why::Signature(identifier.into()))),
        _ => return Err(Fail::Later),
    }
    if hardened(program, file).await? { Ok(()) } else { Err(Fail::Refused(Why::NotHardened(identifier.into()))) }
}

type Verify = for<'a> fn(&'a Path, &'a str) -> BoxFuture<'a, Result<(), Fail>>;

fn verify_openai<'a>(file: &'a Path, identifier: &'a str) -> BoxFuture<'a, Result<(), Fail>> {
    Box::pin(signed_by_openai(CODESIGN, file, identifier))
}

/// Where the part of a program ends that its signature covers, from its first bytes and its length.
/// Only a plain 64-bit Mach-O program for this Mac's processor has one. Behind it lies the signature
/// itself, with unused room that anyone can write into without breaking it. A universal file is
/// refused: one half could be old and the other one tell the new version.
fn signed_end(head: &[u8], len: u64) -> Option<u64> {
    const HEADER: usize = 32;
    const MAGIC: u32 = 0xfeedfacf;
    const PROCESSOR: u32 = if cfg!(target_arch = "aarch64") { 0x0100_000c } else { 0x0100_0007 };
    const PROGRAM: u32 = 2;
    const CODE_SIGNATURE: u32 = 0x1d;
    let word = |b: &[u8], at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
    if (word(head, 0)?, word(head, 4)?, word(head, 12)?) != (MAGIC, PROCESSOR, PROGRAM) {
        return None;
    }
    let (count, size) = (word(head, 16)?, word(head, 20)? as usize);
    let mut rest = head.get(HEADER..HEADER.checked_add(size)?)?;
    let mut end = None;
    for _ in 0..count {
        let (kind, n) = (word(rest, 0)?, word(rest, 4)? as usize);
        if n < 8 || n % 8 != 0 {
            return None;
        }
        let (command, after) = rest.split_at_checked(n)?;
        if kind == CODE_SIGNATURE {
            let (at, long) = (u64::from(word(command, 8)?), u64::from(word(command, 12)?));
            if n != 16 || end.is_some() || at < (HEADER + size) as u64 || at + long != len {
                return None;
            }
            end = Some(at);
        }
        rest = after;
    }
    end.filter(|_| rest.is_empty())
}

/// Whether both files are plain programs for this Mac and the helper was built as this version. It
/// has no `--version`, but OpenAI's build puts its name and version side by side into the program.
/// An older helper under a newer tag carries its own number, and one without any is refused too.
/// For files that passed Apple's check only.
fn built_as(dir: &Path, version: Version) -> Result<(), Fail> {
    for name in FILES {
        let mut file = std::fs::File::open(dir.join(name)).map_err(disk)?;
        let len = file.metadata().map_err(disk)?.len();
        let mut data = vec![];
        // the header with its commands takes a few KB
        (&file).take(1 << 20).read_to_end(&mut data).map_err(disk)?;
        let end = signed_end(&data, len).ok_or_else(|| Fail::Refused(Why::Format(name.into())))?;
        if name == FILES[1] {
            file.read_to_end(&mut data).map_err(disk)?;
            data.truncate(end as usize);
            if !says_version(&data, version) {
                return Err(Fail::Refused(Why::OtherVersion(name.into())));
            }
        }
    }
    Ok(())
}

fn says_version(data: &[u8], version: Version) -> bool {
    let mark = format!("{}{version}", FILES[1]).into_bytes();
    let more = |b: &u8| b.is_ascii_digit() || matches!(*b, b'.' | b'-' | b'+');
    data.windows(mark.len()).enumerate().any(|(i, w)| w == mark && !data.get(i + mark.len()).is_some_and(more))
}

enum Start {
    Ok,
    /// It ran and failed, or cannot run.
    Broken(Why),
    /// No answer in time; a busy Mac is no proof that the file is bad.
    Slow,
}

/// Starts both programs of a version with throwaway home folders (`codex` writes into `CODEX_HOME`)
/// and compares the version `codex` tells: an older file published under a newer tag must not pass
/// as the newer one. The helper only has to run.
async fn starts(dir: &Path, version: Version, home: &Path, limit: Duration) -> Start {
    if let Err(e) = std::fs::create_dir_all(home) {
        return Start::Broken(Why::System(e.to_string()));
    }
    for (file, arg) in [(FILES[0], "--version"), (FILES[1], "--help")] {
        let mut c = tokio::process::Command::new(dir.join(file));
        c.arg(arg).env("HOME", home).env("CODEX_HOME", home).current_dir(home).stdin(Stdio::null()).kill_on_drop(true);
        let out = match tokio::time::timeout(limit, c.output()).await {
            Err(_) => return Start::Slow,
            Ok(Err(e)) => return Start::Broken(Why::System(e.to_string())),
            Ok(Ok(o)) => o,
        };
        if !out.status.success() {
            return Start::Broken(Why::Exit(out.status.code().map_or_else(|| "signal".into(), |c| c.to_string())));
        }
        if file == FILES[0] && String::from_utf8_lossy(&out.stdout).split_whitespace().last() != Some(version.to_string().as_str()) {
            return Start::Broken(Why::OtherVersion(file.into()));
        }
    }
    Start::Ok
}

/// Versions under `root` that some process runs from: agent turns and sign-ins in a terminal tab.
/// `None` when the process list can't be read.
fn in_use(root: &Path) -> Option<HashSet<Version>> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut s = System::new().ok()?;
    s.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_exe(UpdateKind::Always));
    let name = |p: &Path| Version::parse(p.strip_prefix(root).ok()?.components().next()?.as_os_str().to_str()?);
    Some(s.processes().values().filter_map(|p| name(p.exe()?)).collect())
}

/// A folder in `.tmp/` that goes away with the attempt, however it ends.
struct Work(PathBuf);

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
        // the shared parent too, when nothing else is in it
        if let Some(p) = self.0.parent() {
            let _ = std::fs::remove_dir(p);
        }
    }
}

type Notify = Box<dyn Fn(&Phase) + Send + Sync>;
type Wanted = Box<dyn Fn() -> bool + Send + Sync>;

struct Ended {
    at: Instant,
    /// The user wanted it, see `ensure`.
    asked: bool,
    result: Result<(), Fail>,
}

struct Installer {
    root: PathBuf,
    api: String,
    downloads: String,
    client: reqwest::Client,
    verify: Verify,
    phase: Mutex<Phase>,
    /// One job at a time; holds how the last one ended, for callers that waited for it.
    job: tokio::sync::Mutex<Option<Ended>>,
    notify: Notify,
    /// Whether the copy is needed at all; asked before every request and before the move.
    wanted: Wanted,
    start_limit: Duration,
}

impl Installer {
    fn new(root: PathBuf, notify: Notify, wanted: Wanted) -> Result<Self, String> {
        Self::with(root, API.into(), DOWNLOADS.into(), true, verify_openai, notify, wanted)
    }

    fn with(root: PathBuf, api: String, downloads: String, https: bool, verify: Verify, notify: Notify, wanted: Wanted) -> Result<Self, String> {
        Ok(Installer { root, api, downloads, client: client(https)?, verify, phase: Mutex::new(Phase::Idle), job: Default::default(), notify, wanted, start_limit: START_LIMIT })
    }

    /// `None` when the file is there but can't be read.
    fn saved_state(&self) -> Option<State> {
        match std::fs::read(self.root.join("state.json")) {
            Ok(s) => State::parse(&s),
            Err(e) => (e.kind() == std::io::ErrorKind::NotFound).then(State::default),
        }
    }

    /// The saved state. An unreadable one is made up from the two newest whole versions, so they stay
    /// in use and nothing older replaces them.
    fn state(&self) -> State {
        self.saved_state().unwrap_or_else(|| {
            let mut v: Vec<Version> = self.versions().into_iter().map(|(v, _)| v).filter(|v| self.complete(Some(&v.to_string())).is_some()).collect();
            v.sort();
            State { current: v.pop().map(|v| v.to_string()), previous: v.pop().map(|v| v.to_string()), skip: None }
        })
    }

    /// The version folders there are.
    fn versions(&self) -> Vec<(Version, PathBuf)> {
        let Ok(dirs) = std::fs::read_dir(&self.root) else { return vec![] };
        dirs.filter_map(|e| e.ok()).filter_map(|e| Some((Version::parse(e.file_name().to_str()?)?, e.path()))).collect()
    }

    /// Takes the folder for this process, or `None` while another OpenTerm has it. The system lets go
    /// of it when the file closes, so also when the app quits or crashes.
    fn try_lock(&self) -> Result<Option<std::fs::File>, Fail> {
        let mut name = self.root.file_name().unwrap_or_default().to_os_string();
        name.push(".lock");
        let path = self.root.with_file_name(name);
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).map_err(disk)?;
        }
        let f = std::fs::File::options().create(true).append(true).open(path).map_err(disk)?;
        match f.try_lock() {
            Ok(()) => Ok(Some(f)),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => Err(disk(e)),
        }
    }

    /// Waits until no other OpenTerm works on the folder, or nobody needs the copy any more.
    async fn lock(&self) -> Result<std::fs::File, Fail> {
        loop {
            self.still_wanted()?;
            if let Some(f) = self.try_lock()? {
                return Ok(f);
            }
            self.set(Phase::Elsewhere);
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    fn save(&self, st: &State) -> Result<(), Fail> {
        std::fs::create_dir_all(&self.root).map_err(disk)?;
        let tmp = self.root.join("state.json.tmp");
        let mut f = std::fs::File::create(&tmp).map_err(disk)?;
        f.write_all(&serde_json::to_vec_pretty(st).map_err(disk)?).map_err(disk)?;
        f.sync_all().map_err(disk)?;
        std::fs::rename(&tmp, self.root.join("state.json")).map_err(disk)
    }

    fn phase(&self) -> Phase {
        self.phase.lock().map(|p| p.clone()).unwrap_or(Phase::Idle)
    }

    fn set(&self, p: Phase) {
        if let Ok(mut cur) = self.phase.lock() {
            if *cur == p {
                return;
            }
            *cur = p.clone();
        }
        (self.notify)(&p);
    }

    /// The version, when all its files are there.
    fn complete(&self, version: Option<&String>) -> Option<Version> {
        let v = Version::parse(version?)?;
        FILES.iter().all(|f| self.root.join(v.to_string()).join(f).is_file()).then_some(v)
    }

    /// The version new runs use.
    fn version(&self) -> Option<Version> {
        let st = self.state();
        self.complete(st.current.as_ref()).or_else(|| self.complete(st.previous.as_ref()))
    }

    fn folder(&self, v: Version) -> PathBuf {
        self.root.join(v.to_string())
    }

    fn binary(&self) -> Option<PathBuf> {
        self.version().map(|v| self.folder(v).join(FILES[0]))
    }

    /// An older version that something still runs on, after an update.
    fn finishing(&self) -> Option<String> {
        let now = self.version()?;
        in_use(&self.root)?.into_iter().filter(|v| *v < now).max().map(|v| v.to_string())
    }

    /// Installs the latest release unless it is already here. Callers that come while one is under
    /// way wait for it and get its result. `asked`: the user wants it, so a version that failed
    /// before is tried again; the failure of a job that nobody asked for doesn't count for them.
    async fn ensure(&self, asked: bool) -> Result<(), Fail> {
        let since = Instant::now();
        let mut job = self.job.lock().await;
        if let Some(e) = &*job {
            if e.at >= since && (e.result.is_ok() || e.asked || !asked) {
                return e.result.clone();
            }
        }
        if !(self.wanted)() {
            return Ok(());
        }
        let result = match self.lock().await {
            Ok(_lock) => {
                self.set(Phase::Checking);
                let r = self.update(asked).await;
                self.tidy();
                r
            }
            Err(f) => Err(f),
        };
        let result = if result == Err(Fail::Unneeded) { Ok(()) } else { result };
        self.set(match &result { Ok(()) => Phase::Idle, Err(f) => Phase::Failed(f.clone()) });
        *job = Some(Ended { at: Instant::now(), asked, result: result.clone() });
        result
    }

    /// Ends a job that nobody needs any more.
    fn still_wanted(&self) -> Result<(), Fail> {
        if (self.wanted)() { Ok(()) } else { Err(Fail::Unneeded) }
    }

    async fn update(&self, asked: bool) -> Result<(), Fail> {
        let rel = self.latest().await?;
        let version = release_version(&rel)?;
        let mut st = self.state();
        if let Some(cur) = st.current.as_deref().and_then(Version::parse) {
            if version < cur || (version == cur && self.complete(st.current.as_ref()).is_some()) {
                // a damaged copy that this release may not replace
                return self.version().map(|_| ()).ok_or(Fail::Refused(Why::Older));
            }
        }
        if let Some((_, fail)) = st.skip.as_ref().filter(|(v, _)| !asked && *v == version.to_string()) {
            return Err(fail.clone());
        }
        let assets = release_assets(&rel)?;
        let r = self.install(version, &assets).await;
        match &r {
            Ok(()) => {
                let old = [&st.current, &st.previous].into_iter().find_map(|v| self.complete(v.as_ref())).filter(|v| *v != version);
                st = State { current: Some(version.to_string()), previous: old.map(|v| v.to_string()), skip: None };
                self.save(&st)?;
            }
            Err(f @ (Fail::Refused(_) | Fail::Start(_))) => {
                st.skip = Some((version.to_string(), f.clone()));
                self.save(&st)?;
            }
            Err(_) => {}
        }
        r
    }

    async fn latest(&self) -> Result<Release, Fail> {
        let resp = self.client.get(&self.api).send().await.map_err(net)?;
        match resp.status().as_u16() {
            200 => {}
            403 | 429 => return Err(Fail::RateLimited),
            _ => return Err(Fail::Offline),
        }
        let mut body = vec![];
        let mut chunks = resp.bytes_stream();
        while let Some(c) = chunks.next().await {
            body.extend_from_slice(&c.map_err(net)?);
            if body.len() > MAX_JSON {
                return Err(Fail::Refused(Why::NotARelease));
            }
        }
        serde_json::from_slice(&body).map_err(|_| Fail::Refused(Why::NotARelease))
    }

    fn work(&self) -> Result<Work, Fail> {
        let w = Work(self.root.join(".tmp").join(uuid::Uuid::new_v4().to_string()));
        std::fs::create_dir_all(&w.0).map_err(disk)?;
        Ok(w)
    }

    /// Downloads and checks every file of a version, then moves the finished folder into place.
    async fn install(&self, version: Version, assets: &[(&'static str, Asset, String)]) -> Result<(), Fail> {
        // left from a version that stopped working or lost a file
        let place = self.root.join(version.to_string());
        let free = || if place.exists() && in_use(&self.root).is_none_or(|u| u.contains(&version)) { Err(Fail::Later) } else { Ok(()) };
        free()?;
        let work = self.work()?;
        let ready = work.0.join("ready");
        std::fs::create_dir(&ready).map_err(disk)?;
        let total: u64 = assets.iter().map(|(_, a, _)| a.size).sum();
        let mut done = 0;
        self.set(Phase::Downloading(0));
        let all = async {
            for (file, asset, digest) in assets {
                self.still_wanted()?;
                let archive = work.0.join(&asset.name);
                let url = format!("{}/rust-v{version}/{}", self.downloads, asset.name);
                self.download(&url, asset, digest, &archive, &mut done, total).await?;
                let (name, to) = (entry_name(file), ready.join(file));
                tokio::task::spawn_blocking(move || {
                    unpack(&archive, &name, &to, MAX_FILE)?;
                    std::fs::remove_file(&archive).map_err(disk)
                })
                .await
                .map_err(disk)??;
            }
            Ok(())
        };
        let r = tokio::time::timeout(DOWNLOAD_LIMIT, all).await.unwrap_or(Err(Fail::Offline));
        r.map_err(|f| if f == Fail::Offline && done > 0 { Fail::Cut } else { f })?;
        self.set(Phase::Verifying);
        for (file, ..) in assets {
            (self.verify)(&ready.join(file), file).await?;
        }
        let dir = ready.clone();
        tokio::task::spawn_blocking(move || built_as(&dir, version)).await.map_err(disk)??;
        match starts(&ready, version, &work.0.join("home"), self.start_limit).await {
            Start::Ok => {}
            Start::Broken(why) => return Err(Fail::Start(why)),
            Start::Slow => return Err(Fail::Later),
        }
        self.still_wanted()?;
        // asked again: the download took a while
        free()?;
        if place.exists() {
            std::fs::remove_dir_all(&place).map_err(disk)?;
        }
        std::fs::rename(&ready, &place).map_err(disk)
    }

    async fn download(&self, url: &str, asset: &Asset, digest: &str, to: &Path, done: &mut u64, total: u64) -> Result<(), Fail> {
        let resp = self.client.get(url).send().await.map_err(net)?;
        if !resp.status().is_success() {
            return Err(Fail::Offline);
        }
        let mut out = std::fs::File::create_new(to).map_err(disk)?;
        let mut sha = Sha256::new();
        let mut size = 0u64;
        let mut chunks = resp.bytes_stream();
        while let Some(c) = chunks.next().await {
            let c = c.map_err(net)?;
            size += c.len() as u64;
            if size > asset.size {
                break;
            }
            sha.update(&c);
            out.write_all(&c).map_err(disk)?;
            *done += c.len() as u64;
            self.set(Phase::Downloading((*done * 100 / total.max(1)) as u8));
        }
        if size != asset.size {
            return Err(Fail::Refused(Why::Size(asset.name.clone())));
        }
        if hex(&sha.finalize()) != digest {
            return Err(Fail::Refused(Why::Digest(asset.name.clone())));
        }
        Ok(())
    }

    /// Deletes versions that are neither current nor previous, unless something runs on them. An
    /// unreadable state file says nothing about what is old.
    fn tidy(&self) {
        let Some(st) = self.saved_state() else { return };
        let keep: Vec<Version> = [&st.current, &st.previous].into_iter().flatten().filter_map(|v| Version::parse(v)).collect();
        let old: Vec<(Version, PathBuf)> = self.versions().into_iter().filter(|(v, _)| !keep.contains(v)).collect();
        if old.is_empty() {
            return;
        }
        let Some(used) = in_use(&self.root) else { return };
        for (_, dir) in old.iter().filter(|(v, _)| !used.contains(v)) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// At app start: removes what a quit in the middle left, and goes back to the previous version
    /// when the current one no longer starts. Left to the other OpenTerm when one is at work.
    async fn start(&self) {
        let _job = self.job.lock().await;
        if !self.root.exists() {
            return;
        }
        let Ok(Some(_lock)) = self.try_lock() else { return };
        let _ = std::fs::remove_dir_all(self.root.join(".tmp"));
        self.tidy();
        let mut st = self.state();
        let Some(cur) = self.complete(st.current.as_ref()) else { return };
        let Ok(work) = self.work() else { return };
        let Start::Broken(why) = starts(&self.folder(cur), cur, &work.0, self.start_limit).await else { return };
        let previous = self.complete(st.previous.as_ref());
        let back = match previous {
            Some(p) => matches!(starts(&self.folder(p), p, &work.0, self.start_limit).await, Start::Ok).then(|| p.to_string()),
            None => None,
        };
        // with nothing to go back to, the same version may be fetched afresh
        st = State { skip: back.is_some().then(|| (cur.to_string(), Fail::Start(why))), current: back, previous: None };
        let _ = self.save(&st);
    }

    /// Deletes the whole copy; refused while something runs on it or another OpenTerm works on it.
    async fn remove(&self) -> Result<(), String> {
        let busy = || crate::t!("Codex is in use. Try again when its turns and sign-ins have ended.", "Codex jest w użyciu. Spróbuj ponownie, gdy skończą się jego tury i logowania.");
        let mut job = self.job.lock().await;
        let _lock = self.try_lock().map_err(|f| f.text())?.ok_or_else(busy)?;
        if in_use(&self.root).is_none_or(|u| !u.is_empty()) {
            return Err(busy());
        }
        if self.root.exists() {
            std::fs::remove_dir_all(&self.root).map_err(|e| crate::t!("Could not remove Codex: {}", "Nie udało się usunąć Codeksa: {}", e))?;
        }
        *job = None;
        self.set(Phase::Idle);
        Ok(())
    }
}

// ---------- the app's copy ----------

struct Shared {
    installer: Installer,
    /// Unix seconds of the last check that worked, since the app started.
    checked: Mutex<Option<i64>>,
}

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl Shared {
    async fn ensure(&self, asked: bool) -> Result<(), Fail> {
        let r = self.installer.ensure(asked).await;
        if let (Ok(()), Ok(mut c)) = (&r, self.checked.lock()) {
            *c = Some(now());
        }
        r
    }
}

/// The `codex` of OpenTerm's own copy, when it is installed.
pub fn binary() -> Option<PathBuf> {
    SHARED.get()?.installer.binary()
}

/// The version of that copy.
pub fn version() -> Option<String> {
    SHARED.get()?.installer.version().map(|v| v.to_string())
}

/// Arguments for every run of `bin`: OpenTerm updates its own copy, so that one doesn't look for
/// updates itself. The user's own Codex gets none.
pub fn args(bin: &Path) -> &'static [&'static str] {
    let ours = SHARED.get().is_some_and(|s| bin.starts_with(&s.installer.root));
    if ours { &["-c", "check_for_update_on_startup=false"] } else { &[] }
}

/// Checks at start and then once a day, or sooner when GitHub did not answer or a download broke off.
pub fn init(app: &AppHandle) {
    if !SUPPORTED {
        return;
    }
    let Ok(data) = app.path().app_data_dir() else { return };
    let (events, owner) = (app.clone(), app.clone());
    let notify = Box::new(move |p: &Phase| {
        let _ = events.emit("codex-install", PhaseView::from(p));
    });
    let Ok(installer) = Installer::new(data.join("cli").join("codex"), notify, Box::new(move || crate::providers::codex_wanted(&owner))) else { return };
    let shared = Arc::new(Shared { installer, checked: Mutex::new(None) });
    if SHARED.set(shared.clone()).is_err() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        shared.installer.start().await;
        let (mut due, mut cuts) = (0, 0);
        loop {
            if is_due(now(), due) && crate::providers::codex_wanted(&app) {
                let r = shared.ensure(false).await;
                due = next_check(now(), &r, &mut cuts);
            }
            // short steps of wall-clock time: a sleeping Mac stops long timers
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    });
}

#[derive(Serialize, Clone)]
#[serde(tag = "state", rename_all = "lowercase")]
enum PhaseView {
    Idle,
    Checking,
    Elsewhere,
    Downloading { percent: u8 },
    Verifying,
    Failed { error: String },
}

impl From<&Phase> for PhaseView {
    fn from(p: &Phase) -> Self {
        match p {
            Phase::Idle => PhaseView::Idle,
            Phase::Checking => PhaseView::Checking,
            Phase::Elsewhere => PhaseView::Elsewhere,
            Phase::Downloading(percent) => PhaseView::Downloading { percent: *percent },
            Phase::Verifying => PhaseView::Verifying,
            Phase::Failed(f) => PhaseView::Failed { error: f.text() },
        }
    }
}

#[derive(Serialize)]
pub struct Status {
    /// OpenTerm can install Codex on this system.
    supported: bool,
    /// The user has a Codex of their own, which is used instead.
    own: bool,
    version: Option<String>,
    phase: PhaseView,
    /// After an update: the older version that running turns still use.
    finishing: Option<String>,
    checked: Option<i64>,
}

#[tauri::command]
pub async fn codex_install_status() -> Status {
    let own = crate::providers::own_codex().is_some();
    let Some(s) = SHARED.get().cloned() else {
        return Status { supported: false, own, version: None, phase: PhaseView::Idle, finishing: None, checked: None };
    };
    let i = s.clone();
    let finishing = tokio::task::spawn_blocking(move || i.installer.finishing()).await.ok().flatten();
    Status {
        supported: true,
        own,
        version: version(),
        phase: PhaseView::from(&s.installer.phase()),
        finishing,
        checked: s.checked.lock().ok().and_then(|c| *c),
    }
}

/// Installs or updates now and returns when it is done: "Check now", "Try again" and, with
/// `sign_in`, the sign-in step of an account, which only needs some Codex to be there.
#[tauri::command]
pub async fn codex_install_run(sign_in: Option<bool>) -> Result<(), String> {
    if sign_in == Some(true) && (binary().is_some() || crate::providers::own_codex().is_some()) {
        return Ok(());
    }
    let s = SHARED.get().cloned().ok_or_else(|| crate::t!("OpenTerm can't install Codex on this system", "OpenTerm nie może zainstalować Codeksa w tym systemie"))?;
    s.ensure(true).await.map_err(|f| f.text())
}

/// Deletes OpenTerm's copy once no Codex account is left.
#[tauri::command]
pub async fn codex_install_remove(app: AppHandle) -> Result<(), String> {
    let s = SHARED.get().cloned().ok_or_else(|| crate::t!("OpenTerm has no Codex of its own", "OpenTerm nie ma własnego Codeksa"))?;
    if crate::providers::has_codex(&app) {
        return Err(crate::i18n::tr("A ChatGPT account still uses it", "Konto ChatGPT nadal z niej korzysta").into());
    }
    s.installer.remove().await
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    fn odd_why() -> Why { Why::OddArchive }
    fn odd_archive() -> Fail { Fail::Refused(odd_why()) }
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Clone)]
    enum Reply {
        Body(Vec<u8>),
        /// Claims more bytes than it sends, then hangs up.
        Cut(Vec<u8>, usize),
        Redirect(String),
        Status(u16),
        Slow(Vec<u8>, u64),
    }

    const MINE: &str = if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" };
    const OTHER: &str = if cfg!(target_arch = "aarch64") { "x86_64" } else { "arm64" };

    fn tool(name: &str, args: &[&str]) {
        let o = std::process::Command::new(name).args(args).output().unwrap();
        assert!(o.status.success(), "{name} {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    }

    /// A signed Mach-O program that holds this shell script and runs it. Only `sh` reads the script.
    fn program(script: &str) -> Vec<u8> { program_for(MINE, script) }
    fn program_for(arch: &str, script: &str) -> Vec<u8> {
        static BUILT: Mutex<Option<HashMap<String, Vec<u8>>>> = Mutex::new(None);
        let key = format!("{arch} {script}");
        if let Some(b) = BUILT.lock().unwrap().get_or_insert_default().get(&key) { return b.clone(); }
        let d = Temp::new();
        let (c, out) = (d.0.join("p.c"), d.0.join("p"));
        let bytes: Vec<String> = script.bytes().chain([0]).map(|b| b.to_string()).collect();
        std::fs::write(&c, format!("#include <unistd.h>\nstatic const char s[] = {{{}}};\nint main(int n, char **a) {{ return execl(\"/bin/sh\", \"sh\", \"-c\", s, a[0], a[1], (char *)0); }}\n", bytes.join(","))).unwrap();
        tool("/usr/bin/cc", &["-arch", arch, "-o", out.to_str().unwrap(), c.to_str().unwrap()]);
        tool(CODESIGN, &["--force", "-s", "-", "--signature-size", "20000", out.to_str().unwrap()]);
        let b = std::fs::read(&out).unwrap();
        BUILT.lock().unwrap().get_or_insert_default().insert(key, b.clone());
        b
    }
    fn word(b: &[u8], at: usize) -> usize { u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize }
    /// Where the load command that names the signature is.
    fn signature_command(b: &[u8]) -> usize {
        let mut at = 32;
        while word(b, at) != 0x1d { at += word(b, at + 4); }
        at
    }

    /// A small HTTP server; `log` keeps each raw request.
    struct Server {
        base: String,
        routes: Arc<Mutex<HashMap<String, Reply>>>,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Server {
        async fn start() -> Self {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", l.local_addr().unwrap());
            let routes: Arc<Mutex<HashMap<String, Reply>>> = Arc::default();
            let log: Arc<Mutex<Vec<String>>> = Arc::default();
            let (r, g) = (routes.clone(), log.clone());
            tokio::spawn(async move {
                while let Ok((mut s, _)) = l.accept().await {
                    let (r, g) = (r.clone(), g.clone());
                    tokio::spawn(async move {
                        let mut req = vec![];
                        let mut b = [0u8; 2048];
                        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                            match s.read(&mut b).await { Ok(n) if n > 0 => req.extend(&b[..n]), _ => return }
                        }
                        let req = String::from_utf8_lossy(&req).into_owned();
                        let path = req.split(' ').nth(1).unwrap_or_default().to_string();
                        g.lock().unwrap().push(req);
                        let reply = r.lock().unwrap().get(&path).cloned().unwrap_or(Reply::Status(404));
                        let head = |len: usize| format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n");
                        let out = match reply {
                            Reply::Body(d) => [head(d.len()).into_bytes(), d].concat(),
                            Reply::Cut(d, claimed) => [head(claimed).into_bytes(), d].concat(),
                            Reply::Slow(d, ms) => { tokio::time::sleep(Duration::from_millis(ms)).await; [head(d.len()).into_bytes(), d].concat() }
                            Reply::Redirect(to) => format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes(),
                            Reply::Status(c) => format!("HTTP/1.1 {c} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes(),
                        };
                        let _ = s.write_all(&out).await;
                        let _ = s.shutdown().await;
                    });
                }
            });
            Server { base, routes, log }
        }
        fn set(&self, path: &str, r: Reply) { self.routes.lock().unwrap().insert(path.into(), r); }
        fn hits(&self, part: &str) -> usize {
            self.log.lock().unwrap().iter().filter(|r| r.lines().next().unwrap().contains(part)).count()
        }
        /// Publishes a version whose `codex` is this script; returns the release JSON as served.
        fn publish(&self, v: &str, script: &str) -> Value {
            let mut assets = vec![];
            for f in FILES {
                let name = format!("{}.tar.gz", entry_name(f));
                // the helper is known by the version OpenAI builds into it
                let data = archive(&[(&entry_name(f), &program(&format!("{script}\n# codex-code-mode-host{v}\n")))]);
                assets.push(json!({ "name": name, "size": data.len(), "digest": format!("sha256:{}", hex(&Sha256::digest(&data))) }));
                self.set(&file_path(v, f), Reply::Body(data));
            }
            let rel = json!({ "tag_name": format!("rust-v{v}"), "draft": false, "prerelease": false, "assets": assets });
            self.latest(&rel);
            rel
        }
        fn latest(&self, rel: &Value) { self.set("/latest", Reply::Body(rel.to_string().into_bytes())); }
        fn installer(&self, dir: &Temp) -> Installer {
            Installer::with(dir.0.clone(), format!("{}/latest", self.base), format!("{}/dl", self.base), false, |_, _| Box::pin(async { Ok(()) }), Box::new(|_| {}), Box::new(|| true)).unwrap()
        }
        /// Serves this as one file of a version and puts its size and digest into the release.
        fn swap(&self, rel: &mut Value, v: &str, n: usize, file: &[u8]) {
            let data = archive(&[(&entry_name(FILES[n]), file)]);
            rel["assets"][n]["size"] = json!(data.len());
            rel["assets"][n]["digest"] = json!(format!("sha256:{}", hex(&Sha256::digest(&data))));
            self.set(&file_path(v, FILES[n]), Reply::Body(data));
            self.latest(rel);
        }
    }

    fn file_path(v: &str, f: &str) -> String { format!("/dl/rust-v{v}/{}.tar.gz", entry_name(f)) }
    fn hello(v: &str) -> String { format!("#!/bin/sh\necho codex-cli {v}\n") }

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let d = std::env::temp_dir().join(format!("openterm-codex-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&d).unwrap();
            Temp(d.canonicalize().unwrap())
        }
        fn names(&self) -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            v.sort();
            v
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
            let _ = std::fs::remove_file(self.0.with_extension("lock"));
        }
    }

    /// A tar.gz whose entry names go in as they are, odd ones too.
    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        typed(&entries.iter().map(|(n, d)| (*n, *d, tar::EntryType::Regular)).collect::<Vec<_>>())
    }
    fn typed(entries: &[(&str, &[u8], tar::EntryType)]) -> Vec<u8> {
        let mut b = tar::Builder::new(flate2::write::GzEncoder::new(vec![], flate2::Compression::fast()));
        for (name, data, kind) in entries {
            let mut h = tar::Header::new_gnu();
            h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            h.set_entry_type(*kind);
            if !kind.is_file() { h.set_link_name("/etc/hosts").unwrap(); }
            h.set_size(data.len() as u64);
            h.set_mode(0o755);
            h.set_cksum();
            b.append(&h, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    fn current(i: &Installer) -> Option<String> { i.state().current }

    #[test]
    fn versions_are_plain_numbers() {
        assert!(Version::parse("0.177.3") > Version::parse("0.99.10"));
        assert_eq!(Version::parse("1.2.3").unwrap().to_string(), "1.2.3");
        for bad in ["1.2", "1.2.3-alpha.1", "1.2.3.4", "../1.2.3", "+1.2.3", "", "1..3", "01.2.3"] {
            assert!(Version::parse(bad).is_none(), "{bad}");
        }
    }

    #[tokio::test]
    async fn installs_then_updates_and_keeps_the_previous() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        assert_eq!(i.binary(), None);
        s.publish("1.0.0", &hello("1.0.0"));
        i.ensure(false).await.unwrap();
        let bin = i.binary().unwrap();
        assert_eq!(bin, d.0.join("1.0.0/codex"));
        assert!(d.0.join("1.0.0/codex-code-mode-host").is_file());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(bin.metadata().unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(d.names(), ["1.0.0", "state.json"]);
        // nothing newer: no download
        let n = s.hits("/dl/");
        i.ensure(false).await.unwrap();
        assert_eq!(s.hits("/dl/"), n);
        s.publish("1.0.1", &hello("1.0.1"));
        i.ensure(false).await.unwrap();
        assert_eq!(i.state().previous.as_deref(), Some("1.0.0"));
        s.publish("1.0.2", &hello("1.0.2"));
        i.ensure(false).await.unwrap();
        assert_eq!(d.names(), ["1.0.1", "1.0.2", "state.json"]);
        assert_eq!(i.binary().unwrap(), d.0.join("1.0.2/codex"));
        assert!(matches!(i.phase(), Phase::Idle));
    }

    #[tokio::test]
    async fn requests_say_only_openterm() {
        let (s, d) = (Server::start().await, Temp::new());
        s.publish("1.0.0", &hello("1.0.0"));
        s.installer(&d).ensure(false).await.unwrap();
        assert_eq!(s.log.lock().unwrap().len(), 3);
        for r in s.log.lock().unwrap().iter() {
            let mut names: Vec<String> = r.lines().skip(1).filter_map(|l| l.split_once(':')).map(|(k, _)| k.to_ascii_lowercase()).collect();
            names.sort();
            assert_eq!(names, ["accept", "host", "user-agent"], "{r}");
            assert!(r.to_ascii_lowercase().contains("user-agent: openterm\r\n"), "{r}");
        }
    }

    #[tokio::test]
    async fn refuses_what_is_not_a_plain_newer_release() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        let good = s.publish("2.0.0", &hello("2.0.0"));
        let with = |f: &dyn Fn(&mut Value)| { let mut v = good.clone(); f(&mut v); v };
        for (what, rel) in [
            ("prerelease", with(&|v| v["prerelease"] = json!(true))),
            ("draft", with(&|v| v["draft"] = json!(true))),
            ("alpha tag", with(&|v| v["tag_name"] = json!("rust-v2.0.0-alpha.1"))),
            ("other tag", with(&|v| v["tag_name"] = json!("v2.0.0"))),
            ("no digest", with(&|v| v["assets"][0]["digest"] = Value::Null)),
            ("odd digest", with(&|v| v["assets"][0]["digest"] = json!("md5:abc"))),
            ("too large", with(&|v| v["assets"][0]["size"] = json!(MAX_ARCHIVE + 1))),
            ("no size", with(&|v| v["assets"][0]["size"] = json!(0))),
            ("helper missing", with(&|v| { v["assets"].as_array_mut().unwrap().pop(); })),
            ("other name", with(&|v| v["assets"][0]["name"] = json!("codex.tar.gz"))),
        ] {
            s.latest(&rel);
            assert!(matches!(i.ensure(true).await, Err(Fail::Refused(_))), "{what}");
        }
        assert_eq!(s.hits("/dl/"), 0);
        s.latest(&good);
        i.ensure(true).await.unwrap();
        // an older one is ignored
        s.publish("1.9.9", &hello("1.9.9"));
        let n = s.hits("/dl/");
        i.ensure(true).await.unwrap();
        assert_eq!((current(&i).as_deref(), s.hits("/dl/")), (Some("2.0.0"), n));
    }

    #[tokio::test]
    async fn wrong_digest_or_size_installs_nothing() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        let rel = s.publish("1.0.0", &hello("1.0.0"));
        let mut bad = rel.clone();
        bad["assets"][1]["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
        s.latest(&bad);
        assert!(matches!(i.ensure(false).await, Err(Fail::Refused(_))));
        assert_eq!(i.binary(), None);
        // not fetched again by itself, but the failure stays on show; "Try again" does fetch
        let n = s.hits("/dl/");
        assert!(matches!(i.ensure(false).await, Err(Fail::Refused(_))));
        assert_eq!(s.hits("/dl/"), n);
        // more bytes than the release says
        let mut short = rel.clone();
        short["assets"][0]["size"] = json!(rel["assets"][0]["size"].as_u64().unwrap() - 1);
        s.latest(&short);
        assert!(matches!(i.ensure(true).await, Err(Fail::Refused(_))));
        s.latest(&rel);
        i.ensure(true).await.unwrap();
        assert_eq!(d.names(), ["1.0.0", "state.json"]);
        assert_eq!(i.state().skip, None);
    }

    #[tokio::test]
    async fn redirects_stay_on_https() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        s.publish("1.0.0", &hello("1.0.0"));
        s.set("/elsewhere", Reply::Body(archive(&[(&entry_name("codex"), b"x")])));
        s.set(&file_path("1.0.0", "codex"), Reply::Redirect(format!("{}/elsewhere", s.base)));
        assert!(matches!(i.ensure(false).await, Err(Fail::Refused(_))));
        assert_eq!(s.hits("/elsewhere"), 0);
        // and the client the app uses refuses http from the first request on
        let n = s.log.lock().unwrap().len();
        assert!(client(true).unwrap().get(format!("{}/latest", s.base)).send().await.is_err());
        assert_eq!(s.log.lock().unwrap().len(), n);
    }

    #[test]
    fn takes_only_the_expected_entry() {
        let d = Temp::new();
        let (tgz, out) = (d.0.join("a.tgz"), d.0.join("out"));
        let name = entry_name("codex");
        let try_it = |data: Vec<u8>| { let _ = std::fs::remove_file(&out); std::fs::write(&tgz, data).unwrap(); unpack(&tgz, &name, &out, 1000) };
        try_it(archive(&[(&name, b"hello")])).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"hello");
        use tar::EntryType as T;
        for (what, data) in [
            ("path", archive(&[(&format!("../{name}"), b"x")])),
            ("absolute path", archive(&[("/tmp/openterm-evil", b"x")])),
            ("folder", archive(&[(&format!("bin/{name}"), b"x")])),
            ("other name", archive(&[("codex", b"x")])),
            ("extra entry", archive(&[(&name, b"x"), ("install.sh", b"x")])),
            ("twice", archive(&[(&name, b"x"), (&name, b"y")])),
            ("symlink", typed(&[(&name, b"", T::Symlink)])),
            ("hard link", typed(&[(&name, b"", T::Link)])),
            ("directory", typed(&[(&name, b"", T::Directory)])),
            ("empty", archive(&[])),
            ("too large", archive(&[(&name, &[0; 1001])])),
            ("not an archive", b"hello".to_vec()),
        ] {
            assert!(matches!(try_it(data), Err(Fail::Refused(_))), "{what}");
        }
        assert!(!Path::new("/tmp/openterm-evil").exists());
    }

    #[tokio::test]
    async fn an_interrupted_download_leaves_nothing() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        s.publish("1.0.0", &hello("1.0.0"));
        i.ensure(false).await.unwrap();
        s.publish("1.0.1", &hello("1.0.1"));
        let path = file_path("1.0.1", "codex");
        let Some(Reply::Body(data)) = s.routes.lock().unwrap().get(&path).cloned() else { panic!() };
        s.set(&path, Reply::Cut(data[..20].to_vec(), data.len()));
        assert_eq!(i.ensure(false).await, Err(Fail::Cut));
        assert_eq!((d.names(), current(&i).as_deref()), (vec!["1.0.0".to_string(), "state.json".into()], Some("1.0.0")));
        // retried by itself later
        s.set(&path, Reply::Body(data));
        i.ensure(false).await.unwrap();
        assert_eq!(current(&i).as_deref(), Some("1.0.1"));
    }

    #[tokio::test]
    async fn leftovers_of_a_quit_are_removed_at_start() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        s.publish("1.0.0", &hello("1.0.0"));
        i.ensure(false).await.unwrap();
        std::fs::create_dir_all(d.0.join(".tmp/half")).unwrap();
        std::fs::write(d.0.join(".tmp/half/codex.tar.gz"), "half").unwrap();
        // moved into place, but the app quit before the state was saved
        std::fs::create_dir_all(d.0.join("1.0.1")).unwrap();
        s.installer(&d).start().await;
        assert_eq!(d.names(), ["1.0.0", "state.json"]);
        assert_eq!(s.installer(&d).binary().unwrap(), d.0.join("1.0.0/codex"));
    }

    #[tokio::test]
    async fn two_starts_share_one_download() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        s.publish("1.0.0", &hello("1.0.0"));
        let Some(Reply::Body(rel)) = s.routes.lock().unwrap().get("/latest").cloned() else { panic!() };
        s.set("/latest", Reply::Slow(rel, 200));
        let (a, b, c) = tokio::join!(i.ensure(true), i.ensure(true), i.ensure(false));
        (a.unwrap(), b.unwrap(), c.unwrap());
        assert_eq!((s.hits("/latest"), s.hits("/dl/")), (1, 2));
    }

    #[tokio::test]
    async fn a_version_in_use_stays_until_its_turn_ends() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        s.publish("1.0.0", &hello("1.0.0"));
        i.ensure(false).await.unwrap();
        // a running turn: a real program started from the version's folder
        let bin = i.binary().unwrap();
        std::fs::remove_file(&bin).unwrap();
        std::fs::copy("/bin/sleep", &bin).unwrap();
        // macOS stops a copied system program that keeps Apple's signature
        assert!(std::process::Command::new("/usr/bin/codesign").args(["--force", "-s", "-"]).arg(&bin).output().unwrap().status.success());
        let mut turn = tokio::process::Command::new(&bin).arg("60").kill_on_drop(true).spawn().unwrap();
        s.publish("1.0.1", &hello("1.0.1"));
        i.ensure(false).await.unwrap();
        // new turns take the new one at once; the running one keeps its file
        assert_eq!(i.binary().unwrap(), d.0.join("1.0.1/codex"));
        assert_eq!(i.finishing().as_deref(), Some("1.0.0"));
        s.publish("1.0.2", &hello("1.0.2"));
        i.ensure(false).await.unwrap();
        assert!(bin.is_file() && turn.try_wait().unwrap().is_none());
        assert!(i.remove().await.is_err(), "not removed while in use");
        turn.kill().await.unwrap();
        i.ensure(false).await.unwrap();
        assert_eq!(d.names(), ["1.0.1", "1.0.2", "state.json"]);
        assert_eq!(i.finishing(), None);
        i.remove().await.unwrap();
        assert!(!d.0.exists() && i.binary().is_none());
    }

    #[tokio::test]
    async fn a_version_that_does_not_start_is_not_used() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        s.publish("1.0.0", &hello("1.0.0"));
        i.ensure(false).await.unwrap();
        for script in ["#!/bin/sh\nexit 3\n".to_string(), "not a program".into(), hello("0.9.0")] {
            s.publish("1.0.1", &script);
            assert!(matches!(i.ensure(true).await, Err(Fail::Start(_))), "{script}");
            assert_eq!((d.names(), current(&i).as_deref()), (vec!["1.0.0".to_string(), "state.json".into()], Some("1.0.0")));
        }
        let n = s.hits("/dl/");
        assert!(matches!(i.ensure(false).await, Err(Fail::Start(_))));
        assert_eq!(s.hits("/dl/"), n, "not downloaded again by itself");
        // the next release is
        s.publish("1.0.2", &hello("1.0.2"));
        i.ensure(false).await.unwrap();
        assert_eq!(current(&i).as_deref(), Some("1.0.2"));
        // it stops working later: back to the one before, and it is not fetched again by itself
        std::fs::write(d.0.join("1.0.2/codex"), "#!/bin/sh\nexit 1\n").unwrap();
        i.start().await;
        assert_eq!(i.binary().unwrap(), d.0.join("1.0.0/codex"));
        assert!(matches!(i.ensure(false).await, Err(Fail::Start(_))));
        assert_eq!(current(&i).as_deref(), Some("1.0.0"));
        i.ensure(true).await.unwrap();
        assert_eq!(current(&i).as_deref(), Some("1.0.2"));
    }

    #[tokio::test]
    async fn the_start_check_keeps_out_of_the_users_folder() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        let seen = d.0.join("seen.txt");
        s.publish("1.0.0", &format!("#!/bin/sh\necho \"$HOME $CODEX_HOME\" > '{}'\necho codex-cli 1.0.0\n", seen.display()));
        i.ensure(false).await.unwrap();
        let seen = std::fs::read_to_string(seen).unwrap();
        assert!(seen.split_whitespace().count() == 2 && seen.split_whitespace().all(|p| Path::new(p).starts_with(&d.0)), "{seen}");
    }

    #[tokio::test]
    async fn offline_and_rate_limit_are_told_apart() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        for (code, limited) in [(403, true), (429, true), (500, false)] {
            s.set("/latest", Reply::Status(code));
            let r = i.ensure(false).await;
            assert_eq!(matches!(r, Err(Fail::RateLimited)), limited, "{code}");
            assert_eq!(matches!(r, Err(Fail::Offline)), !limited, "{code}");
            assert!(matches!(i.phase(), Phase::Failed(_)));
        }
        assert_eq!(i.state().skip, None);
    }

    #[tokio::test]
    async fn only_openais_signature_passes() {
        let (s, d) = (Server::start().await, Temp::new());
        // the checks as the app runs them, on a release with the right digest and nobody's signature
        let i = Installer::with(d.0.clone(), format!("{}/latest", s.base), format!("{}/dl", s.base), false, verify_openai, Box::new(|_| {}), Box::new(|| true)).unwrap();
        s.publish("1.0.0", &hello("1.0.0"));
        assert!(matches!(i.ensure(true).await, Err(Fail::Refused(_))));
        assert_eq!((i.binary(), d.names()), (None, vec!["state.json".to_string()]));
        let bare = d.0.join("bare");
        std::fs::write(&bare, "#!/bin/sh\n").unwrap();
        assert!(verify_openai(&bare, "codex").await.is_err());
        // signed, by someone else
        assert!(verify_openai(Path::new("/bin/ls"), "codex").await.is_err());
        // the right identifier without OpenAI's certificate
        let f = d.0.join("codex");
        std::fs::copy("/bin/ls", &f).unwrap();
        let signed = std::process::Command::new("/usr/bin/codesign").args(["--force", "-s", "-", "-i", "codex"]).arg(&f).output().unwrap();
        assert!(signed.status.success());
        assert!(std::process::Command::new("/usr/bin/codesign").args(["--verify", "--strict"]).arg(&f).status().unwrap().success());
        assert!(verify_openai(&f, "codex").await.is_err());
    }

    #[tokio::test]
    async fn an_unreadable_state_deletes_nothing() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        for v in ["1.0.0", "1.0.1"] {
            s.publish(v, &hello(v));
            i.ensure(false).await.unwrap();
        }
        for broken in ["{\"current\":\"1.0.1\"", "{\"current\":\"../../x\"}", "{\"current\":7}"] {
            std::fs::write(d.0.join("state.json"), broken).unwrap();
            let i = s.installer(&d);
            i.start().await;
            assert_eq!(d.names(), ["1.0.0", "1.0.1", "state.json"], "{broken}");
            // the newest one there is used, and stays the floor
            assert_eq!(i.binary(), Some(d.0.join("1.0.1/codex")), "{broken}");
            s.publish("1.0.0", &hello("1.0.0"));
            let n = s.hits("/dl/");
            i.ensure(true).await.unwrap();
            assert_eq!(s.hits("/dl/"), n, "{broken}");
        }
        // a failure kind that a newer OpenTerm added costs only that field
        std::fs::write(d.0.join("state.json"), "{\"current\":\"1.0.0\",\"previous\":\"1.0.1\",\"skip\":[\"1.0.2\",{\"Novel\":1}]}").unwrap();
        assert_eq!(i.state(), State { current: Some("1.0.0".into()), previous: Some("1.0.1".into()), skip: None });
    }

    /// Not a test of its own: the second process of `two_processes_install_once`.
    #[tokio::test]
    #[ignore = "started by two_processes_install_once"]
    async fn second_process() {
        let Ok(arg) = std::env::var("OPENTERM_TEST_SECOND") else { return };
        let (base, root) = arg.split_once(' ').unwrap();
        let seen: Arc<Mutex<Vec<Phase>>> = Arc::default();
        let log = seen.clone();
        let i = Installer::with(root.into(), format!("{base}/latest"), format!("{base}/dl"), false, |_, _| Box::pin(async { Ok(()) }), Box::new(move |p| log.lock().unwrap().push(p.clone())), Box::new(|| true)).unwrap();
        i.start().await;
        i.ensure(false).await.unwrap();
        assert_eq!(i.binary().unwrap(), Path::new(root).join("1.0.0/codex"));
        assert!(seen.lock().unwrap().contains(&Phase::Elsewhere));
    }

    #[tokio::test]
    async fn two_processes_install_once() {
        let (s, d) = (Server::start().await, Temp::new());
        let root = d.0.join("codex");
        s.publish("1.0.0", &hello("1.0.0"));
        let path = file_path("1.0.0", FILES[1]);
        let Some(Reply::Body(data)) = s.routes.lock().unwrap().get(&path).cloned() else { panic!() };
        s.set(&path, Reply::Slow(data, 2500));
        let i = Installer { root: root.clone(), ..s.installer(&d) };
        let second = async {
            // the first one is in the middle of its download
            while s.hits(&path) == 0 { tokio::time::sleep(Duration::from_millis(20)).await; }
            assert!(Installer { root: root.clone(), ..s.installer(&d) }.remove().await.is_err(), "not removed under the other one");
            tokio::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "codex_install::tests::second_process", "--ignored", "--nocapture"])
                .env("OPENTERM_TEST_SECOND", format!("{} {}", s.base, root.display()))
                .output().await.unwrap()
        };
        let (a, b) = tokio::join!(i.ensure(false), second);
        assert_eq!(a, Ok(()));
        assert!(b.status.success(), "{}{}", String::from_utf8_lossy(&b.stdout), String::from_utf8_lossy(&b.stderr));
        assert_eq!(s.hits("/dl/"), 2, "downloaded once");
        assert!(i.binary().is_some());
    }

    #[test]
    fn a_small_archive_cannot_grow_in_memory() {
        fn peak() -> u64 {
            let mut u: libc::rusage = unsafe { std::mem::zeroed() };
            unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
            u.ru_maxrss as u64 // bytes on macOS
        }
        let d = Temp::new();
        let (tgz, name) = (d.0.join("a.tgz"), entry_name("codex"));
        for kind in [tar::EntryType::GNULongName, tar::EntryType::GNULongLink, tar::EntryType::XHeader, tar::EntryType::Regular] {
            const SIZE: u64 = 120 << 20;
            let mut b = tar::Builder::new(flate2::write::GzEncoder::new(std::fs::File::create(&tgz).unwrap(), flate2::Compression::fast()));
            let mut h = tar::Header::new_gnu();
            h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            h.set_entry_type(kind);
            h.set_size(SIZE);
            h.set_cksum();
            b.append(&h, std::io::repeat(b'a').take(SIZE)).unwrap();
            b.into_inner().unwrap().finish().unwrap();
            assert!(tgz.metadata().unwrap().len() < 4 << 20);
            let before = peak();
            let r = unpack(&tgz, &name, &d.0.join("out"), 1000);
            assert!(peak() - before < 40 << 20, "{kind:?} took {} MB", (peak() - before) >> 20);
            assert_eq!(r, Err(odd_archive()), "{kind:?}");
        }
    }

    #[tokio::test]
    async fn the_helper_must_be_of_the_same_version_and_start() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        let mut rel = s.publish("1.0.1", &hello("1.0.1"));
        for (what, script) in [
            ("older", "#!/bin/sh\n# codex-code-mode-host1.0.0\n"),
            ("longer", "#!/bin/sh\n# codex-code-mode-host1.0.10\n"),
            ("pre-release", "#!/bin/sh\n# codex-code-mode-host1.0.1-alpha.2\n"),
            ("unnamed", "#!/bin/sh\n# 1.0.1\n"),
        ] {
            s.swap(&mut rel, "1.0.1", 1, &program(script));
            assert!(matches!(i.ensure(true).await, Err(Fail::Refused(_))), "{what}");
        }
        s.swap(&mut rel, "1.0.1", 1, &program("#!/bin/sh\n# codex-code-mode-host1.0.1\nexit 4\n"));
        assert!(matches!(i.ensure(true).await, Err(Fail::Start(_))));
        assert_eq!(i.binary(), None);
        s.swap(&mut rel, "1.0.1", 1, &program("#!/bin/sh\n# codex-code-mode-host1.0.1\n"));
        i.ensure(true).await.unwrap();
    }

    #[tokio::test]
    async fn a_check_without_an_answer_is_not_held_against_the_version() {
        let (s, d) = (Server::start().await, Temp::new());
        let mut i = s.installer(&d);
        i.start_limit = Duration::from_millis(300);
        s.publish("1.0.0", "#!/bin/sh\nexec /bin/sleep 5\n");
        assert_eq!(i.ensure(false).await, Err(Fail::Later));
        assert_eq!(i.state().skip, None);
        assert_eq!(signed_by_openai("/nowhere/codesign", Path::new("/bin/ls"), "codex").await, Err(Fail::Later));
        // killed before it could say anything
        let killed = d.0.join("killed");
        std::fs::write(&killed, "#!/bin/sh\nkill -9 $$\n").unwrap();
        std::fs::set_permissions(&killed, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert_eq!(signed_by_openai(killed.to_str().unwrap(), Path::new("/bin/ls"), "codex").await, Err(Fail::Later));
    }

    #[tokio::test]
    async fn a_users_try_is_more_than_the_automatic_one_it_joins() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        s.publish("1.0.0", "#!/bin/sh\nexit 1\n");
        assert!(i.ensure(false).await.is_err());
        s.publish("1.0.0", &hello("1.0.0"));
        let Some(Reply::Body(rel)) = s.routes.lock().unwrap().get("/latest").cloned() else { panic!() };
        s.set("/latest", Reply::Slow(rel, 150));
        let (auto, asked) = tokio::join!(i.ensure(false), i.ensure(true));
        assert!(auto.is_err());
        asked.unwrap();
    }

    #[tokio::test]
    async fn a_damaged_copy_with_only_an_older_release_is_a_failure() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        s.publish("1.0.1", &hello("1.0.1"));
        i.ensure(false).await.unwrap();
        std::fs::remove_file(d.0.join("1.0.1/codex")).unwrap();
        s.publish("1.0.0", &hello("1.0.0"));
        assert!(matches!(i.ensure(true).await, Err(Fail::Refused(_))));
        assert_eq!(i.binary(), None);
    }

    #[test]
    fn checks_come_daily_and_survive_a_clock_change() {
        let refused = || Fail::Refused(odd_why());
        for r in [Ok(()), Err(refused()), Err(Fail::Later), Err(disk("full"))] { assert_eq!(next_check(1000, &r, &mut 0), 1000 + DAY, "{r:?}"); }
        for f in [Fail::Offline, Fail::RateLimited] { assert_eq!(next_check(1000, &Err(f), &mut 0), 1000 + RETRY); }
        // each download that breaks off costs its bytes again: 1, 2, 4 … 24 hours
        let mut cuts = 0;
        let hours: Vec<i64> = (0..7).map(|_| next_check(0, &Err(Fail::Cut), &mut cuts) / 3600).collect();
        assert_eq!(hours, [1, 2, 4, 8, 16, 24, 24]);
        // being offline in between doesn't start the row anew, a check that worked does
        assert_eq!(next_check(0, &Err(Fail::Offline), &mut cuts), RETRY);
        assert_eq!(next_check(0, &Err(Fail::Cut), &mut cuts), DAY);
        next_check(0, &Ok(()), &mut cuts);
        assert_eq!(next_check(0, &Err(Fail::Cut), &mut cuts), RETRY);
        assert!(is_due(DAY, DAY) && !is_due(DAY - 1, DAY));
        assert!(is_due(1000, 1000 + 30 * DAY), "the clock was set back");
    }

    #[tokio::test]
    async fn nothing_is_asked_without_a_provider_or_with_an_own_codex() {
        let (s, d) = (Server::start().await, Temp::new());
        s.publish("1.0.0", &hello("1.0.0"));
        let (store, dirs) = (d.0.join("providers.json"), vec![d.0.join("bin")]);
        let wanted = { let (store, dirs) = (store.clone(), dirs.clone()); move || crate::providers::codex_wanted_in(&store, &dirs) };
        let mut i = s.installer(&d);
        i.root = d.0.join("cli");
        i.wanted = Box::new(wanted);
        let account = |kind: &str| std::fs::write(&store, json!({ "accounts": [{ "id": "a", "name": "A", "kind": kind }] }).to_string()).unwrap();
        for asked in [false, true] {
            i.ensure(asked).await.unwrap();
            account("claude");
            i.ensure(asked).await.unwrap();
            account("codex");
            std::fs::create_dir_all(&dirs[0]).unwrap();
            std::fs::write(dirs[0].join("codex"), "own").unwrap();
            i.ensure(asked).await.unwrap();
            std::fs::remove_file(dirs[0].join("codex")).unwrap();
            std::fs::remove_file(&store).unwrap();
        }
        assert_eq!(s.log.lock().unwrap().len(), 0);
        account("codex");
        i.ensure(false).await.unwrap();
        assert!(i.binary().is_some());
    }

    #[tokio::test]
    async fn removing_the_last_account_stops_the_download() {
        let (s, d) = (Server::start().await, Temp::new());
        let mut i = s.installer(&d);
        s.publish("1.0.0", &hello("1.0.0"));
        let log = s.log.clone();
        let first = file_path("1.0.0", FILES[0]);
        // the account goes away while the first file is on its way
        i.wanted = Box::new(move || !log.lock().unwrap().iter().any(|r| r.contains(&first)));
        i.ensure(true).await.unwrap();
        assert_eq!((s.hits("/dl/"), i.binary()), (1, None));
        assert!(matches!(i.phase(), Phase::Idle));
        assert!(!d.0.join(".tmp").exists());
    }

    #[tokio::test]
    async fn the_hardened_runtime_is_told_from_the_signature() {
        let d = Temp::new();
        let f = d.0.join("codex");
        std::fs::copy("/bin/ls", &f).unwrap();
        for (extra, on) in [(&["-s", "-"][..], false), (&["-s", "-", "-o", "runtime"][..], true)] {
            assert!(std::process::Command::new(CODESIGN).arg("--force").args(extra).arg(&f).output().unwrap().status.success());
            assert_eq!(hardened(CODESIGN, &f).await, Ok(on));
        }
        assert!(hardened("/nowhere/codesign", &f).await.is_err());
    }

    #[tokio::test]
    async fn the_version_text_counts_only_where_the_signature_covers_it() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        let mut rel = s.publish("1.0.1", &hello("1.0.1"));
        let (mark, old, new) = (b"codex-code-mode-host1.0.1", "# codex-code-mode-host1.0.0\n", "# codex-code-mode-host1.0.1\n");
        let refused = |why: fn(String) -> Why, n: usize| Err(Fail::Refused(why(FILES[n].into())));

        // an old helper with the new version in the unused end of its signature: Apple's check passes
        let mut forged = program(old);
        let at = forged.len() - 100;
        assert!(forged[at..at + mark.len()].iter().all(|b| *b == 0));
        forged[at..at + mark.len()].copy_from_slice(mark);
        let f = d.0.join("forged");
        std::fs::write(&f, &forged).unwrap();
        tool(CODESIGN, &["--verify", "--strict", f.to_str().unwrap()]);
        std::fs::remove_file(&f).unwrap();
        s.swap(&mut rel, "1.0.1", 1, &forged);
        assert_eq!(i.ensure(true).await, refused(Why::OtherVersion, 1), "forged");

        // the old one for this Mac and the new one for the other processor in one file
        let both = |mine: &str, other: &str| {
            let t = Temp::new();
            let p = |n: &str| t.0.join(n).to_str().unwrap().to_string();
            std::fs::write(p("a"), program(mine)).unwrap();
            std::fs::write(p("b"), program_for(OTHER, other)).unwrap();
            tool("/usr/bin/lipo", &["-create", &p("a"), &p("b"), "-output", &p("both")]);
            std::fs::read(p("both")).unwrap()
        };
        s.swap(&mut rel, "1.0.1", 1, &both(old, new));
        assert_eq!(i.ensure(true).await, refused(Why::Format, 1), "universal");
        s.swap(&mut rel, "1.0.1", 1, &program_for(OTHER, new));
        assert_eq!(i.ensure(true).await, refused(Why::Format, 1), "other processor");
        s.swap(&mut rel, "1.0.1", 1, &program(new));

        // codex itself has to be a plain program too
        let run = hello("1.0.1");
        for (what, file) in [("universal", both(&run, &run)), ("other processor", program_for(OTHER, &run)), ("script", run.clone().into_bytes())] {
            s.swap(&mut rel, "1.0.1", 0, &file);
            assert_eq!(i.ensure(true).await, refused(Why::Format, 0), "{what}");
        }
        assert_eq!(i.binary(), None);
        s.swap(&mut rel, "1.0.1", 0, &program(&run));
        i.ensure(true).await.unwrap();
    }

    #[test]
    fn an_odd_program_header_is_refused() {
        let good = program("exit 0");
        let end = |b: &[u8]| signed_end(b, b.len() as u64);
        let at = signature_command(&good);
        assert_eq!(end(&good), Some(word(&good, at + 8) as u64));
        // cut off anywhere in the header, or after it
        let header = 32 + word(&good, 20);
        for n in (0..header).chain([header, good.len() - 1]) {
            assert_eq!(end(&good[..n]), None, "{n}");
        }
        let size = word(&good, at + 12);
        for (what, pos, v) in [
            ("magic", 0, 0xfeedface), ("processor", 4, 7), ("a library", 12, 6),
            ("no commands", 16, 0), ("too many commands", 16, u32::MAX), ("fewer commands", 16, word(&good, 16) as u32 - 1),
            ("long commands", 20, u32::MAX), ("short commands", 20, 8),
            ("empty command", 36, 0), ("tiny command", 36, 4), ("uneven command", 36, 73), ("endless command", 36, u32::MAX),
            ("no signature", at, 0x26), ("signature command size", at + 4, 24),
            ("signature in the header", at + 8, 40), ("signature past the end", at + 8, u32::MAX),
            ("short signature", at + 12, size as u32 - 1), ("long signature", at + 12, size as u32 + 1),
        ] {
            let mut b = good.clone();
            b[pos..pos + 4].copy_from_slice(&(v as u32).to_le_bytes());
            assert_eq!(end(&b), None, "{what}");
        }
        // two signatures: not clear which one counts
        let mut b = good.clone();
        let mut other = 32;
        while word(&b, other) != 0x26 { other += word(&b, other + 4); }
        b.copy_within(at..at + 16, other);
        assert_eq!(end(&b), None, "twice");
    }

    #[tokio::test]
    async fn waiting_ends_when_codex_is_no_longer_needed() {
        let (s, d) = (Server::start().await, Temp::new());
        let mut i = s.installer(&d);
        s.publish("1.0.0", &hello("1.0.0"));
        let on = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let o = on.clone();
        i.wanted = Box::new(move || o.load(std::sync::atomic::Ordering::SeqCst));
        // another OpenTerm holds the folder and the account is removed meanwhile
        let held = s.installer(&d).try_lock().unwrap().unwrap();
        let leave = async {
            while i.phase() != Phase::Elsewhere { tokio::time::sleep(Duration::from_millis(10)).await; }
            on.store(false, std::sync::atomic::Ordering::SeqCst);
        };
        let (r, _) = tokio::join!(tokio::time::timeout(Duration::from_secs(3), i.ensure(true)), leave);
        assert_eq!(r.expect("still waiting"), Ok(()));
        assert_eq!((i.phase(), s.log.lock().unwrap().len()), (Phase::Idle, 0));
        drop(held);
    }

    #[tokio::test]
    async fn the_account_is_asked_for_again_after_the_wait() {
        let (s, d) = (Server::start().await, Temp::new());
        let mut i = s.installer(&d);
        s.publish("1.0.0", &hello("1.0.0"));
        // gone right after the first question
        let asked = std::sync::atomic::AtomicUsize::new(0);
        i.wanted = Box::new(move || asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0);
        i.ensure(true).await.unwrap();
        assert_eq!(s.log.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn a_damaged_copy_in_use_is_not_downloaded_over() {
        let (s, d) = (Server::start().await, Temp::new());
        let i = s.installer(&d);
        s.publish("1.0.0", &hello("1.0.0"));
        i.ensure(false).await.unwrap();
        let bin = i.binary().unwrap();
        std::fs::remove_file(&bin).unwrap();
        std::fs::copy("/bin/sleep", &bin).unwrap();
        tool(CODESIGN, &["--force", "-s", "-", bin.to_str().unwrap()]);
        let mut turn = tokio::process::Command::new(&bin).arg("60").kill_on_drop(true).spawn().unwrap();
        std::fs::remove_file(bin.with_file_name(FILES[1])).unwrap();
        let n = s.hits("/dl/");
        assert_eq!(i.ensure(true).await, Err(Fail::Later));
        assert_eq!(s.hits("/dl/"), n);
        turn.kill().await.unwrap();
        i.ensure(true).await.unwrap();
        assert_eq!(i.binary(), Some(bin));
    }

    /// The real download from OpenAI into a temp folder:
    /// `cargo test --lib codex_install::tests::real_release -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "downloads about 140 MB from GitHub"]
    async fn real_release_end_to_end() {
        let d = Temp::new();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = seen.clone();
        let i = Installer::new(d.0.clone(), Box::new(move |p| log.lock().unwrap().push(format!("{p:?}"))), Box::new(|| true)).unwrap();
        let t = Instant::now();
        i.ensure(false).await.unwrap();
        let bin = i.binary().unwrap();
        println!("installed {:?} in {:?}", i.state(), t.elapsed());
        for f in FILES {
            let p = bin.with_file_name(f);
            verify_openai(&p, f).await.unwrap();
            println!("{f}: {} bytes, signature ok", p.metadata().unwrap().len());
        }
        // the helper is this version and no other
        let v = i.version().unwrap();
        let dir = bin.parent().unwrap();
        assert_eq!(built_as(dir, v), Ok(()));
        assert_eq!(built_as(dir, Version([v.0[0], v.0[1], v.0[2] + 1])), Err(Fail::Refused(Why::OtherVersion(FILES[1].into()))));
        for f in FILES {
            let b = std::fs::read(dir.join(f)).unwrap();
            println!("{f}: signature covers {:?} of {} bytes", signed_end(&b, b.len() as u64), b.len());
        }
        // each file passes only as itself
        assert!(verify_openai(&bin, FILES[1]).await.is_err());
        // one changed byte breaks the signature
        let bad = d.0.join("changed");
        std::fs::copy(&bin, &bad).unwrap();
        use std::io::{Seek, SeekFrom};
        let mut f = std::fs::OpenOptions::new().write(true).open(&bad).unwrap();
        f.seek(SeekFrom::Start(5_000_000)).unwrap();
        f.write_all(b"OpenTerm").unwrap();
        drop(f);
        assert!(verify_openai(&bad, "codex").await.is_err());
        let seen = seen.lock().unwrap();
        println!("phases: {} … {}", seen[..4].join(", "), seen[seen.len() - 3..].join(", "));
        assert!(seen.len() < 120);
        assert_eq!(d.names(), [i.state().current.unwrap(), "changed".into(), "state.json".into()]);
    }
}
