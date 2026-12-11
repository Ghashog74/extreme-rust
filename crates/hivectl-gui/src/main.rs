#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Hivectl desktop application: Tauri shell around `hivectl::ops`.
//!
//! All state lives in a workspace folder (`inventory.yaml`, `config/`,
//! `backups/`), the same layout the CLI uses, so both tools can be mixed.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hive_core::channels::{Assignment, ChannelPlanOptions};
use hive_core::diff::DiffOptions;
use hive_core::executor::{ApplyOptions, ApplyReport};
use hive_core::inventory::{ConnectionSettings, DeviceEntry, GroupDef};
use hive_core::layers::Layers;
use hive_core::plan::Plan;
use hive_core::secret::{SecretRef, SecretResolver};
use hive_core::{ChannelWidth, DeviceConfig, DeviceInfo, DeviceState};
use hivectl::app::App;
use hivectl::monitor::{self, Monitor, Sample};
use hivectl::{discover, ops, secrets};
use serde::{Deserialize, Serialize};
use tauri::{Manager, State};
use tokio::sync::Mutex;

type R<T> = Result<T, String>;

fn e(err: impl Into<anyhow::Error>) -> String {
    format!("{:#}", err.into())
}

struct Inner {
    workspace: PathBuf,
    settings_file: PathBuf,
    monitor: Option<Monitor>,
    interval: u64,
    plans: HashMap<u64, Vec<ops::Planned>>,
    next_plan: u64,
}

struct Gui(Mutex<Inner>);

fn load_app(ws: &Path) -> anyhow::Result<App> {
    App::load(ws.join("inventory.yaml"), ws.join("config"))
}

impl Inner {
    fn ensure_monitor(&mut self) -> anyhow::Result<()> {
        if self.monitor.is_none() {
            let app = Arc::new(load_app(&self.workspace)?);
            let devices = app.inventory.devices.clone();
            self.monitor = Some(monitor::spawn(app, devices, Duration::from_secs(self.interval)));
        }
        Ok(())
    }
}

/// Clone the workspace path without holding the lock during slow work.
async fn workspace(state: &State<'_, Gui>) -> PathBuf {
    state.0.lock().await.workspace.clone()
}

async fn restart_monitor(state: &State<'_, Gui>) {
    state.0.lock().await.monitor = None;
}

// ---------------------------------------------------------------------------
// Workspace
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct WorkspaceView {
    dir: String,
    has_inventory: bool,
    devices: usize,
    drivers: Vec<&'static str>,
}

#[tauri::command]
async fn workspace_get(state: State<'_, Gui>) -> R<WorkspaceView> {
    let ws = workspace(&state).await;
    let app = load_app(&ws).map_err(e)?;
    Ok(WorkspaceView {
        dir: ws.display().to_string(),
        has_inventory: ws.join("inventory.yaml").exists(),
        devices: app.inventory.devices.len(),
        drivers: app.registry.ids(),
    })
}

#[tauri::command]
async fn workspace_set(state: State<'_, Gui>, dir: String) -> R<()> {
    let path = PathBuf::from(dir.trim());
    if !path.is_dir() {
        return Err(format!("{} is not a folder", path.display()));
    }
    let mut g = state.0.lock().await;
    std::fs::write(&g.settings_file, serde_json::json!({ "workspace": path }).to_string()).map_err(e)?;
    g.workspace = path;
    g.monitor = None;
    g.plans.clear();
    Ok(())
}

// ---------------------------------------------------------------------------
// Dashboard
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct DeviceView {
    name: String,
    address: String,
    model: Option<String>,
    firmware: Option<String>,
    tags: BTreeMap<String, String>,
    status: &'static str,
    error: Option<String>,
    metrics: Option<hive_core::driver::Metrics>,
    series: Vec<Sample>,
}

#[derive(Serialize)]
struct AlertView {
    device: String,
    kind: &'static str,
    text: String,
}

#[derive(Serialize)]
struct DashboardView {
    updated: Option<String>,
    interval: u64,
    devices: Vec<DeviceView>,
    alerts: Vec<AlertView>,
}

#[tauri::command]
async fn dashboard(state: State<'_, Gui>) -> R<DashboardView> {
    let mut g = state.0.lock().await;
    g.ensure_monitor().map_err(e)?;
    let app = load_app(&g.workspace).map_err(e)?;
    let mon = g.monitor.as_ref().expect("monitor started");
    let st = mon.shared.read().map_err(|_| "monitor lock poisoned".to_string())?;
    let devices = app
        .inventory
        .devices
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let snap = st.snapshots.get(i).and_then(|s| s.as_ref()).filter(|s| s.device == d.name);
            let (status, error, metrics) = match snap.map(|s| &s.metrics) {
                None => ("waiting", None, None),
                Some(Ok(m)) => ("up", None, Some(m.clone())),
                Some(Err(err)) => ("down", Some(err.clone()), None),
            };
            DeviceView {
                name: d.name.clone(),
                address: d.address.to_string(),
                model: d.detected.as_ref().map(|i| i.model.clone()),
                firmware: d.detected.as_ref().map(|i| i.firmware.clone()),
                tags: d.tags.clone(),
                status,
                error,
                metrics,
                series: st.series.get(&d.name).map(|s| s.iter().cloned().collect()).unwrap_or_default(),
            }
        })
        .collect();
    Ok(DashboardView {
        updated: st.updated.map(|t| t.format("%H:%M:%S").to_string()),
        interval: g.interval,
        devices,
        alerts: st
            .alerts
            .iter()
            .map(|a| AlertView { device: a.device.clone(), kind: a.kind_name(), text: a.to_string() })
            .collect(),
    })
}

#[tauri::command]
async fn monitor_restart(state: State<'_, Gui>, interval: Option<u64>) -> R<()> {
    let mut g = state.0.lock().await;
    if let Some(i) = interval {
        g.interval = i.clamp(3, 3600);
    }
    g.monitor = None;
    Ok(())
}

// ---------------------------------------------------------------------------
// Inventory
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct DeviceRow {
    entry: DeviceEntry,
    groups: Vec<String>,
}

#[derive(Serialize)]
struct InventoryView {
    devices: Vec<DeviceRow>,
    groups: BTreeMap<String, GroupDef>,
}

#[tauri::command]
async fn inventory_get(state: State<'_, Gui>) -> R<InventoryView> {
    let app = load_app(&workspace(&state).await).map_err(e)?;
    let devices = app
        .inventory
        .devices
        .iter()
        .map(|d| DeviceRow { entry: d.clone(), groups: app.inventory.groups_of(d) })
        .collect();
    Ok(InventoryView { devices, groups: app.inventory.groups.clone() })
}

#[derive(Deserialize)]
struct NewDevice {
    address: String,
    name: Option<String>,
    driver: Option<String>,
    #[serde(default)]
    tags: BTreeMap<String, String>,
    #[serde(default)]
    groups: Vec<String>,
}

impl NewDevice {
    fn entry(self) -> R<(DeviceEntry, bool)> {
        let address = self.address.trim().parse().map_err(|_| format!("invalid address `{}`", self.address))?;
        let name = self.name.filter(|n| !n.trim().is_empty());
        let keep = name.is_some();
        Ok((
            DeviceEntry {
                name: name.unwrap_or_else(|| self.address.trim().to_string()),
                address,
                driver: self.driver.filter(|d| !d.is_empty()),
                groups: self.groups,
                tags: self.tags,
                connection: ConnectionSettings::default(),
                host_key: None,
                detected: None,
            },
            keep,
        ))
    }
}

#[tauri::command]
async fn device_add(state: State<'_, Gui>, device: NewDevice) -> R<DeviceEntry> {
    let (entry, keep) = device.entry()?;
    let mut app = load_app(&workspace(&state).await).map_err(e)?;
    let added = ops::add_device(&mut app, entry, keep).await.map_err(e)?;
    restart_monitor(&state).await;
    Ok(added)
}

#[tauri::command]
async fn device_update(state: State<'_, Gui>, name: String, tags: BTreeMap<String, String>, groups: Vec<String>) -> R<()> {
    let mut app = load_app(&workspace(&state).await).map_err(e)?;
    let d = app.inventory.get_mut(&name).ok_or_else(|| format!("no device `{name}`"))?;
    d.tags = tags;
    d.groups = groups;
    app.save().map_err(e)?;
    Ok(())
}

#[tauri::command]
async fn device_remove(state: State<'_, Gui>, name: String) -> R<()> {
    let mut app = load_app(&workspace(&state).await).map_err(e)?;
    app.inventory.remove(&name).map_err(e)?;
    app.save().map_err(e)?;
    restart_monitor(&state).await;
    Ok(())
}

#[tauri::command]
async fn device_state(state: State<'_, Gui>, name: String) -> R<DeviceState> {
    let app = load_app(&workspace(&state).await).map_err(e)?;
    ops::read_state(&app, &name).await.map_err(e)
}

#[tauri::command]
async fn group_save(state: State<'_, Gui>, name: String, group: GroupDef) -> R<()> {
    let mut app = load_app(&workspace(&state).await).map_err(e)?;
    if name.trim().is_empty() {
        return Err("group name is empty".into());
    }
    app.inventory.groups.insert(name.trim().to_string(), group);
    app.save().map_err(e)
}

#[tauri::command]
async fn group_remove(state: State<'_, Gui>, name: String) -> R<()> {
    let mut app = load_app(&workspace(&state).await).map_err(e)?;
    app.inventory.groups.remove(&name);
    app.save().map_err(e)
}

// ---------------------------------------------------------------------------
// Configuration layers
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct ConfigFile {
    layer: &'static str,
    name: String,
    exists: bool,
}

fn layer_path(ws: &Path, layer: &str, name: &str) -> R<PathBuf> {
    let ok = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && !name.contains("..");
    let dir = ws.join("config");
    match layer {
        "global" => Ok(dir.join("global.yaml")),
        "group" if ok => Ok(dir.join("groups").join(format!("{name}.yaml"))),
        "device" if ok => Ok(dir.join("devices").join(format!("{name}.yaml"))),
        _ => Err(format!("invalid layer `{layer}/{name}`")),
    }
}

#[tauri::command]
async fn config_list(state: State<'_, Gui>) -> R<Vec<ConfigFile>> {
    let ws = workspace(&state).await;
    let app = load_app(&ws).map_err(e)?;
    let mut out = vec![ConfigFile { layer: "global", name: "global".into(), exists: ws.join("config/global.yaml").exists() }];
    let mut groups: BTreeSet<String> = app.inventory.groups.keys().cloned().collect();
    let mut devices: BTreeSet<String> = app.inventory.devices.iter().map(|d| d.name.clone()).collect();
    for (sub, set) in [("groups", &mut groups), ("devices", &mut devices)] {
        if let Ok(rd) = std::fs::read_dir(ws.join("config").join(sub)) {
            for f in rd.flatten() {
                let p = f.path();
                if p.extension().is_some_and(|x| x == "yaml")
                    && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
                {
                    set.insert(stem.to_string());
                }
            }
        }
    }
    for g in groups {
        let exists = layer_path(&ws, "group", &g)?.exists();
        out.push(ConfigFile { layer: "group", name: g, exists });
    }
    for d in devices {
        let exists = layer_path(&ws, "device", &d)?.exists();
        out.push(ConfigFile { layer: "device", name: d, exists });
    }
    Ok(out)
}

#[tauri::command]
async fn config_read(state: State<'_, Gui>, layer: String, name: String) -> R<String> {
    let p = layer_path(&workspace(&state).await, &layer, &name)?;
    Ok(std::fs::read_to_string(p).unwrap_or_default())
}

/// Validate then write one layer file. Returns the devices whose merged config
/// is invalid after the change (empty = all good).
#[tauri::command]
async fn config_write(state: State<'_, Gui>, layer: String, name: String, text: String) -> R<Vec<String>> {
    if !text.trim().is_empty() {
        serde_yaml::from_str::<DeviceConfig>(&text).map_err(|err| format!("invalid configuration: {err}"))?;
    }
    let ws = workspace(&state).await;
    let p = layer_path(&ws, &layer, &name)?;
    std::fs::create_dir_all(p.parent().expect("has parent")).map_err(e)?;
    std::fs::write(&p, text).map_err(e)?;
    let app = load_app(&ws).map_err(e)?;
    let layers = Layers::load(&app.config_dir).map_err(e)?;
    Ok(app
        .inventory
        .devices
        .iter()
        .filter_map(|d| layers.resolve(&d.name, &app.inventory.groups_of(d)).err().map(|err| format!("{}: {err}", d.name)))
        .collect())
}

/// Merged desired config of a device, as YAML (secrets stay as references).
#[tauri::command]
async fn config_effective(state: State<'_, Gui>, device: String) -> R<String> {
    let app = load_app(&workspace(&state).await).map_err(e)?;
    let d = app.device(&device).map_err(e)?;
    let layers = Layers::load(&app.config_dir).map_err(e)?;
    let c = layers.resolve(&d.name, &app.inventory.groups_of(&d)).map_err(e)?;
    serde_yaml::to_string(&c).map_err(e)
}

// ---------------------------------------------------------------------------
// Plan / apply
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct PlanResult {
    device: String,
    error: Option<String>,
    plan: Option<Plan>,
}

#[derive(Serialize)]
struct PlanRun {
    token: u64,
    results: Vec<PlanResult>,
}

#[tauri::command]
async fn plan_run(state: State<'_, Gui>, target: String, force_secrets: bool) -> R<PlanRun> {
    let app = Arc::new(load_app(&workspace(&state).await).map_err(e)?);
    let runs = ops::plan_targets(&app, &target, &DiffOptions { force_secrets }).await.map_err(e)?;
    let mut ready = Vec::new();
    let mut results = Vec::new();
    for (device, r) in runs {
        match r {
            Ok(p) => {
                results.push(PlanResult { device, error: None, plan: Some(p.plan.clone()) });
                ready.push(p);
            }
            Err(err) => results.push(PlanResult { device, error: Some(format!("{err:#}")), plan: None }),
        }
    }
    let mut g = state.0.lock().await;
    g.next_plan += 1;
    let token = g.next_plan;
    g.plans.insert(token, ready);
    Ok(PlanRun { token, results })
}

#[derive(Serialize)]
struct ApplyResult {
    device: String,
    success: bool,
    report: ApplyReport,
}

#[derive(Deserialize)]
struct ApplyRequest {
    token: u64,
    no_commit: bool,
    parallel: usize,
    allow_unsupported: bool,
    force_secrets: bool,
}

#[tauri::command]
async fn plan_apply(state: State<'_, Gui>, request: ApplyRequest) -> R<Vec<ApplyResult>> {
    let ready = state.0.lock().await.plans.remove(&request.token).ok_or("this plan has expired, compute it again")?;
    if !request.allow_unsupported
        && let Some(p) = ready.iter().find(|p| !p.plan.unsupported.is_empty())
    {
        return Err(format!("{}: some settings are unsupported on this device", p.dev.name));
    }
    let ready: Vec<ops::Planned> = ready.into_iter().filter(|p| !p.plan.is_empty()).collect();
    let opts = ApplyOptions {
        commit: !request.no_commit,
        diff: DiffOptions { force_secrets: request.force_secrets },
        ..Default::default()
    };
    let results = ops::apply_planned(ready, &opts, request.parallel).await;
    let ws = workspace(&state).await;
    let mut app = load_app(&ws).map_err(e)?;
    ops::record_addresses(&mut app.inventory, &results);
    app.save().map_err(e)?;
    restart_monitor(&state).await;
    Ok(results
        .into_iter()
        .map(|(d, report)| ApplyResult { device: d.name, success: report.is_success(), report })
        .collect())
}

#[tauri::command]
async fn plan_discard(state: State<'_, Gui>, token: u64) -> R<()> {
    state.0.lock().await.plans.remove(&token);
    Ok(())
}

// ---------------------------------------------------------------------------
// Channels, backups, discovery, adoption, console
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ChannelRequest {
    target: String,
    dfs: bool,
    weather_radar: bool,
    width: u16,
}

impl ChannelRequest {
    fn opts(&self) -> R<ChannelPlanOptions> {
        Ok(ChannelPlanOptions {
            allow_dfs: self.dfs,
            avoid_weather_radar: !self.weather_radar,
            width_5ghz: ChannelWidth::try_from(self.width)?,
        })
    }
}

#[tauri::command]
async fn channels_plan(state: State<'_, Gui>, request: ChannelRequest) -> R<Vec<Assignment>> {
    let app = load_app(&workspace(&state).await).map_err(e)?;
    ops::channel_plan(&app, &request.target, &request.opts()?).map_err(e)
}

#[tauri::command]
async fn channels_write(state: State<'_, Gui>, request: ChannelRequest) -> R<Vec<String>> {
    let app = load_app(&workspace(&state).await).map_err(e)?;
    let plan = ops::channel_plan(&app, &request.target, &request.opts()?).map_err(e)?;
    Ok(ops::write_channel_plan(&app.config_dir, &plan).map_err(e)?.iter().map(|p| p.display().to_string()).collect())
}

#[derive(Serialize)]
struct BackupFile {
    path: String,
    name: String,
}

#[tauri::command]
async fn backups_list(state: State<'_, Gui>) -> R<BTreeMap<String, Vec<BackupFile>>> {
    let ws = workspace(&state).await;
    let app = load_app(&ws).map_err(e)?;
    let mut names: BTreeSet<String> = app.inventory.devices.iter().map(|d| d.name.clone()).collect();
    if let Ok(rd) = std::fs::read_dir(ws.join("backups")) {
        names.extend(rd.flatten().filter(|f| f.path().is_dir()).filter_map(|f| f.file_name().to_str().map(String::from)));
    }
    let mut out = BTreeMap::new();
    for n in names {
        let files = ops::list_backups(&ws.join("backups"), &n).map_err(e)?;
        out.insert(
            n,
            files
                .iter()
                .rev()
                .map(|p| BackupFile {
                    path: p.display().to_string(),
                    name: p.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string(),
                })
                .collect(),
        );
    }
    Ok(out)
}

#[derive(Serialize)]
struct DeviceOutcome {
    device: String,
    ok: bool,
    output: String,
}

#[tauri::command]
async fn backup_save(state: State<'_, Gui>, target: String) -> R<Vec<DeviceOutcome>> {
    let ws = workspace(&state).await;
    let app = load_app(&ws).map_err(e)?;
    let mut out = Vec::new();
    for d in app.select(&target).map_err(e)? {
        let r = ops::backup_device(&app, &d, &ws.join("backups")).await;
        out.push(match r {
            Ok(p) => DeviceOutcome { device: d.name, ok: true, output: p.display().to_string() },
            Err(err) => DeviceOutcome { device: d.name, ok: false, output: format!("{err:#}") },
        });
    }
    Ok(out)
}

/// Only files inside `<workspace>/backups` can be read.
fn backup_path(ws: &Path, p: &str) -> R<PathBuf> {
    let root = ws.join("backups").canonicalize().map_err(e)?;
    let path = PathBuf::from(p).canonicalize().map_err(e)?;
    if path.starts_with(&root) { Ok(path) } else { Err("not a backup file".into()) }
}

#[tauri::command]
async fn backup_read(state: State<'_, Gui>, path: String) -> R<String> {
    let p = backup_path(&workspace(&state).await, &path)?;
    std::fs::read_to_string(p).map_err(e)
}

#[tauri::command]
async fn backup_diff(state: State<'_, Gui>, old: String, new: String) -> R<String> {
    let ws = workspace(&state).await;
    ops::diff_files(&backup_path(&ws, &old)?, &backup_path(&ws, &new)?).map_err(e)
}

#[derive(Serialize)]
struct FoundView {
    ip: String,
    mac: Option<String>,
    vendor_driver: Option<&'static str>,
    in_inventory: Option<String>,
    factory: Option<&'static str>,
}

#[tauri::command]
async fn discover_run(state: State<'_, Gui>, subnet: String, try_factory: bool) -> R<Vec<FoundView>> {
    let net: ipnet::Ipv4Net = subnet.trim().parse().map_err(|_| format!("invalid subnet `{subnet}`"))?;
    if net.prefix_len() < 20 {
        return Err("subnet too large (at most /20)".into());
    }
    let app = load_app(&workspace(&state).await).map_err(e)?;
    Ok(discover::discover(&app, net, try_factory)
        .await
        .map_err(e)?
        .into_iter()
        .map(|f| FoundView {
            ip: f.ip.to_string(),
            mac: f.mac.map(|m| m.to_string()),
            vendor_driver: f.vendor_driver,
            in_inventory: f.in_inventory,
            factory: f.factory,
        })
        .collect())
}

#[tauri::command]
async fn adopt_run(state: State<'_, Gui>, device: NewDevice, force: bool) -> R<DeviceInfo> {
    let (entry, _) = device.entry()?;
    let mut app = load_app(&workspace(&state).await).map_err(e)?;
    let info = ops::adopt(&mut app, entry, force).await.map_err(e)?;
    restart_monitor(&state).await;
    Ok(info)
}

#[tauri::command]
async fn exec_run(state: State<'_, Gui>, target: String, command: String) -> R<Vec<DeviceOutcome>> {
    let app = Arc::new(load_app(&workspace(&state).await).map_err(e)?);
    Ok(ops::exec(&app, &target, &command, 8)
        .await
        .map_err(e)?
        .into_iter()
        .map(|(device, r)| match r {
            Ok(output) => DeviceOutcome { device, ok: true, output },
            Err(err) => DeviceOutcome { device, ok: false, output: format!("{err:#}") },
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Secrets
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct SecretStatus {
    reference: String,
    kind: &'static str,
    name: String,
    used_by: Vec<String>,
    present: bool,
}

/// Every `{ env: … }` / `{ keyring: … }` in a YAML document.
fn collect_refs(v: &serde_yaml::Value, out: &mut Vec<SecretRef>) {
    match v {
        serde_yaml::Value::Mapping(m) => {
            if m.len() == 1
                && let Ok(r) = serde_yaml::from_value::<SecretRef>(v.clone())
            {
                out.push(r);
                return;
            }
            for (_, x) in m {
                collect_refs(x, out);
            }
        }
        serde_yaml::Value::Sequence(s) => s.iter().for_each(|x| collect_refs(x, out)),
        _ => {}
    }
}

#[tauri::command]
async fn secrets_status(state: State<'_, Gui>) -> R<Vec<SecretStatus>> {
    let ws = workspace(&state).await;
    let app = load_app(&ws).map_err(e)?;
    let mut uses: BTreeMap<SecretRef, BTreeSet<String>> = BTreeMap::new();
    let admin = app.inventory.defaults.password.clone().unwrap_or_else(|| SecretRef::Keyring("admin".into()));
    uses.entry(admin).or_default().insert("SSH login".into());
    for d in &app.inventory.devices {
        if let Some(p) = &d.connection.password {
            uses.entry(p.clone()).or_default().insert(format!("SSH {}", d.name));
        }
    }
    let layers = Layers::load(&app.config_dir).map_err(e)?;
    let docs = layers
        .global
        .iter()
        .map(|v| ("global".to_string(), v))
        .chain(layers.groups.iter().map(|(n, v)| (format!("group {n}"), v)))
        .chain(layers.devices.iter().map(|(n, v)| (format!("device {n}"), v)));
    for (origin, v) in docs {
        let mut refs = Vec::new();
        collect_refs(v, &mut refs);
        for r in refs {
            uses.entry(r).or_default().insert(origin.clone());
        }
    }
    Ok(uses
        .into_iter()
        .map(|(r, by)| {
            let present = secrets::CliResolver.resolve(&r).is_ok();
            let (kind, name) = match &r {
                SecretRef::Env(v) => ("env", v.clone()),
                SecretRef::Keyring(k) => ("keyring", k.clone()),
            };
            SecretStatus { reference: r.to_string(), kind, name, used_by: by.into_iter().collect(), present }
        })
        .collect())
}

#[tauri::command]
async fn secret_set(name: String, value: String) -> R<()> {
    if value.is_empty() {
        return Err("empty value".into());
    }
    secrets::store(&name, &value).map_err(e)
}

// ---------------------------------------------------------------------------

fn initial_workspace(app: &tauri::App) -> (PathBuf, PathBuf) {
    let config_dir = app.path().app_config_dir().unwrap_or_else(|_| PathBuf::from("."));
    let _ = std::fs::create_dir_all(&config_dir);
    let settings = config_dir.join("settings.json");
    let saved = std::fs::read_to_string(&settings)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("workspace").and_then(|w| w.as_str()).map(PathBuf::from))
        .filter(|p| p.is_dir());
    let ws = std::env::var_os("HIVECTL_HOME")
        .map(PathBuf::from)
        .or(saved)
        .or_else(|| std::env::current_dir().ok().filter(|d| d.join("inventory.yaml").exists()))
        .unwrap_or_else(|| {
            let d = app.path().document_dir().unwrap_or_else(|_| PathBuf::from(".")).join("hivectl");
            let _ = std::fs::create_dir_all(&d);
            d
        });
    (ws, settings)
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let (workspace, settings_file) = initial_workspace(app);
            app.manage(Gui(Mutex::new(Inner {
                workspace,
                settings_file,
                monitor: None,
                interval: 10,
                plans: HashMap::new(),
                next_plan: 0,
            })));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            workspace_get,
            workspace_set,
            dashboard,
            monitor_restart,
            inventory_get,
            device_add,
            device_update,
            device_remove,
            device_state,
            group_save,
            group_remove,
            config_list,
            config_read,
            config_write,
            config_effective,
            plan_run,
            plan_apply,
            plan_discard,
            channels_plan,
            channels_write,
            backups_list,
            backup_save,
            backup_read,
            backup_diff,
            discover_run,
            adopt_run,
            exec_run,
            secrets_status,
            secret_set,
        ])
        .run(tauri::generate_context!())
        .expect("error while running hivectl-gui");
}
