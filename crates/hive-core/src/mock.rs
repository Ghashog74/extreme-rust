//! Simulated devices, a [`Session`] over them and a [`Driver`] for them, to
//! test the core (and the CLI) without hardware. Enabled by the `mock` feature.
//!
//! The simulated CLI understands:
//!
//! ```text
//! show version | show config
//! set hostname <name>        set cloud on|off        set gateway <ip>
//! set radio <band> channel <n|auto>                  set radio <band> width <mhz>
//! ssid add <name>            ssid del <name>
//! set mgmt-ip <a.b.c.d/nn>   (kills every open session)
//! save | reboot | fail
//! ```

use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use crate::capabilities::{BandCapabilities, Capabilities, Feature};
use crate::diff::Change;
use crate::driver::{Driver, DriverError, Metrics};
use crate::model::{Band, ChannelSetting, ChannelWidth, DeviceConfig, DeviceInfo, DeviceState, SecurityMode, SsidConfig};
use crate::plan::{Command, Effect, Phase, PlanInput, Rollback, Step, Verify};
use crate::session::{CliProfile, Session, SessionError};

#[derive(Debug, Clone)]
pub struct SimDevice {
    pub address: IpAddr,
    pub running: DeviceConfig,
    pub saved: DeviceConfig,
    /// Bumped whenever open sessions must die (IP change, reboot).
    pub epoch: u64,
    /// False = the device does not answer on its address (simulates a wrong
    /// IP/VLAN after a management change).
    pub reachable: bool,
    /// Simulates a management change that lands on an address we cannot reach.
    pub unreachable_after_ip_change: bool,
    /// Commands starting with one of these are accepted but do nothing.
    pub ignored_prefixes: Vec<String>,
    pub history: Vec<String>,
}

impl SimDevice {
    pub fn new(address: IpAddr, config: DeviceConfig) -> Self {
        SimDevice {
            address,
            running: config.clone(),
            saved: config,
            epoch: 0,
            reachable: true,
            unreachable_after_ip_change: false,
            ignored_prefixes: Vec::new(),
            history: Vec::new(),
        }
    }

    /// Run one CLI line directly on the device (bypassing any session).
    pub fn run(&mut self, line: &str) -> String {
        self.history.push(line.to_string());
        if self.ignored_prefixes.iter().any(|p| line.starts_with(p.as_str())) {
            return String::new();
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        let err = |m: &str| format!("ERROR: {m}");
        match w.as_slice() {
            ["show", "version"] => "MockOS model=SIM-1 firmware=1.0".into(),
            ["show", "config"] => serde_json::to_string(&self.running).unwrap_or_default(),
            ["set", "hostname", h] => {
                self.running.hostname = Some((*h).into());
                String::new()
            }
            ["set", "cloud", v @ ("on" | "off")] => {
                self.running.cloud_management = Some(*v == "on");
                String::new()
            }
            ["set", "gateway", g] => match g.parse() {
                Ok(g) => {
                    self.running.management.gateway = Some(g);
                    String::new()
                }
                Err(_) => err("bad gateway"),
            },
            ["set", "radio", band, what, v] => {
                let Ok(band) = serde_json::from_value::<Band>(serde_json::Value::String((*band).into())) else {
                    return err("bad band");
                };
                let r = self.running.radios.entry(band).or_default();
                match (*what, *v) {
                    ("channel", "auto") => r.channel = Some(ChannelSetting::AUTO),
                    ("channel", n) => match n.parse() {
                        Ok(n) => r.channel = Some(ChannelSetting::Fixed(n)),
                        Err(_) => return err("bad channel"),
                    },
                    ("width", n) => match n.parse::<u16>().ok().and_then(|n| ChannelWidth::try_from(n).ok()) {
                        Some(wd) => r.width = Some(wd),
                        None => return err("bad width"),
                    },
                    _ => return err("bad radio setting"),
                }
                String::new()
            }
            ["ssid", "add", name] => {
                self.running.ssids.insert((*name).into(), SsidConfig::default());
                String::new()
            }
            ["ssid", "del", name] => {
                if self.running.ssids.remove(*name).is_none() {
                    return err("no such ssid");
                }
                String::new()
            }
            ["set", "mgmt-ip", cidr] => match cidr.parse::<ipnet::Ipv4Net>() {
                Ok(net) => {
                    self.running.management.ip = Some(net);
                    self.address = IpAddr::V4(net.addr());
                    self.epoch += 1;
                    if self.unreachable_after_ip_change {
                        self.reachable = false;
                    }
                    String::new()
                }
                Err(_) => err("bad address"),
            },
            ["save"] => {
                self.saved = self.running.clone();
                String::new()
            }
            ["reboot"] => {
                self.running = self.saved.clone();
                if let Some(ip) = self.saved.management.ip {
                    self.address = IpAddr::V4(ip.addr());
                }
                self.epoch += 1;
                String::new()
            }
            ["fail"] => err("forced failure"),
            _ => err("unknown command"),
        }
    }
}

/// A set of simulated devices reachable by IP.
#[derive(Debug, Clone, Default)]
pub struct SimNetwork(pub Arc<Mutex<Vec<SimDevice>>>);

impl SimNetwork {
    pub fn add(&self, d: SimDevice) -> usize {
        let mut v = self.0.lock().expect("sim lock");
        v.push(d);
        v.len() - 1
    }

    pub fn with<R>(&self, idx: usize, f: impl FnOnce(&mut SimDevice) -> R) -> R {
        f(&mut self.0.lock().expect("sim lock")[idx])
    }

    pub async fn connect(&self, address: IpAddr) -> Result<MockSession, SessionError> {
        let v = self.0.lock().expect("sim lock");
        let idx = v.iter().position(|d| d.address == address && d.reachable).ok_or_else(|| SessionError::Connect {
            address: address.to_string(),
            message: "no route to host".into(),
        })?;
        Ok(MockSession { net: self.clone(), idx, address, epoch: v[idx].epoch })
    }
}

pub struct MockSession {
    net: SimNetwork,
    idx: usize,
    address: IpAddr,
    epoch: u64,
}

impl MockSession {
    fn alive(&self) -> bool {
        self.net.with(self.idx, |d| d.epoch == self.epoch && d.address == self.address && d.reachable)
    }
}

#[async_trait]
impl Session for MockSession {
    fn address(&self) -> IpAddr {
        self.address
    }

    async fn exec(&mut self, command: &str) -> Result<String, SessionError> {
        if !self.alive() {
            return Err(SessionError::Disconnected);
        }
        let out = self.net.with(self.idx, |d| d.run(command));
        if !self.alive() {
            // The command killed the session: a real CLI would never show the prompt.
            return Err(SessionError::Timeout { command: command.into(), after: Duration::from_secs(30) });
        }
        if let Some(msg) = out.strip_prefix("ERROR: ") {
            return Err(SessionError::Rejected { command: command.into(), message: msg.into(), output: out.clone() });
        }
        Ok(out)
    }

    async fn exec_timeout(&mut self, command: &str, _timeout: Duration) -> Result<String, SessionError> {
        self.exec(command).await
    }

    async fn send_detached(&mut self, command: &str) -> Result<(), SessionError> {
        if !self.alive() {
            return Err(SessionError::Disconnected);
        }
        self.net.with(self.idx, |d| d.run(command));
        Ok(())
    }

    async fn reconnect(&mut self, address: IpAddr) -> Result<(), SessionError> {
        let s = self.net.connect(address).await?;
        *self = s;
        Ok(())
    }

    fn set_cli_profile(&mut self, _profile: &CliProfile) -> Result<(), SessionError> {
        Ok(())
    }

    async fn close(&mut self) -> Result<(), SessionError> {
        Ok(())
    }
}

/// Driver for [`SimDevice`]s.
#[derive(Debug, Default, Clone, Copy)]
pub struct MockDriver;

impl MockDriver {
    pub fn capabilities() -> Capabilities {
        let band = |radio: &str, max: ChannelWidth, channels: Vec<u16>| BandCapabilities {
            radio_id: radio.into(),
            max_width: max,
            channels,
            tx_power_dbm: None,
        };
        Capabilities {
            bands: [
                (Band::Ghz2_4, band("radio0", ChannelWidth::Mhz40, (1..=13).collect())),
                (Band::Ghz5, band("radio1", ChannelWidth::Mhz80, vec![36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112])),
            ]
            .into(),
            features: [Feature::Dfs, Feature::DisableCloud, Feature::StaticManagementIp].into(),
            security_modes: [SecurityMode::Open, SecurityMode::Wpa2Personal].into(),
            max_ssids_per_radio: 4,
        }
    }
}

#[async_trait]
impl Driver for MockDriver {
    fn id(&self) -> &'static str {
        "mock"
    }

    fn cli_profile(&self) -> CliProfile {
        CliProfile::default()
    }

    async fn detect(&self, session: &mut dyn Session) -> Result<Option<DeviceInfo>, DriverError> {
        let out = session.exec("show version").await?;
        if !out.starts_with("MockOS") {
            return Ok(None);
        }
        Ok(Some(DeviceInfo {
            driver: "mock".into(),
            vendor: "Mock".into(),
            model: "SIM-1".into(),
            firmware: "1.0".into(),
            serial: None,
            mac: None,
            hostname: None,
            factory_default: false,
        }))
    }

    fn capabilities(&self, _info: &DeviceInfo) -> Capabilities {
        Self::capabilities()
    }

    async fn read_state(&self, session: &mut dyn Session, info: &DeviceInfo) -> Result<DeviceState, DriverError> {
        let out = session.exec("show config").await?;
        let config = serde_json::from_str(&out).map_err(|e| DriverError::parse("show config", e.to_string()))?;
        Ok(DeviceState { config, ..DeviceState::new(info.clone()) })
    }

    fn plan(&self, input: &PlanInput<'_>) -> Result<Vec<Step>, DriverError> {
        let mut steps = Vec::new();
        for c in input.changes {
            let step = match c {
                Change::Hostname { from, to } => {
                    let mut s = Step::new("hostname", format!("set hostname {to}"), Phase::System)
                        .command(Command::new(format!("set hostname {to}")))
                        .verify(Verify::ReadBack);
                    if let Some(old) = from {
                        s = s.rollback(Rollback::Commands(vec![Command::new(format!("set hostname {old}"))]));
                    }
                    s
                }
                Change::CloudManagement { to } => {
                    let v = if *to { "on" } else { "off" };
                    Step::new("cloud", format!("cloud management {v}"), Phase::System)
                        .command(Command::new(format!("set cloud {v}")))
                        .verify(Verify::ReadBack)
                }
                Change::Radio { band, to } => {
                    let mut s = Step::new(format!("radio.{band}"), format!("configure {band} radio"), Phase::Radio)
                        .verify(Verify::ReadBack)
                        .effect(Effect::ClientsDisconnect);
                    if let Some(w) = to.width {
                        s = s.command(Command::new(format!("set radio {band} width {}", w.mhz())));
                    }
                    if let Some(ch) = to.channel {
                        s = s.command(Command::new(format!("set radio {band} channel {ch}")));
                    }
                    s
                }
                Change::SsidCreate { name, .. } => Step::new(format!("ssid.{name}"), format!("create SSID {name}"), Phase::Ssid)
                    .command(Command::new(format!("ssid add {name}")))
                    .verify(Verify::ReadBack)
                    .rollback(Rollback::Commands(vec![Command::new(format!("ssid del {name}"))])),
                Change::SsidDelete { name } => {
                    Step::new(format!("ssid.{name}.delete"), format!("delete SSID {name}"), Phase::Cleanup)
                        .command(Command::new(format!("ssid del {name}")))
                        .verify(Verify::ReadBack)
                        .rollback(Rollback::Commands(vec![Command::new(format!("ssid add {name}"))]))
                }
                Change::Gateway { to, .. } => Step::new("gateway", format!("default gateway {to}"), Phase::Routing)
                    .command(Command::new(format!("set gateway {to}")))
                    .verify(Verify::ReadBack),
                Change::ManagementIp { to, .. } => {
                    Step::new("management.ip", format!("management address {to}"), Phase::Management)
                        .command(Command::new(format!("set mgmt-ip {to}")).detached())
                        .effect(Effect::DropsSession { new_address: IpAddr::V4(to.addr()) })
                        .verify(Verify::Output {
                            command: "show config".into(),
                            expect: vec![regex::escape(&to.to_string())],
                            reject: vec![],
                        })
                }
                other => {
                    return Err(DriverError::Unsupported { driver: "mock".into(), what: other.to_string() });
                }
            };
            steps.push(step.change(c.clone()));
        }
        Ok(steps)
    }

    async fn commit(&self, session: &mut dyn Session) -> Result<(), DriverError> {
        session.exec("save").await?;
        Ok(())
    }

    async fn discard(&self, session: &mut dyn Session) -> Result<(), DriverError> {
        session.send_detached("reboot").await?;
        Ok(())
    }

    async fn collect_metrics(&self, _session: &mut dyn Session, _info: &DeviceInfo) -> Result<Metrics, DriverError> {
        Ok(Metrics::default())
    }

    async fn backup(&self, session: &mut dyn Session) -> Result<String, DriverError> {
        Ok(session.exec("show config").await?)
    }
}
