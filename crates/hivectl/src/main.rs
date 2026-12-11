mod commands;
mod tui;

use hivectl::{app, discover, monitor, secrets};

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use hive_core::secret::{SecretRef, SecretResolver};
use hive_core::{CliProfile, Session};
use hive_transport::{ConnectOptions, HostKeyPolicy, SshSession};

#[derive(Parser)]
#[command(name = "hivectl", version, about = "Cloud-free management of Wi-Fi access points over SSH")]
struct Cli {
    /// Inventory file.
    #[arg(long, global = true, default_value = "inventory.yaml", env = "HIVECTL_INVENTORY")]
    inventory: PathBuf,
    /// Desired-state directory (global.yaml, groups/, devices/).
    #[arg(long, global = true, default_value = "config", env = "HIVECTL_CONFIG")]
    config: PathBuf,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Store or delete a secret in the system keyring.
    Secret {
        #[command(subcommand)]
        action: SecretCmd,
    },
    /// Manage the inventory.
    Device {
        #[command(subcommand)]
        action: commands::DeviceCmd,
    },
    /// Show what `apply` would change (read-only).
    Plan(commands::PlanArgs),
    /// Plan, confirm, apply, verify and commit.
    Apply(commands::ApplyArgs),
    /// Run a raw CLI command on several devices in parallel.
    Exec(commands::ExecArgs),
    /// Timestamped running-config backups, and diffs between them.
    Backup {
        #[command(subcommand)]
        action: commands::BackupCmd,
    },
    /// Propose (and optionally write) a non-overlapping channel plan.
    Channels(commands::ChannelArgs),
    /// Scan a subnet for SSH devices, vendor MAC prefixes and factory-fresh units.
    Discover {
        /// e.g. 192.168.1.0/24
        subnet: ipnet::Ipv4Net,
        /// Try the drivers' factory credentials on unknown hosts.
        #[arg(long)]
        try_factory: bool,
    },
    /// Live terminal view: clients, channels, power, hive, neighbours, alerts.
    Monitor {
        #[arg(short, long, default_value = "all")]
        target: String,
        /// Seconds between collections.
        #[arg(long, default_value_t = 10)]
        interval: u64,
    },
    /// Collect once and print alerts (exit code 2 when there are any).
    Alerts {
        #[arg(short, long, default_value = "all")]
        target: String,
    },
    /// Prometheus exporter serving /metrics.
    Exporter {
        #[arg(short, long, default_value = "all")]
        target: String,
        #[arg(long, default_value = "0.0.0.0:9810")]
        listen: String,
        #[arg(long, default_value_t = 30)]
        interval: u64,
    },
    /// Connect to an address outside the inventory and run raw commands.
    Probe {
        address: IpAddr,
        #[arg(short, long, default_value = "admin")]
        user: String,
        /// Password reference: env:VAR or keyring:NAME.
        #[arg(short, long, default_value = "keyring:admin", value_parser = secrets::parse_ref)]
        password: SecretRef,
        /// Pin the host key (SHA256:...).
        #[arg(long)]
        host_key: Option<String>,
        /// Prompt regex (defaults to a generic network-CLI prompt).
        #[arg(long)]
        prompt: Option<String>,
        /// Command to run (repeatable).
        #[arg(short, long = "command")]
        commands: Vec<String>,
        #[arg(long, default_value_t = 30)]
        timeout: u64,
        /// Send this command last and show the raw screen for 5 s without
        /// answering (then Ctrl-C): reveals confirmation prompts.
        #[arg(long)]
        peek: Option<String>,
    },
}

#[derive(Subcommand)]
enum SecretCmd {
    /// Prompt for a value and store it under NAME (`service/account` or `account`).
    Set { name: String },
    Delete { name: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_env("HIVECTL_LOG"))
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let load = || app::App::load(cli.inventory.clone(), cli.config.clone());
    match cli.command {
        Cmd::Secret { action: SecretCmd::Set { name } } => {
            let v = rpassword::prompt_password(format!("value for `{name}`: "))?;
            secrets::store(&name, &v)?;
            eprintln!("stored `{name}` in the system keyring");
        }
        Cmd::Secret { action: SecretCmd::Delete { name } } => secrets::delete(&name)?,
        Cmd::Device { action } => commands::device(load()?, action).await?,
        Cmd::Plan(a) => commands::plan(load()?, a).await?,
        Cmd::Apply(a) => commands::apply(load()?, a).await?,
        Cmd::Exec(a) => commands::exec(load()?, a).await?,
        Cmd::Backup { action } => commands::backup(load()?, action).await?,
        Cmd::Channels(a) => commands::channels(load()?, a)?,
        Cmd::Discover { subnet, try_factory } => {
            let app = load()?;
            println!("{:<16} {:<18} {:<10} {:<16} FACTORY", "IP", "MAC", "VENDOR", "INVENTORY");
            for f in discover::discover(&app, subnet, try_factory).await? {
                println!(
                    "{:<16} {:<18} {:<10} {:<16} {}",
                    f.ip,
                    f.mac.map(|m| m.to_string()).unwrap_or("-".into()),
                    f.vendor_driver.unwrap_or("-"),
                    f.in_inventory.as_deref().unwrap_or("-"),
                    match f.factory {
                        Some(d) => format!("YES ({d}) -> hivectl device adopt {} --name ...", f.ip),
                        None if try_factory => "no".into(),
                        None => "-".into(),
                    }
                );
            }
        }
        Cmd::Monitor { target, interval } => {
            let app = std::sync::Arc::new(load()?);
            let devices = app.select(&target)?;
            let mon = monitor::spawn(app, devices, Duration::from_secs(interval));
            let terminal = ratatui::init();
            let r = tokio::task::block_in_place(|| tui::run(mon.shared.clone(), terminal));
            ratatui::restore();
            r?;
        }
        Cmd::Alerts { target } => {
            let app = std::sync::Arc::new(load()?);
            let devices = app.select(&target)?;
            let n = devices.len();
            let mon = monitor::spawn(app, devices, Duration::from_secs(3600));
            let shared = &mon.shared;
            while shared.read().expect("monitor lock").ready().len() < n {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            let alerts = shared.read().expect("monitor lock").alerts.clone();
            for a in &alerts {
                println!("{a}");
            }
            if !alerts.is_empty() {
                std::process::exit(2);
            }
        }
        Cmd::Exporter { target, listen, interval } => {
            let app = std::sync::Arc::new(load()?);
            let devices = app.select(&target)?;
            let mon = monitor::spawn(app, devices, Duration::from_secs(interval));
            monitor::serve(&listen, mon.shared.clone()).await?;
        }
        Cmd::Probe { address, user, password, host_key, prompt, commands, timeout, peek } => {
            let password = secrets::CliResolver.resolve(&password)?;
            let mut opts = ConnectOptions::new(user, password);
            if let Some(fp) = host_key {
                opts.host_key = HostKeyPolicy::Pinned(fp);
            }
            opts.cli = CliProfile { command_timeout: Duration::from_secs(timeout), ..CliProfile::default() };
            if let Some(p) = prompt {
                opts.cli.prompt = p;
            }
            let mut s = SshSession::connect(address, opts).await.with_context(|| format!("connecting to {address}"))?;
            println!("host key: {}", s.host_key());
            println!("--- banner ---\n{}\n--------------", s.banner());
            for c in commands {
                println!("### {c}");
                match s.exec(&c).await {
                    Ok(out) => println!("{out}"),
                    Err(e) => println!("!! {e}"),
                }
            }
            if let Some(p) = peek {
                println!("### peek: {p}");
                println!("{}", s.peek(&p, Duration::from_secs(5)).await?);
            }
            s.close().await.ok();
        }
    }
    Ok(())
}
