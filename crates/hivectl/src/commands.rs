//! Sub-command implementations: argument parsing and printing around `hivectl::ops`.

use std::io::Write as _;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use clap::{Args, Subcommand};
use hive_core::channels::ChannelPlanOptions;
use hive_core::diff::DiffOptions;
use hive_core::executor::ApplyOptions;
use hive_core::inventory::{ConnectionSettings, DeviceEntry};
use hive_core::{ChannelWidth, DeviceState};
use hivectl::app::{App, close};
use hivectl::{ops, secrets};

// ---------------------------------------------------------------------------
// device
// ---------------------------------------------------------------------------

#[derive(Subcommand)]
pub enum DeviceCmd {
    /// Connect, detect and add a device to the inventory.
    Add {
        address: IpAddr,
        #[arg(long)]
        name: Option<String>,
        /// Force a driver instead of auto-detection.
        #[arg(long)]
        driver: Option<String>,
        /// Tag `key=value` (repeatable).
        #[arg(long = "tag", value_parser = parse_tag)]
        tags: Vec<(String, String)>,
        /// Group (repeatable).
        #[arg(long = "group")]
        groups: Vec<String>,
        #[arg(long)]
        user: Option<String>,
        /// Password reference for this device only (env:VAR or keyring:NAME).
        #[arg(long, value_parser = secrets::parse_ref)]
        password: Option<hive_core::secret::SecretRef>,
    },
    /// Provision a device still in factory configuration: replace the admin
    /// password, add it to the inventory, then apply its desired config.
    Adopt {
        address: IpAddr,
        #[arg(long)]
        name: String,
        #[arg(long)]
        driver: Option<String>,
        #[arg(long = "tag", value_parser = parse_tag)]
        tags: Vec<(String, String)>,
        #[arg(long = "group")]
        groups: Vec<String>,
        /// Adopt even if the device does not look factory-fresh.
        #[arg(long)]
        force: bool,
        /// Do not ask before applying the desired config.
        #[arg(short, long)]
        yes: bool,
    },
    Remove {
        name: String,
    },
    List,
    /// Read and display the live state of a device.
    Show {
        name: String,
        #[arg(long)]
        json: bool,
    },
}

fn parse_tag(s: &str) -> Result<(String, String), String> {
    s.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())).ok_or_else(|| format!("expected key=value, got `{s}`"))
}

pub async fn device(mut app: App, cmd: DeviceCmd) -> Result<()> {
    match cmd {
        DeviceCmd::Add { address, name, driver, tags, groups, user, password } => {
            let entry = DeviceEntry {
                name: name.clone().unwrap_or_else(|| address.to_string()),
                address,
                driver,
                groups,
                tags: tags.into_iter().collect(),
                connection: ConnectionSettings { username: user, password, ..Default::default() },
                host_key: None,
                detected: None,
            };
            let e = ops::add_device(&mut app, entry, name.is_some()).await?;
            let i = e.detected.as_ref().expect("detected");
            println!(
                "{}: {} {} (firmware {}, driver {}){}",
                e.name,
                i.vendor,
                i.model,
                i.firmware,
                i.driver,
                if i.factory_default { ", FACTORY DEFAULT" } else { "" }
            );
            println!("host key pinned: {}", e.host_key.as_deref().unwrap_or("?"));
        }
        DeviceCmd::Adopt { address, name, driver, tags, groups, force, yes } => {
            let entry = DeviceEntry {
                name: name.clone(),
                address,
                driver,
                groups,
                tags: tags.into_iter().collect(),
                connection: ConnectionSettings::default(),
                host_key: None,
                detected: None,
            };
            let info = ops::adopt(&mut app, entry, force).await?;
            println!("{address}: {} {} firmware {}: admin password replaced and saved", info.vendor, info.model, info.firmware);
            let args = ApplyArgs {
                plan: PlanArgs { target: format!("device:{name}"), force_secrets: true, json: false },
                yes,
                no_commit: false,
                parallel: 1,
                allow_unsupported: false,
                discard_on_failure: false,
            };
            apply(app, args).await?;
        }
        DeviceCmd::Remove { name } => {
            app.inventory.remove(&name)?;
            app.save()?;
        }
        DeviceCmd::List => {
            println!("{:<16} {:<16} {:<10} {:<8} {:<24} TAGS", "NAME", "ADDRESS", "MODEL", "FIRMWARE", "GROUPS");
            for d in &app.inventory.devices {
                let (model, fw) = d.detected.as_ref().map(|i| (i.model.as_str(), i.firmware.as_str())).unwrap_or(("?", "?"));
                let tags: Vec<String> = d.tags.iter().map(|(k, v)| format!("{k}={v}")).collect();
                println!(
                    "{:<16} {:<16} {:<10} {:<8} {:<24} {}",
                    d.name,
                    d.address,
                    model,
                    fw,
                    app.inventory.groups_of(d).join(","),
                    tags.join(" ")
                );
            }
        }
        DeviceCmd::Show { name, json } => {
            let state = ops::read_state(&app, &name).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&state)?);
            } else {
                print_state(&name, &state);
            }
        }
    }
    Ok(())
}

fn print_state(name: &str, s: &DeviceState) {
    let i = &s.info;
    println!("{name}: {} {} firmware {} ({})", i.vendor, i.model, i.firmware, i.driver);
    let m = &s.config.management;
    println!(
        "  management: {} gw {} dhcp {:?}  cloud agent: {}",
        m.ip.map(|v| v.to_string()).unwrap_or("?".into()),
        m.gateway.map(|v| v.to_string()).unwrap_or("?".into()),
        m.dhcp,
        match s.config.cloud_management {
            Some(true) => "ENABLED",
            Some(false) => "disabled",
            None => "?",
        }
    );
    if let Some(h) = &s.config.hive {
        println!("  hive: {}", h.name);
    }
    for r in &s.radios {
        let cfg = s.config.radios.get(&r.band);
        println!(
            "  radio {} {}: channel {} (configured {}), tx {} dBm, noise {} dBm, utilisation {}%",
            r.id,
            r.band,
            r.channel.map(|c| c.to_string()).unwrap_or("?".into()),
            cfg.and_then(|c| c.channel).map(|c| c.to_string()).unwrap_or("?".into()),
            r.tx_power_dbm.map(|v| v.to_string()).unwrap_or("?".into()),
            r.noise_floor_dbm.map(|v| v.to_string()).unwrap_or("?".into()),
            r.utilization_pct.map(|v| v.to_string()).unwrap_or("?".into()),
        );
    }
    for (n, c) in &s.config.ssids {
        let bands: Vec<String> = c.bands.iter().flatten().map(|b| b.to_string()).collect();
        let sec = c.security.as_ref().map(|s| s.mode.to_string()).unwrap_or("?".into());
        println!("  ssid {n}: {} [{sec}]", bands.join(", "));
    }
    println!("  clients: {}", s.clients.len());
    for c in &s.clients {
        println!(
            "    {} {:<15} {:<6} ch {:<3} {:>4} dBm snr {:>3} tx {:>6} rx {:>6} {}",
            c.mac,
            c.ip.map(|v| v.to_string()).unwrap_or_default(),
            c.band.map(|b| b.to_string()).unwrap_or_default(),
            c.channel.unwrap_or(0),
            c.rssi_dbm.unwrap_or(0),
            c.snr_db.unwrap_or(0),
            c.tx_rate_mbps.map(|v| format!("{v}M")).unwrap_or_default(),
            c.rx_rate_mbps.map(|v| format!("{v}M")).unwrap_or_default(),
            c.ssid.as_deref().unwrap_or(""),
        );
    }
    for n in &s.neighbors {
        println!(
            "  neighbour {:?} {} {}",
            n.kind,
            n.mac,
            n.ip.map(|v| v.to_string()).unwrap_or_default()
        );
    }
}

// ---------------------------------------------------------------------------
// plan / apply
// ---------------------------------------------------------------------------

#[derive(Args)]
pub struct PlanArgs {
    /// all, group:X, device:Y, tag:k=v (comma separated).
    #[arg(short, long, default_value = "all")]
    pub target: String,
    /// Push passphrases even when the device cannot show the current one.
    #[arg(long)]
    pub force_secrets: bool,
    #[arg(long)]
    pub json: bool,
}

#[derive(Args)]
pub struct ApplyArgs {
    #[command(flatten)]
    pub plan: PlanArgs,
    /// Do not ask for confirmation.
    #[arg(short, long)]
    pub yes: bool,
    /// Apply live without `save config` (lost at next reboot).
    #[arg(long)]
    pub no_commit: bool,
    /// Devices applied at the same time (1 = one by one).
    #[arg(long, default_value_t = 1)]
    pub parallel: usize,
    /// Apply even though some desired settings are unsupported.
    #[arg(long)]
    pub allow_unsupported: bool,
    /// Reboot without saving when a step can only be undone that way.
    #[arg(long)]
    pub discard_on_failure: bool,
}

pub async fn plan(app: App, a: PlanArgs) -> Result<()> {
    let app = Arc::new(app);
    let mut failed = false;
    for (name, r) in ops::plan_targets(&app, &a.target, &DiffOptions { force_secrets: a.force_secrets }).await? {
        match r {
            Ok(mut p) => {
                if a.json {
                    println!("{}", serde_json::to_string_pretty(&p.plan)?);
                } else {
                    print!("{}", p.plan);
                }
                close(&mut p.opened.session).await;
            }
            Err(e) => {
                failed = true;
                eprintln!("{name}: error: {e:#}");
            }
        }
    }
    if failed {
        bail!("some devices could not be planned");
    }
    Ok(())
}

pub async fn apply(app: App, a: ApplyArgs) -> Result<()> {
    let app = Arc::new(app);
    let mut ready = Vec::new();
    for (name, r) in ops::plan_targets(&app, &a.plan.target, &DiffOptions { force_secrets: a.plan.force_secrets }).await? {
        let p = r.map_err(|e| anyhow!("{name}: {e:#}"))?;
        print!("{}", p.plan);
        if !p.plan.unsupported.is_empty() && !a.allow_unsupported {
            bail!("{name}: some settings are unsupported (see above); fix the config or pass --allow-unsupported");
        }
        ready.push(p);
    }
    ready.retain(|p| !p.plan.is_empty());
    if ready.is_empty() {
        println!("nothing to do");
        return Ok(());
    }
    if !a.yes {
        print!("apply to {} device(s)? [y/N] ", ready.len());
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        if !matches!(line.trim(), "y" | "Y" | "yes" | "o" | "oui") {
            bail!("aborted");
        }
    }
    let opts = ApplyOptions {
        commit: !a.no_commit,
        discard_on_failure: a.discard_on_failure,
        diff: DiffOptions { force_secrets: a.plan.force_secrets },
        ..Default::default()
    };
    let results = ops::apply_planned(ready, &opts, a.parallel).await;
    let mut app = Arc::try_unwrap(app).map_err(|_| anyhow!("internal: app still shared"))?;
    let mut ok = true;
    for (dev, report) in &results {
        println!("{}: {:?}", dev.name, report.outcome);
        for (id, st) in &report.steps {
            println!("    {id}: {st:?}");
        }
        ok &= report.is_success();
    }
    for (name, old, new) in ops::record_addresses(&mut app.inventory, &results) {
        println!("{name}: inventory address {old} -> {new}");
    }
    app.save()?;
    if !ok {
        bail!("some devices failed");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// exec
// ---------------------------------------------------------------------------

#[derive(Args)]
pub struct ExecArgs {
    #[arg(short, long, default_value = "all")]
    pub target: String,
    #[arg(long, default_value_t = 8)]
    pub parallel: usize,
    pub command: String,
}

pub async fn exec(app: App, a: ExecArgs) -> Result<()> {
    let app = Arc::new(app);
    let mut ok = true;
    for (name, r) in ops::exec(&app, &a.target, &a.command, a.parallel).await? {
        println!("===== {name}");
        match r {
            Ok(o) => println!("{o}"),
            Err(e) => {
                ok = false;
                println!("error: {e:#}");
            }
        }
    }
    if !ok {
        bail!("command failed on some devices");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// backup
// ---------------------------------------------------------------------------

#[derive(Subcommand)]
pub enum BackupCmd {
    /// Save each target's running config to `<dir>/<device>/<timestamp>.conf`.
    Save {
        #[arg(short, long, default_value = "all")]
        target: String,
        #[arg(long, default_value = "backups")]
        dir: PathBuf,
    },
    /// List backups of a device.
    List {
        device: String,
        #[arg(long, default_value = "backups")]
        dir: PathBuf,
    },
    /// Unified diff between two backup files.
    Diff { old: PathBuf, new: PathBuf },
}

pub async fn backup(app: App, cmd: BackupCmd) -> Result<()> {
    match cmd {
        BackupCmd::Save { target, dir } => {
            for dev in app.select(&target)? {
                match ops::backup_device(&app, &dev, &dir).await {
                    Ok(p) => println!("{}: {}", dev.name, p.display()),
                    Err(e) => eprintln!("{}: error: {e:#}", dev.name),
                }
            }
        }
        BackupCmd::List { device, dir } => {
            for f in ops::list_backups(&dir, &device)? {
                println!("{}", f.display());
            }
        }
        BackupCmd::Diff { old, new } => print!("{}", ops::diff_files(&old, &new)?),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// channels
// ---------------------------------------------------------------------------

#[derive(Args)]
pub struct ChannelArgs {
    #[arg(short, long, default_value = "all")]
    pub target: String,
    /// Allow DFS channels.
    #[arg(long)]
    pub dfs: bool,
    /// Also use EU weather-radar channels 120-128.
    #[arg(long)]
    pub weather_radar: bool,
    /// 5 GHz width in MHz.
    #[arg(long, default_value_t = 80)]
    pub width: u16,
    /// Write the result into config/devices/<name>.yaml.
    #[arg(long)]
    pub write: bool,
}

pub fn channels(app: App, a: ChannelArgs) -> Result<()> {
    let opts = ChannelPlanOptions {
        allow_dfs: a.dfs,
        avoid_weather_radar: !a.weather_radar,
        width_5ghz: ChannelWidth::try_from(a.width).map_err(|e| anyhow!(e))?,
    };
    let plan = ops::channel_plan(&app, &a.target, &opts)?;
    for asg in &plan {
        let show = |c: Option<hive_core::Channel>| c.map(|c| c.to_string()).unwrap_or("-".into());
        println!("{:<16} 2.4GHz {:<8} 5GHz {:<8} {}", asg.name, show(asg.ghz2_4), show(asg.ghz5), asg.notes.join("; "));
    }
    if a.write {
        for p in ops::write_channel_plan(&app.config_dir, &plan)? {
            println!("written to {}", p.display());
        }
    }
    Ok(())
}
