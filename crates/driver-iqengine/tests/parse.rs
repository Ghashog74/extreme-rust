//! Parsers against real AP305C / IQ Engine 10.8r7 captures.

use driver_iqengine::parse;
use hive_core::{Band, PhyMode};

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("fixtures/ap305c-10.8r7/", $name, ".txt"))
    };
}

#[test]
fn version() {
    let v = parse::version(fixture!("show_version")).unwrap();
    assert_eq!(v.firmware, "10.8r7");
    assert_eq!(v.platform, "AP305C-1");
    assert_eq!(v.model(), "AP305C");
    assert_eq!(v.uptime_secs, Some(3600 + 48 * 60 + 37));
    assert!(parse::version("Linux 6.1 OpenWrt").is_none());
}

#[test]
fn running_config() {
    let rc = parse::running_config(fixture!("show_running-config"));
    assert_eq!(rc.hostname.as_deref(), Some("AP305C-01"));
    assert_eq!(rc.mgmt_ip, Some("192.168.1.251/24".parse().unwrap()));
    assert!(rc.mgmt_dhcp_disabled);
    assert_eq!(rc.gateway, Some("192.168.1.1".parse().unwrap()));
    assert_eq!(rc.dns, vec!["192.168.1.250".parse::<std::net::Ipv4Addr>().unwrap()]);
    assert_eq!(rc.ntp, vec!["fr.pool.ntp.org"]);
    assert!(rc.capwap_disabled);
    assert_eq!(rc.hive.as_deref(), Some("HOMEHIVE"));
    assert!(rc.hive_has_password);
    assert_eq!(rc.mgt0_hive.as_deref(), Some("HOMEHIVE"));

    let p5 = &rc.radio_profiles["HIGH5G"];
    assert_eq!(p5.phymode.as_deref(), Some("11ax-5g"));
    assert_eq!(p5.channel_width, Some(80));
    assert!(p5.dfs && p5.amsdu && p5.band_steering);
    assert_eq!(p5.band_steering_mode.as_deref(), Some("prefer-5g"));
    assert_eq!(p5.tx_beamforming.as_deref(), Some("auto"));
    let p24 = &rc.radio_profiles["HIGH24"];
    assert_eq!(p24.channel_width, None);
    assert!(!p24.dfs && p24.band_steering);

    assert_eq!(rc.interface_profile["wifi0"], "HIGH24");
    assert_eq!(rc.interface_profile["wifi1"], "HIGH5G");
    assert_eq!(rc.interface_channel.get("wifi1"), Some(&36));
    assert_eq!(rc.interface_channel.get("wifi0"), None);
    assert_eq!(rc.security_objects["HOME"].as_deref(), Some("wpa2-aes-psk"));
    assert_eq!(rc.ssids["HomeWifi"].as_deref(), Some("HOME"));
    assert_eq!(rc.ssid_interfaces["HomeWifi"], vec!["wifi0", "wifi1"]);
}

#[test]
fn words_keep_quotes() {
    assert_eq!(parse::words(r#"ssid "Mon Wifi" security-object X"#), vec!["ssid", "Mon Wifi", "security-object", "X"]);
}

#[test]
fn wifi_interfaces() {
    let w0 = parse::wifi_interface(fixture!("show_interface_wifi0"));
    assert_eq!(w0.band(), Some(Band::Ghz2_4));
    assert_eq!((w0.freq_mhz, w0.channel, w0.width_mhz), (Some(2412), Some(1), Some(20)));
    assert_eq!(w0.tx_power_dbm, Some(16));
    assert_eq!(w0.noise_floor_dbm, Some(-95));
    assert_eq!(w0.utilization_pct, Some(16));
    assert_eq!((w0.dfs, w0.amsdu, w0.tx_beamforming), (Some(false), Some(false), Some(false)));
    assert_eq!(w0.radio_disabled, Some(false));
    assert_eq!(w0.radio_profile.as_deref(), Some("HIGH24"));
    assert_eq!(w0.mac.unwrap().to_string(), "4c:23:1a:00:01:10");

    let w1 = parse::wifi_interface(fixture!("show_interface_wifi1"));
    assert_eq!(w1.band(), Some(Band::Ghz5));
    assert_eq!((w1.channel, w1.width_mhz, w1.tx_power_dbm), (Some(36), Some(80), Some(20)));
    assert_eq!((w1.dfs, w1.amsdu, w1.tx_beamforming), (Some(true), Some(true), Some(true)));
    assert_eq!(w1.phymode.as_deref(), Some("11ax-5g"));
}

#[test]
fn mgt0() {
    let m = parse::mgt0_interface(fixture!("show_interface_mgt0"));
    assert_eq!(m.dhcp, Some(false));
    assert_eq!(m.ip, Some("192.168.1.251/24".parse().unwrap()));
    assert_eq!(m.gateway, Some("192.168.1.1".parse().unwrap()));
    assert_eq!((m.vlan, m.native_vlan), (Some(1), Some(1)));
    assert_eq!(m.mac.unwrap().to_string(), "4c:23:1a:00:01:00");
}

#[test]
fn acsp() {
    let rows = parse::acsp(fixture!("show_acsp"));
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].interface, "wifi0");
    assert!(rows[0].channel_auto && rows[0].power_auto);
    assert_eq!((rows[0].channel, rows[0].width_mhz, rows[0].tx_power_dbm), (Some(1), 20, Some(16)));
    assert!(!rows[1].channel_auto, "Disable(User disable)");
    assert_eq!((rows[1].channel, rows[1].width_mhz, rows[1].tx_power_dbm), (Some(36), 80, Some(20)));
}

/// Right after `no interface wifi0 radio channel`: ACSP is scanning.
#[test]
fn acsp_scanning() {
    let w0 = parse::wifi_interface(include_str!("fixtures/ap305c-10.8r7-acsp-scan/show_interface_wifi0.txt"));
    assert_eq!((w0.freq_mhz, w0.channel, w0.tx_power_dbm), (None, None, None));
    assert_eq!(w0.band(), Some(Band::Ghz2_4), "band from phymode 11ax-2g");
    let rows = parse::acsp(include_str!("fixtures/ap305c-10.8r7-acsp-scan/show_acsp.txt"));
    assert_eq!(rows.len(), 2);
    assert!(rows[0].channel_auto);
    assert_eq!((rows[0].channel, rows[0].tx_power_dbm), (None, None));
    assert!(!rows[0].power_auto);
}

#[test]
fn stations() {
    let c = parse::stations(fixture!("show_station"));
    assert_eq!(c.len(), 2);
    let a = &c[0];
    assert_eq!(a.mac.to_string(), "02:00:00:00:00:01");
    assert_eq!(a.ip, Some("192.168.1.85".parse().unwrap()));
    assert_eq!(a.ssid.as_deref(), Some("HomeWifi"));
    assert_eq!(a.radio_id.as_deref(), Some("wifi0"));
    assert_eq!((a.band, a.channel), (Some(Band::Ghz2_4), Some(1)));
    assert_eq!((a.rssi_dbm, a.snr_db), (Some(-52), Some(43)));
    assert_eq!((a.tx_rate_mbps, a.rx_rate_mbps), (Some(130.0), Some(130.0)));
    assert_eq!(a.width.map(|w| w.mhz()), Some(20));
    assert_eq!(a.phy_mode, Some(PhyMode::N));
    assert_eq!(a.connected_secs, Some(13 * 60 + 40));
    assert_eq!(c[1].connected_secs, Some(3600 + 3 * 60 + 58));
}

#[test]
fn amrp_and_capwap() {
    let n = parse::amrp_neighbors(fixture!("show_amrp_neighbor"));
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].interface, "eth0");
    assert_eq!(n[0].ip, "192.168.1.252".parse::<std::net::Ipv4Addr>().unwrap());
    assert_eq!(parse::capwap_enabled(fixture!("show_capwap_client")), Some(false));
}
