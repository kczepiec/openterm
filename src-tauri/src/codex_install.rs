//! OpenTerm's own copy of the Codex CLI: downloaded from OpenAI's GitHub releases once a ChatGPT
//! (Codex) provider is saved, and kept up to date. A Codex the user installed wins over it and is
//! never changed. macOS only.
//!
//! Each release file is checked against its size and sha256 first, then against OpenAI's Apple
//! signature. The digest comes from the same place as the file, so the signature is what counts.
//! Files are prepared in `.tmp/` and the finished version folder is moved into place in one step;
//! `state.json` says which version is current.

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

const MAX_ARCHIVE: u64 = 400 << 20;
const MAX_FILE: u64 = 1 << 30;
const MAX_JSON: usize = 8 << 20;
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(3600);
/// The first start of a new binary is slow while macOS checks it.
const START_LIMIT: Duration = Duration::from_secs(180);

const DAY: i64 = 24 * 3600;
const RETRY: i64 = 3600;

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

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
enum Fail {
    /// No answer, or the download broke off: worth another try later.
    Offline,
    /// GitHub allows 60 questions an hour from one address.
    RateLimited,
    /// The release or a file failed a check.
    Refused(String),
    /// Installed files that don't run.
    Start(String),
    Disk(String),
}

impl Fail {
    fn text(&self) -> String {
        match self {
            Fail::Offline => crate::t!("GitHub could not be reached. OpenTerm tries again later.", "Nie udało się połączyć z GitHubem. OpenTerm spróbuje ponownie później."),
            Fail::RateLimited => crate::t!("GitHub's hourly limit for this network is used up. OpenTerm tries again later.", "Godzinny limit GitHuba dla tej sieci jest wyczerpany. OpenTerm spróbuje ponownie później."),
            Fail::Refused(why) => crate::t!("Not installed, a check failed: {}", "Nie zainstalowano, kontrola nie przeszła: {}", why),
            Fail::Start(why) => crate::t!("The new version does not start: {}", "Nowa wersja się nie uruchamia: {}", why),
            Fail::Disk(why) => crate::t!("Could not save Codex: {}", "Nie udało się zapisać Codeksa: {}", why),
        }
    }
}

fn disk(e: impl fmt::Display) -> Fail {
    Fail::Disk(e.to_string())
}

fn refused(why: impl Into<String>) -> Fail {
    Fail::Refused(why.into())
}

#[derive(Clone, PartialEq, Debug)]
enum Phase {
    Idle,
    Checking,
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
    skip: Option<(String, Fail)>,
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
        return Err(refused("not a stable release"));
    }
    rel.tag_name.strip_prefix("rust-v").and_then(Version::parse).ok_or_else(|| refused("not a stable release"))
}

/// One archive per file in `FILES`, by exact name, with a size and a sha256.
fn release_assets(rel: &Release) -> Result<Vec<(&'static str, Asset, String)>, Fail> {
    FILES
        .iter()
        .map(|file| {
            let name = format!("{}.tar.gz", entry_name(file));
            let a = rel.assets.iter().find(|a| a.name == name).ok_or_else(|| refused(format!("the release has no {name}")))?;
            if a.size == 0 || a.size > MAX_ARCHIVE {
                return Err(refused(format!("{name} has an unexpected size")));
            }
            let digest = a
                .digest
                .as_deref()
                .and_then(|d| d.strip_prefix("sha256:"))
                .filter(|d| d.len() == 64 && d.chars().all(|c| c.is_ascii_hexdigit()))
                .ok_or_else(|| refused(format!("{name} has no sha256")))?;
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
    if e.is_redirect() { refused("the download was redirected to an unsafe address") } else { Fail::Offline }
}

/// Takes the one expected file out of a release archive. Any other entry, path or link refuses the
/// whole archive.
fn unpack(archive: &Path, name: &str, to: &Path, max: u64) -> Result<(), Fail> {
    let odd = |_| refused("the archive is damaged");
    let file = std::fs::File::open(archive).map_err(disk)?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut found = false;
    for entry in tar.entries().map_err(odd)? {
        let mut entry = entry.map_err(odd)?;
        if found || entry.header().entry_type() != tar::EntryType::Regular || *entry.path_bytes() != *name.as_bytes() || entry.size() > max {
            return Err(refused("the archive holds something unexpected"));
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
            return Err(refused("the archive is damaged"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            out.set_permissions(std::fs::Permissions::from_mode(0o755)).map_err(disk)?;
        }
        out.sync_all().map_err(disk)?;
        found = true;
    }
    if found { Ok(()) } else { Err(refused("the archive is empty")) }
}

type Verify = for<'a> fn(&'a Path, &'a str) -> BoxFuture<'a, Result<(), Fail>>;

/// Apple's check that the file is whole and was signed by OpenAI's Developer ID as this program.
fn verify_openai<'a>(file: &'a Path, identifier: &'a str) -> BoxFuture<'a, Result<(), Fail>> {
    Box::pin(async move {
        // the binary's own designated requirement: Apple's root, the Developer ID intermediate and
        // leaf markers, and OpenAI's team
        let req = format!(
            "=identifier \"{identifier}\" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
             and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"{TEAM}\""
        );
        let mut c = tokio::process::Command::new("/usr/bin/codesign");
        c.args(["--verify", "--strict", "-R", &req]).arg(file).stdin(Stdio::null()).kill_on_drop(true);
        match tokio::time::timeout(START_LIMIT, c.output()).await {
            Ok(Ok(o)) if o.status.success() => Ok(()),
            _ => Err(refused(format!("{identifier} is not signed by OpenAI"))),
        }
    })
}

enum Start {
    Ok,
    /// It ran and failed, or cannot run.
    Broken(String),
    /// No answer in time; a busy Mac is no proof that the file is bad.
    Slow,
}

/// Runs `codex --version` with throwaway home folders (it writes into `CODEX_HOME`) and compares
/// the answer: an older file published under a newer tag must not pass as the newer one.
async fn starts(bin: &Path, version: Version, home: &Path) -> Start {
    if let Err(e) = std::fs::create_dir_all(home) {
        return Start::Broken(e.to_string());
    }
    let mut c = tokio::process::Command::new(bin);
    c.arg("--version").env("HOME", home).env("CODEX_HOME", home).current_dir(home).stdin(Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(START_LIMIT, c.output()).await {
        Err(_) => Start::Slow,
        Ok(Err(e)) => Start::Broken(e.to_string()),
        Ok(Ok(o)) if !o.status.success() => Start::Broken(o.status.to_string()),
        Ok(Ok(o)) => {
            let text = String::from_utf8_lossy(&o.stdout);
            if text.split_whitespace().last() == Some(version.to_string().as_str()) {
                Start::Ok
            } else {
                Start::Broken(format!("it is not version {version}"))
            }
        }
    }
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

struct Installer {
    root: PathBuf,
    api: String,
    downloads: String,
    client: reqwest::Client,
    verify: Verify,
    phase: Mutex<Phase>,
    /// One job at a time; holds how the last one ended, for callers that waited for it.
    job: tokio::sync::Mutex<Option<(Instant, Result<(), Fail>)>>,
    notify: Notify,
}

impl Installer {
    fn new(root: PathBuf, notify: Notify) -> Result<Self, String> {
        Self::with(root, API.into(), DOWNLOADS.into(), true, verify_openai, notify)
    }

    fn with(root: PathBuf, api: String, downloads: String, https: bool, verify: Verify, notify: Notify) -> Result<Self, String> {
        Ok(Installer { root, api, downloads, client: client(https)?, verify, phase: Mutex::new(Phase::Idle), job: Default::default(), notify })
    }

    fn state(&self) -> State {
        std::fs::read(self.root.join("state.json")).ok().and_then(|s| serde_json::from_slice(&s).ok()).unwrap_or_default()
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

    fn program(&self, v: Version) -> PathBuf {
        self.root.join(v.to_string()).join(FILES[0])
    }

    fn binary(&self) -> Option<PathBuf> {
        self.version().map(|v| self.program(v))
    }

    /// An older version that something still runs on, after an update.
    fn finishing(&self) -> Option<String> {
        let now = self.version()?;
        in_use(&self.root)?.into_iter().filter(|v| *v < now).max().map(|v| v.to_string())
    }

    /// Installs the latest release unless it is already here. Callers that come while one is under
    /// way wait for it and get its result. `asked`: the user wants it, so a version that failed
    /// before is tried again.
    async fn ensure(&self, asked: bool) -> Result<(), Fail> {
        let since = Instant::now();
        let mut job = self.job.lock().await;
        if let Some((done, r)) = &*job {
            if *done >= since {
                return r.clone();
            }
        }
        self.set(Phase::Checking);
        let r = self.update(asked).await;
        self.tidy();
        self.set(match &r { Ok(()) => Phase::Idle, Err(f) => Phase::Failed(f.clone()) });
        *job = Some((Instant::now(), r.clone()));
        r
    }

    async fn update(&self, asked: bool) -> Result<(), Fail> {
        let rel = self.latest().await?;
        let version = release_version(&rel)?;
        let mut st = self.state();
        if let Some(cur) = st.current.as_deref().and_then(Version::parse) {
            if version < cur || (version == cur && self.complete(st.current.as_ref()).is_some()) {
                return Ok(());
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
                return Err(refused("GitHub's answer is too long"));
            }
        }
        serde_json::from_slice(&body).map_err(|_| refused("GitHub's answer is not a release"))
    }

    fn work(&self) -> Result<Work, Fail> {
        let w = Work(self.root.join(".tmp").join(uuid::Uuid::new_v4().to_string()));
        std::fs::create_dir_all(&w.0).map_err(disk)?;
        Ok(w)
    }

    /// Downloads and checks every file of a version, then moves the finished folder into place.
    async fn install(&self, version: Version, assets: &[(&'static str, Asset, String)]) -> Result<(), Fail> {
        let work = self.work()?;
        let ready = work.0.join("ready");
        std::fs::create_dir(&ready).map_err(disk)?;
        let total: u64 = assets.iter().map(|(_, a, _)| a.size).sum();
        let mut done = 0;
        self.set(Phase::Downloading(0));
        let all = async {
            for (file, asset, digest) in assets {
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
        tokio::time::timeout(DOWNLOAD_LIMIT, all).await.map_err(|_| Fail::Offline)??;
        self.set(Phase::Verifying);
        for (file, ..) in assets {
            (self.verify)(&ready.join(file), file).await?;
        }
        match starts(&ready.join(FILES[0]), version, &work.0.join("home")).await {
            Start::Ok => {}
            Start::Broken(why) => return Err(Fail::Start(why)),
            Start::Slow => return Err(Fail::Start("no answer in time".into())),
        }
        let place = self.root.join(version.to_string());
        if place.exists() {
            // left from a version that stopped working or lost a file
            if in_use(&self.root).is_none_or(|u| u.contains(&version)) {
                return Err(disk("this version is in use"));
            }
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
            return Err(refused(format!("{} has the wrong size", asset.name)));
        }
        if hex(&sha.finalize()) != digest {
            return Err(refused(format!("{} has the wrong sha256", asset.name)));
        }
        Ok(())
    }

    /// Deletes versions that are neither current nor previous, unless something runs on them.
    fn tidy(&self) {
        let st = self.state();
        let keep: Vec<Version> = [&st.current, &st.previous].into_iter().flatten().filter_map(|v| Version::parse(v)).collect();
        let Ok(dirs) = std::fs::read_dir(&self.root) else { return };
        let old: Vec<(Version, PathBuf)> = dirs
            .filter_map(|e| e.ok())
            .filter_map(|e| Some((Version::parse(e.file_name().to_str()?)?, e.path())))
            .filter(|(v, _)| !keep.contains(v))
            .collect();
        if old.is_empty() {
            return;
        }
        let Some(used) = in_use(&self.root) else { return };
        for (_, dir) in old.iter().filter(|(v, _)| !used.contains(v)) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// At app start: removes what a quit in the middle left, and goes back to the previous version
    /// when the current one no longer starts.
    async fn start(&self) {
        let _job = self.job.lock().await;
        let _ = std::fs::remove_dir_all(self.root.join(".tmp"));
        self.tidy();
        let mut st = self.state();
        let Some(cur) = self.complete(st.current.as_ref()) else { return };
        let Ok(work) = self.work() else { return };
        let Start::Broken(why) = starts(&self.program(cur), cur, &work.0).await else { return };
        let previous = self.complete(st.previous.as_ref());
        let back = match previous {
            Some(p) => matches!(starts(&self.program(p), p, &work.0).await, Start::Ok).then(|| p.to_string()),
            None => None,
        };
        // with nothing to go back to, the same version may be fetched afresh
        st = State { skip: back.is_some().then(|| (cur.to_string(), Fail::Start(why))), current: back, previous: None };
        let _ = self.save(&st);
    }

    /// Deletes the whole copy; refused while something runs on it.
    async fn remove(&self) -> Result<(), Fail> {
        let mut job = self.job.lock().await;
        if in_use(&self.root).is_none_or(|u| !u.is_empty()) {
            return Err(disk(crate::i18n::tr("it is in use", "jest w użyciu")));
        }
        if self.root.exists() {
            std::fs::remove_dir_all(&self.root).map_err(disk)?;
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

/// OpenTerm downloads and updates its copy only for a saved Codex provider, and only when the user
/// has no Codex of their own.
fn wanted(provider: bool, own: bool) -> bool {
    provider && !own
}

fn wanted_now(app: &AppHandle) -> bool {
    wanted(crate::providers::has_codex(app), crate::providers::own_codex().is_some())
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

/// Checks at start and then once a day; a failed check is mostly repeated after an hour.
pub fn init(app: &AppHandle) {
    if !SUPPORTED {
        return;
    }
    let Ok(data) = app.path().app_data_dir() else { return };
    let events = app.clone();
    let notify = Box::new(move |p: &Phase| {
        let _ = events.emit("codex-install", PhaseView::from(p));
    });
    let Ok(installer) = Installer::new(data.join("cli").join("codex"), notify) else { return };
    let shared = Arc::new(Shared { installer, checked: Mutex::new(None) });
    if SHARED.set(shared.clone()).is_err() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        shared.installer.start().await;
        let mut due = 0;
        loop {
            if now() >= due && wanted_now(&app) {
                due = now()
                    + match shared.ensure(false).await {
                        // a full disk would only cost another download
                        Ok(()) | Err(Fail::Disk(_)) => DAY,
                        Err(_) => RETRY,
                    };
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
    Downloading { percent: u8 },
    Verifying,
    Failed { error: String },
}

impl From<&Phase> for PhaseView {
    fn from(p: &Phase) -> Self {
        match p {
            Phase::Idle => PhaseView::Idle,
            Phase::Checking => PhaseView::Checking,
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

/// Installs or updates now and returns when it is done: the sign-in step of a new account,
/// "Check now" and "Try again".
#[tauri::command]
pub async fn codex_install_run(app: AppHandle) -> Result<(), String> {
    let s = SHARED.get().cloned().ok_or("not available on this system")?;
    if !wanted_now(&app) {
        return Ok(());
    }
    s.ensure(true).await.map_err(|f| f.text())
}

/// Deletes OpenTerm's copy once no Codex account is left.
#[tauri::command]
pub async fn codex_install_remove(app: AppHandle) -> Result<(), String> {
    let s = SHARED.get().cloned().ok_or("not available on this system")?;
    if crate::providers::has_codex(&app) {
        return Err(crate::i18n::tr("A ChatGPT account still uses it", "Konto ChatGPT nadal z niej korzysta").into());
    }
    s.installer.remove().await.map_err(|f| f.text())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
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
                let data = archive(&[(&entry_name(f), script.as_bytes())]);
                assets.push(json!({ "name": name, "size": data.len(), "digest": format!("sha256:{}", hex(&Sha256::digest(&data))) }));
                self.set(&file_path(v, f), Reply::Body(data));
            }
            let rel = json!({ "tag_name": format!("rust-v{v}"), "draft": false, "prerelease": false, "assets": assets });
            self.latest(&rel);
            rel
        }
        fn latest(&self, rel: &Value) { self.set("/latest", Reply::Body(rel.to_string().into_bytes())); }
        fn installer(&self, dir: &Temp) -> Installer {
            Installer::with(dir.0.clone(), format!("{}/latest", self.base), format!("{}/dl", self.base), false, |_, _| Box::pin(async { Ok(()) }), Box::new(|_| {})).unwrap()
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
    impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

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

    #[test]
    fn only_wanted_with_a_provider_and_no_own_copy() {
        assert!(wanted(true, false));
        assert!(!wanted(false, false), "no Codex provider: no request");
        assert!(!wanted(true, true), "the user's own Codex is used");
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
        assert!(matches!(i.ensure(false).await, Err(Fail::Offline)));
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
        // a broken state file is the same as none
        std::fs::write(d.0.join("state.json"), "{\"current\":\"../../x\"").unwrap();
        assert_eq!(i.binary(), None);
        std::fs::write(d.0.join("state.json"), "{\"current\":\"../../x\"}").unwrap();
        assert_eq!(i.binary(), None);
        i.ensure(false).await.unwrap();
        assert_eq!(i.binary().unwrap(), d.0.join("1.0.0/codex"));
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
        // the checks as the app runs them, on a release with the right digest and no signature
        let i = Installer::with(d.0.clone(), format!("{}/latest", s.base), format!("{}/dl", s.base), false, verify_openai, Box::new(|_| {})).unwrap();
        s.publish("1.0.0", &hello("1.0.0"));
        assert!(matches!(i.ensure(true).await, Err(Fail::Refused(_))));
        assert_eq!((i.binary(), d.names()), (None, vec!["state.json".to_string()]));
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

    /// The real download from OpenAI into a temp folder:
    /// `cargo test --lib codex_install::tests::real_release -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "downloads about 140 MB from GitHub"]
    async fn real_release_end_to_end() {
        let d = Temp::new();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = seen.clone();
        let i = Installer::new(d.0.clone(), Box::new(move |p| log.lock().unwrap().push(format!("{p:?}")))).unwrap();
        let t = Instant::now();
        i.ensure(false).await.unwrap();
        let bin = i.binary().unwrap();
        println!("installed {:?} in {:?}", i.state(), t.elapsed());
        for f in FILES {
            let p = bin.with_file_name(f);
            verify_openai(&p, f).await.unwrap();
            println!("{f}: {} bytes, signature ok", p.metadata().unwrap().len());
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
