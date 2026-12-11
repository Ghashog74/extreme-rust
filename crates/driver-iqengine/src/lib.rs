//! hivectl driver for Extreme Networks / Aerohive access points running
//! IQ Engine (formerly HiveOS), validated on AP305C with IQ Engine 10.8r7.
//!
//! IQ Engine applies every command to the running configuration immediately;
//! nothing survives a reboot until `save config`. Rollback therefore means
//! "do not save" (and reboot if the running state must be restored).

pub mod parse;
mod planner;

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use async_trait::async_trait;
use hive_core::capabilities::{BandCapabilities, Capabilities, Feature};
use hive_core::driver::{Driver, DriverError, FactoryDefaults, Metrics};
use hive_core::plan::{PlanInput, Step};
use hive_core::secret::SecretValue;
use hive_core::{
    Band, Channel, ChannelSetting, ChannelWidth, CliProfile, DeviceConfig, DeviceInfo, DeviceState, Extension,
    HiveConfig, Neighbor, NeighborKind, PowerSetting, Radio, RadioSettings, SecurityMode, SecurityProfile, Session,
    SsidConfig,
};
use serde::{Deserialize, Serialize};

pub const ID: &str = "iqengine";

/// Confirmation printed by `reboot` (captured on AP305C, 10.8r7).
pub const REBOOT_CONFIRM: &str = r"^Do you really want to reboot\? \(Y/N\)\s*$";

/// Desired-side extension (`extensions: { iqengine: … }`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IqConfig {
    /// Radio profile created when an interface still uses a built-in profile.
    #[serde(default)]
    pub radio_profiles: BTreeMap<Band, String>,
}

impl Extension for IqConfig {
    const KEY: &'static str = ID;
}

/// Observed-side details the planner needs (stored in `DeviceState.extensions`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IqState {
    /// Band → radio interface.
    pub interfaces: BTreeMap<Band, RadioInterface>,
    /// SSID → interfaces it is bound to.
    pub ssid_interfaces: BTreeMap<String, Vec<String>>,
    /// SSID → security object.
    pub ssid_security: BTreeMap<String, String>,
    pub security_objects: BTreeSet<String>,
    pub hive: Option<String>,
    pub gateway: Option<Ipv4Addr>,
    pub dns: Vec<Ipv4Addr>,
    pub ntp: Vec<String>,
    pub platform: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadioInterface {
    pub name: String,
    pub profile: String,
    /// False when the profile is built in (absent from the running config).
    pub custom_profile: bool,
}

impl Extension for IqState {
    const KEY: &'static str = "iqengine-state";
}

#[derive(Debug, Default, Clone, Copy)]
pub struct IqEngineDriver;

const WIFI: [&str; 2] = ["wifi0", "wifi1"];

fn suite_mode(suite: &str) -> Option<SecurityMode> {
    match suite {
        "wpa2-aes-psk" => Some(SecurityMode::Wpa2Personal),
        _ => None,
    }
}

impl IqEngineDriver {
    fn info(v: &parse::Version, rc: &parse::RunningConfig, mgt0: &parse::Mgt0Status) -> DeviceInfo {
        DeviceInfo {
            driver: ID.into(),
            vendor: "Extreme Networks".into(),
            model: v.model().into(),
            firmware: v.firmware.clone(),
            serial: None,
            mac: mgt0.mac,
            hostname: rc.hostname.clone(),
            // Factory config: no hive and the cloud client still enabled.
            factory_default: rc.hive.is_none() && !rc.capwap_disabled,
        }
    }

    /// Build the neutral state from parsed outputs (no I/O, unit-testable).
    pub fn assemble(info: DeviceInfo, out: &Outputs) -> DeviceState {
        let rc = parse::running_config(&out.running_config);
        let mgt0 = parse::mgt0_interface(&out.mgt0);
        let acsp = parse::acsp(&out.acsp);
        let version = parse::version(&out.version);

        let mut cfg = DeviceConfig {
            hostname: rc.hostname.clone(),
            cloud_management: Some(!rc.capwap_disabled),
            ..Default::default()
        };
        cfg.management.ip = rc.mgmt_ip.or(mgt0.ip);
        cfg.management.gateway = rc.gateway.or(mgt0.gateway);
        cfg.management.dhcp = mgt0.dhcp.or(Some(!rc.mgmt_dhcp_disabled));
        cfg.management.vlan = match (mgt0.vlan, mgt0.native_vlan) {
            (Some(v), Some(n)) if v != n => Some(v),
            _ => None,
        };
        cfg.management.dns = Some(rc.dns.clone());
        cfg.management.ntp = Some(rc.ntp.clone());
        cfg.hive = rc.hive.as_ref().map(|name| HiveConfig {
            name: name.clone(),
            password: rc.hive_has_password.then_some(SecretValue::Unknown),
        });

        let mut iq = IqState {
            ssid_interfaces: rc.ssid_interfaces.clone(),
            hive: rc.hive.clone(),
            gateway: cfg.management.gateway,
            dns: rc.dns.clone(),
            ntp: rc.ntp.clone(),
            platform: version.map(|v| v.platform).unwrap_or_default(),
            ..Default::default()
        };
        let mut radios = Vec::new();
        let mut iface_band: BTreeMap<String, Band> = BTreeMap::new();
        for (name, text) in &out.wifi {
            let st = parse::wifi_interface(text);
            let Some(band) = st.band() else { continue };
            iface_band.insert(name.clone(), band);
            let profile_name = rc.interface_profile.get(name).cloned().or(st.radio_profile.clone()).unwrap_or_default();
            let profile = rc.radio_profiles.get(&profile_name);
            let row = acsp.iter().find(|r| &r.interface == name);
            let width = st.width_mhz.and_then(|w| ChannelWidth::try_from(w).ok());

            cfg.radios.insert(
                band,
                RadioSettings {
                    enabled: st.radio_disabled.map(|d| !d),
                    channel: Some(match rc.interface_channel.get(name) {
                        Some(c) => ChannelSetting::Fixed(*c),
                        None => ChannelSetting::AUTO,
                    }),
                    width,
                    tx_power: row.and_then(|r| match (r.power_auto, r.tx_power_dbm) {
                        (true, _) => Some(PowerSetting::Auto(hive_core::AutoKeyword::Auto)),
                        (false, Some(d)) => Some(PowerSetting::Dbm(d)),
                        (false, None) => None,
                    }),
                    phy_mode: st.phymode.as_deref().and_then(parse::phy_mode),
                    dfs: if band == Band::Ghz5 { st.dfs } else { None },
                    band_steering: Some(profile.is_some_and(|p| p.band_steering)),
                    tx_beamforming: st.tx_beamforming,
                    amsdu: st.amsdu,
                },
            );
            iq.interfaces.insert(
                band,
                RadioInterface { name: name.clone(), custom_profile: profile.is_some(), profile: profile_name },
            );
            radios.push(Radio {
                id: name.clone(),
                band,
                enabled: st.radio_disabled != Some(true),
                channel: match (st.channel, width) {
                    (Some(c), Some(w)) => Some(Channel::new(band, c, w)),
                    _ => None,
                },
                tx_power_dbm: st.tx_power_dbm,
                noise_floor_dbm: st.noise_floor_dbm,
                utilization_pct: st.utilization_pct,
            });
        }

        for (ssid, obj) in &rc.ssids {
            let bands: BTreeSet<Band> = rc
                .ssid_interfaces
                .get(ssid)
                .map(|ifs| ifs.iter().filter_map(|i| iface_band.get(i).copied()).collect())
                .unwrap_or_default();
            let security = obj.as_ref().and_then(|o| {
                let mode = rc.security_objects.get(o)?.as_deref().and_then(suite_mode)?;
                Some(SecurityProfile {
                    name: Some(o.clone()),
                    mode,
                    passphrase: mode.needs_passphrase().then_some(SecretValue::Unknown),
                    pmf: None,
                })
            });
            if let Some(o) = obj {
                iq.ssid_security.insert(ssid.clone(), o.clone());
            }
            cfg.ssids.insert(ssid.clone(), SsidConfig { bands: Some(bands), security, ..Default::default() });
        }
        iq.security_objects = rc.security_objects.keys().cloned().collect();

        let mut state = DeviceState::new(info);
        state.config = cfg;
        state.radios = radios;
        state.clients = parse::stations(&out.station);
        state.neighbors = amrp_neighbors(&out.amrp, rc.hive.as_deref());
        state.cloud_connected = parse::capwap_enabled(&out.capwap).filter(|e| !e);
        state.uptime_secs = parse::version(&out.version).and_then(|v| v.uptime_secs);
        state.extensions.set(&iq).expect("IqState serializes");
        state
    }
}

fn amrp_neighbors(out: &str, hive: Option<&str>) -> Vec<Neighbor> {
    parse::amrp_neighbors(out)
        .into_iter()
        .map(|n| Neighbor {
            kind: NeighborKind::HiveMember,
            mac: n.mac,
            hostname: None,
            ip: Some(IpAddr::V4(n.ip)),
            ssid: None,
            band: None,
            channel: None,
            rssi_dbm: None,
            cluster: hive.map(str::to_string),
        })
        .collect()
}

/// Raw outputs [`IqEngineDriver::assemble`] works from.
#[derive(Debug, Clone, Default)]
pub struct Outputs {
    pub version: String,
    pub running_config: String,
    pub mgt0: String,
    /// Interface name → `show interface <name>`.
    pub wifi: Vec<(String, String)>,
    pub acsp: String,
    pub station: String,
    pub amrp: String,
    pub capwap: String,
}

impl Outputs {
    pub async fn collect(s: &mut dyn Session) -> Result<Self, DriverError> {
        let mut o = Outputs {
            version: s.exec("show version").await?,
            running_config: s.exec("show running-config").await?,
            mgt0: s.exec("show interface mgt0").await?,
            ..Default::default()
        };
        for w in WIFI {
            o.wifi.push((w.to_string(), s.exec(&format!("show interface {w}")).await?));
        }
        o.acsp = s.exec("show acsp").await?;
        o.station = s.exec("show station").await?;
        o.amrp = s.exec("show amrp neighbor").await?;
        o.capwap = s.exec("show capwap client").await?;
        Ok(o)
    }
}

#[async_trait]
impl Driver for IqEngineDriver {
    fn id(&self) -> &'static str {
        ID
    }

    fn cli_profile(&self) -> CliProfile {
        CliProfile {
            prompt: r"^[A-Za-z0-9_-]+#\s*$".into(),
            error_patterns: vec![r"^\s*ERROR:".into(), r"^\s*-- unknown keyword or invalid input".into()],
            command_timeout: Duration::from_secs(30),
            ..CliProfile::default()
        }
    }

    fn factory_defaults(&self) -> Option<FactoryDefaults> {
        Some(FactoryDefaults {
            fallback_address: "192.168.1.1/16".parse().expect("valid"),
            username: "admin",
            password: "aerohive",
            // OUI of the AP305C units seen on this network.
            mac_prefixes: &["4c:23:1a"],
        })
    }

    async fn detect(&self, s: &mut dyn Session) -> Result<Option<DeviceInfo>, DriverError> {
        let Some(v) = parse::version(&s.exec("show version").await?) else { return Ok(None) };
        let rc = parse::running_config(&s.exec("show running-config").await?);
        let mgt0 = parse::mgt0_interface(&s.exec("show interface mgt0").await?);
        Ok(Some(Self::info(&v, &rc, &mgt0)))
    }

    fn capabilities(&self, info: &DeviceInfo) -> Capabilities {
        // AP305C: wifi0 = 2.4 GHz, wifi1 = 5 GHz, 2x2 802.11ax, 80 MHz max.
        // Channel lists: ETSI (FR) domain; not yet read from the device.
        let _ = info;
        let band = |radio: &str, max: ChannelWidth, channels: Vec<u16>| BandCapabilities {
            radio_id: radio.into(),
            max_width: max,
            channels,
            tx_power_dbm: None,
        };
        let five: Vec<u16> = (36..=64).step_by(4).chain((100..=140).step_by(4)).collect();
        Capabilities {
            bands: [
                (Band::Ghz2_4, band("wifi0", ChannelWidth::Mhz40, (1..=13).collect())),
                (Band::Ghz5, band("wifi1", ChannelWidth::Mhz80, five)),
            ]
            .into(),
            features: [
                Feature::Dfs,
                Feature::BandSteering,
                Feature::HiveRoaming,
                Feature::TxBeamforming,
                Feature::Amsdu,
                Feature::DisableCloud,
                Feature::StaticManagementIp,
            ]
            .into(),
            // WPA3 transition was tried and badly handled by clients: WPA2 only.
            security_modes: [SecurityMode::Wpa2Personal].into(),
            max_ssids_per_radio: 16,
        }
    }

    async fn read_state(&self, s: &mut dyn Session, info: &DeviceInfo) -> Result<DeviceState, DriverError> {
        let out = Outputs::collect(s).await?;
        Ok(Self::assemble(info.clone(), &out))
    }

    fn plan(&self, input: &PlanInput<'_>) -> Result<Vec<Step>, DriverError> {
        planner::plan(input)
    }

    async fn commit(&self, s: &mut dyn Session) -> Result<(), DriverError> {
        s.exec_timeout("save config", Duration::from_secs(60)).await?;
        Ok(())
    }

    async fn discard(&self, s: &mut dyn Session) -> Result<(), DriverError> {
        // 10.8r7 asks "Do you really want to reboot? (Y/N)". The answer is only
        // armed here, never in the regular profile.
        let mut p = self.cli_profile();
        p.confirmations.push((REBOOT_CONFIRM.into(), "Y".into()));
        s.set_cli_profile(&p)?;
        match s.exec_timeout("reboot", Duration::from_secs(15)).await {
            Ok(_) => Ok(()),
            Err(e) if e.is_connection_lost() => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    async fn set_admin_password(
        &self,
        s: &mut dyn Session,
        username: &str,
        password: &hive_core::secret::Secret,
    ) -> Result<(), DriverError> {
        // Same form as the `admin root-admin admin password ***` running-config line.
        let pw = password.expose();
        if pw.len() < 8 || pw.contains(char::is_whitespace) || pw.contains('"') {
            return Err(DriverError::Other("admin password: at least 8 characters, no spaces or quotes".into()));
        }
        s.exec(&format!("admin root-admin {username} password {pw}"))
            .await
            .map_err(|e| e.redacted(&format!("admin root-admin {username} password ********")))?;
        Ok(())
    }

    async fn collect_metrics(&self, s: &mut dyn Session, info: &DeviceInfo) -> Result<Metrics, DriverError> {
        let out = Outputs::collect(s).await?;
        let st = Self::assemble(info.clone(), &out);
        Ok(Metrics {
            radios: st.radios,
            clients: st.clients,
            neighbors: st.neighbors,
            cloud_enabled: st.config.cloud_management,
            uptime_secs: st.uptime_secs,
        })
    }

    async fn backup(&self, s: &mut dyn Session) -> Result<String, DriverError> {
        Ok(s.exec("show running-config").await?)
    }
}
