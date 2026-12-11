//! Planning against the real state of AP305C-01 (fixtures).

use driver_iqengine::{IqEngineDriver, Outputs};
use hive_core::diff::DiffOptions;
use hive_core::plan::{Plan, build_plan};
use hive_core::secret::{Secret, SecretError, SecretRef, SecretResolver, resolve_config};
use hive_core::{DeviceConfig, DeviceInfo, DeviceState, Driver, Effect, Phase};

/// AP305C-01 (5 GHz on 36) and AP305C-02 (5 GHz on DFS channel 100).
const AP1: &str = "ap305c-10.8r7";
const AP2: &str = "ap305c-10.8r7-dfs";

fn read(dir: &str, name: &str) -> String {
    let p = format!("{}/tests/fixtures/{dir}/{name}.txt", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"))
}

fn current() -> DeviceState {
    current_of(AP1)
}

fn current_of(dir: &str) -> DeviceState {
    let out = Outputs {
        version: read(dir, "show_version"),
        running_config: read(dir, "show_running-config"),
        mgt0: read(dir, "show_interface_mgt0"),
        wifi: vec![
            ("wifi0".into(), read(dir, "show_interface_wifi0")),
            ("wifi1".into(), read(dir, "show_interface_wifi1")),
        ],
        acsp: read(dir, "show_acsp"),
        station: read(dir, "show_station"),
        amrp: read(dir, "show_amrp_neighbor"),
        capwap: read(dir, "show_capwap_client"),
    };
    let info = DeviceInfo {
        driver: "iqengine".into(),
        vendor: "Extreme Networks".into(),
        model: "AP305C".into(),
        firmware: "10.8r7".into(),
        serial: None,
        mac: None,
        hostname: None,
        factory_default: false,
    };
    IqEngineDriver::assemble(info, &out)
}

struct TestSecrets;
impl SecretResolver for TestSecrets {
    fn resolve(&self, _: &SecretRef) -> Result<Secret, SecretError> {
        Ok(Secret::new("correct horse battery"))
    }
}

/// The network as it is today, written as desired state.
const HOME: &str = r#"
hostname: AP305C-01
cloud_management: false
management: { ip: 192.168.1.251/24, gateway: 192.168.1.1, dhcp: false, dns: [192.168.1.250], ntp: [fr.pool.ntp.org] }
hive: { name: HOMEHIVE, password: { env: HIVE_PW } }
radios:
  5ghz: { channel: 36, width: 80, dfs: true, band_steering: true, amsdu: true, tx_beamforming: true, phy_mode: ax }
  2.4ghz: { channel: auto, width: 20, band_steering: true, phy_mode: ax }
ssids:
  HomeWifi:
    bands: [2.4ghz, 5ghz]
    security: { name: HOME, mode: wpa2-personal, passphrase: { env: WIFI_PSK } }
"#;

fn plan_for(yaml: &str) -> Plan {
    plan_on(AP1, yaml)
}

fn plan_on(dir: &str, yaml: &str) -> Plan {
    let mut desired: DeviceConfig = serde_yaml::from_str(yaml).unwrap();
    resolve_config(&mut desired, &TestSecrets).unwrap();
    let cur = current_of(dir);
    let caps = IqEngineDriver.capabilities(&cur.info);
    build_plan("AP305C-01", &IqEngineDriver, &desired, &cur, &caps, &DiffOptions::default()).unwrap()
}

fn commands(p: &Plan) -> Vec<String> {
    p.steps.iter().flat_map(|s| s.commands.iter().map(|c| c.shown().to_string())).collect()
}

#[test]
fn observed_state_is_neutral() {
    let s = current();
    assert_eq!(s.clients.len(), 2);
    assert_eq!(s.radios.len(), 2);
    assert_eq!(s.neighbors.len(), 1);
    assert_eq!(s.config.cloud_management, Some(false));
    assert_eq!(s.cloud_connected, Some(false));
}

#[test]
fn current_network_plans_nothing() {
    let p = plan_for(HOME);
    assert!(p.is_empty(), "{p}");
    assert!(p.unsupported.is_empty(), "{p}");
    // Passphrases are masked by the device: reported, not pushed blindly.
    assert_eq!(p.warnings.len(), 2, "{p}");
}

#[test]
fn second_ap_on_dfs_channel_plans_nothing() {
    let yaml = HOME
        .replace("hostname: AP305C-01", "hostname: AP305C-02")
        .replace("192.168.1.251/24", "192.168.1.252/24")
        .replace("ntp: [fr.pool.ntp.org]", "ntp: [192.168.1.1]")
        .replace("5ghz: { channel: 36,", "5ghz: { channel: 100,");
    let p = plan_on(AP2, &yaml);
    assert!(p.is_empty(), "{p}");
    let s = current_of(AP2);
    let r5 = s.radios.iter().find(|r| r.id == "wifi1").unwrap();
    assert!(r5.channel.unwrap().is_dfs());
    assert_eq!(r5.channel.unwrap().subchannels(), vec![100, 104, 108, 112]);
}

#[test]
fn channel_then_ip_change_last() {
    let yaml = HOME
        .replace("5ghz: { channel: 36,", "5ghz: { channel: 100,")
        .replace("ip: 192.168.1.251/24", "ip: 192.168.1.10/24");
    let p = plan_for(&yaml);
    assert_eq!(
        commands(&p),
        vec!["interface wifi1 radio channel 100", "interface mgt0 ip 192.168.1.10/24"],
        "{p}"
    );
    let last = p.steps.last().unwrap();
    assert_eq!(last.phase, Phase::Management);
    assert!(last.commands[0].detached);
    assert_eq!(last.effect, Effect::DropsSession { new_address: "192.168.1.10".parse().unwrap() });
}

#[test]
fn ssid_rename_creates_then_deletes() {
    let yaml = HOME.replace(
        "  HomeWifi:\n",
        "  Maison:\n    replaces: HomeWifi\n",
    );
    let p = plan_for(&yaml);
    let cmds = commands(&p);
    assert_eq!(
        cmds,
        vec![
            r#"security-object HOME security protocol-suite wpa2-aes-psk ascii-key "********""#,
            "ssid Maison",
            "ssid Maison security-object HOME",
            "interface wifi0 ssid Maison",
            "interface wifi1 ssid Maison",
            "no interface wifi0 ssid HomeWifi",
            "no interface wifi1 ssid HomeWifi",
            "no ssid HomeWifi",
        ],
        "{p}"
    );
    // The real command carries the passphrase, the displayed one never does.
    assert!(p.steps[0].commands[0].text.contains("correct horse battery"));
    assert!(!p.to_string().contains("correct horse battery"));
}

#[test]
fn unsupported_is_reported() {
    let yaml = HOME.replace("width: 80", "width: 160").replace("mode: wpa2-personal", "mode: wpa3-personal");
    let p = plan_for(&yaml);
    let paths: Vec<&str> = p.unsupported.iter().map(|u| u.path.as_str()).collect();
    assert!(paths.contains(&"radios.5ghz.width"), "{p}");
    assert!(paths.contains(&"ssids.HomeWifi.security.mode"), "{p}");
}
