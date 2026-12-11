//! Vendor-neutral data model.
//!
//! [`DeviceConfig`] is used both for the *desired* state (one layer of the
//! `global → group → device` merge) and for the *observed* configuration read
//! from a device: every field is optional, `None` meaning "not managed" on the
//! desired side and "unknown" on the observed side. Operational data that only
//! exists on a live device (clients, neighbours, actual channel…) lives in
//! [`DeviceState`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr};

use ipnet::Ipv4Net;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::secret::SecretValue;

// ---------------------------------------------------------------------------
// Bands, widths, channels
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Band {
    #[serde(rename = "2.4ghz", alias = "2g", alias = "2.4")]
    Ghz2_4,
    #[serde(rename = "5ghz", alias = "5g", alias = "5")]
    Ghz5,
    #[serde(rename = "6ghz", alias = "6g", alias = "6")]
    Ghz6,
}

impl fmt::Display for Band {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Band::Ghz2_4 => "2.4ghz",
            Band::Ghz5 => "5ghz",
            Band::Ghz6 => "6ghz",
        })
    }
}

/// Channel width in MHz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub enum ChannelWidth {
    Mhz20,
    Mhz40,
    Mhz80,
    Mhz160,
    Mhz320,
}

impl ChannelWidth {
    pub fn mhz(self) -> u16 {
        match self {
            ChannelWidth::Mhz20 => 20,
            ChannelWidth::Mhz40 => 40,
            ChannelWidth::Mhz80 => 80,
            ChannelWidth::Mhz160 => 160,
            ChannelWidth::Mhz320 => 320,
        }
    }

    /// Number of 20 MHz sub-channels covered.
    pub fn subchannel_count(self) -> u16 {
        self.mhz() / 20
    }
}

impl TryFrom<u16> for ChannelWidth {
    type Error = String;
    fn try_from(v: u16) -> Result<Self, Self::Error> {
        Ok(match v {
            20 => ChannelWidth::Mhz20,
            40 => ChannelWidth::Mhz40,
            80 => ChannelWidth::Mhz80,
            160 => ChannelWidth::Mhz160,
            320 => ChannelWidth::Mhz320,
            other => return Err(format!("unsupported channel width {other} MHz")),
        })
    }
}

impl From<ChannelWidth> for u16 {
    fn from(w: ChannelWidth) -> u16 {
        w.mhz()
    }
}

impl fmt::Display for ChannelWidth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} MHz", self.mhz())
    }
}

/// An operating channel: primary 20 MHz channel number plus width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Channel {
    pub band: Band,
    pub number: u16,
    pub width: ChannelWidth,
}

/// 5 GHz bonding blocks (first 20 MHz channel of each block), per width.
pub(crate) const BLOCKS_5G_40: &[u16] = &[36, 44, 52, 60, 100, 108, 116, 124, 132, 140, 149, 157, 165, 173];
pub(crate) const BLOCKS_5G_80: &[u16] = &[36, 52, 100, 116, 132, 149, 165];
pub(crate) const BLOCKS_5G_160: &[u16] = &[36, 100, 149];

impl Channel {
    pub fn new(band: Band, number: u16, width: ChannelWidth) -> Self {
        Self { band, number, width }
    }

    /// Centre frequency (MHz) of a single 20 MHz channel.
    pub fn freq_of(band: Band, number: u16) -> u32 {
        let n = u32::from(number);
        match band {
            Band::Ghz2_4 if number == 14 => 2484,
            Band::Ghz2_4 => 2407 + 5 * n,
            Band::Ghz5 => 5000 + 5 * n,
            Band::Ghz6 => 5950 + 5 * n,
        }
    }

    /// The 20 MHz channels occupied by this channel, lowest first.
    pub fn subchannels(&self) -> Vec<u16> {
        let k = self.width.subchannel_count();
        if k == 1 {
            return vec![self.number];
        }
        match self.band {
            Band::Ghz2_4 => {
                // 40 MHz on 2.4 GHz: secondary above for low channels, below otherwise.
                if self.number <= 7 {
                    vec![self.number, self.number + 4]
                } else {
                    vec![self.number - 4, self.number]
                }
            }
            Band::Ghz5 => {
                let blocks = match self.width {
                    ChannelWidth::Mhz40 => BLOCKS_5G_40,
                    ChannelWidth::Mhz80 => BLOCKS_5G_80,
                    _ => BLOCKS_5G_160,
                };
                let start = blocks
                    .iter()
                    .copied()
                    .find(|&s| self.number >= s && self.number < s + 4 * k)
                    .unwrap_or(self.number);
                (0..k).map(|i| start + 4 * i).collect()
            }
            Band::Ghz6 => {
                let idx = (self.number.saturating_sub(1)) / 4;
                let start_idx = idx / k * k;
                (0..k).map(|i| 1 + 4 * (start_idx + i)).collect()
            }
        }
    }

    /// Occupied frequency range in MHz `[low, high)`.
    pub fn freq_range(&self) -> (u32, u32) {
        let subs = self.subchannels();
        let lo = Self::freq_of(self.band, subs[0]) - 10;
        let hi = Self::freq_of(self.band, subs[subs.len() - 1]) + 10;
        (lo, hi)
    }

    /// True when both channels share spectrum.
    pub fn overlaps(&self, other: &Channel) -> bool {
        if self.band != other.band {
            return false;
        }
        let (a_lo, a_hi) = self.freq_range();
        let (b_lo, b_hi) = other.freq_range();
        a_lo < b_hi && b_lo < a_hi
    }

    /// True when any sub-channel requires DFS (ETSI/FCC U-NII-2A and U-NII-2C).
    pub fn is_dfs(&self) -> bool {
        self.band == Band::Ghz5 && self.subchannels().iter().any(|&c| is_dfs_channel(c))
    }

    /// True when any sub-channel is in the EU weather-radar range (10 min CAC).
    pub fn touches_weather_radar(&self) -> bool {
        self.band == Band::Ghz5 && self.subchannels().iter().any(|&c| (120..=128).contains(&c))
    }
}

pub fn is_dfs_channel(c: u16) -> bool {
    (52..=144).contains(&c)
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.number, self.width.mhz())
    }
}

/// Channel setting: a fixed channel number or automatic selection (ACS/ACSP).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ChannelSetting {
    Fixed(u16),
    Auto(AutoKeyword),
}

impl ChannelSetting {
    pub const AUTO: ChannelSetting = ChannelSetting::Auto(AutoKeyword::Auto);
    pub fn fixed(self) -> Option<u16> {
        match self {
            ChannelSetting::Fixed(c) => Some(c),
            ChannelSetting::Auto(_) => None,
        }
    }
}

impl fmt::Display for ChannelSetting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChannelSetting::Fixed(c) => write!(f, "{c}"),
            ChannelSetting::Auto(_) => f.write_str("auto"),
        }
    }
}

/// Transmit power: fixed dBm or automatic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PowerSetting {
    Dbm(i8),
    Auto(AutoKeyword),
}

impl fmt::Display for PowerSetting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PowerSetting::Dbm(d) => write!(f, "{d} dBm"),
            PowerSetting::Auto(_) => f.write_str("auto"),
        }
    }
}

/// The literal `auto` in YAML.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoKeyword {
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PhyMode {
    /// 802.11b/g
    Bg,
    /// 802.11a
    A,
    /// 802.11n (Wi-Fi 4)
    N,
    /// 802.11ac (Wi-Fi 5)
    Ac,
    /// 802.11ax (Wi-Fi 6/6E)
    Ax,
    /// 802.11be (Wi-Fi 7)
    Be,
}

// ---------------------------------------------------------------------------
// Configuration (desired layer *and* observed config)
// ---------------------------------------------------------------------------

/// Device configuration. All fields optional; see the module documentation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    #[serde(default, skip_serializing_if = "ManagementConfig::is_empty")]
    pub management: ManagementConfig,
    /// `false` = make sure the device never phones home to a vendor cloud.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_management: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hive: Option<HiveConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub radios: BTreeMap<Band, RadioSettings>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ssids: BTreeMap<String, SsidConfig>,
    /// When true, SSIDs present on the device but absent from the desired
    /// config are deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prune_ssids: Option<bool>,
    #[serde(default, skip_serializing_if = "Extensions::is_empty")]
    pub extensions: Extensions,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagementConfig {
    /// Static management address. Changing it drops the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip: Option<Ipv4Net>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<Ipv4Addr>,
    /// DHCP client on the management interface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dhcp: Option<bool>,
    /// Management VLAN; `None` = untagged/native.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlan: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns: Option<Vec<Ipv4Addr>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ntp: Option<Vec<String>>,
}

impl ManagementConfig {
    pub fn is_empty(&self) -> bool {
        self == &ManagementConfig::default()
    }
}

/// Controller-less cluster (Aerohive "hive", other vendors' mesh/roaming group).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HiveConfig {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<SecretValue>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RadioSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<ChannelSetting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<ChannelWidth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx_power: Option<PowerSetting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phy_mode: Option<PhyMode>,
    /// Allow DFS channels for automatic selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dfs: Option<bool>,
    /// Steer dual-band clients to 5 GHz.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band_steering: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx_beamforming: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amsdu: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SsidConfig {
    /// `false` = make sure this SSID does not exist.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub present: bool,
    /// Bands the SSID is broadcast on; `None` = every band.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bands: Option<BTreeSet<Band>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlan: Option<u16>,
    /// Name of an SSID this one replaces (SSIDs often cannot be renamed:
    /// the new one is created first, then the old one deleted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
}

impl Default for SsidConfig {
    fn default() -> Self {
        SsidConfig { present: true, bands: None, security: None, hidden: None, vlan: None, replaces: None }
    }
}

fn default_true() -> bool {
    true
}
fn is_true(b: &bool) -> bool {
    *b
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecurityMode {
    Open,
    Wpa2Personal,
    Wpa3Personal,
    /// WPA2/WPA3 transition mode.
    Wpa2Wpa3Personal,
    Wpa2Enterprise,
    Wpa3Enterprise,
}

impl SecurityMode {
    pub fn needs_passphrase(self) -> bool {
        matches!(
            self,
            SecurityMode::Wpa2Personal | SecurityMode::Wpa3Personal | SecurityMode::Wpa2Wpa3Personal
        )
    }
}

impl fmt::Display for SecurityMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = serde_json::to_value(self).ok();
        f.write_str(s.as_ref().and_then(|v| v.as_str()).unwrap_or("?"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pmf {
    Disabled,
    Optional,
    Required,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecurityProfile {
    /// Vendor object name (e.g. IQ Engine `security-object`). Drivers derive
    /// one from the SSID name when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub mode: SecurityMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<SecretValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pmf: Option<Pmf>,
}

// ---------------------------------------------------------------------------
// Extensions
// ---------------------------------------------------------------------------

/// Vendor-specific data, keyed by driver id. Drivers read and write their own
/// typed struct through [`Extensions::get`] / [`Extensions::set`]; the core
/// never looks inside.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Extensions(pub BTreeMap<String, serde_json::Value>);

/// Implemented by a driver's typed extension struct.
pub trait Extension: Serialize + DeserializeOwned {
    /// Key under `extensions:` – by convention the driver id.
    const KEY: &'static str;
}

impl Extensions {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get<T: Extension>(&self) -> Result<Option<T>, serde_json::Error> {
        self.0.get(T::KEY).map(|v| serde_json::from_value(v.clone())).transpose()
    }

    pub fn set<T: Extension>(&mut self, value: &T) -> Result<(), serde_json::Error> {
        self.0.insert(T::KEY.to_string(), serde_json::to_value(value)?);
        Ok(())
    }

    pub fn raw(&self, key: &str) -> Option<&serde_json::Value> {
        self.0.get(key)
    }
}

// ---------------------------------------------------------------------------
// Identity and live state
// ---------------------------------------------------------------------------

/// Result of [`crate::Driver::detect`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// Driver id that recognised the device.
    pub driver: String,
    pub vendor: String,
    pub model: String,
    pub firmware: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<MacAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// The device still runs its factory configuration.
    #[serde(default)]
    pub factory_default: bool,
}

/// Everything read from a device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceState {
    pub info: DeviceInfo,
    /// Observed configuration, comparable with the desired [`DeviceConfig`].
    pub config: DeviceConfig,
    #[serde(default)]
    pub radios: Vec<Radio>,
    #[serde(default)]
    pub ssids: Vec<Ssid>,
    #[serde(default)]
    pub clients: Vec<Client>,
    #[serde(default)]
    pub neighbors: Vec<Neighbor>,
    /// `Some(true)` when a vendor-cloud agent is currently connected.
    #[serde(default)]
    pub cloud_connected: Option<bool>,
    #[serde(default)]
    pub uptime_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Extensions::is_empty")]
    pub extensions: Extensions,
}

impl DeviceState {
    pub fn new(info: DeviceInfo) -> Self {
        Self {
            info,
            config: DeviceConfig::default(),
            radios: Vec::new(),
            ssids: Vec::new(),
            clients: Vec::new(),
            neighbors: Vec::new(),
            cloud_connected: None,
            uptime_secs: None,
            extensions: Extensions::default(),
        }
    }
}

/// Operational view of a radio.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Radio {
    /// Vendor interface name (`wifi0`, `radio1`, `phy0`…).
    pub id: String,
    pub band: Band,
    pub enabled: bool,
    /// Channel currently in use (may differ from config with auto/DFS).
    pub channel: Option<Channel>,
    pub tx_power_dbm: Option<i8>,
    pub noise_floor_dbm: Option<i16>,
    /// Channel utilisation, percent.
    pub utilization_pct: Option<u8>,
}

/// Operational view of an SSID (one per SSID per radio).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ssid {
    pub name: String,
    pub radio_id: String,
    pub bssid: Option<MacAddr>,
    pub security: Option<SecurityMode>,
    pub clients: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Client {
    pub mac: MacAddr,
    pub ip: Option<IpAddr>,
    pub hostname: Option<String>,
    pub ssid: Option<String>,
    pub radio_id: Option<String>,
    pub band: Option<Band>,
    pub channel: Option<u16>,
    pub width: Option<ChannelWidth>,
    pub rssi_dbm: Option<i16>,
    pub snr_db: Option<i16>,
    pub tx_rate_mbps: Option<f64>,
    pub rx_rate_mbps: Option<f64>,
    /// Client advertised 5 GHz support (used by the "5 GHz client on 2.4" alert).
    pub supports_5ghz: Option<bool>,
    pub phy_mode: Option<PhyMode>,
    pub connected_secs: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NeighborKind {
    /// Member of the same controller-less cluster.
    HiveMember,
    /// Any other AP heard over the air.
    Foreign,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Neighbor {
    pub kind: NeighborKind,
    pub mac: MacAddr,
    pub hostname: Option<String>,
    pub ip: Option<IpAddr>,
    pub ssid: Option<String>,
    pub band: Option<Band>,
    pub channel: Option<u16>,
    pub rssi_dbm: Option<i16>,
    pub cluster: Option<String>,
}

// ---------------------------------------------------------------------------
// MAC address
// ---------------------------------------------------------------------------

/// MAC address. Parses `aa:bb:cc:dd:ee:ff`, `aa-bb-…` and `aabb:ccdd:eeff`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MacAddr(pub [u8; 6]);

impl MacAddr {
    pub fn oui(&self) -> [u8; 3] {
        [self.0[0], self.0[1], self.0[2]]
    }
}

impl std::str::FromStr for MacAddr {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let hex: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
        let seps_ok = s.chars().all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '-' | '.'));
        if hex.len() != 12 || !seps_ok {
            return Err(format!("invalid MAC address: {s}"));
        }
        let mut out = [0u8; 6];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|e| e.to_string())?;
        }
        Ok(MacAddr(out))
    }
}

impl fmt::Display for MacAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = self.0;
        write!(f, "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", b[0], b[1], b[2], b[3], b[4], b[5])
    }
}

impl Serialize for MacAddr {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for MacAddr {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_ghz_blocks() {
        let c = Channel::new(Band::Ghz5, 100, ChannelWidth::Mhz80);
        assert_eq!(c.subchannels(), vec![100, 104, 108, 112]);
        assert!(c.is_dfs());
        let c = Channel::new(Band::Ghz5, 44, ChannelWidth::Mhz80);
        assert_eq!(c.subchannels(), vec![36, 40, 44, 48]);
        assert!(!c.is_dfs());
        let c = Channel::new(Band::Ghz5, 157, ChannelWidth::Mhz40);
        assert_eq!(c.subchannels(), vec![157, 161]);
        let c = Channel::new(Band::Ghz5, 116, ChannelWidth::Mhz80);
        assert!(c.touches_weather_radar());
    }

    #[test]
    fn overlap_rules() {
        let a = Channel::new(Band::Ghz5, 36, ChannelWidth::Mhz80);
        let b = Channel::new(Band::Ghz5, 48, ChannelWidth::Mhz20);
        let c = Channel::new(Band::Ghz5, 100, ChannelWidth::Mhz80);
        assert!(a.overlaps(&b));
        assert!(!a.overlaps(&c));
        let one = Channel::new(Band::Ghz2_4, 1, ChannelWidth::Mhz20);
        let six = Channel::new(Band::Ghz2_4, 6, ChannelWidth::Mhz20);
        let three = Channel::new(Band::Ghz2_4, 3, ChannelWidth::Mhz20);
        assert!(!one.overlaps(&six));
        assert!(one.overlaps(&three));
    }

    #[test]
    fn mac_parsing() {
        let m: MacAddr = "AABB:CCDD:EEFF".parse().unwrap();
        assert_eq!(m.to_string(), "aa:bb:cc:dd:ee:ff");
        assert!("zz:bb:cc:dd:ee:ff".parse::<MacAddr>().is_err());
    }

    #[test]
    fn yaml_config_roundtrip() {
        let y = r#"
hostname: AP305C-01
cloud_management: false
radios:
  5ghz: { channel: 36, width: 80, dfs: false }
  2.4ghz: { channel: auto, tx_power: auto }
ssids:
  Maison:
    bands: [5ghz, 2.4ghz]
    security: { mode: wpa2-personal, passphrase: { env: WIFI_PSK } }
"#;
        let c: DeviceConfig = serde_yaml::from_str(y).unwrap();
        assert_eq!(c.radios[&Band::Ghz5].channel, Some(ChannelSetting::Fixed(36)));
        assert_eq!(c.radios[&Band::Ghz2_4].channel, Some(ChannelSetting::AUTO));
        assert_eq!(c.radios[&Band::Ghz5].width, Some(ChannelWidth::Mhz80));
        assert!(c.ssids["Maison"].present);
    }
}
