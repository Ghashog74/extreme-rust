//! The [`Driver`] trait: everything vendor-specific lives behind it.
//!
//! See `docs/writing-a-driver.md` and the `driver-template` crate.

use std::net::Ipv4Addr;

use async_trait::async_trait;
use ipnet::Ipv4Net;
use serde::Serialize;

use crate::capabilities::Capabilities;
use crate::model::{Client, DeviceInfo, DeviceState, Neighbor, Radio};
use crate::plan::{PlanInput, Step};
use crate::session::{CliProfile, Session, SessionError};

#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("cannot parse output of `{command}`: {message}")]
    Parse { command: String, message: String },
    #[error("driver `{driver}` does not support {what}")]
    Unsupported { driver: String, what: String },
    #[error("{0}")]
    Other(String),
}

impl DriverError {
    pub fn parse(command: &str, message: impl Into<String>) -> Self {
        DriverError::Parse { command: command.to_string(), message: message.into() }
    }
}

/// Live metrics, cheaper to collect than a full [`DeviceState`].
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Metrics {
    pub radios: Vec<Radio>,
    pub clients: Vec<Client>,
    pub neighbors: Vec<Neighbor>,
    /// The vendor cloud agent is enabled in the configuration.
    pub cloud_enabled: Option<bool>,
    pub uptime_secs: Option<u64>,
}

/// What a device looks like straight out of the box (for discovery and adoption).
/// Factory credentials are public vendor defaults, not secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactoryDefaults {
    /// Address used when no DHCP server answers.
    pub fallback_address: Ipv4Net,
    pub username: &'static str,
    pub password: &'static str,
    /// MAC OUIs (`aa:bb:cc`) used to spot this vendor during a subnet scan.
    pub mac_prefixes: &'static [&'static str],
}

impl FactoryDefaults {
    pub fn fallback_ip(&self) -> Ipv4Addr {
        self.fallback_address.addr()
    }
}

#[async_trait]
pub trait Driver: Send + Sync {
    /// Short stable id, used in the inventory (`driver: iqengine`) and as the
    /// key of this driver's [`crate::model::Extensions`].
    fn id(&self) -> &'static str;

    /// How to talk to this vendor's CLI (prompt, errors, pager).
    fn cli_profile(&self) -> CliProfile;

    fn factory_defaults(&self) -> Option<FactoryDefaults> {
        None
    }

    /// Identify the device behind `session`. Return `Ok(None)` when it is not
    /// one of ours: detection tries every registered driver in turn, so this
    /// must not leave the device in a different state.
    async fn detect(&self, session: &mut dyn Session) -> Result<Option<DeviceInfo>, DriverError>;

    /// What this model/firmware can do.
    fn capabilities(&self, info: &DeviceInfo) -> Capabilities;

    async fn read_state(&self, session: &mut dyn Session, info: &DeviceInfo) -> Result<DeviceState, DriverError>;

    /// Translate the neutral changes in `input` into ordered vendor steps.
    /// Steps are sorted by [`crate::Phase`] afterwards; a step that drops the
    /// session must be in `Phase::Management`.
    fn plan(&self, input: &PlanInput<'_>) -> Result<Vec<Step>, DriverError>;

    /// Send a step's commands. The default runs them in order, sending the
    /// final `detached` command (if any) without waiting for the prompt.
    async fn apply(&self, session: &mut dyn Session, step: &Step) -> Result<(), DriverError> {
        for c in &step.commands {
            let r = if c.detached { session.send_detached(&c.text).await } else { session.exec(&c.text).await.map(drop) };
            r.map_err(|e| e.redacted(c.shown()))?;
        }
        Ok(())
    }

    /// Persist the running configuration (IQ Engine `save config`).
    async fn commit(&self, session: &mut dyn Session) -> Result<(), DriverError>;

    /// Throw away everything not committed (usually: reboot without saving).
    /// The session is gone afterwards.
    async fn discard(&self, _session: &mut dyn Session) -> Result<(), DriverError> {
        Err(DriverError::Unsupported { driver: self.id().into(), what: "discarding unsaved changes".into() })
    }

    /// Replace the factory admin password (used by `device adopt`). Must not
    /// commit: the caller checks the new password with a second login first.
    async fn set_admin_password(
        &self,
        _session: &mut dyn Session,
        _username: &str,
        _password: &crate::secret::Secret,
    ) -> Result<(), DriverError> {
        Err(DriverError::Unsupported { driver: self.id().into(), what: "changing the admin password".into() })
    }

    async fn collect_metrics(&self, session: &mut dyn Session, info: &DeviceInfo) -> Result<Metrics, DriverError>;

    /// Running configuration as text, for timestamped backups.
    async fn backup(&self, session: &mut dyn Session) -> Result<String, DriverError>;
}
