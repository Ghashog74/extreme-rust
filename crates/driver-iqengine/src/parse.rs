//! Parsers for IQ Engine `show` commands. Every format here comes from a real
//! capture (see `tests/fixtures/`); unknown lines are ignored.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::LazyLock;

use hive_core::{Band, Client, MacAddr, PhyMode};
use ipnet::Ipv4Net;
use regex::Regex;

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).expect("valid regex"));
    };
}

// ---------------------------------------------------------------------------
// show version
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// `10.8r7`
    pub firmware: String,
    /// `AP305C-1`
    pub platform: String,
    pub uptime_secs: Option<u64>,
}

impl Version {
    /// `AP305C-1` → `AP305C`.
    pub fn model(&self) -> &str {
        self.platform.split('-').next().unwrap_or(&self.platform)
    }
}

re!(VERSION, r"(?m)^Version:\s+(?:IQ Engine|HiveOS)\s+(\S+)");
re!(PLATFORM, r"(?m)^Platform:\s+(\S+)");
re!(UPTIME, r"(?m)^Uptime:\s+(\d+) weeks?, (\d+) days?, (\d+) hours?, (\d+) minutes?, (\d+) seconds?");

/// `None` when the output is not from IQ Engine / HiveOS.
pub fn version(out: &str) -> Option<Version> {
    let firmware = VERSION.captures(out)?[1].to_string();
    let platform = PLATFORM.captures(out).map(|c| c[1].to_string()).unwrap_or_default();
    let uptime_secs = UPTIME.captures(out).map(|c| {
        let n = |i: usize| c[i].parse::<u64>().unwrap_or(0);
        n(1) * 604_800 + n(2) * 86_400 + n(3) * 3600 + n(4) * 60 + n(5)
    });
    Some(Version { firmware, platform, uptime_secs })
}

// ---------------------------------------------------------------------------
// show running-config
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RadioProfile {
    pub phymode: Option<String>,
    pub channel_width: Option<u16>,
    pub dfs: bool,
    pub amsdu: bool,
    pub band_steering: bool,
    pub band_steering_mode: Option<String>,
    pub tx_beamforming: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunningConfig {
    pub hostname: Option<String>,
    pub mgmt_ip: Option<Ipv4Net>,
    pub mgmt_dhcp_disabled: bool,
    pub gateway: Option<Ipv4Addr>,
    pub dns: Vec<Ipv4Addr>,
    pub ntp: Vec<String>,
    pub capwap_disabled: bool,
    pub hive: Option<String>,
    pub hive_has_password: bool,
    pub mgt0_hive: Option<String>,
    /// Only user-defined profiles appear in the running config.
    pub radio_profiles: BTreeMap<String, RadioProfile>,
    /// `wifi1` → profile name.
    pub interface_profile: BTreeMap<String, String>,
    /// `wifi1` → fixed channel.
    pub interface_channel: BTreeMap<String, u16>,
    /// security-object → protocol suite (`wpa2-aes-psk`).
    pub security_objects: BTreeMap<String, Option<String>>,
    /// ssid → security-object.
    pub ssids: BTreeMap<String, Option<String>>,
    /// ssid → interfaces it is bound to.
    pub ssid_interfaces: BTreeMap<String, Vec<String>>,
}

/// Split a CLI line into words, keeping `"quoted strings"` together.
pub fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut has = false;
    for ch in line.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                has = true;
            }
            c if c.is_whitespace() && !quoted => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

fn mask_net(addr: &str, mask: &str) -> Option<Ipv4Net> {
    let a: Ipv4Addr = addr.parse().ok()?;
    if let Ok(net) = format!("{addr}/{mask}").parse::<Ipv4Net>() {
        return Some(net);
    }
    let m: Ipv4Addr = mask.parse().ok()?;
    Ipv4Net::with_netmask(a, m).ok()
}

pub fn running_config(text: &str) -> RunningConfig {
    let mut rc = RunningConfig::default();
    for line in text.lines() {
        let w = words(line);
        let w: Vec<&str> = w.iter().map(String::as_str).collect();
        match w.as_slice() {
            ["hostname", h] => rc.hostname = Some((*h).into()),
            ["interface", "mgt0", "ip", addr, mask] => rc.mgmt_ip = mask_net(addr, mask),
            ["interface", "mgt0", "ip", cidr] => rc.mgmt_ip = cidr.parse().ok(),
            ["no", "interface", "mgt0", "dhcp", "client"] => rc.mgmt_dhcp_disabled = true,
            ["ip", "route", "net", "0.0.0.0", "0.0.0.0", "gateway", gw] | ["ip", "route", "default", "gateway", gw] => {
                rc.gateway = gw.parse().ok()
            }
            ["dns", "server-ip", ip, ..] => rc.dns.extend(ip.parse::<Ipv4Addr>().ok()),
            ["ntp", "server", s, ..] => rc.ntp.push((*s).into()),
            ["no", "capwap", "client", "enable"] => rc.capwap_disabled = true,
            ["hive", h] => rc.hive = Some((*h).into()),
            ["hive", _, "password", ..] => rc.hive_has_password = true,
            ["interface", "mgt0", "hive", h] => rc.mgt0_hive = Some((*h).into()),
            ["radio", "profile", p] => {
                rc.radio_profiles.entry((*p).into()).or_default();
            }
            ["radio", "profile", p, rest @ ..] => {
                let prof = rc.radio_profiles.entry((*p).into()).or_default();
                match rest {
                    ["phymode", m] => prof.phymode = Some((*m).into()),
                    ["channel-width", n] => prof.channel_width = n.parse().ok(),
                    ["dfs"] => prof.dfs = true,
                    ["amsdu"] => prof.amsdu = true,
                    ["band-steering", "enable"] => prof.band_steering = true,
                    ["band-steering", "mode", m] => prof.band_steering_mode = Some((*m).into()),
                    ["tx-beamforming", m] => prof.tx_beamforming = Some((*m).into()),
                    _ => {}
                }
            }
            ["interface", ifc, "radio", "profile", p] => {
                rc.interface_profile.insert((*ifc).into(), (*p).into());
            }
            ["interface", ifc, "radio", "channel", c] => {
                if let Ok(c) = c.parse() {
                    rc.interface_channel.insert((*ifc).into(), c);
                }
            }
            ["interface", ifc, "ssid", s] => rc.ssid_interfaces.entry((*s).into()).or_default().push((*ifc).into()),
            ["security-object", o] => {
                rc.security_objects.entry((*o).into()).or_default();
            }
            ["security-object", o, "security", "protocol-suite", suite, ..] => {
                rc.security_objects.insert((*o).into(), Some((*suite).into()));
            }
            ["ssid", s] => {
                rc.ssids.entry((*s).into()).or_default();
            }
            ["ssid", s, "security-object", o] => {
                rc.ssids.insert((*s).into(), Some((*o).into()));
            }
            _ => {}
        }
    }
    rc
}

// ---------------------------------------------------------------------------
// show interface <name>: `key=value;` pairs
// ---------------------------------------------------------------------------

/// All `key=value` pairs of a `show interface X` output (first occurrence wins).
pub fn kv(out: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for line in out.lines() {
        for part in line.split(';') {
            if let Some((k, v)) = part.split_once('=') {
                m.entry(k.trim().to_string()).or_insert_with(|| v.trim().to_string());
            }
        }
    }
    m
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct WifiStatus {
    pub mac: Option<MacAddr>,
    pub freq_mhz: Option<u32>,
    pub channel: Option<u16>,
    pub tx_power_dbm: Option<i8>,
    pub noise_floor_dbm: Option<i16>,
    pub width_mhz: Option<u16>,
    pub phymode: Option<String>,
    pub radio_disabled: Option<bool>,
    pub dfs: Option<bool>,
    pub amsdu: Option<bool>,
    pub tx_beamforming: Option<bool>,
    pub utilization_pct: Option<u8>,
    pub radio_profile: Option<String>,
}

impl WifiStatus {
    /// From the frequency, or from the phymode (`11ax-2g`) while ACSP is
    /// still scanning and the frequency reads `<ACSP>`.
    pub fn band(&self) -> Option<Band> {
        if let Some(f) = self.freq_mhz {
            return Some(match f {
                2400..=2500 => Band::Ghz2_4,
                4900..=5900 => Band::Ghz5,
                _ => Band::Ghz6,
            });
        }
        let m = self.phymode.as_deref()?;
        if m.ends_with("-2g") {
            Some(Band::Ghz2_4)
        } else if m.ends_with("-5g") {
            Some(Band::Ghz5)
        } else {
            None
        }
    }
}

re!(FREQ_CHAN, r"^(\d+)Mhz\((\d+)\*?\)$");
re!(EIRP_TX, r"\((-?\d+)dBm");
re!(LEADING_NUM, r"^(-?\d+)");

fn num<T: std::str::FromStr>(s: Option<&String>) -> Option<T> {
    LEADING_NUM.captures(s?).and_then(|c| c[1].parse().ok())
}

fn flag(s: Option<&String>, on: &str) -> Option<bool> {
    s.map(|v| v == on)
}

/// The output starts with a legend (`DFS=Dynamic Frequency Selection; …`)
/// ended by a blank line; values come after it.
fn skip_legend(out: &str) -> &str {
    let mut offset = 0;
    for line in out.split_inclusive('\n') {
        offset += line.len();
        if line.trim().is_empty() {
            return &out[offset..];
        }
    }
    out
}

pub fn wifi_interface(out: &str) -> WifiStatus {
    let m = kv(skip_legend(out));
    let fc = m.get("Freq(Chan)").and_then(|v| FREQ_CHAN.captures(v));
    WifiStatus {
        mac: m.get("MAC addr").and_then(|v| v.parse().ok()),
        freq_mhz: fc.as_ref().and_then(|c| c[1].parse().ok()),
        channel: fc.as_ref().and_then(|c| c[2].parse().ok()),
        tx_power_dbm: m.get("EIRP power").and_then(|v| EIRP_TX.captures(v)).and_then(|c| c[1].parse().ok()),
        noise_floor_dbm: num(m.get("Noise floor")),
        width_mhz: num(m.get("Channel width")),
        phymode: m.get("Phymode").cloned(),
        radio_disabled: flag(m.get("Radio disabled"), "yes"),
        dfs: flag(m.get("DFS"), "enabled"),
        amsdu: flag(m.get("A-MSDU"), "enabled"),
        tx_beamforming: m.get("Tx beamforming").map(|v| v != "disabled"),
        utilization_pct: num(m.get("Total utilization")),
        radio_profile: m.get("Radio profile").cloned(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mgt0Status {
    pub dhcp: Option<bool>,
    pub ip: Option<Ipv4Net>,
    pub gateway: Option<Ipv4Addr>,
    pub vlan: Option<u16>,
    pub native_vlan: Option<u16>,
    pub mac: Option<MacAddr>,
}

re!(MGT0_GW, r"Default Gateway:\s*([0-9.]+)");

pub fn mgt0_interface(out: &str) -> Mgt0Status {
    let m = kv(out);
    let ip = match (m.get("IP addr"), m.get("Netmask")) {
        (Some(a), Some(n)) => mask_net(a, n),
        _ => None,
    };
    Mgt0Status {
        dhcp: m.get("DHCP client").map(|v| v == "enabled"),
        ip,
        gateway: MGT0_GW.captures(out).and_then(|c| c[1].parse().ok()),
        vlan: num(m.get("VLAN id")),
        native_vlan: num(m.get("Native vlan id")),
        mac: m.get("MAC addr").and_then(|v| v.parse().ok()),
    }
}

// ---------------------------------------------------------------------------
// show acsp
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcspRow {
    /// `wifi0`
    pub interface: String,
    /// `Enable`/`Init` = automatic, `Disable(User disable)` = fixed channel.
    pub channel_auto: bool,
    /// `None` while scanning (`ACSP`).
    pub channel: Option<u16>,
    pub width_mhz: u16,
    pub power_auto: bool,
    pub tx_power_dbm: Option<i8>,
}

re!(
    ACSP_ROW,
    r"^(?P<if>[Ww]ifi\d+)\s+(?P<chsel>\S+(?:\([^)]*\))?)\s+(?P<chan>\S+?)\*?\s+(?P<width>\d+)\s+(?P<pwr>\S+(?:\([^)]*\))?)\s+(?P<txp>\S+)"
);

pub fn acsp(out: &str) -> Vec<AcspRow> {
    out.lines()
        .filter_map(|l| ACSP_ROW.captures(l.trim()))
        .filter_map(|c| {
            Some(AcspRow {
                interface: c["if"].to_lowercase(),
                channel_auto: !c["chsel"].starts_with("Disable"),
                channel: c["chan"].parse().ok(),
                width_mhz: c["width"].parse().ok()?,
                power_auto: &c["pwr"] == "Enable",
                tx_power_dbm: c["txp"].parse().ok(),
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// show station
// ---------------------------------------------------------------------------

re!(STATION_SECTION, r"^Ifname=([^,]+),\s*Ifindex=\d+,\s*SSID=(.*):$");
re!(
    STATION_ROW,
    r"^(?P<mac>[0-9a-fA-F]{4}:[0-9a-fA-F]{4}:[0-9a-fA-F]{4})\s+(?P<ip>\S+)\s+(?P<chan>\d+)\s+(?P<tx>\S+)\s+(?P<rx>\S+)\s+(?P<pow>-?\d+)\((?P<snr>-?\d+)\)\s+(?P<amode>\S+)\s+(?P<cipher>.+?)\s+(?P<atime>(?:\d+d\s*)?\d+:\d+:\d+)\s+(?P<vlan>\d+)\s+(?P<auth>\S+)\s+(?P<upid>\d+)\s+(?P<phy>\S+)\s+\S+\s+\S+\s+\S+\s+\S+\s+(?P<width>\d+)MHz"
);

fn rate_mbps(s: &str) -> Option<f64> {
    let (n, mult) = match s.chars().last()? {
        'M' => (&s[..s.len() - 1], 1.0),
        'G' => (&s[..s.len() - 1], 1000.0),
        'K' => (&s[..s.len() - 1], 0.001),
        _ => (s, 1.0),
    };
    n.parse::<f64>().ok().map(|v| v * mult)
}

fn duration_secs(s: &str) -> Option<u64> {
    let (days, hms) = match s.split_once('d') {
        Some((d, rest)) => (d.trim().parse::<u64>().ok()?, rest.trim()),
        None => (0, s),
    };
    let p: Vec<u64> = hms.split(':').filter_map(|x| x.parse().ok()).collect();
    match p.as_slice() {
        [h, m, sec] => Some(days * 86_400 + h * 3600 + m * 60 + sec),
        _ => None,
    }
}

/// `11ng` → N, `11ac` → Ac, `11ax-5g` → Ax…
pub fn phy_mode(s: &str) -> Option<PhyMode> {
    let s = s.to_ascii_lowercase();
    let s = s.strip_prefix("11")?;
    Some(if s.starts_with("be") {
        PhyMode::Be
    } else if s.starts_with("ax") {
        PhyMode::Ax
    } else if s.starts_with("ac") {
        PhyMode::Ac
    } else if s.starts_with("na") || s.starts_with("ng") || s == "n" {
        PhyMode::N
    } else if s == "a" {
        PhyMode::A
    } else if s == "g" || s == "b" || s == "bg" {
        PhyMode::Bg
    } else {
        return None;
    })
}

pub fn stations(out: &str) -> Vec<Client> {
    let mut ssid: Option<String> = None;
    let mut radio: Option<String> = None;
    let mut clients = Vec::new();
    for line in out.lines() {
        if let Some(c) = STATION_SECTION.captures(line.trim()) {
            radio = Some(c[1].split('.').next().unwrap_or(&c[1]).to_string());
            ssid = Some(c[2].to_string());
            continue;
        }
        let Some(c) = STATION_ROW.captures(line.trim()) else { continue };
        let Ok(mac) = c["mac"].parse::<MacAddr>() else { continue };
        let chan: u16 = c["chan"].parse().unwrap_or(0);
        clients.push(Client {
            mac,
            ip: c["ip"].parse().ok().filter(|ip: &std::net::IpAddr| !ip.is_unspecified()),
            hostname: None,
            ssid: ssid.clone(),
            radio_id: radio.clone(),
            band: Some(if chan <= 14 { Band::Ghz2_4 } else { Band::Ghz5 }),
            channel: Some(chan),
            width: c["width"].parse::<u16>().ok().and_then(|w| w.try_into().ok()),
            rssi_dbm: c["pow"].parse().ok(),
            snr_db: c["snr"].parse().ok(),
            tx_rate_mbps: rate_mbps(&c["tx"]),
            rx_rate_mbps: rate_mbps(&c["rx"]),
            supports_5ghz: None,
            phy_mode: phy_mode(&c["phy"]),
            connected_secs: duration_secs(&c["atime"]),
        });
    }
    clients
}

// ---------------------------------------------------------------------------
// show amrp neighbor, show capwap client
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmrpNeighbor {
    pub interface: String,
    pub mac: MacAddr,
    pub ip: Ipv4Addr,
}

re!(AMRP_IF, r"^(\S+):$");
re!(AMRP_ROW, r"^\s+([0-9a-fA-F]{4}:[0-9a-fA-F]{4}:[0-9a-fA-F]{4})\s+([0-9.]+)\s+recv");

pub fn amrp_neighbors(out: &str) -> Vec<AmrpNeighbor> {
    let mut iface = String::new();
    let mut v = Vec::new();
    for line in out.lines() {
        if let Some(c) = AMRP_IF.captures(line) {
            iface = c[1].to_string();
        } else if let Some(c) = AMRP_ROW.captures(line)
            && let (Ok(mac), Ok(ip)) = (c[1].parse(), c[2].parse())
        {
            v.push(AmrpNeighbor { interface: iface.clone(), mac, ip });
        }
    }
    v
}

re!(CAPWAP, r"(?m)^CAPWAP client:\s+(\S+)");

/// `Some(true)` when the CAPWAP (cloud) client is enabled.
pub fn capwap_enabled(out: &str) -> Option<bool> {
    CAPWAP.captures(out).map(|c| c[1].eq_ignore_ascii_case("enabled"))
}
