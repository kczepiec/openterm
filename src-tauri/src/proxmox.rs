//! Proxmox VE panel: clusters stored in proxmox.json, API token secret in the keychain
//! (key `proxmox:<id>`), all calls go through the PVE REST API (/api2/json).

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use tauri::{AppHandle, Manager};

// ---------- model ----------

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Cluster {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub token_id: String,
    #[serde(default)]
    pub verify_tls: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_conn: Option<String>,
}

fn default_port() -> u16 {
    8006
}

#[derive(Serialize)]
pub struct ClusterOut {
    #[serde(flatten)]
    cluster: Cluster,
    has_secret: bool,
}

fn de_tags<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let s: Option<String> = Option::deserialize(d)?;
    Ok(s.unwrap_or_default()
        .split(|c| c == ';' || c == ',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(String::from)
        .collect())
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct PveNode {
    pub node: String,
    pub status: String,
    pub cpu: f64,
    pub maxcpu: f64,
    pub mem: f64,
    pub maxmem: f64,
    pub disk: f64,
    pub maxdisk: f64,
    pub uptime: f64,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Guest {
    pub vmid: u32,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub node: String,
    pub status: String,
    pub cpu: f64,
    pub maxcpu: f64,
    pub mem: f64,
    pub maxmem: f64,
    pub disk: f64,
    pub maxdisk: f64,
    pub uptime: f64,
    #[serde(deserialize_with = "de_tags")]
    pub tags: Vec<String>,
    #[serde(skip_serializing)]
    pub template: u8,
}

#[derive(Serialize)]
pub struct Overview {
    nodes: Vec<PveNode>,
    guests: Vec<Guest>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Snapshot {
    pub name: String,
    pub description: String,
    pub snaptime: Option<i64>,
    pub vmstate: Option<u8>,
    pub parent: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PveTask {
    pub upid: String,
    pub node: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    pub user: String,
    pub status: Option<String>,
    pub starttime: i64,
    pub endtime: Option<i64>,
}

#[derive(Serialize)]
pub struct TaskOut {
    #[serde(flatten)]
    task: PveTask,
    running: bool,
    ok: bool,
}

#[derive(Serialize)]
pub struct TaskStatus {
    running: bool,
    ok: bool,
    exitstatus: Option<String>,
}

// ---------- parsing (pure, unit-tested) ----------

fn data_array<T: for<'de> Deserialize<'de>>(data: &Value) -> Vec<T> {
    data.as_array()
        .map(|a| a.iter().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect())
        .unwrap_or_default()
}

pub fn parse_nodes(data: &Value) -> Vec<PveNode> {
    let mut v: Vec<PveNode> = data_array(data);
    v.sort_by(|a, b| a.node.cmp(&b.node));
    v
}

pub fn parse_guests(data: &Value) -> Vec<Guest> {
    let mut v: Vec<Guest> = data_array::<Guest>(data)
        .into_iter()
        .filter(|g| g.template == 0 && (g.kind == "qemu" || g.kind == "lxc"))
        .collect();
    v.sort_by(|a, b| (a.node.as_str(), a.vmid).cmp(&(b.node.as_str(), b.vmid)));
    v
}

pub fn parse_tasks(data: &Value) -> Vec<TaskOut> {
    let mut v: Vec<PveTask> = data_array(data);
    v.sort_by(|a, b| b.starttime.cmp(&a.starttime));
    v.into_iter()
        .take(15)
        .map(|t| {
            let running = t.endtime.is_none() && t.status.is_none();
            let ok = t.status.as_deref().is_some_and(|s| s == "OK" || s.starts_with("WARNINGS"));
            TaskOut { task: t, running, ok }
        })
        .collect()
}

pub fn parse_snapshots(data: &Value) -> Vec<Snapshot> {
    data_array::<Snapshot>(data).into_iter().filter(|s| s.name != "current").collect()
}

// ---------- storage of clusters ----------

fn file(app: &AppHandle) -> Option<std::path::PathBuf> {
    let dir = app.path().app_config_dir().ok()?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("proxmox.json"))
}

fn load(app: &AppHandle) -> Vec<Cluster> {
    file(app)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn store(app: &AppHandle, list: &[Cluster]) -> Result<(), String> {
    let p = file(app).ok_or(crate::i18n::tr("No config directory", "Brak katalogu konfiguracji"))?;
    let text = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    std::fs::write(p, text).map_err(|e| e.to_string())
}

fn secret_key(id: &str) -> String {
    format!("proxmox:{id}")
}

fn find_cluster(app: &AppHandle, id: &str) -> Result<Cluster, String> {
    load(app).into_iter().find(|c| c.id == id).ok_or_else(|| crate::i18n::tr("Cluster not found", "Nie znaleziono klastra").to_string())
}

fn normalize(mut c: Cluster) -> Result<Cluster, String> {
    c.name = c.name.trim().to_string();
    c.host = c
        .host
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string();
    c.token_id = c.token_id.trim().to_string();
    if c.port == 0 {
        c.port = 8006;
    }
    if c.host.is_empty() {
        return Err(crate::i18n::tr("Enter the host address", "Podaj adres hosta").into());
    }
    if c.name.is_empty() {
        c.name = c.host.clone();
    }
    if !c.token_id.contains('@') || !c.token_id.contains('!') {
        return Err(crate::i18n::tr("Token ID format is user@realm!name, e.g. root@pam!openterm", "ID tokenu ma format użytkownik@realm!nazwa, np. root@pam!openterm").into());
    }
    if c.ssh_conn.as_deref() == Some("") {
        c.ssh_conn = None;
    }
    Ok(c)
}

// ---------- HTTP ----------

fn pct(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn connect_error(c: &Cluster, e: &reqwest::Error) -> String {
    let addr = format!("{}:{}", c.host, c.port);
    let dbg = format!("{e:?}").to_lowercase();
    if e.is_timeout() {
        crate::t!("Timed out waiting for {addr}. Check the address, port and network/VPN.", "Przekroczono czas oczekiwania na {addr}. Sprawdź adres, port i sieć/VPN.")
    } else if dbg.contains("certificate") || dbg.contains("unknownissuer") || dbg.contains("invalid peer") {
        crate::i18n::tr("The server's TLS certificate is not trusted. For a self-signed certificate, uncheck \"Verify TLS\".", "Certyfikat TLS serwera nie jest zaufany. Dla certyfikatu self-signed odznacz „Weryfikuj TLS”.").into()
    } else if e.is_connect() {
        crate::t!("Cannot connect to {addr}. Check that the host is up and the port is correct.", "Nie można połączyć się z {addr}. Sprawdź, czy host jest włączony i port jest poprawny.")
    } else {
        crate::t!("Connection error to {addr}: {e}", "Błąd połączenia z {addr}: {e}")
    }
}

/// One PVE API call. `form` is sent urlencoded (POST/PUT), `path` may carry a query string.
async fn call(
    c: &Cluster,
    secret: &str,
    method: reqwest::Method,
    path: &str,
    form: &[(&str, String)],
) -> Result<Value, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .danger_accept_invalid_certs(!c.verify_tls)
        .build()
        .map_err(|e| e.to_string())?;
    let host = if c.host.contains(':') && !c.host.starts_with('[') { format!("[{}]", c.host) } else { c.host.clone() };
    let url = format!("https://{host}:{}/api2/json{path}", c.port);
    let mut req = client
        .request(method, url)
        .header("Authorization", format!("PVEAPIToken={}={}", c.token_id, secret));
    if !form.is_empty() {
        let body = form.iter().map(|(k, v)| format!("{}={}", pct(k), pct(v))).collect::<Vec<_>>().join("&");
        req = req.header("Content-Type", "application/x-www-form-urlencoded").body(body);
    }
    let resp = req.send().await.map_err(|e| connect_error(c, &e))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(match status.as_u16() {
            401 => crate::i18n::tr("API token rejected (401). Check the token ID and secret, and whether the token has expired.", "Odrzucono token API (401). Sprawdź ID tokenu i sekret oraz czy token nie wygasł.").into(),
            403 => crate::i18n::tr("Permission denied (403). With privilege separation enabled, assign a role to the token itself (Datacenter → Permissions).", "Brak uprawnień (403). Przy włączonej separacji uprawnień nadaj rolę samemu tokenowi (Datacenter → Permissions).").into(),
            _ => {
                let msg: String = text.chars().take(200).collect();
                crate::t!("Proxmox returned error {}: {}", "Proxmox zwrócił błąd {}: {}", status.as_u16(), msg.trim())
            }
        });
    }
    let v: Value = serde_json::from_str(&text).map_err(|_| crate::i18n::tr("Invalid server response (is this really Proxmox VE?)", "Nieprawidłowa odpowiedź serwera (to na pewno Proxmox VE?)").to_string())?;
    Ok(v.get("data").cloned().unwrap_or(Value::Null))
}

fn secret_for(c: &Cluster) -> Result<String, String> {
    crate::secrets::get(&secret_key(&c.id)).ok_or_else(|| crate::i18n::tr("Missing token secret — enter it in the cluster settings.", "Brak sekretu tokenu — wpisz go w ustawieniach klastra.").to_string())
}

async fn get(c: &Cluster, path: &str) -> Result<Value, String> {
    call(c, &secret_for(c)?, reqwest::Method::GET, path, &[]).await
}

async fn post(c: &Cluster, path: &str, form: &[(&str, String)]) -> Result<Value, String> {
    call(c, &secret_for(c)?, reqwest::Method::POST, path, form).await
}

fn upid_of(v: Value) -> Result<String, String> {
    v.as_str().map(String::from).ok_or_else(|| crate::i18n::tr("Proxmox did not return a task ID", "Proxmox nie zwrócił identyfikatora zadania").to_string())
}

// ---------- argument checks (values go into URL paths) ----------

fn check_node(node: &str) -> Result<(), String> {
    if !node.is_empty() && node.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_') {
        Ok(())
    } else {
        Err(crate::i18n::tr("Invalid node name", "Nieprawidłowa nazwa węzła").into())
    }
}

fn check_kind(kind: &str) -> Result<(), String> {
    if kind == "qemu" || kind == "lxc" { Ok(()) } else { Err(crate::i18n::tr("Guest type must be qemu or lxc", "Typ gościa musi być qemu lub lxc").into()) }
}

fn check_snap(name: &str) -> Result<(), String> {
    let ok = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if ok { Ok(()) } else { Err(crate::i18n::tr("Snapshot name: letters, digits, _ and -, must start with a letter", "Nazwa snapshotu: litery, cyfry, _ i -, zaczyna się od litery").into()) }
}

fn guest_path(node: &str, kind: &str, vmid: u32) -> Result<String, String> {
    check_node(node)?;
    check_kind(kind)?;
    Ok(format!("/nodes/{node}/{kind}/{vmid}"))
}

// ---------- operations (shared by Tauri commands and MCP) ----------

async fn overview(c: &Cluster) -> Result<Overview, String> {
    let (nodes, guests) = tokio::join!(get(c, "/nodes"), get(c, "/cluster/resources?type=vm"));
    Ok(Overview { nodes: parse_nodes(&nodes?), guests: parse_guests(&guests?) })
}

async fn guest_action(c: &Cluster, node: &str, kind: &str, vmid: u32, action: &str) -> Result<String, String> {
    if !["start", "shutdown", "stop", "reboot", "suspend", "resume"].contains(&action) {
        return Err(crate::i18n::tr("Unknown action", "Nieznana akcja").into());
    }
    let path = format!("{}/status/{action}", guest_path(node, kind, vmid)?);
    upid_of(post(c, &path, &[]).await?)
}

async fn snapshots(c: &Cluster, node: &str, kind: &str, vmid: u32) -> Result<Vec<Snapshot>, String> {
    let path = format!("{}/snapshot", guest_path(node, kind, vmid)?);
    Ok(parse_snapshots(&get(c, &path).await?))
}

async fn snapshot_create(
    c: &Cluster, node: &str, kind: &str, vmid: u32, name: &str, description: &str, vmstate: bool,
) -> Result<String, String> {
    check_snap(name)?;
    let path = format!("{}/snapshot", guest_path(node, kind, vmid)?);
    let mut form = vec![("snapname", name.to_string())];
    if !description.is_empty() {
        form.push(("description", description.to_string()));
    }
    if vmstate && kind == "qemu" {
        form.push(("vmstate", "1".into()));
    }
    upid_of(post(c, &path, &form).await?)
}

async fn snapshot_rollback(c: &Cluster, node: &str, kind: &str, vmid: u32, name: &str) -> Result<String, String> {
    check_snap(name)?;
    let path = format!("{}/snapshot/{name}/rollback", guest_path(node, kind, vmid)?);
    upid_of(post(c, &path, &[]).await?)
}

async fn snapshot_delete(c: &Cluster, node: &str, kind: &str, vmid: u32, name: &str) -> Result<String, String> {
    check_snap(name)?;
    let path = format!("{}/snapshot/{name}", guest_path(node, kind, vmid)?);
    upid_of(call(c, &secret_for(c)?, reqwest::Method::DELETE, &path, &[]).await?)
}

async fn backup(c: &Cluster, node: &str, vmid: u32) -> Result<String, String> {
    check_node(node)?;
    let stores = get(c, &format!("/nodes/{node}/storage?content=backup")).await?;
    let storage = stores
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| {
            let on = |k: &str| s.get(k).and_then(Value::as_i64).unwrap_or(1) != 0;
            on("active") && on("enabled")
        })
        .and_then(|s| s.get("storage").and_then(Value::as_str))
        .ok_or(crate::i18n::tr("The node has no active storage with content type \"backup\"", "Węzeł nie ma aktywnego magazynu z typem zawartości „backup”"))?
        .to_string();
    let form = [("vmid", vmid.to_string()), ("mode", "snapshot".into()), ("storage", storage)];
    upid_of(post(c, &format!("/nodes/{node}/vzdump"), &form).await?)
}

async fn tasks(c: &Cluster) -> Result<Vec<TaskOut>, String> {
    Ok(parse_tasks(&get(c, "/cluster/tasks").await?))
}

async fn task_status(c: &Cluster, node: &str, upid: &str) -> Result<TaskStatus, String> {
    check_node(node)?;
    if !upid.starts_with("UPID:") || !upid.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == ':' || ch == '-' || ch == '_' || ch == '@' || ch == '!' || ch == '.') {
        return Err(crate::i18n::tr("Invalid UPID", "Nieprawidłowy UPID").into());
    }
    let v = get(c, &format!("/nodes/{node}/tasks/{upid}/status")).await?;
    let running = v.get("status").and_then(Value::as_str) == Some("running");
    let exit = v.get("exitstatus").and_then(Value::as_str).map(String::from);
    let ok = !running && exit.as_deref().is_some_and(|s| s == "OK" || s.starts_with("WARNINGS"));
    Ok(TaskStatus { running, ok, exitstatus: exit })
}

// ---------- Tauri commands ----------

#[tauri::command]
pub async fn proxmox_clusters(app: AppHandle) -> Vec<ClusterOut> {
    load(&app)
        .into_iter()
        .map(|c| {
            let has_secret = crate::secrets::get(&secret_key(&c.id)).is_some();
            ClusterOut { cluster: c, has_secret }
        })
        .collect()
}

/// Saves a cluster. `secret` empty/None keeps the stored one.
#[tauri::command]
pub async fn proxmox_cluster_save(app: AppHandle, cluster: Cluster, secret: Option<String>) -> Result<Cluster, String> {
    let mut c = normalize(cluster)?;
    if c.id.is_empty() {
        c.id = uuid::Uuid::new_v4().to_string();
    }
    let secret = secret.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    if secret.is_none() && crate::secrets::get(&secret_key(&c.id)).is_none() {
        return Err(crate::i18n::tr("Enter the API token secret", "Podaj sekret tokenu API").into());
    }
    if let Some(s) = secret {
        crate::secrets::set(&secret_key(&c.id), &s)?;
    }
    let mut list = load(&app);
    match list.iter_mut().find(|x| x.id == c.id) {
        Some(x) => *x = c.clone(),
        None => list.push(c.clone()),
    }
    store(&app, &list)?;
    Ok(c)
}

#[tauri::command]
pub async fn proxmox_cluster_delete(app: AppHandle, id: String) -> Result<(), String> {
    let mut list = load(&app);
    list.retain(|c| c.id != id);
    store(&app, &list)?;
    crate::secrets::delete(&secret_key(&id))
}

/// Tests a (possibly unsaved) cluster definition with GET /version. Returns e.g. "Proxmox VE 8.2.4".
#[tauri::command]
pub async fn proxmox_test(cluster: Cluster, secret: Option<String>) -> Result<String, String> {
    let c = normalize(cluster)?;
    let secret = match secret.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        Some(s) => s,
        None => secret_for(&c)?,
    };
    let v = call(&c, &secret, reqwest::Method::GET, "/version", &[]).await?;
    let ver = v.get("version").and_then(Value::as_str).unwrap_or("?");
    Ok(format!("Proxmox VE {ver}"))
}

#[tauri::command]
pub async fn proxmox_overview(app: AppHandle, id: String) -> Result<Overview, String> {
    overview(&find_cluster(&app, &id)?).await
}

#[tauri::command]
pub async fn proxmox_guest_action(
    app: AppHandle, id: String, node: String, kind: String, vmid: u32, action: String,
) -> Result<String, String> {
    guest_action(&find_cluster(&app, &id)?, &node, &kind, vmid, &action).await
}

#[tauri::command]
pub async fn proxmox_snapshots(app: AppHandle, id: String, node: String, kind: String, vmid: u32) -> Result<Vec<Snapshot>, String> {
    snapshots(&find_cluster(&app, &id)?, &node, &kind, vmid).await
}

#[tauri::command]
pub async fn proxmox_snapshot_create(
    app: AppHandle, id: String, node: String, kind: String, vmid: u32, name: String,
    description: Option<String>, vmstate: Option<bool>,
) -> Result<String, String> {
    let c = find_cluster(&app, &id)?;
    snapshot_create(&c, &node, &kind, vmid, &name, description.as_deref().unwrap_or(""), vmstate.unwrap_or(false)).await
}

#[tauri::command]
pub async fn proxmox_snapshot_rollback(
    app: AppHandle, id: String, node: String, kind: String, vmid: u32, name: String,
) -> Result<String, String> {
    snapshot_rollback(&find_cluster(&app, &id)?, &node, &kind, vmid, &name).await
}

#[tauri::command]
pub async fn proxmox_snapshot_delete(
    app: AppHandle, id: String, node: String, kind: String, vmid: u32, name: String,
) -> Result<String, String> {
    snapshot_delete(&find_cluster(&app, &id)?, &node, &kind, vmid, &name).await
}

#[tauri::command]
pub async fn proxmox_backup(app: AppHandle, id: String, node: String, vmid: u32) -> Result<String, String> {
    backup(&find_cluster(&app, &id)?, &node, vmid).await
}

#[tauri::command]
pub async fn proxmox_tasks(app: AppHandle, id: String) -> Result<Vec<TaskOut>, String> {
    tasks(&find_cluster(&app, &id)?).await
}

#[tauri::command]
pub async fn proxmox_task_status(app: AppHandle, id: String, node: String, upid: String) -> Result<TaskStatus, String> {
    task_status(&find_cluster(&app, &id)?, &node, &upid).await
}

// ---------- MCP ----------

pub fn mcp_tools() -> Vec<Value> {
    let cluster = json!({"type":"string","description":"Cluster name or id (optional when only one is saved)"});
    let vmid = json!({"type":"integer","description":"VM/CT id"});
    vec![
        json!({"name":"proxmox_list","description":"List saved Proxmox VE clusters with nodes and guests (VMs and LXC containers) summary.",
            "inputSchema":{"type":"object","properties":{"cluster":cluster}}}),
        json!({"name":"proxmox_guest_action","description":"Power action on a VM/LXC guest. Returns the task UPID.",
            "inputSchema":{"type":"object","properties":{"cluster":cluster,"vmid":vmid,
                "action":{"type":"string","enum":["start","shutdown","stop","reboot","suspend","resume"]}},"required":["vmid","action"]}}),
        json!({"name":"proxmox_snapshot","description":"Manage snapshots of a guest: list, create, rollback, delete.",
            "inputSchema":{"type":"object","properties":{"cluster":cluster,"vmid":vmid,
                "action":{"type":"string","enum":["list","create","rollback","delete"]},
                "name":{"type":"string","description":"Snapshot name (not for list)"},
                "description":{"type":"string"},"vmstate":{"type":"boolean","description":"Include RAM (qemu only, create)"}},
                "required":["vmid","action"]}}),
        json!({"name":"proxmox_backup","description":"Run a vzdump backup (snapshot mode) of a guest to the first active backup storage of its node.",
            "inputSchema":{"type":"object","properties":{"cluster":cluster,"vmid":vmid},"required":["vmid"]}}),
        json!({"name":"proxmox_tasks","description":"Recent cluster tasks (last 15) with status.",
            "inputSchema":{"type":"object","properties":{"cluster":cluster}}}),
    ]
}

fn pick_cluster(app: &AppHandle, args: &Value) -> Result<Cluster, String> {
    let list = load(app);
    match args.get("cluster").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        Some(q) => list
            .into_iter()
            .find(|c| c.id == q || c.name.eq_ignore_ascii_case(q))
            .ok_or_else(|| crate::t!("Cluster \"{q}\" not found", "Nie znaleziono klastra „{q}”")),
        None if list.len() == 1 => Ok(list.into_iter().next().unwrap()),
        None if list.is_empty() => Err(crate::i18n::tr("No saved Proxmox clusters", "Brak zapisanych klastrów Proxmox").into()),
        None => Err(crate::i18n::tr("Provide the cluster parameter (several clusters are saved)", "Podaj parametr cluster (zapisano kilka klastrów)").into()),
    }
}

fn pretty<T: Serialize>(v: &T) -> Result<String, String> {
    serde_json::to_string_pretty(v).map_err(|e| e.to_string())
}

async fn locate(c: &Cluster, args: &Value) -> Result<Guest, String> {
    let vmid = args.get("vmid").and_then(Value::as_u64).ok_or(crate::i18n::tr("Missing vmid", "Brak vmid"))? as u32;
    overview(c).await?.guests.into_iter().find(|g| g.vmid == vmid).ok_or_else(|| crate::t!("Guest {vmid} not found", "Nie znaleziono gościa {vmid}"))
}

pub async fn mcp_call(app: &AppHandle, name: &str, args: &Value) -> Option<Result<String, String>> {
    if !name.starts_with("proxmox_") {
        return None;
    }
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Some(match name {
        "proxmox_list" => async {
            let clusters: Vec<Cluster> = if args.get("cluster").is_some() {
                vec![pick_cluster(app, args)?]
            } else {
                load(app)
            };
            let mut out = vec![];
            for c in clusters {
                out.push(match overview(&c).await {
                    Ok(o) => json!({"cluster": c.name, "id": c.id, "nodes": o.nodes, "guests": o.guests}),
                    Err(e) => json!({"cluster": c.name, "id": c.id, "error": e}),
                });
            }
            pretty(&out)
        }
        .await,
        "proxmox_guest_action" => async {
            let c = pick_cluster(app, args)?;
            let g = locate(&c, args).await?;
            let upid = guest_action(&c, &g.node, &g.kind, g.vmid, &s("action")).await?;
            Ok(format!("OK, UPID: {upid}"))
        }
        .await,
        "proxmox_snapshot" => async {
            let c = pick_cluster(app, args)?;
            let g = locate(&c, args).await?;
            let snap = s("name");
            match s("action").as_str() {
                "list" => pretty(&snapshots(&c, &g.node, &g.kind, g.vmid).await?),
                "create" => {
                    let vmstate = args.get("vmstate").and_then(Value::as_bool).unwrap_or(false);
                    snapshot_create(&c, &g.node, &g.kind, g.vmid, &snap, &s("description"), vmstate).await.map(|u| format!("OK, UPID: {u}"))
                }
                "rollback" => snapshot_rollback(&c, &g.node, &g.kind, g.vmid, &snap).await.map(|u| format!("OK, UPID: {u}")),
                "delete" => snapshot_delete(&c, &g.node, &g.kind, g.vmid, &snap).await.map(|u| format!("OK, UPID: {u}")),
                _ => Err("action: list|create|rollback|delete".into()),
            }
        }
        .await,
        "proxmox_backup" => async {
            let c = pick_cluster(app, args)?;
            let g = locate(&c, args).await?;
            backup(&c, &g.node, g.vmid).await.map(|u| format!("OK, UPID: {u}"))
        }
        .await,
        "proxmox_tasks" => async {
            let c = pick_cluster(app, args)?;
            pretty(&tasks(&c).await?)
        }
        .await,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cluster_resources() {
        let data = json!([
            {"id":"qemu/101","type":"qemu","vmid":101,"name":"web","node":"pve1","status":"running","cpu":0.0123,"maxcpu":4,
             "mem":1073741824u64,"maxmem":4294967296u64,"disk":0,"maxdisk":34359738368u64,"uptime":3600,"tags":"prod;web","template":0},
            {"id":"lxc/200","type":"lxc","vmid":200,"name":"dns","node":"pve1","status":"stopped","maxcpu":1,"maxmem":536870912u64},
            {"id":"qemu/9000","type":"qemu","vmid":9000,"name":"tpl","node":"pve2","status":"stopped","template":1},
            {"id":"node/pve1","type":"node","node":"pve1"}
        ]);
        let g = parse_guests(&data);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].vmid, 101);
        assert_eq!(g[0].tags, vec!["prod", "web"]);
        assert_eq!(g[0].maxcpu, 4.0);
        assert_eq!(g[1].kind, "lxc");
        assert!(g[1].tags.is_empty());
        let out = serde_json::to_value(&g[0]).unwrap();
        assert_eq!(out["type"], "qemu");
    }

    #[test]
    fn parses_tasks_and_snapshots() {
        let t = parse_tasks(&json!([
            {"upid":"UPID:pve1:1:2:3:qmstart:101:root@pam!openterm:","node":"pve1","type":"qmstart","id":"101","user":"root@pam!openterm","starttime":10},
            {"upid":"UPID:pve1:1:2:4:vzdump:101:root@pam:","node":"pve1","type":"vzdump","id":"101","user":"root@pam","starttime":20,"endtime":30,"status":"OK"},
            {"upid":"UPID:pve1:1:2:5:qmstop:102:root@pam:","node":"pve1","type":"qmstop","id":"102","user":"root@pam","starttime":5,"endtime":6,"status":"command failed"}
        ]));
        assert_eq!(t[0].task.starttime, 20);
        assert!(t[0].ok && !t[0].running);
        assert!(t[1].running);
        assert!(!t[2].ok && !t[2].running);
        let s = parse_snapshots(&json!([{"name":"before","snaptime":100,"description":"x"},{"name":"current","parent":"before"}]));
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn encodes_form_and_checks_args() {
        assert_eq!(pct("a b&c"), "a%20b%26c");
        assert!(check_snap("snap-1").is_ok());
        assert!(check_snap("1bad").is_err());
        assert!(check_node("pve/../x").is_err());
    }
}
