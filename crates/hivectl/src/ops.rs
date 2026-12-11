//! Operations shared by the CLI and the GUI. They return data; printing is
//! the caller's job.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use hive_core::channels::{ApInput, Assignment, ChannelPlanOptions, plan_channels};
use hive_core::diff::DiffOptions;
use hive_core::executor::{ApplyOptions, ApplyReport, Outcome, execute};
use hive_core::inventory::{ConnectionSettings, DeviceEntry, Inventory};
use hive_core::plan::{Plan, build_plan};
use hive_core::{DeviceConfig, DeviceInfo, DeviceState, Session};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::app::{App, Opened, close};

/// Connect, detect and add a device. `entry.name` is replaced by the device
/// hostname when `keep_name` is false.
pub async fn add_device(app: &mut App, mut entry: DeviceEntry, keep_name: bool) -> Result<DeviceEntry> {
    if keep_name && app.inventory.get(&entry.name).is_some() {
        bail!("`{}` is already in the inventory", entry.name);
    }
    let mut o = app.open(&entry).await?;
    entry.host_key = Some(o.session.host_key().to_string());
    if !keep_name && let Some(h) = &o.info.hostname {
        entry.name = h.clone();
    }
    entry.detected = Some(o.info.clone());
    close(&mut o.session).await;
    app.inventory.add(entry.clone())?;
    app.save()?;
    Ok(entry)
}

pub async fn read_state(app: &App, name: &str) -> Result<DeviceState> {
    let dev = app.device(name)?;
    let mut o = app.open(&dev).await?;
    let state = o.driver.read_state(&mut o.session, &o.info).await;
    close(&mut o.session).await;
    Ok(state?)
}

/// First part of an adoption: log in with factory credentials, replace the
/// admin password (checked by a second login before saving) and add the
/// device to the inventory. The caller then plans and applies its config.
pub async fn adopt(app: &mut App, entry: DeviceEntry, force: bool) -> Result<DeviceInfo> {
    if app.inventory.get(&entry.name).is_some() {
        bail!("`{}` is already in the inventory", entry.name);
    }
    let address = entry.address;
    let candidates: Vec<Arc<dyn hive_core::Driver>> = match &entry.driver {
        Some(id) => vec![app.registry.get(id).ok_or_else(|| anyhow!("driver `{id}` not compiled in"))?],
        None => app.registry.drivers().to_vec(),
    };
    let mut opened = None;
    for d in candidates {
        let Some(f) = d.factory_defaults() else { continue };
        let mut o = hive_transport::ConnectOptions::new(f.username, hive_core::secret::Secret::new(f.password));
        o.cli = d.cli_profile();
        if let Ok(mut s) = hive_transport::SshSession::connect(address, o).await {
            if let Some(info) = d.detect(&mut s).await? {
                opened = Some((d, s, info));
                break;
            }
            close(&mut s).await;
        }
    }
    let (driver, mut session, info) =
        opened.ok_or_else(|| anyhow!("{address}: factory credentials of the compiled-in drivers do not work"))?;
    if !info.factory_default && !force {
        bail!("{address} ({} {}) does not look factory-fresh", info.vendor, info.model);
    }

    let entry = DeviceEntry {
        connection: ConnectionSettings::default(),
        host_key: Some(session.host_key().to_string()),
        detected: Some(info.clone()),
        ..entry
    };
    let opts = app.connect_options(&entry)?;
    driver.set_admin_password(&mut session, &opts.username, &opts.password).await?;
    let mut check = hive_transport::SshSession::connect(address, opts).await.map_err(|e| {
        anyhow!("new admin password does not work ({e}); nothing saved, reboot the device to get the factory password back")
    })?;
    driver.commit(&mut check).await?;
    close(&mut check).await;
    close(&mut session).await;

    app.inventory.add(entry)?;
    app.save()?;
    Ok(info)
}

// ---------------------------------------------------------------------------
// plan / apply
// ---------------------------------------------------------------------------

/// A computed plan with its open session, ready to be applied.
pub struct Planned {
    pub dev: DeviceEntry,
    pub opened: Opened,
    pub desired: DeviceConfig,
    pub plan: Plan,
}

pub async fn plan_one(app: Arc<App>, dev: DeviceEntry, opts: DiffOptions) -> Result<Planned> {
    let desired = app.desired(&dev)?;
    let mut opened = app.open(&dev).await?;
    let current = opened.driver.read_state(&mut opened.session, &opened.info).await?;
    let caps = opened.driver.capabilities(&opened.info);
    let plan = build_plan(&dev.name, opened.driver.as_ref(), &desired, &current, &caps, &opts)?;
    Ok(Planned { dev, opened, desired, plan })
}

/// Plan every device matching `target` in parallel (read-only), in inventory order.
pub async fn plan_targets(app: &Arc<App>, target: &str, opts: &DiffOptions) -> Result<Vec<(String, Result<Planned>)>> {
    let devs = app.select(target)?;
    if devs.is_empty() {
        bail!("no device matches `{target}`");
    }
    let mut set = JoinSet::new();
    for (i, d) in devs.into_iter().enumerate() {
        let (app, opts) = (app.clone(), opts.clone());
        set.spawn(async move { (i, d.name.clone(), plan_one(app, d, opts).await) });
    }
    let mut out = set.join_all().await;
    out.sort_by_key(|(i, ..)| *i);
    Ok(out.into_iter().map(|(_, n, r)| (n, r)).collect())
}

/// Apply plans, at most `parallel` devices at a time.
pub async fn apply_planned(ready: Vec<Planned>, opts: &ApplyOptions, parallel: usize) -> Vec<(DeviceEntry, ApplyReport)> {
    let sem = Arc::new(Semaphore::new(parallel.max(1)));
    let mut set = JoinSet::new();
    for (i, mut p) in ready.into_iter().enumerate() {
        let (sem, opts) = (sem.clone(), opts.clone());
        set.spawn(async move {
            let _permit = sem.acquire().await;
            let report =
                execute(p.opened.driver.as_ref(), &mut p.opened.session, &p.opened.info, &p.desired, &p.plan, &opts).await;
            close(&mut p.opened.session).await;
            (i, p.dev, report)
        });
    }
    let mut out = set.join_all().await;
    out.sort_by_key(|(i, ..)| *i);
    out.into_iter().map(|(_, d, r)| (d, r)).collect()
}

/// Record new management addresses after a successful apply.
/// Returns `(device, old, new)` for each change.
pub fn record_addresses(inv: &mut Inventory, results: &[(DeviceEntry, ApplyReport)]) -> Vec<(String, IpAddr, IpAddr)> {
    let mut moved = Vec::new();
    for (dev, report) in results {
        if report.address != dev.address
            && matches!(report.outcome, Outcome::Committed | Outcome::AppliedNotCommitted)
            && let Some(e) = inv.get_mut(&dev.name)
        {
            moved.push((dev.name.clone(), e.address, report.address));
            e.address = report.address;
        }
    }
    moved
}

// ---------------------------------------------------------------------------
// exec, backups
// ---------------------------------------------------------------------------

/// Run a raw command on every target, `parallel` at a time, in inventory order.
pub async fn exec(app: &Arc<App>, target: &str, command: &str, parallel: usize) -> Result<Vec<(String, Result<String>)>> {
    let sem = Arc::new(Semaphore::new(parallel.max(1)));
    let mut set = JoinSet::new();
    for (i, dev) in app.select(target)?.into_iter().enumerate() {
        let (app, sem, cmd) = (app.clone(), sem.clone(), command.to_string());
        set.spawn(async move {
            let _permit = sem.acquire().await;
            let r: Result<String> = async {
                let mut s = app.connect(&dev).await?;
                let out = s.exec(&cmd).await;
                close(&mut s).await;
                Ok(out?)
            }
            .await;
            (i, dev.name, r)
        });
    }
    let mut out = set.join_all().await;
    out.sort_by_key(|(i, ..)| *i);
    Ok(out.into_iter().map(|(_, n, r)| (n, r)).collect())
}

/// Save the running config to `<dir>/<device>/<YYYYmmdd-HHMMSS>.conf`.
pub async fn backup_device(app: &App, dev: &DeviceEntry, dir: &Path) -> Result<PathBuf> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let mut o = app.open(dev).await?;
    let text = o.driver.backup(&mut o.session).await;
    close(&mut o.session).await;
    let folder = dir.join(&dev.name);
    std::fs::create_dir_all(&folder)?;
    let path = folder.join(format!("{stamp}.conf"));
    std::fs::write(&path, text? + "\n")?;
    Ok(path)
}

/// Backups of a device, oldest first.
pub fn list_backups(dir: &Path, device: &str) -> Result<Vec<PathBuf>> {
    let folder = dir.join(device);
    if !folder.exists() {
        return Ok(Vec::new());
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(&folder)
        .with_context(|| folder.display().to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "conf"))
        .collect();
    files.sort();
    Ok(files)
}

pub fn diff_files(old: &Path, new: &Path) -> Result<String> {
    let a = std::fs::read_to_string(old).with_context(|| old.display().to_string())?;
    let b = std::fs::read_to_string(new).with_context(|| new.display().to_string())?;
    let d = similar::TextDiff::from_lines(&a, &b);
    Ok(d.unified_diff().context_radius(3).header(&old.display().to_string(), &new.display().to_string()).to_string())
}

// ---------------------------------------------------------------------------
// channels
// ---------------------------------------------------------------------------

/// Channel plan from the capabilities recorded at `device add` (no connection).
pub fn channel_plan(app: &App, target: &str, opts: &ChannelPlanOptions) -> Result<Vec<Assignment>> {
    let devs = app.select(target)?;
    let mut caps = Vec::new();
    for d in &devs {
        let info = d.detected.as_ref().ok_or_else(|| anyhow!("{}: not detected yet (run `device add`)", d.name))?;
        let driver =
            app.registry.get(&info.driver).ok_or_else(|| anyhow!("{}: driver {} not compiled in", d.name, info.driver))?;
        caps.push(driver.capabilities(info));
    }
    let aps: Vec<ApInput> = devs.iter().zip(&caps).map(|(d, c)| ApInput { name: &d.name, caps: c }).collect();
    Ok(plan_channels(&aps, opts))
}

/// Merge a channel plan into `config/devices/<name>.yaml`.
pub fn write_channel_plan(config_dir: &Path, plan: &[Assignment]) -> Result<Vec<PathBuf>> {
    let mut written = Vec::new();
    for asg in plan {
        let mut radios = BTreeMap::new();
        if let Some(c) = asg.ghz2_4 {
            radios.insert("2.4ghz", serde_json::json!({ "channel": c.number }));
        }
        if let Some(c) = asg.ghz5 {
            radios.insert("5ghz", serde_json::json!({ "channel": c.number, "width": c.width.mhz() }));
        }
        let overlay: serde_yaml::Value = serde_yaml::to_value(serde_json::json!({ "radios": radios }))?;
        let path = config_dir.join("devices").join(format!("{}.yaml", asg.name));
        let mut doc: serde_yaml::Value = match std::fs::read_to_string(&path) {
            Ok(t) => serde_yaml::from_str(&t)?,
            Err(_) => serde_yaml::Value::Null,
        };
        if doc.is_null() {
            doc = serde_yaml::Value::Mapping(Default::default());
        }
        hive_core::layers::merge(&mut doc, overlay);
        std::fs::create_dir_all(path.parent().expect("has parent"))?;
        std::fs::write(&path, serde_yaml::to_string(&doc)?)?;
        written.push(path);
    }
    Ok(written)
}
