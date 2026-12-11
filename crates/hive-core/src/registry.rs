//! Driver registry. Drivers are compiled in through Cargo features of the
//! `hivectl` crate and registered at start-up; nothing is loaded at runtime.

use std::sync::Arc;

use tracing::debug;

use crate::driver::{Driver, DriverError};
use crate::model::DeviceInfo;
use crate::session::Session;

#[derive(Default, Clone)]
pub struct Registry {
    drivers: Vec<Arc<dyn Driver>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, driver: Arc<dyn Driver>) {
        self.drivers.retain(|d| d.id() != driver.id());
        self.drivers.push(driver);
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Driver>> {
        self.drivers.iter().find(|d| d.id() == id).cloned()
    }

    pub fn ids(&self) -> Vec<&'static str> {
        self.drivers.iter().map(|d| d.id()).collect()
    }

    pub fn drivers(&self) -> &[Arc<dyn Driver>] {
        &self.drivers
    }

    /// Find the driver for the device behind `session`. With `forced`, only
    /// that driver is tried. On success the session uses the driver's CLI profile.
    pub async fn detect(
        &self,
        session: &mut dyn Session,
        forced: Option<&str>,
    ) -> Result<Option<(Arc<dyn Driver>, DeviceInfo)>, DriverError> {
        let candidates: Vec<Arc<dyn Driver>> = match forced {
            Some(id) => vec![self.get(id).ok_or_else(|| {
                DriverError::Other(format!("driver `{id}` is not compiled in (available: {:?})", self.ids()))
            })?],
            None => self.drivers.clone(),
        };
        for d in candidates {
            session.set_cli_profile(&d.cli_profile())?;
            match d.detect(session).await {
                Ok(Some(info)) => return Ok(Some((d, info))),
                Ok(None) => debug!(driver = d.id(), "not a match"),
                Err(DriverError::Session(e)) if e.is_connection_lost() => return Err(e.into()),
                Err(e) => debug!(driver = d.id(), error = %e, "detection failed"),
            }
        }
        Ok(None)
    }
}
