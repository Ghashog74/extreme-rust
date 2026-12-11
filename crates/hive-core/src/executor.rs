//! Applies a [`Plan`] to one device: apply → (reconnect) → verify each step,
//! roll back on failure, commit at the end.

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::time::Duration;

use regex::Regex;
use serde::Serialize;
use tracing::{info, warn};

use crate::diff::{self, DiffOptions};
use crate::driver::{Driver, DriverError};
use crate::model::{DeviceConfig, DeviceInfo};
use crate::plan::{Effect, Plan, Rollback, Step, Verify};
use crate::session::Session;

#[derive(Debug, Clone)]
pub struct ApplyOptions {
    /// Persist the result (`save config`). Without it changes are live but
    /// lost at the next reboot.
    pub commit: bool,
    pub reconnect_attempts: u32,
    pub reconnect_delay: Duration,
    /// On failure, call [`Driver::discard`] (reboot without saving) when some
    /// applied step can only be undone that way.
    pub discard_on_failure: bool,
    pub diff: DiffOptions,
}

impl Default for ApplyOptions {
    fn default() -> Self {
        ApplyOptions {
            commit: true,
            reconnect_attempts: 12,
            reconnect_delay: Duration::from_secs(5),
            discard_on_failure: false,
            diff: DiffOptions::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "status", content = "detail")]
pub enum StepStatus {
    Verified,
    Failed(String),
    RolledBack,
    RollbackFailed(String),
    NotRun,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "detail")]
pub enum Outcome {
    Committed,
    /// Applied and verified, `commit` was off.
    AppliedNotCommitted,
    /// A step failed; applied steps were rolled back (see step statuses).
    RolledBack { reason: String, needs_discard: bool },
    /// The device could not be reached again after a session-dropping step.
    /// Nothing was committed, so a reboot restores the previous config.
    Unreachable { reason: String },
    /// Everything applied and verified but `commit` failed.
    CommitFailed { reason: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplyReport {
    pub device: String,
    pub steps: Vec<(String, StepStatus)>,
    pub outcome: Outcome,
    /// Address the device is reachable on at the end.
    pub address: IpAddr,
}

impl ApplyReport {
    pub fn is_success(&self) -> bool {
        matches!(self.outcome, Outcome::Committed | Outcome::AppliedNotCommitted)
    }
}

/// Execute `plan` on the device behind `session`.
pub async fn execute(
    driver: &dyn Driver,
    session: &mut dyn Session,
    info: &DeviceInfo,
    desired: &DeviceConfig,
    plan: &Plan,
    opts: &ApplyOptions,
) -> ApplyReport {
    let mut statuses: Vec<(String, StepStatus)> =
        plan.steps.iter().map(|s| (s.id.clone(), StepStatus::NotRun)).collect();
    let mut applied: Vec<usize> = Vec::new();

    for (i, step) in plan.steps.iter().enumerate() {
        info!(device = %plan.device, step = %step.id, "applying");
        let applied_res = driver.apply(session, step).await;

        if let Effect::DropsSession { new_address } = step.effect {
            if let Err(e) = &applied_res
                && !is_connection_lost(e)
            {
                statuses[i].1 = StepStatus::Failed(e.to_string());
                return rollback(driver, session, plan, &applied, statuses, e.to_string(), opts).await;
            }
            if let Err(e) = reconnect(session, new_address, opts).await {
                statuses[i].1 = StepStatus::Failed(e.clone());
                return ApplyReport {
                    device: plan.device.clone(),
                    steps: statuses,
                    outcome: Outcome::Unreachable {
                        reason: format!(
                            "no answer on {new_address} after the session dropped ({e}); nothing was saved, \
                             reboot the device to get the previous configuration back"
                        ),
                    },
                    address: session.address(),
                };
            }
        } else if let Err(e) = applied_res {
            statuses[i].1 = StepStatus::Failed(e.to_string());
            applied.push(i);
            return rollback(driver, session, plan, &applied, statuses, e.to_string(), opts).await;
        }
        applied.push(i);

        if let Err(reason) = verify(driver, session, info, desired, step, &opts.diff).await {
            statuses[i].1 = StepStatus::Failed(format!("verification failed: {reason}"));
            return rollback(driver, session, plan, &applied, statuses, reason, opts).await;
        }
        statuses[i].1 = StepStatus::Verified;
    }

    let outcome = if !opts.commit || plan.steps.is_empty() {
        Outcome::AppliedNotCommitted
    } else {
        match driver.commit(session).await {
            Ok(()) => Outcome::Committed,
            Err(e) => Outcome::CommitFailed { reason: e.to_string() },
        }
    };
    ApplyReport { device: plan.device.clone(), steps: statuses, outcome, address: session.address() }
}

fn is_connection_lost(e: &DriverError) -> bool {
    matches!(e, DriverError::Session(s) if s.is_connection_lost())
}

async fn reconnect(session: &mut dyn Session, address: IpAddr, opts: &ApplyOptions) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 1..=opts.reconnect_attempts.max(1) {
        tokio::time::sleep(opts.reconnect_delay).await;
        match session.reconnect(address).await {
            Ok(()) => {
                info!(%address, attempt, "reconnected");
                return Ok(());
            }
            Err(e) => {
                warn!(%address, attempt, error = %e, "reconnect failed");
                last = e.to_string();
            }
        }
    }
    Err(last)
}

/// Check one step. `Err` carries a human-readable reason.
pub async fn verify(
    driver: &dyn Driver,
    session: &mut dyn Session,
    info: &DeviceInfo,
    desired: &DeviceConfig,
    step: &Step,
    diff_opts: &DiffOptions,
) -> Result<(), String> {
    match &step.verify {
        Verify::None => Ok(()),
        Verify::Output { command, expect, reject } => {
            let out = session.exec(command).await.map_err(|e| e.to_string())?;
            for pat in expect {
                let re = Regex::new(&format!("(?m){pat}")).map_err(|e| e.to_string())?;
                if !re.is_match(&out) {
                    return Err(format!("`{command}` output does not match `{pat}`"));
                }
            }
            for pat in reject {
                let re = Regex::new(&format!("(?m){pat}")).map_err(|e| e.to_string())?;
                if re.is_match(&out) {
                    return Err(format!("`{command}` output matches rejected `{pat}`"));
                }
            }
            Ok(())
        }
        Verify::ReadBack => {
            let state = driver.read_state(session, info).await.map_err(|e| e.to_string())?;
            let remaining = diff::diff(desired, &state.config, diff_opts);
            let want: BTreeSet<String> = step.changes.iter().flat_map(|c| c.keys()).collect();
            let left: Vec<String> =
                remaining.changes.iter().flat_map(|c| c.keys()).filter(|k| want.contains(k)).collect();
            if left.is_empty() { Ok(()) } else { Err(format!("still different after apply: {}", left.join(", "))) }
        }
    }
}

async fn rollback(
    driver: &dyn Driver,
    session: &mut dyn Session,
    plan: &Plan,
    applied: &[usize],
    mut statuses: Vec<(String, StepStatus)>,
    reason: String,
    opts: &ApplyOptions,
) -> ApplyReport {
    warn!(device = %plan.device, %reason, "rolling back");
    let mut needs_discard = false;
    for &i in applied.iter().rev() {
        let step = &plan.steps[i];
        let result = match &step.rollback {
            Rollback::Commands(cmds) => {
                let mut res = Ok(());
                for c in cmds {
                    if let Err(e) = session.exec(&c.text).await {
                        res = Err(format!("`{}`: {}", c.shown(), e.redacted(c.shown())));
                        break;
                    }
                }
                res
            }
            Rollback::DiscardUnsaved | Rollback::None => {
                needs_discard = true;
                Err("only a reboot without saving undoes this step".to_string())
            }
        };
        let failed_before = matches!(statuses[i].1, StepStatus::Failed(_));
        statuses[i].1 = match result {
            Ok(()) => StepStatus::RolledBack,
            Err(e) if failed_before => StepStatus::Failed(format!("{reason}; rollback: {e}")),
            Err(e) => StepStatus::RollbackFailed(e),
        };
    }

    if needs_discard && opts.discard_on_failure {
        match driver.discard(session).await {
            Ok(()) => needs_discard = false,
            Err(e) => warn!(device = %plan.device, error = %e, "discard failed"),
        }
    }
    ApplyReport {
        device: plan.device.clone(),
        steps: statuses,
        outcome: Outcome::RolledBack { reason, needs_discard },
        address: session.address(),
    }
}
