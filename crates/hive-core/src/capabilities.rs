//! What a given device (model + firmware) can do, and the check that turns a
//! desired configuration into "supported part" + explicit [`Unsupported`] list.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::model::{Band, Channel, ChannelSetting, ChannelWidth, DeviceConfig, SecurityMode};
use crate::plan::Unsupported;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Feature {
    Dfs,
    BandSteering,
    /// Controller-less roaming cluster (Aerohive hive, …).
    HiveRoaming,
    TxBeamforming,
    Amsdu,
    HiddenSsid,
    SsidVlan,
    ManagementVlan,
    /// The vendor cloud agent can be disabled.
    DisableCloud,
    StaticManagementIp,
    FixedTxPower,
    /// A radio can be switched off.
    RadioDisable,
    Pmf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BandCapabilities {
    /// Vendor radio interface serving this band.
    pub radio_id: String,
    pub max_width: ChannelWidth,
    /// Allowed 20 MHz channels (for the device's regulatory domain).
    pub channels: Vec<u16>,
    #[serde(default)]
    pub tx_power_dbm: Option<(i8, i8)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    pub bands: BTreeMap<Band, BandCapabilities>,
    pub features: BTreeSet<Feature>,
    pub security_modes: BTreeSet<SecurityMode>,
    /// Maximum number of SSIDs per radio.
    pub max_ssids_per_radio: usize,
}

impl Capabilities {
    pub fn has(&self, f: Feature) -> bool {
        self.features.contains(&f)
    }

    /// Can `channel` be used as-is on this device?
    pub fn supports_channel(&self, channel: &Channel) -> bool {
        let Some(bc) = self.bands.get(&channel.band) else { return false };
        if channel.width > bc.max_width {
            return false;
        }
        if channel.is_dfs() && !self.has(Feature::Dfs) {
            return false;
        }
        channel.subchannels().iter().all(|c| bc.channels.contains(c))
    }

    /// Splits `desired` into the part this device supports and the list of
    /// requested features it does not. Unsupported settings are removed from
    /// the returned config so the rest of the plan can still be computed.
    pub fn check(&self, desired: &DeviceConfig) -> (DeviceConfig, Vec<Unsupported>) {
        let mut out = desired.clone();
        let mut issues = Vec::new();
        let mut flag = |path: String, reason: String| issues.push(Unsupported { path, reason });

        if desired.cloud_management == Some(false) && !self.has(Feature::DisableCloud) {
            flag("cloud_management".into(), "the vendor cloud agent cannot be disabled on this device".into());
            out.cloud_management = None;
        }
        if desired.hive.is_some() && !self.has(Feature::HiveRoaming) {
            flag("hive".into(), "no controller-less roaming cluster on this device".into());
            out.hive = None;
        }
        let mgmt = &desired.management;
        if mgmt.ip.is_some() && !self.has(Feature::StaticManagementIp) {
            flag("management.ip".into(), "static management address not supported".into());
            out.management.ip = None;
        }
        if mgmt.vlan.is_some() && !self.has(Feature::ManagementVlan) {
            flag("management.vlan".into(), "management VLAN not supported".into());
            out.management.vlan = None;
        }

        for (band, r) in &desired.radios {
            let base = format!("radios.{band}");
            let Some(bc) = self.bands.get(band) else {
                flag(base, format!("no {band} radio on this device"));
                out.radios.remove(band);
                continue;
            };
            let o = out.radios.get_mut(band).expect("cloned");
            if let Some(w) = r.width
                && w > bc.max_width
            {
                flag(format!("{base}.width"), format!("{w} requested, device maximum is {}", bc.max_width));
                o.width = None;
            }
            if let Some(ChannelSetting::Fixed(n)) = r.channel {
                let width = o.width.unwrap_or(ChannelWidth::Mhz20);
                let ch = Channel::new(*band, n, width);
                if !ch.subchannels().iter().all(|c| bc.channels.contains(c)) {
                    flag(
                        format!("{base}.channel"),
                        format!("channel {ch} is not allowed (allowed: {:?})", bc.channels),
                    );
                    o.channel = None;
                } else if ch.is_dfs() && !self.has(Feature::Dfs) {
                    flag(format!("{base}.channel"), format!("channel {ch} needs DFS, not supported"));
                    o.channel = None;
                }
            }
            if r.enabled == Some(false) && !self.has(Feature::RadioDisable) {
                flag(format!("{base}.enabled"), "switching a radio off is not supported".into());
                o.enabled = None;
            }
            if r.dfs == Some(true) && !self.has(Feature::Dfs) {
                flag(format!("{base}.dfs"), "DFS not supported".into());
                o.dfs = None;
            }
            if r.band_steering == Some(true) && !self.has(Feature::BandSteering) {
                flag(format!("{base}.band_steering"), "band steering not supported".into());
                o.band_steering = None;
            }
            if r.tx_beamforming == Some(true) && !self.has(Feature::TxBeamforming) {
                flag(format!("{base}.tx_beamforming"), "TX beamforming not supported".into());
                o.tx_beamforming = None;
            }
            if r.amsdu == Some(true) && !self.has(Feature::Amsdu) {
                flag(format!("{base}.amsdu"), "A-MSDU not supported".into());
                o.amsdu = None;
            }
            if let Some(crate::model::PowerSetting::Dbm(d)) = r.tx_power {
                if !self.has(Feature::FixedTxPower) {
                    flag(format!("{base}.tx_power"), "fixed TX power not supported".into());
                    o.tx_power = None;
                } else if let Some((lo, hi)) = bc.tx_power_dbm
                    && !(lo..=hi).contains(&d)
                {
                    flag(format!("{base}.tx_power"), format!("{d} dBm outside {lo}..={hi} dBm"));
                    o.tx_power = None;
                }
            }
        }

        let mut per_band: BTreeMap<Band, usize> = BTreeMap::new();
        for (name, s) in &desired.ssids {
            let base = format!("ssids.{name}");
            if !s.present {
                continue;
            }
            let mut drop_ssid = false;
            if let Some(sec) = &s.security
                && !self.security_modes.contains(&sec.mode)
            {
                flag(format!("{base}.security.mode"), format!("{} not supported", sec.mode));
                drop_ssid = true;
            }
            if s.hidden == Some(true) && !self.has(Feature::HiddenSsid) {
                flag(format!("{base}.hidden"), "hidden SSIDs not supported".into());
                if let Some(o) = out.ssids.get_mut(name) {
                    o.hidden = None;
                }
            }
            if s.vlan.is_some() && !self.has(Feature::SsidVlan) {
                flag(format!("{base}.vlan"), "per-SSID VLAN not supported".into());
                if let Some(o) = out.ssids.get_mut(name) {
                    o.vlan = None;
                }
            }
            let bands: Vec<Band> = match &s.bands {
                Some(b) => b.iter().copied().collect(),
                None => self.bands.keys().copied().collect(),
            };
            for b in &bands {
                if !self.bands.contains_key(b) {
                    flag(format!("{base}.bands"), format!("no {b} radio on this device"));
                }
                *per_band.entry(*b).or_default() += 1;
            }
            if drop_ssid {
                out.ssids.remove(name);
            }
        }
        for (band, n) in per_band {
            if n > self.max_ssids_per_radio {
                flag(
                    format!("ssids@{band}"),
                    format!("{n} SSIDs requested on {band}, device maximum is {}", self.max_ssids_per_radio),
                );
            }
        }

        (out, issues)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RadioSettings;

    fn caps() -> Capabilities {
        let mut bands = BTreeMap::new();
        bands.insert(
            Band::Ghz5,
            BandCapabilities {
                radio_id: "wifi1".into(),
                max_width: ChannelWidth::Mhz80,
                channels: vec![36, 40, 44, 48, 52, 56, 60, 64],
                tx_power_dbm: Some((1, 20)),
            },
        );
        Capabilities {
            bands,
            features: [Feature::FixedTxPower].into(),
            security_modes: [SecurityMode::Wpa2Personal].into(),
            max_ssids_per_radio: 4,
        }
    }

    #[test]
    fn flags_unsupported_and_keeps_the_rest() {
        let mut d = DeviceConfig::default();
        d.radios.insert(
            Band::Ghz5,
            RadioSettings {
                channel: Some(ChannelSetting::Fixed(52)),
                width: Some(ChannelWidth::Mhz160),
                tx_power: Some(crate::model::PowerSetting::Dbm(10)),
                ..Default::default()
            },
        );
        d.radios.insert(Band::Ghz6, RadioSettings::default());
        let (out, issues) = caps().check(&d);
        let paths: Vec<_> = issues.iter().map(|i| i.path.as_str()).collect();
        assert!(paths.contains(&"radios.5ghz.width"));
        assert!(paths.contains(&"radios.5ghz.channel"), "52 is DFS and DFS is not a feature");
        assert!(paths.contains(&"radios.6ghz"));
        assert_eq!(out.radios[&Band::Ghz5].tx_power, Some(crate::model::PowerSetting::Dbm(10)));
        assert!(!out.radios.contains_key(&Band::Ghz6));
    }
}
