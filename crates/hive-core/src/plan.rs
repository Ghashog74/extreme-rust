//! Plans: an ordered list of [`Step`]s, each carrying its commands, a
//! verification, its side effect and how to roll it back.

use std::fmt;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use crate::capabilities::Capabilities;
use crate::diff::{self, Change, DiffOptions};
use crate::driver::{Driver, DriverError};
use crate::model::{DeviceConfig, DeviceState};

/// One CLI line. Secrets are kept out of logs and plan output via `display`.
#[derive(Clone, PartialEq, Eq)]
pub struct Command {
    pub text: String,
    /// What to show instead of `text` (set when `text` contains a secret).
    pub display: Option<String>,
    /// Do not wait for the prompt (the command kills the session).
    pub detached: bool,
}

/// Serialized as what may be shown: `{ "text": <shown>, "detached": … }`.
impl Serialize for Command {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("Command", 2)?;
        st.serialize_field("text", self.shown())?;
        st.serialize_field("detached", &self.detached)?;
        st.end()
    }
}

impl Command {
    pub fn new(text: impl Into<String>) -> Self {
        Command { text: text.into(), display: None, detached: false }
    }
    /// A command containing a secret; `display` is what gets printed.
    pub fn secret(text: impl Into<String>, display: impl Into<String>) -> Self {
        Command { text: text.into(), display: Some(display.into()), detached: false }
    }
    pub fn detached(mut self) -> Self {
        self.detached = true;
        self
    }
    pub fn shown(&self) -> &str {
        self.display.as_deref().unwrap_or(&self.text)
    }
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Command({:?}{})", self.shown(), if self.detached { ", detached" } else { "" })
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.shown())
    }
}

/// Execution order. Steps are stable-sorted by phase; a step that drops the
/// session must be in [`Phase::Management`], which is always last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    /// Hostname, cloud agent, NTP/DNS…
    System,
    /// Security objects/profiles (before the SSIDs that use them).
    Security,
    /// Create/update SSIDs and bind them to radios.
    Ssid,
    Radio,
    Hive,
    /// Delete what is no longer wanted (old SSIDs, orphan profiles).
    Cleanup,
    /// Default route.
    Routing,
    /// Management address: always last, may drop the session.
    Management,
}

/// Side effect of a step, shown in the plan and handled by the executor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum Effect {
    None,
    /// Associated clients will be kicked (radio restart, SSID change…).
    ClientsDisconnect,
    /// The session dies; reconnect on `new_address` before verifying.
    DropsSession { new_address: IpAddr },
    /// Only takes effect after reboot.
    RequiresReboot,
}

/// How to undo a step that was applied but not yet committed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "commands")]
pub enum Rollback {
    /// Inverse commands.
    Commands(Vec<Command>),
    /// Nothing to send: the change only lives in the running config and
    /// disappears if it is not committed (and the device rebooted).
    DiscardUnsaved,
    None,
}

/// How to check a step worked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum Verify {
    None,
    /// Run `command`; every `expect` regex must match and no `reject` regex may.
    Output {
        command: String,
        #[serde(default)]
        expect: Vec<String>,
        #[serde(default)]
        reject: Vec<String>,
    },
    /// Re-read the device state; none of this step's [`Change`]s may remain.
    ReadBack,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    /// Stable identifier, e.g. `radio.5ghz.channel`.
    pub id: String,
    pub summary: String,
    pub phase: Phase,
    /// Neutral changes implemented by this step (used by `Verify::ReadBack`
    /// and for display). Serialized as human-readable lines.
    #[serde(serialize_with = "changes_as_text")]
    pub changes: Vec<Change>,
    pub commands: Vec<Command>,
    pub verify: Verify,
    pub effect: Effect,
    pub rollback: Rollback,
}

fn changes_as_text<S: serde::Serializer>(changes: &[Change], s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(changes.iter().map(|c| c.to_string()))
}

impl Step {
    pub fn new(id: impl Into<String>, summary: impl Into<String>, phase: Phase) -> Self {
        Step {
            id: id.into(),
            summary: summary.into(),
            phase,
            changes: Vec::new(),
            commands: Vec::new(),
            verify: Verify::None,
            effect: Effect::None,
            rollback: Rollback::DiscardUnsaved,
        }
    }
    pub fn command(mut self, c: Command) -> Self {
        self.commands.push(c);
        self
    }
    pub fn commands(mut self, cs: impl IntoIterator<Item = Command>) -> Self {
        self.commands.extend(cs);
        self
    }
    pub fn change(mut self, c: Change) -> Self {
        self.changes.push(c);
        self
    }
    pub fn verify(mut self, v: Verify) -> Self {
        self.verify = v;
        self
    }
    pub fn effect(mut self, e: Effect) -> Self {
        self.effect = e;
        self
    }
    pub fn rollback(mut self, r: Rollback) -> Self {
        self.rollback = r;
        self
    }
}

/// A desired setting the device cannot honour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unsupported {
    /// Path in the desired config, e.g. `radios.5ghz.width`.
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Plan {
    pub device: String,
    pub driver: String,
    pub steps: Vec<Step>,
    /// Requested but impossible on this device: never silently dropped.
    pub unsupported: Vec<Unsupported>,
    pub warnings: Vec<String>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    pub fn drops_session(&self) -> Option<IpAddr> {
        self.steps.iter().find_map(|s| match s.effect {
            Effect::DropsSession { new_address } => Some(new_address),
            _ => None,
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    #[error(transparent)]
    Driver(#[from] DriverError),
    #[error("invalid plan from driver `{driver}`: {message}")]
    Invalid { driver: String, message: String },
}

/// What a driver gets to plan from. `changes` is the neutral diff between the
/// supported part of `desired` and `current.config`.
pub struct PlanInput<'a> {
    pub desired: &'a DeviceConfig,
    pub current: &'a DeviceState,
    pub caps: &'a Capabilities,
    pub changes: &'a [Change],
}

/// Build a plan: capability check, diff, driver planning, ordering and validation.
pub fn build_plan(
    device: &str,
    driver: &dyn Driver,
    desired: &DeviceConfig,
    current: &DeviceState,
    caps: &Capabilities,
    opts: &DiffOptions,
) -> Result<Plan, PlanError> {
    let (supported, unsupported) = caps.check(desired);
    let diff = diff::diff(&supported, &current.config, opts);
    let mut warnings = diff.warnings;

    let input = PlanInput { desired: &supported, current, caps, changes: &diff.changes };
    let mut steps = driver.plan(&input)?;
    steps.sort_by_key(|s| s.phase);
    validate(driver.id(), &steps)?;

    for s in &steps {
        if let Effect::DropsSession { new_address } = s.effect {
            warnings.push(format!(
                "step `{}` drops the session; hivectl will reconnect on {new_address}, verify, then commit",
                s.id
            ));
        }
        if matches!(s.rollback, Rollback::None) {
            warnings.push(format!("step `{}` cannot be rolled back", s.id));
        }
    }

    Ok(Plan { device: device.to_string(), driver: driver.id().to_string(), steps, unsupported, warnings })
}

fn validate(driver: &str, steps: &[Step]) -> Result<(), PlanError> {
    let invalid = |message: String| PlanError::Invalid { driver: driver.to_string(), message };
    let dropping: Vec<usize> = steps
        .iter()
        .enumerate()
        .filter(|(_, s)| matches!(s.effect, Effect::DropsSession { .. }))
        .map(|(i, _)| i)
        .collect();
    if dropping.len() > 1 {
        return Err(invalid("more than one step drops the session".into()));
    }
    if let Some(&i) = dropping.first() {
        if i != steps.len() - 1 {
            return Err(invalid(format!("session-dropping step `{}` is not the last step", steps[i].id)));
        }
        if steps[i].phase != Phase::Management {
            return Err(invalid(format!("session-dropping step `{}` must be in the management phase", steps[i].id)));
        }
    }
    for s in steps {
        let detached = s.commands.iter().filter(|c| c.detached).count();
        if detached > 0 && !matches!(s.effect, Effect::DropsSession { .. }) {
            return Err(invalid(format!("step `{}` has detached commands but does not drop the session", s.id)));
        }
        if detached > 0 && !s.commands.last().is_some_and(|c| c.detached) {
            return Err(invalid(format!("step `{}`: the detached command must be the last one", s.id)));
        }
    }
    Ok(())
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Plan for {} (driver {})", self.device, self.driver)?;
        if self.steps.is_empty() {
            writeln!(f, "  no changes")?;
        }
        for (i, s) in self.steps.iter().enumerate() {
            writeln!(f, "  {:>2}. [{:?}] {} ({})", i + 1, s.phase, s.summary, s.id)?;
            for c in &s.changes {
                writeln!(f, "        ~ {c}")?;
            }
            for c in &s.commands {
                writeln!(f, "        > {}{}", c.shown(), if c.detached { "   (session will drop)" } else { "" })?;
            }
            match &s.effect {
                Effect::None => {}
                Effect::ClientsDisconnect => writeln!(f, "        ! clients will be disconnected")?,
                Effect::DropsSession { new_address } => {
                    writeln!(f, "        ! drops the session, reconnect on {new_address}")?
                }
                Effect::RequiresReboot => writeln!(f, "        ! requires a reboot")?,
            }
        }
        if !self.unsupported.is_empty() {
            writeln!(f, "  UNSUPPORTED on this device (not applied):")?;
            for u in &self.unsupported {
                writeln!(f, "    ✗ {}: {}", u.path, u.reason)?;
            }
        }
        for w in &self.warnings {
            writeln!(f, "  warning: {w}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialized_commands_never_carry_secrets() {
        let step = Step::new("s", "s", Phase::Security)
            .command(Command::secret("key \"hunter2\"", "key \"********\""))
            .command(Command::new("plain"));
        let json = serde_json::to_string(&step).unwrap();
        assert!(!json.contains("hunter2"));
        assert!(json.contains(r#""text":"plain""#));
    }
}
