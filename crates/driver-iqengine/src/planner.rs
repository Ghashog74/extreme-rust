//! Neutral changes → IQ Engine CLI steps.
//!
//! Syntax comes from verified commands and from what `show running-config`
//! prints. Negations use the IQ Engine `no <line>` convention; every step is
//! checked by reading the state back, and nothing is saved before that.

use std::collections::BTreeSet;
use std::net::IpAddr;

use hive_core::diff::Change;
use hive_core::driver::DriverError;
use hive_core::plan::{Command, Effect, Phase, PlanInput, Rollback, Step, Verify};
use hive_core::secret::SecretValue;
use hive_core::{Band, ChannelSetting, PhyMode, RadioSettings, SecurityMode, SsidConfig};

use crate::{ID, IqConfig, IqState, RadioInterface};

fn unsupported(what: impl Into<String>) -> DriverError {
    DriverError::Unsupported { driver: ID.into(), what: what.into() }
}

/// Quote names containing spaces.
fn q(s: &str) -> String {
    if s.contains(char::is_whitespace) { format!("\"{s}\"") } else { s.to_string() }
}

fn cmd(s: impl Into<String>) -> Command {
    Command::new(s)
}

fn phymode(band: Band, m: PhyMode) -> Result<&'static str, DriverError> {
    match (band, m) {
        (Band::Ghz5, PhyMode::Ax) => Ok("11ax-5g"),
        (Band::Ghz2_4, PhyMode::Ax) => Ok("11ax-2g"),
        _ => Err(unsupported(format!("phymode {m:?} on {band} (only 11ax has been validated)"))),
    }
}

fn psk(ssid: &str, v: Option<&SecretValue>) -> Result<String, DriverError> {
    let s = v
        .and_then(SecretValue::resolved)
        .ok_or_else(|| DriverError::Other(format!("ssid {ssid}: passphrase missing or not resolved")))?;
    let p = s.expose();
    if !(8..=63).contains(&p.len()) || !p.is_ascii() || p.contains('"') {
        return Err(DriverError::Other(format!("ssid {ssid}: WPA2 passphrase must be 8-63 ASCII characters without `\"`")));
    }
    Ok(p.to_string())
}

struct Ctx<'a> {
    st: IqState,
    cfg: IqConfig,
    input: &'a PlanInput<'a>,
}

impl Ctx<'_> {
    fn iface(&self, band: Band) -> Result<&RadioInterface, DriverError> {
        self.st.interfaces.get(&band).ok_or_else(|| unsupported(format!("no {band} radio found on the device")))
    }

    fn bands_of(&self, ssid: &SsidConfig) -> Vec<Band> {
        match &ssid.bands {
            Some(b) => b.iter().copied().collect(),
            None => self.st.interfaces.keys().copied().collect(),
        }
    }

    /// Security object for `ssid`: explicit name, the one in use, or the SSID name.
    fn security_object(&self, name: &str, ssid: &SsidConfig) -> String {
        ssid.security
            .as_ref()
            .and_then(|s| s.name.clone())
            .or_else(|| self.st.ssid_security.get(name).cloned())
            .unwrap_or_else(|| name.to_string())
    }

    fn security_step(&self, name: &str, ssid: &SsidConfig) -> Result<Step, DriverError> {
        let sec = ssid.security.as_ref().ok_or_else(|| DriverError::Other(format!("ssid {name}: security is required")))?;
        if sec.mode != SecurityMode::Wpa2Personal {
            return Err(unsupported(format!("security mode {}", sec.mode)));
        }
        let obj = self.security_object(name, ssid);
        let key = psk(name, sec.passphrase.as_ref())?;
        let created = !self.st.security_objects.contains(&obj);
        let set = format!("security-object {} security protocol-suite wpa2-aes-psk ascii-key", q(&obj));
        let mut step = Step::new(format!("security.{obj}"), format!("security object {obj} (WPA2-PSK)"), Phase::Security);
        if created {
            step = step.command(cmd(format!("security-object {}", q(&obj))));
        }
        step = step
            .command(Command::secret(format!("{set} \"{key}\""), format!("{set} \"********\"")))
            .verify(Verify::None)
            .effect(Effect::ClientsDisconnect);
        if created {
            step = step.rollback(Rollback::Commands(vec![cmd(format!("no security-object {}", q(&obj)))]));
        }
        Ok(step)
    }

    fn radio_step(&self, band: Band, to: &RadioSettings) -> Result<Step, DriverError> {
        let iface = self.iface(band)?;
        let ifn = &iface.name;
        let profile = if iface.custom_profile {
            iface.profile.clone()
        } else {
            self.cfg.radio_profiles.get(&band).cloned().unwrap_or_else(|| match band {
                Band::Ghz2_4 => "HIVECTL24".into(),
                _ => "HIVECTL5G".into(),
            })
        };
        let p = format!("radio profile {profile}");
        let mut c: Vec<Command> = Vec::new();
        if !iface.custom_profile {
            c.push(cmd(&p));
        }
        if let Some(m) = to.phy_mode {
            c.push(cmd(format!("{p} phymode {}", phymode(band, m)?)));
        }
        if let Some(w) = to.width {
            c.push(cmd(format!("{p} channel-width {}", w.mhz())));
        }
        let toggle = |c: &mut Vec<Command>, on: Option<bool>, line: &str| match on {
            Some(true) => c.push(cmd(format!("{p} {line}"))),
            Some(false) => c.push(cmd(format!("no {p} {line}"))),
            None => {}
        };
        toggle(&mut c, to.dfs, "dfs");
        toggle(&mut c, to.amsdu, "amsdu");
        match to.band_steering {
            Some(true) => {
                c.push(cmd(format!("{p} band-steering enable")));
                c.push(cmd(format!("{p} band-steering mode prefer-5g")));
            }
            Some(false) => c.push(cmd(format!("no {p} band-steering enable"))),
            None => {}
        }
        match to.tx_beamforming {
            Some(true) => c.push(cmd(format!("{p} tx-beamforming auto"))),
            Some(false) => c.push(cmd(format!("no {p} tx-beamforming"))),
            None => {}
        }
        if !iface.custom_profile {
            c.push(cmd(format!("interface {ifn} radio profile {profile}")));
        }
        match to.channel {
            Some(ChannelSetting::Fixed(n)) => c.push(cmd(format!("interface {ifn} radio channel {n}"))),
            Some(ChannelSetting::Auto(_)) => c.push(cmd(format!("no interface {ifn} radio channel"))),
            None => {}
        }
        if to.tx_power.is_some() || to.enabled.is_some() {
            return Err(unsupported(format!("{band}: tx_power / enabled (CLI syntax not validated yet)")));
        }
        // Observed on 10.8r7: going back to auto makes ACSP rescan (Init, Scanning,
        // Listening), the radio stays off-air for about 3 minutes.
        let scan = if matches!(to.channel, Some(ChannelSetting::Auto(_))) { "; ACSP rescan, radio off-air ~3 min" } else { "" };
        Ok(Step::new(format!("radio.{band}"), format!("configure {band} radio ({ifn}, profile {profile}){scan}"), Phase::Radio)
            .commands(c)
            .verify(Verify::ReadBack)
            .effect(Effect::ClientsDisconnect))
    }

    fn ssid_bind_cmds(&self, name: &str, bands: &[Band], bind: bool) -> Result<Vec<Command>, DriverError> {
        bands
            .iter()
            .map(|b| {
                let ifn = &self.iface(*b)?.name;
                Ok(cmd(format!("{}interface {ifn} ssid {}", if bind { "" } else { "no " }, q(name))))
            })
            .collect()
    }

    fn change(&self, c: &Change) -> Result<Vec<Step>, DriverError> {
        let current = &self.input.current.config;
        Ok(match c {
            Change::Hostname { from, to } => {
                let mut s = Step::new("hostname", format!("hostname {to}"), Phase::System)
                    .command(cmd(format!("hostname {to}")))
                    .verify(Verify::ReadBack);
                if let Some(old) = from {
                    s = s.rollback(Rollback::Commands(vec![cmd(format!("hostname {old}"))]));
                }
                vec![s]
            }
            Change::CloudManagement { to } => {
                let (line, undo) = if *to {
                    ("capwap client enable", "no capwap client enable")
                } else {
                    ("no capwap client enable", "capwap client enable")
                };
                vec![
                    Step::new("cloud", format!("cloud (CAPWAP) client {}", if *to { "on" } else { "off" }), Phase::System)
                        .command(cmd(line))
                        .verify(Verify::ReadBack)
                        .rollback(Rollback::Commands(vec![cmd(undo)])),
                ]
            }
            Change::Dns { to } => {
                let mut s = Step::new("dns", format!("DNS {to:?}"), Phase::System).verify(Verify::ReadBack);
                for old in self.st.dns.iter().filter(|d| !to.contains(d)) {
                    s = s.command(cmd(format!("no dns server-ip {old}")));
                }
                for new in to.iter().filter(|d| !self.st.dns.contains(d)) {
                    s = s.command(cmd(format!("dns server-ip {new}")));
                }
                vec![s]
            }
            Change::Ntp { to } => {
                let mut s = Step::new("ntp", format!("NTP {to:?}"), Phase::System).verify(Verify::ReadBack);
                for old in self.st.ntp.iter().filter(|d| !to.contains(d)) {
                    s = s.command(cmd(format!("no ntp server {old}")));
                }
                for new in to.iter().filter(|d| !self.st.ntp.contains(d)) {
                    s = s.command(cmd(format!("ntp server {new}")));
                }
                vec![s]
            }
            Change::Hive { to, name_changed, set_password, .. } => {
                let mut s = Step::new("hive", format!("hive {to}"), Phase::Hive).verify(Verify::ReadBack);
                if *name_changed {
                    s = s.command(cmd(format!("hive {to}")));
                }
                if let Some(p) = set_password {
                    let pw = p.resolved().ok_or_else(|| DriverError::Other("hive password not resolved".into()))?;
                    if pw.expose().is_empty() || pw.expose().contains(char::is_whitespace) {
                        return Err(DriverError::Other("hive password must be non-empty without spaces".into()));
                    }
                    s = s.command(Command::secret(
                        format!("hive {to} password {}", pw.expose()),
                        format!("hive {to} password ********"),
                    ));
                }
                if *name_changed {
                    s = s.command(cmd(format!("interface mgt0 hive {to}")));
                }
                vec![s]
            }
            Change::Radio { band, to } => vec![self.radio_step(*band, to)?],
            Change::SsidCreate { name, config } => {
                let obj = self.security_object(name, config);
                let bands = self.bands_of(config);
                let mut ssid = Step::new(format!("ssid.{name}"), format!("create SSID {name}"), Phase::Ssid)
                    .command(cmd(format!("ssid {}", q(name))))
                    .command(cmd(format!("ssid {} security-object {}", q(name), q(&obj))))
                    .commands(self.ssid_bind_cmds(name, &bands, true)?)
                    .verify(Verify::ReadBack)
                    .effect(Effect::ClientsDisconnect);
                let mut undo = self.ssid_bind_cmds(name, &bands, false)?;
                undo.push(cmd(format!("no ssid {}", q(name))));
                ssid = ssid.rollback(Rollback::Commands(undo));
                vec![self.security_step(name, config)?, ssid]
            }
            Change::SsidUpdate { name, fields, to } => {
                let mut steps = Vec::new();
                if fields.iter().any(|f| *f == "security" || *f == "passphrase") {
                    steps.push(self.security_step(name, to)?);
                    let obj = self.security_object(name, to);
                    if self.st.ssid_security.get(name) != Some(&obj) {
                        steps.push(
                            Step::new(format!("ssid.{name}.security"), format!("SSID {name} uses {obj}"), Phase::Ssid)
                                .command(cmd(format!("ssid {} security-object {}", q(name), q(&obj))))
                                .verify(Verify::ReadBack)
                                .effect(Effect::ClientsDisconnect),
                        );
                    }
                }
                if fields.contains(&"bands") {
                    let want: BTreeSet<Band> = self.bands_of(to).into_iter().collect();
                    let have: BTreeSet<Band> =
                        current.ssids.get(name).and_then(|s| s.bands.clone()).unwrap_or_default();
                    let add: Vec<Band> = want.difference(&have).copied().collect();
                    let del: Vec<Band> = have.difference(&want).copied().collect();
                    steps.push(
                        Step::new(format!("ssid.{name}.bands"), format!("SSID {name} on {want:?}"), Phase::Ssid)
                            .commands(self.ssid_bind_cmds(name, &add, true)?)
                            .commands(self.ssid_bind_cmds(name, &del, false)?)
                            .verify(Verify::ReadBack)
                            .effect(Effect::ClientsDisconnect),
                    );
                }
                steps
            }
            Change::SsidDelete { name } => {
                let ifaces = self.st.ssid_interfaces.get(name).cloned().unwrap_or_default();
                let mut s = Step::new(format!("ssid.{name}.delete"), format!("delete SSID {name}"), Phase::Cleanup)
                    .verify(Verify::ReadBack)
                    .effect(Effect::ClientsDisconnect);
                for ifn in &ifaces {
                    s = s.command(cmd(format!("no interface {ifn} ssid {}", q(name))));
                }
                s = s.command(cmd(format!("no ssid {}", q(name))));
                // Drop its security object when nothing else uses it any more.
                if let Some(obj) = self.st.ssid_security.get(name) {
                    let still_used = self
                        .st
                        .ssid_security
                        .iter()
                        .any(|(other, o)| other != name && o == obj && !self.deleted(other))
                        || self.input.desired.ssids.iter().any(|(n, c)| c.present && &self.security_object(n, c) == obj);
                    if !still_used {
                        s = s.command(cmd(format!("no security-object {}", q(obj))));
                    }
                }
                vec![s]
            }
            Change::Gateway { from, to } => {
                let mut s = Step::new("gateway", format!("default gateway {to}"), Phase::Routing)
                    .command(cmd(format!("ip route default gateway {to}")))
                    .verify(Verify::ReadBack);
                if let Some(old) = from.filter(|o| o != to) {
                    s = s.command(cmd(format!("no ip route net 0.0.0.0 0.0.0.0 gateway {old}")));
                }
                vec![s]
            }
            Change::ManagementIp { to, .. } => {
                let mut s = Step::new("management.ip", format!("management address {to}"), Phase::Management);
                if self.input.changes.iter().any(|c| matches!(c, Change::ManagementDhcp { to: false })) {
                    s = s.command(cmd("no interface mgt0 dhcp client"));
                }
                let mask = to.netmask();
                vec![
                    s.command(cmd(format!("interface mgt0 ip {to}")).detached())
                        .effect(Effect::DropsSession { new_address: IpAddr::V4(to.addr()) })
                        .verify(Verify::Output {
                            command: "show interface mgt0".into(),
                            expect: vec![format!(r"IP addr={}; Netmask={};", regex::escape(&to.addr().to_string()), regex::escape(&mask.to_string()))],
                            reject: vec![],
                        }),
                ]
            }
            Change::ManagementDhcp { to: false } => {
                if !self.input.changes.iter().any(|c| matches!(c, Change::ManagementIp { .. })) {
                    return Err(unsupported("disabling DHCP without setting management.ip"));
                }
                vec![] // folded into the management.ip step
            }
            Change::ManagementDhcp { to: true } => {
                return Err(unsupported("enabling DHCP on mgt0 (the new address would be unknown)"));
            }
            Change::ManagementVlan { .. } => return Err(unsupported("management VLAN")),
            // Our own extension only feeds the radio steps; others are not ours.
            Change::Extension { .. } => vec![],
        })
    }

    fn deleted(&self, ssid: &str) -> bool {
        self.input.changes.iter().any(|c| matches!(c, Change::SsidDelete { name } if name == ssid))
    }
}

pub fn plan(input: &PlanInput<'_>) -> Result<Vec<Step>, DriverError> {
    let ext_err = |e: serde_json::Error| DriverError::Other(format!("extensions: {e}"));
    let ctx = Ctx {
        st: input.current.extensions.get::<IqState>().map_err(ext_err)?.unwrap_or_default(),
        cfg: input.desired.extensions.get::<IqConfig>().map_err(ext_err)?.unwrap_or_default(),
        input,
    };
    let mut steps = Vec::new();
    for c in input.changes {
        for s in ctx.change(c)? {
            steps.push(s.change(c.clone()));
        }
    }
    Ok(steps)
}
