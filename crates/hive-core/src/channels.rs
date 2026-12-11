//! Automatic channel plan for N access points.
//!
//! 5 GHz: one block per AP at the requested width (clipped to what each AP
//! supports), blocks that do not overlap as long as there are enough of them,
//! non-DFS blocks first. 2.4 GHz: 1/6/11. Every AP is assumed to hear every
//! other one; when there are more APs than blocks, the least used block is
//! reused.

use serde::Serialize;

use crate::capabilities::{Capabilities, Feature};
use crate::model::{BLOCKS_5G_160, BLOCKS_5G_40, BLOCKS_5G_80, Band, Channel, ChannelWidth};

#[derive(Debug, Clone)]
pub struct ChannelPlanOptions {
    pub allow_dfs: bool,
    /// Skip EU weather-radar channels 120-128 (10 minute CAC).
    pub avoid_weather_radar: bool,
    pub width_5ghz: ChannelWidth,
}

impl Default for ChannelPlanOptions {
    fn default() -> Self {
        ChannelPlanOptions { allow_dfs: false, avoid_weather_radar: true, width_5ghz: ChannelWidth::Mhz80 }
    }
}

pub struct ApInput<'a> {
    pub name: &'a str,
    pub caps: &'a Capabilities,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Assignment {
    pub name: String,
    pub ghz2_4: Option<Channel>,
    pub ghz5: Option<Channel>,
    /// Set when a channel had to be shared with another AP.
    pub notes: Vec<String>,
}

pub fn plan_channels(aps: &[ApInput<'_>], opts: &ChannelPlanOptions) -> Vec<Assignment> {
    let c5: Vec<Vec<Channel>> = aps.iter().map(|ap| candidates_5ghz(ap.caps, opts)).collect();
    let c24: Vec<Vec<Channel>> = aps.iter().map(|ap| candidates_2ghz(ap.caps)).collect();
    let a5 = assign(&c5);
    let a24 = assign(&c24);

    aps.iter()
        .enumerate()
        .map(|(i, ap)| {
            let mut notes = Vec::new();
            for (band, picks) in [(Band::Ghz5, &a5), (Band::Ghz2_4, &a24)] {
                if let Some(ch) = picks[i] {
                    let shared: Vec<&str> = picks
                        .iter()
                        .enumerate()
                        .filter(|&(j, o)| j != i && o.is_some_and(|o| o.overlaps(&ch)))
                        .map(|(j, _)| aps[j].name)
                        .collect();
                    if !shared.is_empty() {
                        notes.push(format!("{band} {ch} overlaps with {}", shared.join(", ")));
                    }
                } else if ap.caps.bands.contains_key(&band) {
                    notes.push(format!("no usable {band} channel with these options"));
                }
            }
            Assignment { name: ap.name.to_string(), ghz2_4: a24[i], ghz5: a5[i], notes }
        })
        .collect()
}

fn candidates_5ghz(caps: &Capabilities, opts: &ChannelPlanOptions) -> Vec<Channel> {
    let Some(bc) = caps.bands.get(&Band::Ghz5) else { return Vec::new() };
    let width = opts.width_5ghz.min(bc.max_width);
    let starts: Vec<u16> = match width {
        ChannelWidth::Mhz20 => bc.channels.clone(),
        ChannelWidth::Mhz40 => BLOCKS_5G_40.to_vec(),
        ChannelWidth::Mhz80 => BLOCKS_5G_80.to_vec(),
        _ => BLOCKS_5G_160.to_vec(),
    };
    let dfs_ok = opts.allow_dfs && caps.has(Feature::Dfs);
    let mut out: Vec<Channel> = starts
        .into_iter()
        .map(|s| Channel::new(Band::Ghz5, s, width))
        .filter(|c| caps.supports_channel(c))
        .filter(|c| dfs_ok || !c.is_dfs())
        .filter(|c| !(opts.avoid_weather_radar && c.touches_weather_radar()))
        .collect();
    out.sort_by_key(|c| (c.is_dfs(), c.number));
    out
}

fn candidates_2ghz(caps: &Capabilities) -> Vec<Channel> {
    [1, 6, 11]
        .into_iter()
        .map(|n| Channel::new(Band::Ghz2_4, n, ChannelWidth::Mhz20))
        .filter(|c| caps.supports_channel(c))
        .collect()
}

/// Greedy assignment: most constrained AP first, each picks the candidate
/// overlapping the fewest already-assigned channels (ties: candidate order).
fn assign(candidates: &[Vec<Channel>]) -> Vec<Option<Channel>> {
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    order.sort_by_key(|&i| candidates[i].len());
    let mut picks: Vec<Option<Channel>> = vec![None; candidates.len()];
    for i in order {
        let best = candidates[i].iter().min_by_key(|c| picks.iter().flatten().filter(|p| p.overlaps(c)).count());
        picks[i] = best.copied();
    }
    picks
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::capabilities::BandCapabilities;

    /// ETSI channel set without U-NII-3 (typical FR/EU AP).
    fn eu_caps() -> Capabilities {
        let mut bands = BTreeMap::new();
        bands.insert(
            Band::Ghz5,
            BandCapabilities {
                radio_id: "wifi1".into(),
                max_width: ChannelWidth::Mhz80,
                channels: vec![36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140],
                tx_power_dbm: None,
            },
        );
        bands.insert(
            Band::Ghz2_4,
            BandCapabilities {
                radio_id: "wifi0".into(),
                max_width: ChannelWidth::Mhz40,
                channels: (1..=13).collect(),
                tx_power_dbm: None,
            },
        );
        Capabilities { bands, features: [Feature::Dfs].into(), security_modes: Default::default(), max_ssids_per_radio: 16 }
    }

    fn run(n: usize, opts: ChannelPlanOptions) -> Vec<Assignment> {
        let caps = eu_caps();
        let names: Vec<String> = (1..=n).map(|i| format!("ap{i}")).collect();
        let aps: Vec<ApInput> = names.iter().map(|n| ApInput { name: n, caps: &caps }).collect();
        plan_channels(&aps, &opts)
    }

    #[test]
    fn two_aps_with_dfs_get_disjoint_blocks() {
        let r = run(2, ChannelPlanOptions { allow_dfs: true, ..Default::default() });
        let (a, b) = (r[0].ghz5.unwrap(), r[1].ghz5.unwrap());
        assert!(!a.overlaps(&b));
        assert_eq!([a.number, b.number], [36, 52]);
        assert_eq!([r[0].ghz2_4.unwrap().number, r[1].ghz2_4.unwrap().number], [1, 6]);
        assert!(r.iter().all(|a| a.notes.is_empty()));
    }

    #[test]
    fn without_dfs_only_one_80mhz_block_exists_in_eu() {
        let r = run(2, ChannelPlanOptions::default());
        assert_eq!(r[0].ghz5.unwrap().number, 36);
        assert_eq!(r[1].ghz5.unwrap().number, 36);
        assert!(!r[0].notes.is_empty(), "sharing is reported");
    }

    #[test]
    fn weather_radar_block_is_skipped() {
        let r = run(4, ChannelPlanOptions { allow_dfs: true, ..Default::default() });
        let mut got: Vec<u16> = r.iter().map(|a| a.ghz5.unwrap().number).collect();
        got.sort();
        // 116-128 is weather radar, 132-144 is incomplete without 144: only
        // three blocks, the fourth AP reuses the first one.
        assert_eq!(got, vec![36, 36, 52, 100]);
        assert!(r.iter().any(|a| !a.notes.is_empty()));
    }
}
