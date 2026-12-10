//! Server monitoring: polls saved SSH hosts with one ssh exec, keeps short history, emits events.

use crate::remote::{self, sh_quote};
use crate::ssh::SshConn;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

const HISTORY: usize = 60;

// ---------- config ----------

fn d_true() -> bool { true }
fn d_interval() -> u64 { 30 }

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Thresholds {
    pub disk: f64,
    pub mem: f64,
    pub load_per_cpu: f64,
}
impl Default for Thresholds {
    fn default() -> Self { Self { disk: 90.0, mem: 90.0, load_per_cpu: 2.0 } }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MonitorHost {
    pub conn_id: String,
    #[serde(default)]
    pub services: Vec<String>,
    #[serde(default = "d_true")]
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MonitorConfig {
    #[serde(default)]
    pub hosts: Vec<MonitorHost>,
    #[serde(default = "d_interval")]
    pub interval_secs: u64,
    #[serde(default)]
    pub thresholds: Thresholds,
}
impl Default for MonitorConfig {
    fn default() -> Self { Self { hosts: vec![], interval_secs: d_interval(), thresholds: Thresholds::default() } }
}

fn config_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    let dir = app.path().app_config_dir().ok()?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("monitor.json"))
}

fn load_config(app: &AppHandle) -> MonitorConfig {
    config_path(app)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

// ---------- state ----------

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Sample {
    pub ts: i64,
    pub cpu: Option<f64>,
    pub mem: Option<f64>,
    pub disk: Option<f64>,
    pub load1: Option<f64>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ServiceState {
    pub name: String,
    pub state: String,
    pub ok: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Metrics {
    pub hostname: Option<String>,
    pub uptime_secs: Option<u64>,
    pub cpus: Option<u32>,
    pub load1: Option<f64>,
    pub load5: Option<f64>,
    pub load15: Option<f64>,
    pub cpu: Option<f64>,
    pub mem_total: Option<u64>,
    pub mem_available: Option<u64>,
    pub swap_total: Option<u64>,
    pub swap_free: Option<u64>,
    pub disk_total: Option<u64>,
    pub disk_used: Option<u64>,
    pub failed_count: Option<u32>,
    pub failed_units: Vec<String>,
    pub services: Vec<ServiceState>,
}

impl Metrics {
    fn mem_pct(&self) -> Option<f64> {
        let (t, a) = (self.mem_total? as f64, self.mem_available? as f64);
        (t > 0.0).then(|| (t - a) / t * 100.0)
    }
    fn disk_pct(&self) -> Option<f64> {
        let (t, u) = (self.disk_total? as f64, self.disk_used? as f64);
        (t > 0.0).then(|| u / t * 100.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Problem {
    level: &'static str,
    msg: String,
    ok_msg: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct HostState {
    pub conn_id: String,
    pub name: String,
    pub online: bool,
    pub error: Option<String>,
    pub last_update: i64,
    #[serde(flatten)]
    pub metrics: Metrics,
    pub history: Vec<Sample>,
    #[serde(skip)]
    active: BTreeMap<String, Problem>,
}

/// Managed state (registered by `init` itself, no `.manage()` needed in lib.rs).
#[derive(Default)]
pub struct MonitorState(Mutex<HashMap<String, HostState>>);

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Alert {
    pub conn_id: String,
    pub name: String,
    pub level: String,
    pub message: String,
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---------- remote script + parser ----------

fn valid_service(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "@._:-".contains(c))
}

fn build_script(services: &[String]) -> String {
    let mut s = String::from(
        r#"echo "hostname=$(hostname 2>/dev/null)"
echo "uptime=$(cut -d. -f1 /proc/uptime 2>/dev/null)"
echo "cpus=$(getconf _NPROCESSORS_ONLN 2>/dev/null || grep -c '^processor' /proc/cpuinfo 2>/dev/null)"
awk '{print "load1="$1; print "load5="$2; print "load15="$3}' /proc/loadavg 2>/dev/null
s1=$(head -n1 /proc/stat 2>/dev/null); sleep 0.5; s2=$(head -n1 /proc/stat 2>/dev/null)
printf '%s\n%s\n' "$s1" "$s2" | awk 'NR==1{for(i=2;i<=9;i++)t1+=$i; i1=$5+$6} NR==2{for(i=2;i<=9;i++)t2+=$i; i2=$5+$6} END{d=t2-t1; if(d>0) printf "cpu=%.1f\n",(1-(i2-i1)/d)*100}'
awk '/^MemTotal/{t=$2} /^MemAvailable/{a=$2} /^SwapTotal/{st=$2} /^SwapFree/{sf=$2} END{if(t) print "mem_total="t*1024; if(a) print "mem_available="a*1024; if(st!="") print "swap_total="st*1024; if(sf!="") print "swap_free="sf*1024}' /proc/meminfo 2>/dev/null
df -P / 2>/dev/null | awk 'NR==2{print "disk_total="$2*1024; print "disk_used="$3*1024}'
if command -v systemctl >/dev/null 2>&1; then
  f=$(systemctl list-units --state=failed --no-legend --plain 2>/dev/null | awk 'NF{print $1}')
  echo "failed_count=$(printf '%s' "$f" | awk 'NF' | wc -l | tr -d ' ')"
  echo "failed_units=$(printf '%s' "$f" | paste -sd, - 2>/dev/null)"
fi
"#,
    );
    for svc in services.iter().filter(|s| valid_service(s)) {
        s.push_str(&format!("echo \"svc.{svc}=$(systemctl is-active {} 2>/dev/null | head -n1)\"\n", sh_quote(svc)));
    }
    s
}

/// Parses the `key=value` lines printed by the script. Missing/empty values stay `None`.
fn parse_metrics(out: &str) -> Metrics {
    let kv: HashMap<&str, &str> = out
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim()))
        .filter(|(_, v)| !v.is_empty())
        .collect();
    let num = |k: &str| kv.get(k).and_then(|v| v.parse::<f64>().ok());
    let int = |k: &str| kv.get(k).and_then(|v| v.parse::<u64>().ok());
    let mut services: Vec<(usize, ServiceState)> = vec![];
    for (i, line) in out.lines().enumerate() {
        if let Some(rest) = line.strip_prefix("svc.") {
            if let Some((name, st)) = rest.split_once('=') {
                let st = st.trim();
                let st = if st.is_empty() { "unknown" } else { st };
                services.push((i, ServiceState { name: name.into(), state: st.into(), ok: st == "active" }));
            }
        }
    }
    Metrics {
        hostname: kv.get("hostname").map(|s| s.to_string()),
        uptime_secs: int("uptime"),
        cpus: int("cpus").map(|v| v as u32),
        load1: num("load1"),
        load5: num("load5"),
        load15: num("load15"),
        cpu: num("cpu").map(|v| v.clamp(0.0, 100.0)),
        mem_total: int("mem_total"),
        mem_available: int("mem_available"),
        swap_total: int("swap_total"),
        swap_free: int("swap_free"),
        disk_total: int("disk_total"),
        disk_used: int("disk_used"),
        failed_count: int("failed_count").map(|v| v as u32),
        failed_units: kv.get("failed_units").map(|v| v.split(',').filter(|s| !s.is_empty()).map(String::from).collect()).unwrap_or_default(),
        services: services.into_iter().map(|(_, s)| s).collect(),
    }
}

// ---------- alerts ----------

fn evaluate(m: &Metrics, th: &Thresholds) -> BTreeMap<String, Problem> {
    let mut p = BTreeMap::new();
    if let Some(d) = m.disk_pct().filter(|d| *d > th.disk) {
        p.insert("disk".into(), Problem { level: "warn", msg: crate::t!("Disk {d:.0}% full (threshold {:.0}%)", "Dysk zapełniony w {d:.0}% (próg {:.0}%)", th.disk), ok_msg: crate::i18n::tr("Disk usage back to normal", "Zajętość dysku wróciła do normy").into() });
    }
    if let Some(r) = m.mem_pct().filter(|r| *r > th.mem) {
        p.insert("mem".into(), Problem { level: "warn", msg: crate::t!("RAM {r:.0}% used (threshold {:.0}%)", "Pamięć RAM zajęta w {r:.0}% (próg {:.0}%)", th.mem), ok_msg: crate::i18n::tr("RAM usage back to normal", "Zajętość RAM wróciła do normy").into() });
    }
    if let (Some(l), Some(c)) = (m.load1, m.cpus.filter(|c| *c > 0)) {
        let per = l / c as f64;
        if per > th.load_per_cpu {
            p.insert("load".into(), Problem { level: "warn", msg: crate::t!("High load: {per:.1} per core (threshold {:.1})", "Wysokie obciążenie: {per:.1} na rdzeń (próg {:.1})", th.load_per_cpu), ok_msg: crate::i18n::tr("Load back to normal", "Obciążenie wróciło do normy").into() });
        }
    }
    if m.failed_count.unwrap_or(0) > 0 {
        let names = m.failed_units.join(", ");
        p.insert("failed".into(), Problem { level: "warn", msg: crate::t!("Failed systemd units: {names}", "Uszkodzone jednostki systemd: {names}"), ok_msg: crate::i18n::tr("No failed systemd units", "Brak uszkodzonych jednostek systemd").into() });
    }
    for s in m.services.iter().filter(|s| !s.ok) {
        p.insert(format!("svc:{}", s.name), Problem { level: "error", msg: crate::t!("Service {} is down ({})", "Usługa {} nie działa ({})", s.name, s.state), ok_msg: crate::t!("Service {} is running again", "Usługa {} działa ponownie", s.name) });
    }
    p
}

/// Alerts for keys that appeared or disappeared. Unchanged problems produce nothing.
fn diff_alerts(old: &BTreeMap<String, Problem>, new: &BTreeMap<String, Problem>, conn_id: &str, name: &str) -> Vec<Alert> {
    let mk = |level: &str, message: String| Alert { conn_id: conn_id.into(), name: name.into(), level: level.into(), message };
    let mut out = vec![];
    for (k, p) in new {
        if old.get(k).map(|o| o.level != p.level).unwrap_or(true) {
            out.push(mk(p.level, p.msg.clone()));
        }
    }
    for (k, p) in old {
        if !new.contains_key(k) {
            out.push(mk("ok", p.ok_msg.clone()));
        }
    }
    out
}

// ---------- polling ----------

async fn poll_host(c: &SshConn, services: &[String]) -> Result<Metrics, String> {
    let r = remote::exec(c, &build_script(services), Duration::from_secs(25)).await?;
    if r.code != 0 {
        let e = r.stderr.trim();
        return Err(if r.code == 255 && e.contains("Permission denied") {
            crate::i18n::tr("host requires a password — add an SSH key", "host wymaga hasła — dodaj klucz SSH").into()
        } else if e.is_empty() {
            crate::t!("ssh exited with code {}", "ssh zakończony kodem {}", r.code)
        } else {
            e.lines().last().unwrap_or(e).to_string()
        });
    }
    let m = parse_metrics(&r.stdout);
    if m.hostname.is_none() && m.cpus.is_none() && m.uptime_secs.is_none() {
        return Err(crate::i18n::tr("no data (is this not a Linux host?)", "brak danych (to nie jest host Linux?)").into());
    }
    Ok(m)
}

fn snapshot(app: &AppHandle) -> Vec<HostState> {
    let st = app.state::<MonitorState>();
    let cfg = load_config(app);
    let map = st.0.lock().unwrap();
    cfg.hosts.iter().filter(|h| h.enabled).filter_map(|h| map.get(&h.conn_id).cloned()).collect()
}

/// Polls every enabled host in parallel, updates state, emits `monitor-update` and `monitor-alert`.
pub async fn poll_all(app: &AppHandle) {
    let cfg = load_config(app);
    let jobs: Vec<_> = cfg
        .hosts
        .iter()
        .filter(|h| h.enabled)
        .filter_map(|h| remote::find(app, &h.conn_id).map(|c| (c, h.clone())))
        .collect();
    let results = futures_util::future::join_all(jobs.iter().map(|(c, h)| async move { poll_host(c, &h.services).await })).await;

    let mut alerts = vec![];
    {
        let st = app.state::<MonitorState>();
        let mut map = st.0.lock().unwrap();
        let keep: Vec<&str> = jobs.iter().map(|(c, _)| c.id.as_str()).collect();
        map.retain(|k, _| keep.contains(&k.as_str()));
        for ((c, _), res) in jobs.iter().zip(results) {
            let now = now_secs();
            let prev = map.remove(&c.id);
            let (history, old_active, old_metrics) = match prev {
                Some(p) => (p.history, p.active, Some(p.metrics)),
                None => (vec![], BTreeMap::new(), None),
            };
            let mut history = history;
            let hs = match res {
                Ok(m) => {
                    history.push(Sample { ts: now, cpu: m.cpu, mem: m.mem_pct(), disk: m.disk_pct(), load1: m.load1 });
                    let active = evaluate(&m, &cfg.thresholds);
                    alerts.extend(diff_alerts(&old_active, &active, &c.id, &c.name));
                    HostState { conn_id: c.id.clone(), name: c.name.clone(), online: true, error: None, last_update: now, metrics: m, history, active }
                }
                Err(e) => {
                    let mut active = old_active.clone();
                    let unreachable = Problem { level: "error", msg: crate::t!("Host unreachable: {e}", "Host niedostępny: {e}"), ok_msg: crate::i18n::tr("Host reachable again", "Host znów dostępny").into() };
                    active.insert("unreachable".into(), unreachable);
                    let only_unreach = |m: &BTreeMap<String, Problem>| m.get("unreachable").cloned().map(|p| BTreeMap::from([("unreachable".to_string(), p)])).unwrap_or_default();
                    alerts.extend(diff_alerts(&only_unreach(&old_active), &only_unreach(&active), &c.id, &c.name));
                    HostState { conn_id: c.id.clone(), name: c.name.clone(), online: false, error: Some(e), last_update: now, metrics: old_metrics.unwrap_or_default(), history, active }
                }
            };
            let mut hs = hs;
            if hs.history.len() > HISTORY {
                let drop = hs.history.len() - HISTORY;
                hs.history.drain(..drop);
            }
            // Recovered: the "unreachable" problem must not linger in the active set.
            if hs.online {
                hs.active.remove("unreachable");
            }
            map.insert(c.id.clone(), hs);
        }
    }
    let _ = app.emit("monitor-update", snapshot(app));
    for a in alerts {
        let _ = app.emit("monitor-alert", a);
    }
}

pub fn init(app: &AppHandle) {
    app.manage(MonitorState::default());
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            let cfg = load_config(&app);
            if cfg.hosts.iter().any(|h| h.enabled) {
                poll_all(&app).await;
            }
            tokio::time::sleep(Duration::from_secs(cfg.interval_secs.clamp(5, 3600))).await;
        }
    });
}

// ---------- commands ----------

#[tauri::command]
pub fn monitor_config_get(app: AppHandle) -> MonitorConfig {
    load_config(&app)
}

#[tauri::command]
pub fn monitor_config_set(app: AppHandle, config: MonitorConfig) -> Result<(), String> {
    let mut config = config;
    config.interval_secs = config.interval_secs.clamp(5, 3600);
    for h in &mut config.hosts {
        h.services.retain(|s| valid_service(s));
    }
    let p = config_path(&app).ok_or(crate::i18n::tr("no config directory", "brak katalogu konfiguracji"))?;
    std::fs::write(p, serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let a = app.clone();
    tauri::async_runtime::spawn(async move { poll_all(&a).await });
    Ok(())
}

#[tauri::command]
pub fn monitor_snapshot(app: AppHandle) -> Vec<HostState> {
    snapshot(&app)
}

#[tauri::command]
pub async fn monitor_refresh(app: AppHandle) -> Vec<HostState> {
    poll_all(&app).await;
    snapshot(&app)
}

// ---------- MCP ----------

pub fn mcp_tools() -> Vec<Value> {
    vec![json!({"name":"monitor_status","description":"Current status of monitored servers: online, CPU/RAM/disk %, load, failed systemd units, service states.",
        "inputSchema":{"type":"object","properties":{},"required":[]}})]
}

pub async fn mcp_call(app: &AppHandle, name: &str, _args: &Value) -> Option<Result<String, String>> {
    if name != "monitor_status" {
        return None;
    }
    let hosts: Vec<Value> = snapshot(app)
        .into_iter()
        .map(|h| {
            let mut v = serde_json::to_value(&h).unwrap_or(Value::Null);
            if let Some(o) = v.as_object_mut() {
                o.remove("history");
                o.insert("mem_pct".into(), json!(h.metrics.mem_pct()));
                o.insert("disk_pct".into(), json!(h.metrics.disk_pct()));
            }
            v
        })
        .collect();
    Some(serde_json::to_string_pretty(&hosts).map_err(|e| e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: &str = "hostname=pve1\nuptime=93784\ncpus=8\nload1=0.52\nload5=0.40\nload15=0.30\ncpu=12.5\n\
mem_total=33554432000\nmem_available=16777216000\nswap_total=0\nswap_free=0\ndisk_total=100000000000\ndisk_used=95000000000\n\
failed_count=2\nfailed_units=a.service,b.timer\nsvc.nginx=active\nsvc.docker=inactive\nsvc.ghost=\n";

    #[test]
    fn parse_all() {
        let m = parse_metrics(OUT);
        assert_eq!(m.hostname.as_deref(), Some("pve1"));
        assert_eq!(m.uptime_secs, Some(93784));
        assert_eq!(m.cpus, Some(8));
        assert_eq!(m.load1, Some(0.52));
        assert_eq!(m.cpu, Some(12.5));
        assert_eq!(m.mem_pct().map(|p| p.round()), Some(50.0));
        assert_eq!(m.disk_pct().map(|p| p.round()), Some(95.0));
        assert_eq!(m.failed_count, Some(2));
        assert_eq!(m.failed_units, vec!["a.service", "b.timer"]);
        assert_eq!(m.services.len(), 3);
        assert!(m.services[0].ok);
        assert_eq!(m.services[1].state, "inactive");
        assert_eq!(m.services[2].state, "unknown");
    }

    #[test]
    fn parse_partial() {
        let m = parse_metrics("hostname=x\ncpu=\nload1=abc\n");
        assert_eq!(m.cpu, None);
        assert_eq!(m.load1, None);
        assert!(m.failed_units.is_empty());
    }

    #[test]
    fn alerts_only_on_change() {
        let th = Thresholds::default();
        let m = parse_metrics(OUT);
        let p1 = evaluate(&m, &th);
        assert!(p1.contains_key("disk") && p1.contains_key("failed") && p1.contains_key("svc:docker"));
        assert!(!p1.contains_key("mem") && !p1.contains_key("load"));
        let first = diff_alerts(&BTreeMap::new(), &p1, "id", "pve1");
        assert_eq!(first.len(), 4);
        assert!(diff_alerts(&p1, &p1, "id", "pve1").is_empty());
        let mut m2 = m.clone();
        m2.disk_used = Some(10_000_000_000);
        let rec = diff_alerts(&p1, &evaluate(&m2, &th), "id", "pve1");
        assert_eq!(rec.len(), 1);
        assert_eq!(rec[0].level, "ok");
    }

    #[test]
    fn script_filters_bad_service_names() {
        let s = build_script(&["nginx".into(), "x; rm -rf /".into(), "ssh@1.service".into()]);
        assert!(s.contains("svc.nginx=") && s.contains("svc.ssh@1.service="));
        assert!(!s.contains("rm -rf"));
    }
}
