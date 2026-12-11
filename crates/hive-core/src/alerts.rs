//! Alerts computed from one round of collected metrics.

use std::collections::BTreeSet;
use std::fmt;

use serde::Serialize;

use crate::driver::Metrics;
use crate::model::{Band, MacAddr};

/// One device's latest collection result.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub device: String,
    pub metrics: Result<Metrics, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum AlertKind {
    Unreachable { error: String },
    /// The vendor cloud agent (CAPWAP…) is enabled again.
    CloudEnabled,
    /// A client known to do 5 GHz is associated on 2.4 GHz.
    Client5GhzOn24 { mac: MacAddr },
    /// Two APs share spectrum on the same band.
    ChannelOverlap { band: Band, other: String, channel: String, other_channel: String },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Alert {
    pub device: String,
    #[serde(flatten)]
    pub kind: AlertKind,
}

impl Alert {
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            AlertKind::Unreachable { .. } => "unreachable",
            AlertKind::CloudEnabled => "cloud-enabled",
            AlertKind::Client5GhzOn24 { .. } => "client-5ghz-on-2.4ghz",
            AlertKind::ChannelOverlap { .. } => "channel-overlap",
        }
    }
}

impl fmt::Display for Alert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            AlertKind::Unreachable { error } => write!(f, "{}: unreachable ({error})", self.device),
            AlertKind::CloudEnabled => write!(f, "{}: cloud agent (CAPWAP) is enabled", self.device),
            AlertKind::Client5GhzOn24 { mac } => write!(f, "{}: 5 GHz-capable client {mac} is on 2.4 GHz", self.device),
            AlertKind::ChannelOverlap { band, other, channel, other_channel } => {
                write!(f, "{}: {band} {channel} overlaps {other} {other_channel}", self.device)
            }
        }
    }
}

/// Remembers clients seen on 5 GHz, so a later 2.4 GHz association of the
/// same MAC can be flagged.
#[derive(Debug, Default, Clone)]
pub struct ClientHistory {
    seen_5ghz: BTreeSet<MacAddr>,
}

impl ClientHistory {
    pub fn observe(&mut self, snaps: &[Snapshot]) {
        for s in snaps {
            if let Ok(m) = &s.metrics {
                self.seen_5ghz.extend(m.clients.iter().filter(|c| c.band == Some(Band::Ghz5)).map(|c| c.mac));
            }
        }
    }

    fn capable(&self, mac: &MacAddr, declared: Option<bool>) -> bool {
        declared == Some(true) || self.seen_5ghz.contains(mac)
    }
}

pub fn evaluate(snaps: &[Snapshot], history: &ClientHistory) -> Vec<Alert> {
    let mut out = Vec::new();
    for s in snaps {
        let device = s.device.clone();
        let m = match &s.metrics {
            Err(e) => {
                out.push(Alert { device, kind: AlertKind::Unreachable { error: e.clone() } });
                continue;
            }
            Ok(m) => m,
        };
        if m.cloud_enabled == Some(true) {
            out.push(Alert { device: device.clone(), kind: AlertKind::CloudEnabled });
        }
        for c in &m.clients {
            if c.band == Some(Band::Ghz2_4) && history.capable(&c.mac, c.supports_5ghz) {
                out.push(Alert { device: device.clone(), kind: AlertKind::Client5GhzOn24 { mac: c.mac } });
            }
        }
    }

    // Overlap between every pair of reachable APs (reported on both sides).
    let radios: Vec<(&str, crate::model::Channel)> = snaps
        .iter()
        .filter_map(|s| s.metrics.as_ref().ok().map(|m| (s.device.as_str(), m)))
        .flat_map(|(d, m)| m.radios.iter().filter(|r| r.enabled).filter_map(move |r| r.channel.map(|c| (d, c))))
        .collect();
    for (i, (d1, c1)) in radios.iter().enumerate() {
        for (j, (d2, c2)) in radios.iter().enumerate() {
            if i != j && d1 != d2 && c1.overlaps(c2) {
                out.push(Alert {
                    device: d1.to_string(),
                    kind: AlertKind::ChannelOverlap {
                        band: c1.band,
                        other: d2.to_string(),
                        channel: c1.to_string(),
                        other_channel: c2.to_string(),
                    },
                });
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Channel, ChannelWidth, Client, Radio};

    fn radio(band: Band, n: u16, w: ChannelWidth) -> Radio {
        Radio {
            id: "r".into(),
            band,
            enabled: true,
            channel: Some(Channel::new(band, n, w)),
            tx_power_dbm: None,
            noise_floor_dbm: None,
            utilization_pct: None,
        }
    }

    fn client(mac: &str, band: Band) -> Client {
        Client {
            mac: mac.parse().unwrap(),
            ip: None,
            hostname: None,
            ssid: None,
            radio_id: None,
            band: Some(band),
            channel: None,
            width: None,
            rssi_dbm: None,
            snr_db: None,
            tx_rate_mbps: None,
            rx_rate_mbps: None,
            supports_5ghz: None,
            phy_mode: None,
            connected_secs: None,
        }
    }

    #[test]
    fn overlap_cloud_unreachable_and_band() {
        let ap1 = Metrics {
            radios: vec![radio(Band::Ghz2_4, 1, ChannelWidth::Mhz20), radio(Band::Ghz5, 36, ChannelWidth::Mhz80)],
            clients: vec![client("aa:aa:aa:aa:aa:01", Band::Ghz5)],
            ..Default::default()
        };
        let ap2 = Metrics {
            radios: vec![radio(Band::Ghz2_4, 3, ChannelWidth::Mhz20), radio(Band::Ghz5, 100, ChannelWidth::Mhz80)],
            cloud_enabled: Some(true),
            ..Default::default()
        };
        let mut snaps = vec![
            Snapshot { device: "ap1".into(), metrics: Ok(ap1) },
            Snapshot { device: "ap2".into(), metrics: Ok(ap2) },
            Snapshot { device: "ap3".into(), metrics: Err("timeout".into()) },
        ];
        let mut h = ClientHistory::default();
        h.observe(&snaps);
        // The 5 GHz client roams to ap2's 2.4 GHz radio.
        snaps[1].metrics.as_mut().unwrap().clients.push(client("aa:aa:aa:aa:aa:01", Band::Ghz2_4));

        let kinds: Vec<(String, &str)> =
            evaluate(&snaps, &h).iter().map(|a| (a.device.clone(), a.kind_name())).collect();
        assert!(kinds.contains(&("ap1".into(), "channel-overlap")));
        assert!(kinds.contains(&("ap2".into(), "channel-overlap")));
        assert!(kinds.contains(&("ap2".into(), "cloud-enabled")));
        assert!(kinds.contains(&("ap2".into(), "client-5ghz-on-2.4ghz")));
        assert!(kinds.contains(&("ap3".into(), "unreachable")));
        assert_eq!(kinds.iter().filter(|k| k.1 == "channel-overlap").count(), 2, "5 GHz 36/100 do not overlap");
    }
}
