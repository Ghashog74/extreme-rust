//! Skeleton for a new hivectl driver. Copy this crate to `crates/driver-<vendor>`,
//! rename `TemplateDriver`, then fill in each method in this order:
//!
//! 1. [`Driver::cli_profile`]: prompt and error patterns (from a real session).
//! 2. [`Driver::detect`]: run one cheap command, return `Ok(None)` if it is not
//!    your vendor. Never change anything here.
//! 3. [`Driver::capabilities`]: per model/firmware. Only list what you have
//!    verified; everything else is reported to the user as unsupported.
//! 4. [`Driver::read_state`]: parse real outputs (save them under
//!    `tests/fixtures/<model>-<firmware>/`) into the neutral model.
//! 5. [`Driver::plan`]: one or more [`Step`]s per neutral [`Change`].
//! 6. [`Driver::commit`], [`Driver::backup`], [`Driver::collect_metrics`].
//!
//! See `docs/writing-a-driver.md` for the rules a plan must follow.

use async_trait::async_trait;
use hive_core::capabilities::{Capabilities, Feature};
use hive_core::diff::Change;
use hive_core::driver::{Driver, DriverError, Metrics};
use hive_core::plan::{Command, Effect, Phase, PlanInput, Step, Verify};
use hive_core::{CliProfile, DeviceConfig, DeviceInfo, DeviceState, Session};

/// Driver id: used in the inventory (`driver: template`), as the Cargo
/// feature name in `hivectl`, and as the key of this driver's extensions.
pub const ID: &str = "template";

#[derive(Debug, Default, Clone, Copy)]
pub struct TemplateDriver;

#[async_trait]
impl Driver for TemplateDriver {
    fn id(&self) -> &'static str {
        ID
    }

    fn cli_profile(&self) -> CliProfile {
        CliProfile {
            // Anchored regex matched against the last line on screen.
            prompt: r"^[A-Za-z0-9_-]+[#>]\s*$".into(),
            // Output lines that mean "command refused" (the CLI has no exit code).
            error_patterns: vec![r"^% ".into()],
            ..CliProfile::default()
        }
    }

    async fn detect(&self, s: &mut dyn Session) -> Result<Option<DeviceInfo>, DriverError> {
        let out = s.exec("show version").await?;
        if !out.contains("TemplateOS") {
            return Ok(None);
        }
        Ok(Some(DeviceInfo {
            driver: ID.into(),
            vendor: "Template Inc.".into(),
            model: "T-1".into(),
            firmware: "1.0".into(),
            serial: None,
            mac: None,
            hostname: None,
            factory_default: false,
        }))
    }

    fn capabilities(&self, _info: &DeviceInfo) -> Capabilities {
        // Match on `info.model` / `info.firmware` when models differ.
        Capabilities {
            bands: Default::default(),
            features: [Feature::StaticManagementIp].into(),
            security_modes: Default::default(),
            max_ssids_per_radio: 0,
        }
    }

    async fn read_state(&self, s: &mut dyn Session, info: &DeviceInfo) -> Result<DeviceState, DriverError> {
        let out = s.exec("show running-config").await?;
        let mut state = DeviceState::new(info.clone());
        state.config = parse_config(&out);
        Ok(state)
    }

    fn plan(&self, input: &PlanInput<'_>) -> Result<Vec<Step>, DriverError> {
        let mut steps = Vec::new();
        for change in input.changes {
            let step = match change {
                Change::Hostname { to, .. } => Step::new("hostname", format!("hostname {to}"), Phase::System)
                    .command(Command::new(format!("hostname {to}")))
                    .verify(Verify::ReadBack),
                // A management-address change drops the session: one detached
                // command, `Phase::Management`, `Effect::DropsSession`. The
                // executor reconnects on the new address, verifies, then commits.
                Change::ManagementIp { to, .. } => {
                    Step::new("management.ip", format!("management address {to}"), Phase::Management)
                        .command(Command::new(format!("ip address {to}")).detached())
                        .effect(Effect::DropsSession { new_address: std::net::IpAddr::V4(to.addr()) })
                        .verify(Verify::ReadBack)
                }
                // Anything not implemented yet must fail loudly, never be skipped.
                other => {
                    return Err(DriverError::Unsupported { driver: ID.into(), what: other.to_string() });
                }
            };
            steps.push(step.change(change.clone()));
        }
        Ok(steps)
    }

    async fn commit(&self, s: &mut dyn Session) -> Result<(), DriverError> {
        s.exec("write memory").await?;
        Ok(())
    }

    async fn collect_metrics(&self, _s: &mut dyn Session, _info: &DeviceInfo) -> Result<Metrics, DriverError> {
        Ok(Metrics::default())
    }

    async fn backup(&self, s: &mut dyn Session) -> Result<String, DriverError> {
        Ok(s.exec("show running-config").await?)
    }
}

/// Keep parsers pure (text in, model out) so they are tested on fixtures.
pub fn parse_config(text: &str) -> DeviceConfig {
    let mut c = DeviceConfig::default();
    for line in text.lines() {
        if let Some(h) = line.strip_prefix("hostname ") {
            c.hostname = Some(h.trim().to_string());
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use hive_core::diff::DiffOptions;
    use hive_core::plan::build_plan;

    use super::*;

    #[test]
    fn parses_fixture() {
        // Replace with `include_str!("../tests/fixtures/<model>-<fw>/show_running-config.txt")`.
        let c = parse_config("hostname ap1\n");
        assert_eq!(c.hostname.as_deref(), Some("ap1"));
    }

    #[test]
    fn plan_puts_ip_change_last() {
        let info = DeviceInfo {
            driver: ID.into(),
            vendor: String::new(),
            model: String::new(),
            firmware: String::new(),
            serial: None,
            mac: None,
            hostname: None,
            factory_default: false,
        };
        let current = DeviceState::new(info.clone());
        let mut desired = DeviceConfig { hostname: Some("ap1".into()), ..Default::default() };
        desired.management.ip = Some("10.0.0.2/24".parse().unwrap());
        let caps = TemplateDriver.capabilities(&info);
        let plan = build_plan("ap1", &TemplateDriver, &desired, &current, &caps, &DiffOptions::default()).unwrap();
        assert_eq!(plan.steps.last().unwrap().phase, Phase::Management);
    }
}
