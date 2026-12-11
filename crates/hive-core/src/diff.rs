//! Neutral diff between a desired [`DeviceConfig`] and an observed one.
//!
//! Drivers receive the resulting [`Change`]s and only have to translate each
//! one into vendor commands.

use std::collections::BTreeSet;
use std::fmt;
use std::net::Ipv4Addr;

use ipnet::Ipv4Net;
use serde::Serialize;

use crate::model::{Band, DeviceConfig, RadioSettings, SsidConfig};
use crate::secret::SecretValue;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum Change {
    Hostname { from: Option<String>, to: String },
    CloudManagement { to: bool },
    ManagementIp { from: Option<Ipv4Net>, to: Ipv4Net },
    ManagementDhcp { to: bool },
    ManagementVlan { from: Option<u16>, to: u16 },
    Gateway { from: Option<Ipv4Addr>, to: Ipv4Addr },
    Dns { to: Vec<Ipv4Addr> },
    Ntp { to: Vec<String> },
    /// `name_changed` and/or `password` (resolved) to push.
    Hive { from: Option<String>, to: String, name_changed: bool, set_password: Option<SecretValue> },
    /// Only the fields that differ are `Some` in `to`.
    Radio { band: Band, to: RadioSettings },
    SsidCreate { name: String, config: SsidConfig },
    /// `fields` lists what differs; `to` is the full desired SSID.
    SsidUpdate { name: String, fields: Vec<&'static str>, to: SsidConfig },
    SsidDelete { name: String },
    /// A driver extension block whose desired value differs from the observed one.
    Extension { key: String, from: Option<serde_json::Value>, to: serde_json::Value },
}

impl Change {
    /// Fine-grained keys used to check, after applying, that a change is gone.
    pub fn keys(&self) -> Vec<String> {
        match self {
            Change::Hostname { .. } => vec!["hostname".into()],
            Change::CloudManagement { .. } => vec!["cloud_management".into()],
            Change::ManagementIp { .. } => vec!["management.ip".into()],
            Change::ManagementDhcp { .. } => vec!["management.dhcp".into()],
            Change::ManagementVlan { .. } => vec!["management.vlan".into()],
            Change::Gateway { .. } => vec!["management.gateway".into()],
            Change::Dns { .. } => vec!["management.dns".into()],
            Change::Ntp { .. } => vec!["management.ntp".into()],
            Change::Hive { name_changed, set_password, .. } => {
                let mut k = Vec::new();
                if *name_changed {
                    k.push("hive.name".into());
                }
                if set_password.is_some() {
                    k.push("hive.password".into());
                }
                k
            }
            Change::Radio { band, to } => radio_fields(to).into_iter().map(|f| format!("radios.{band}.{f}")).collect(),
            Change::SsidCreate { name, .. } | Change::SsidDelete { name } => vec![format!("ssids.{name}")],
            Change::SsidUpdate { name, fields, .. } => fields.iter().map(|f| format!("ssids.{name}.{f}")).collect(),
            Change::Extension { key, .. } => vec![format!("extensions.{key}")],
        }
    }
}

fn radio_fields(r: &RadioSettings) -> Vec<&'static str> {
    let mut f = Vec::new();
    macro_rules! push {
        ($($name:ident),*) => { $( if r.$name.is_some() { f.push(stringify!($name)); } )* };
    }
    push!(enabled, channel, width, tx_power, phy_mode, dfs, band_steering, tx_beamforming, amsdu);
    f
}

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let opt = |o: Option<String>| o.unwrap_or_else(|| "?".into());
        match self {
            Change::Hostname { from, to } => write!(f, "hostname {} -> {to}", opt(from.clone())),
            Change::CloudManagement { to } => write!(f, "cloud management -> {}", if *to { "on" } else { "off" }),
            Change::ManagementIp { from, to } => write!(f, "management ip {} -> {to}", opt(from.map(|i| i.to_string()))),
            Change::ManagementDhcp { to } => write!(f, "management dhcp -> {to}"),
            Change::ManagementVlan { from, to } => write!(f, "management vlan {} -> {to}", opt(from.map(|v| v.to_string()))),
            Change::Gateway { from, to } => write!(f, "gateway {} -> {to}", opt(from.map(|g| g.to_string()))),
            Change::Dns { to } => write!(f, "dns -> {to:?}"),
            Change::Ntp { to } => write!(f, "ntp -> {to:?}"),
            Change::Hive { from, to, name_changed, set_password } => {
                if *name_changed {
                    write!(f, "hive {} -> {to}", opt(from.clone()))?;
                } else {
                    write!(f, "hive {to}")?;
                }
                if set_password.is_some() {
                    write!(f, " (set password)")?;
                }
                Ok(())
            }
            Change::Radio { band, to } => {
                write!(f, "radio {band}:")?;
                if let Some(v) = to.enabled {
                    write!(f, " enabled={v}")?;
                }
                if let Some(v) = to.channel {
                    write!(f, " channel={v}")?;
                }
                if let Some(v) = to.width {
                    write!(f, " width={}", v.mhz())?;
                }
                if let Some(v) = to.tx_power {
                    write!(f, " tx_power={v}")?;
                }
                if let Some(v) = to.phy_mode {
                    write!(f, " phy_mode={v:?}")?;
                }
                for (name, v) in [
                    ("dfs", to.dfs),
                    ("band_steering", to.band_steering),
                    ("tx_beamforming", to.tx_beamforming),
                    ("amsdu", to.amsdu),
                ] {
                    if let Some(v) = v {
                        write!(f, " {name}={v}")?;
                    }
                }
                Ok(())
            }
            Change::SsidCreate { name, .. } => write!(f, "create ssid {name}"),
            Change::SsidUpdate { name, fields, .. } => write!(f, "update ssid {name} ({})", fields.join(", ")),
            Change::SsidDelete { name } => write!(f, "delete ssid {name}"),
            Change::Extension { key, .. } => write!(f, "extension {key}"),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DiffOptions {
    /// Push passphrases the device cannot show us (otherwise only pushed when
    /// the object is created, with a warning).
    pub force_secrets: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Diff {
    pub changes: Vec<Change>,
    pub warnings: Vec<String>,
}

/// Compute the changes needed to go from `observed` to `desired`.
/// Only fields set in `desired` are considered.
pub fn diff(desired: &DeviceConfig, observed: &DeviceConfig, opts: &DiffOptions) -> Diff {
    let mut d = Diff::default();
    let ch = &mut d.changes;

    if let Some(h) = &desired.hostname
        && observed.hostname.as_ref() != Some(h)
    {
        ch.push(Change::Hostname { from: observed.hostname.clone(), to: h.clone() });
    }
    if let Some(c) = desired.cloud_management
        && observed.cloud_management != Some(c)
    {
        ch.push(Change::CloudManagement { to: c });
    }

    let (dm, om) = (&desired.management, &observed.management);
    if let Some(v) = dm.vlan
        && om.vlan != Some(v)
    {
        ch.push(Change::ManagementVlan { from: om.vlan, to: v });
    }
    if let Some(v) = &dm.dns
        && om.dns.as_ref() != Some(v)
    {
        ch.push(Change::Dns { to: v.clone() });
    }
    if let Some(v) = &dm.ntp
        && om.ntp.as_ref() != Some(v)
    {
        ch.push(Change::Ntp { to: v.clone() });
    }
    if let Some(v) = dm.gateway
        && om.gateway != Some(v)
    {
        ch.push(Change::Gateway { from: om.gateway, to: v });
    }
    if let Some(v) = dm.dhcp
        && om.dhcp != Some(v)
    {
        ch.push(Change::ManagementDhcp { to: v });
    }
    if let Some(v) = dm.ip
        && om.ip != Some(v)
    {
        ch.push(Change::ManagementIp { from: om.ip, to: v });
    }

    if let Some(h) = &desired.hive {
        let observed_name = observed.hive.as_ref().map(|o| o.name.clone());
        let name_changed = observed_name.as_deref() != Some(h.name.as_str());
        let observed_pw = observed.hive.as_ref().and_then(|o| o.password.clone());
        let set_password = match (&h.password, observed_pw) {
            (None, _) => None,
            (Some(p), _) if name_changed => Some(p.clone()),
            (Some(p), None) => Some(p.clone()),
            (Some(p), Some(o)) => match SecretValue::matches(p, &o) {
                Some(true) => None,
                Some(false) => Some(p.clone()),
                None if opts.force_secrets => Some(p.clone()),
                None => {
                    d.warnings.push(format!(
                        "hive {}: the device does not reveal its password; not pushed (use --force-secrets)",
                        h.name
                    ));
                    None
                }
            },
        };
        if name_changed || set_password.is_some() {
            ch.push(Change::Hive { from: observed_name, to: h.name.clone(), name_changed, set_password });
        }
    }

    for (band, want) in &desired.radios {
        let have = observed.radios.get(band).cloned().unwrap_or_default();
        let mut to = RadioSettings::default();
        macro_rules! cmp {
            ($($f:ident),*) => { $( if want.$f.is_some() && want.$f != have.$f { to.$f = want.$f; } )* };
        }
        cmp!(enabled, channel, width, tx_power, phy_mode, dfs, band_steering, tx_beamforming, amsdu);
        if to != RadioSettings::default() {
            ch.push(Change::Radio { band: *band, to });
        }
    }

    let mut deletes: BTreeSet<String> = BTreeSet::new();
    for (name, want) in &desired.ssids {
        let have = observed.ssids.get(name);
        if !want.present {
            if have.is_some() {
                deletes.insert(name.clone());
            }
            continue;
        }
        match have {
            None => ch.push(Change::SsidCreate { name: name.clone(), config: want.clone() }),
            Some(have) => {
                let fields = ssid_fields(name, want, have, opts, &mut d.warnings);
                if !fields.is_empty() {
                    ch.push(Change::SsidUpdate { name: name.clone(), fields, to: want.clone() });
                }
            }
        }
        if let Some(old) = &want.replaces
            && observed.ssids.contains_key(old)
            && !desired.ssids.contains_key(old)
        {
            deletes.insert(old.clone());
        }
    }
    if desired.prune_ssids == Some(true) {
        for name in observed.ssids.keys() {
            if !desired.ssids.contains_key(name) {
                deletes.insert(name.clone());
            }
        }
    }
    ch.extend(deletes.into_iter().map(|name| Change::SsidDelete { name }));

    for (key, want) in &desired.extensions.0 {
        let have = observed.extensions.raw(key);
        if have != Some(want) {
            ch.push(Change::Extension { key: key.clone(), from: have.cloned(), to: want.clone() });
        }
    }

    d
}

fn ssid_fields(
    name: &str,
    want: &SsidConfig,
    have: &SsidConfig,
    opts: &DiffOptions,
    warnings: &mut Vec<String>,
) -> Vec<&'static str> {
    let mut f = Vec::new();
    if want.bands.is_some() && want.bands != have.bands {
        f.push("bands");
    }
    if want.hidden.is_some() && want.hidden != have.hidden {
        f.push("hidden");
    }
    if want.vlan.is_some() && want.vlan != have.vlan {
        f.push("vlan");
    }
    if let Some(ws) = &want.security {
        match &have.security {
            None => f.push("security"),
            Some(hs) => {
                let name_differs = ws.name.is_some() && ws.name != hs.name;
                let pmf_differs = ws.pmf.is_some() && ws.pmf != hs.pmf;
                if ws.mode != hs.mode || name_differs || pmf_differs {
                    f.push("security");
                } else if let Some(wp) = &ws.passphrase {
                    let same = hs.passphrase.as_ref().and_then(|hp| SecretValue::matches(wp, hp));
                    match same {
                        Some(true) => {}
                        Some(false) => f.push("passphrase"),
                        None if opts.force_secrets => f.push("passphrase"),
                        None => warnings.push(format!(
                            "ssid {name}: the device does not reveal its passphrase; not pushed (use --force-secrets)"
                        )),
                    }
                }
            }
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ChannelSetting, ChannelWidth, SecurityMode, SecurityProfile};
    use crate::secret::Secret;

    fn psk(s: &str) -> SecretValue {
        SecretValue::Resolved(Secret::new(s))
    }

    #[test]
    fn only_desired_fields_count() {
        let mut want = DeviceConfig::default();
        want.radios.insert(
            Band::Ghz5,
            RadioSettings { channel: Some(ChannelSetting::Fixed(36)), width: Some(ChannelWidth::Mhz80), ..Default::default() },
        );
        let mut have = DeviceConfig::default();
        have.radios.insert(
            Band::Ghz5,
            RadioSettings {
                channel: Some(ChannelSetting::Fixed(100)),
                width: Some(ChannelWidth::Mhz80),
                dfs: Some(true),
                ..Default::default()
            },
        );
        let d = diff(&want, &have, &DiffOptions::default());
        assert_eq!(d.changes.len(), 1);
        assert_eq!(d.changes[0].keys(), vec!["radios.5ghz.channel"]);
    }

    #[test]
    fn ssid_replace_creates_then_deletes() {
        let mut want = DeviceConfig::default();
        want.ssids.insert(
            "Neuf".into(),
            SsidConfig { replaces: Some("Vieux".into()), ..Default::default() },
        );
        let mut have = DeviceConfig::default();
        have.ssids.insert("Vieux".into(), SsidConfig::default());
        let d = diff(&want, &have, &DiffOptions::default());
        assert!(matches!(&d.changes[0], Change::SsidCreate { name, .. } if name == "Neuf"));
        assert!(matches!(&d.changes[1], Change::SsidDelete { name } if name == "Vieux"));
    }

    #[test]
    fn hidden_passphrase_needs_force() {
        let sec = |p| SecurityProfile { name: None, mode: SecurityMode::Wpa2Personal, passphrase: Some(p), pmf: None };
        let mut want = DeviceConfig::default();
        want.ssids.insert("S".into(), SsidConfig { security: Some(sec(psk("x"))), ..Default::default() });
        let mut have = DeviceConfig::default();
        have.ssids.insert("S".into(), SsidConfig { security: Some(sec(SecretValue::Unknown)), ..Default::default() });

        let d = diff(&want, &have, &DiffOptions::default());
        assert!(d.changes.is_empty());
        assert_eq!(d.warnings.len(), 1);

        let d = diff(&want, &have, &DiffOptions { force_secrets: true });
        assert!(matches!(&d.changes[0], Change::SsidUpdate { fields, .. } if fields == &["passphrase"]));
    }
}
