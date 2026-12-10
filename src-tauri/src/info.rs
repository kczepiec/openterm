use crate::util::run;
use serde::Serialize;
use std::sync::Mutex;
use sysinfo::{Disks, System};

pub struct SysState(pub Mutex<System>);

impl Default for SysState {
    fn default() -> Self {
        let mut s = System::new().expect("sysinfo unavailable");
        s.refresh_cpu_usage();
        s.refresh_memory();
        SysState(Mutex::new(s))
    }
}

#[derive(Serialize)]
pub struct SystemStats {
    cpu: f32,
    mem_used: u64,
    mem_total: u64,
    disk_used: u64,
    disk_total: u64,
    host: String,
    os: String,
}

#[tauri::command]
pub fn system_stats(state: tauri::State<'_, SysState>) -> SystemStats {
    let mut sys = state.0.lock().unwrap();
    sys.refresh_cpu_usage();
    sys.refresh_memory();

    let (mut disk_used, mut disk_total) = (0, 0);
    if let Ok(disks) = Disks::new_with_refreshed_list() {
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        if let Some(d) = disks.iter().find(|d| d.mount_point().to_string_lossy() == root) {
            disk_total = d.total_space();
            disk_used = d.total_space().saturating_sub(d.available_space());
        }
    }

    SystemStats {
        cpu: sys.global_cpu_usage(),
        mem_used: sys.used_memory(),
        mem_total: sys.total_memory(),
        disk_used,
        disk_total,
        host: System::host_name().unwrap_or_default(),
        os: System::long_os_version().unwrap_or_default(),
    }
}

// ---------- Docker ----------

#[derive(Serialize)]
pub struct Container {
    id: String,
    name: String,
    image: String,
    state: String,
    status: String,
    ports: String,
}

/// Lists containers via the docker CLI. `None` means docker is unavailable or not running.
#[tauri::command]
pub fn docker_containers() -> Option<Vec<Container>> {
    let out = run("docker", &["ps", "-a", "--format", "{{json .}}"], None)?;
    let list = out
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .map(|v| {
            let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            Container {
                id: s("ID"),
                name: s("Names"),
                image: s("Image"),
                state: s("State"),
                status: s("Status"),
                ports: s("Ports"),
            }
        })
        .collect();
    Some(list)
}

#[tauri::command]
pub fn docker_action(id: String, action: String) -> Result<(), String> {
    if !["start", "stop", "restart"].contains(&action.as_str()) {
        return Err("unsupported action".into());
    }
    run("docker", &[&action, &id], None).map(|_| ()).ok_or_else(|| format!("docker {action} failed"))
}

// ---------- Listening ports ----------

#[derive(Serialize)]
pub struct Port {
    port: u16,
    process: String,
    pid: String,
}

#[tauri::command]
pub fn listening_ports() -> Vec<Port> {
    let mut ports: Vec<Port> = Vec::new();
    #[cfg(not(windows))]
    if let Some(out) = run("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN"], None) {
        for line in out.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 9 {
                continue;
            }
            // NAME column looks like `*:3000` or `127.0.0.1:5432` followed by `(LISTEN)`
            let name = cols[cols.len() - 2];
            if let Some(p) = name.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) {
                if !ports.iter().any(|x| x.port == p) {
                    ports.push(Port { port: p, process: cols[0].replace("\\x20", " "), pid: cols[1].into() });
                }
            }
        }
    }
    #[cfg(windows)]
    if let Some(out) = run("netstat", &["-ano", "-p", "tcp"], None) {
        for line in out.lines() {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() >= 5 && cols[3] == "LISTENING" {
                if let Some(p) = cols[1].rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) {
                    if !ports.iter().any(|x| x.port == p) {
                        ports.push(Port { port: p, process: String::new(), pid: cols[4].into() });
                    }
                }
            }
        }
    }
    ports.sort_by_key(|p| p.port);
    ports
}

// ---------- Git ----------

#[derive(Serialize, Default)]
pub struct GitStatus {
    is_repo: bool,
    branch: String,
    ahead: u32,
    behind: u32,
    changed: u32,
}

#[tauri::command]
pub fn git_status(cwd: String) -> GitStatus {
    let Some(out) = run("git", &["status", "--porcelain=v2", "--branch"], Some(&cwd)) else {
        return GitStatus::default();
    };
    let mut g = GitStatus { is_repo: true, ..Default::default() };
    for line in out.lines() {
        if let Some(b) = line.strip_prefix("# branch.head ") {
            g.branch = b.to_string();
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            let mut it = ab.split_whitespace();
            g.ahead = it.next().and_then(|a| a.trim_start_matches('+').parse().ok()).unwrap_or(0);
            g.behind = it.next().and_then(|b| b.trim_start_matches('-').parse().ok()).unwrap_or(0);
        } else if !line.starts_with('#') && !line.is_empty() {
            g.changed += 1;
        }
    }
    g
}

// ---------- SSH hosts & projects ----------

/// Concrete `Host` entries from ~/.ssh/config (wildcard patterns skipped).
#[tauri::command]
pub fn ssh_hosts() -> Vec<String> {
    let Some(path) = dirs::home_dir().map(|h| h.join(".ssh").join("config")) else {
        return vec![];
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return vec![];
    };
    let mut hosts = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let mut parts = line.splitn(2, char::is_whitespace);
        if parts.next().map(|k| k.eq_ignore_ascii_case("host")) == Some(true) {
            for h in parts.next().unwrap_or("").split_whitespace() {
                if !h.contains('*') && !h.contains('?') && !hosts.contains(&h.to_string()) {
                    hosts.push(h.to_string());
                }
            }
        }
    }
    hosts
}

#[tauri::command]
pub fn home_dir() -> String {
    dirs::home_dir().map(|h| h.to_string_lossy().to_string()).unwrap_or_default()
}

/// Sub-folders of ~/Projects (used as the initial project list).
#[tauri::command]
pub fn default_projects() -> Vec<String> {
    let Some(dir) = dirs::home_dir().map(|h| h.join("Projects")) else {
        return vec![];
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut v: Vec<String> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir() && !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path().to_string_lossy().to_string())
        .collect();
    v.sort();
    v
}

/// TCP reachability check used for the SSH connection status dots.
#[tauri::command]
pub async fn tcp_check(host: String, port: u16) -> bool {
    tauri::async_runtime::spawn_blocking(move || {
        use std::net::{TcpStream, ToSocketAddrs};
        use std::time::Duration;
        let Ok(addrs) = (host.as_str(), port).to_socket_addrs() else {
            return false;
        };
        addrs.into_iter().any(|a| TcpStream::connect_timeout(&a, Duration::from_millis(1500)).is_ok())
    })
    .await
    .unwrap_or(false)
}

#[derive(serde::Serialize)]
pub struct AppInfo {
    os: String,
    os_version: String,
    kernel: String,
    arch: String,
    host: String,
    profile: &'static str,
}

/// Static facts for the "O aplikacji" settings tab.
#[tauri::command]
pub fn app_info() -> AppInfo {
    use sysinfo::System;
    AppInfo {
        os: System::long_os_version().or_else(|_| System::name()).unwrap_or_default(),
        os_version: System::os_version().unwrap_or_default(),
        kernel: System::kernel_version().unwrap_or_default(),
        arch: System::cpu_arch(),
        host: System::host_name().unwrap_or_default(),
        profile: if cfg!(debug_assertions) { "debug" } else { "release" },
    }
}
