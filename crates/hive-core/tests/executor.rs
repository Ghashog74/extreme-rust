//! Core behaviour against simulated devices: ordering, session drop on
//! management IP change, verification, rollback, capability reporting.

use std::net::IpAddr;
use std::time::Duration;

use hive_core::diff::DiffOptions;
use hive_core::executor::{ApplyOptions, Outcome, StepStatus, execute};
use hive_core::mock::{MockDriver, SimDevice, SimNetwork};
use hive_core::plan::build_plan;
use hive_core::{Band, ChannelSetting, DeviceConfig, Phase, RadioSettings, Registry, SsidConfig};

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn base_config() -> DeviceConfig {
    let mut c = DeviceConfig { hostname: Some("ap1".into()), ..Default::default() };
    c.management.ip = Some("192.168.1.251/24".parse().unwrap());
    c.radios.insert(Band::Ghz5, RadioSettings { channel: Some(ChannelSetting::Fixed(36)), ..Default::default() });
    c
}

fn fast() -> ApplyOptions {
    ApplyOptions { reconnect_delay: Duration::ZERO, reconnect_attempts: 3, ..Default::default() }
}

async fn plan_and_apply(
    net: &SimNetwork,
    desired: &DeviceConfig,
    opts: &ApplyOptions,
) -> (hive_core::Plan, hive_core::executor::ApplyReport) {
    let mut s = net.connect(ip("192.168.1.251")).await.unwrap();
    let mut reg = Registry::new();
    reg.register(std::sync::Arc::new(MockDriver));
    let (driver, info) = reg.detect(&mut s, None).await.unwrap().expect("detected");
    let current = driver.read_state(&mut s, &info).await.unwrap();
    let caps = driver.capabilities(&info);
    let plan = build_plan("ap1", driver.as_ref(), desired, &current, &caps, &DiffOptions::default()).unwrap();
    let report = execute(driver.as_ref(), &mut s, &info, desired, &plan, opts).await;
    (plan, report)
}

#[tokio::test]
async fn ip_change_is_last_reconnects_verifies_and_commits() {
    let net = SimNetwork::default();
    let dev = net.add(SimDevice::new(ip("192.168.1.251"), base_config()));

    let mut desired = DeviceConfig { hostname: Some("salon".into()), ..Default::default() };
    desired.management.ip = Some("192.168.1.10/24".parse().unwrap());
    desired.radios.insert(Band::Ghz5, RadioSettings { channel: Some(ChannelSetting::Fixed(100)), ..Default::default() });
    desired.ssids.insert("Maison".into(), SsidConfig::default());

    let (plan, report) = plan_and_apply(&net, &desired, &fast()).await;

    let phases: Vec<Phase> = plan.steps.iter().map(|s| s.phase).collect();
    assert_eq!(phases, vec![Phase::System, Phase::Ssid, Phase::Radio, Phase::Management]);
    assert_eq!(plan.drops_session(), Some(ip("192.168.1.10")));

    assert_eq!(report.outcome, Outcome::Committed, "{report:#?}");
    assert_eq!(report.address, ip("192.168.1.10"));
    assert!(report.steps.iter().all(|(_, s)| *s == StepStatus::Verified));
    net.with(dev, |d| {
        assert_eq!(d.saved.hostname.as_deref(), Some("salon"));
        assert_eq!(d.saved.management.ip, desired.management.ip);
        assert_eq!(d.history.last().map(String::as_str), Some("save"), "commit happens after reconnecting");
    });
}

#[tokio::test]
async fn unreachable_after_ip_change_never_commits() {
    let net = SimNetwork::default();
    let dev = net.add(SimDevice::new(ip("192.168.1.251"), base_config()));
    net.with(dev, |d| d.unreachable_after_ip_change = true);

    let mut desired = DeviceConfig { hostname: Some("salon".into()), ..Default::default() };
    desired.management.ip = Some("10.0.0.10/24".parse().unwrap());

    let (_, report) = plan_and_apply(&net, &desired, &fast()).await;
    assert!(matches!(report.outcome, Outcome::Unreachable { .. }), "{report:#?}");
    net.with(dev, |d| {
        assert!(!d.history.contains(&"save".to_string()));
        assert_eq!(d.saved, base_config(), "saved config untouched");
        // Power cycle: the device comes back with its old address and config.
        d.reachable = true;
        d.run("reboot");
        assert_eq!(d.address, ip("192.168.1.251"));
        assert_eq!(d.running.hostname.as_deref(), Some("ap1"));
    });
}

#[tokio::test]
async fn failed_verification_rolls_back_previous_steps() {
    let net = SimNetwork::default();
    let dev = net.add(SimDevice::new(ip("192.168.1.251"), base_config()));
    // `ssid add` is silently ignored: the read-back check must catch it.
    net.with(dev, |d| d.ignored_prefixes.push("ssid add".into()));

    let mut desired = DeviceConfig { hostname: Some("salon".into()), ..Default::default() };
    desired.ssids.insert("Maison".into(), SsidConfig::default());

    let (_, report) = plan_and_apply(&net, &desired, &fast()).await;
    assert!(matches!(report.outcome, Outcome::RolledBack { needs_discard: false, .. }), "{report:#?}");
    assert_eq!(report.steps[0].1, StepStatus::RolledBack);
    assert!(matches!(report.steps[1].1, StepStatus::Failed(_)));
    net.with(dev, |d| {
        assert_eq!(d.running.hostname.as_deref(), Some("ap1"), "hostname restored");
        assert!(!d.history.contains(&"save".to_string()));
    });
}

#[tokio::test]
async fn unsupported_settings_are_reported_not_dropped() {
    let net = SimNetwork::default();
    net.add(SimDevice::new(ip("192.168.1.251"), base_config()));

    let mut desired = DeviceConfig::default();
    desired.radios.insert(Band::Ghz6, RadioSettings { enabled: Some(true), ..Default::default() });
    desired.radios.insert(Band::Ghz5, RadioSettings { channel: Some(ChannelSetting::Fixed(52)), ..Default::default() });

    let (plan, report) = plan_and_apply(&net, &desired, &fast()).await;
    assert_eq!(plan.unsupported.len(), 1);
    assert_eq!(plan.unsupported[0].path, "radios.6ghz");
    assert_eq!(plan.steps.len(), 1, "the supported part is still planned");
    assert!(plan.to_string().contains("UNSUPPORTED"));
    assert_eq!(report.outcome, Outcome::Committed);
}

#[tokio::test]
async fn no_changes_means_empty_plan() {
    let net = SimNetwork::default();
    net.add(SimDevice::new(ip("192.168.1.251"), base_config()));
    let (plan, report) = plan_and_apply(&net, &base_config(), &fast()).await;
    assert!(plan.is_empty());
    assert_eq!(report.outcome, Outcome::AppliedNotCommitted);
}
