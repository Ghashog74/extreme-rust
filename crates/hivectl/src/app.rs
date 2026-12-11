//! Shared CLI context: inventory, compiled-in drivers, connections.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use hive_core::inventory::{DeviceEntry, Inventory, Selector};
use hive_core::layers::Layers;
use hive_core::secret::{SecretRef, SecretResolver, resolve_config};
use hive_core::{DeviceConfig, DeviceInfo, Driver, Registry, Session};
use hive_transport::{ConnectOptions, HostKeyPolicy, SshSession, default_algorithms};

use crate::secrets::CliResolver;

/// Drivers selected with Cargo features.
pub fn registry() -> Registry {
    #[allow(unused_mut)]
    let mut r = Registry::new();
    #[cfg(feature = "iqengine")]
    r.register(Arc::new(driver_iqengine::IqEngineDriver));
    r
}

pub struct App {
    pub inventory_path: PathBuf,
    pub inventory: Inventory,
    pub config_dir: PathBuf,
    pub registry: Registry,
}

/// A connected, identified device.
pub struct Opened {
    pub session: SshSession,
    pub driver: Arc<dyn Driver>,
    pub info: DeviceInfo,
}

impl App {
    pub fn load(inventory_path: PathBuf, config_dir: PathBuf) -> Result<Self> {
        let inventory = Inventory::load(&inventory_path)?;
        Ok(App { inventory_path, inventory, config_dir, registry: registry() })
    }

    pub fn save(&self) -> Result<()> {
        self.inventory.save(&self.inventory_path)?;
        Ok(())
    }

    pub fn select(&self, target: &str) -> Result<Vec<DeviceEntry>> {
        let sel: Selector = target.parse()?;
        Ok(self.inventory.select(&sel)?.into_iter().cloned().collect())
    }

    pub fn device(&self, name: &str) -> Result<DeviceEntry> {
        self.inventory.get(name).cloned().ok_or_else(|| anyhow!("no device named `{name}` in the inventory"))
    }

    /// SSH options for a device (credentials from the inventory, pinned host key).
    pub fn connect_options(&self, dev: &DeviceEntry) -> Result<ConnectOptions> {
        let c = self.inventory.connection(dev);
        let pw_ref = c.password.unwrap_or_else(|| SecretRef::Keyring("admin".into()));
        let password = CliResolver.resolve(&pw_ref).with_context(|| format!("password for {}", dev.name))?;
        let mut opts = ConnectOptions::new(c.username.unwrap_or_else(|| "admin".into()), password);
        opts.port = c.port.unwrap_or(22);
        if let Some(a) = c.ssh {
            opts.algorithms = a.or(&default_algorithms());
        }
        if let Some(fp) = &dev.host_key {
            opts.host_key = HostKeyPolicy::Pinned(fp.clone());
        }
        if let Some(d) = dev.driver.as_deref().or(dev.detected.as_ref().map(|i| i.driver.as_str()))
            && let Some(driver) = self.registry.get(d)
        {
            opts.cli = driver.cli_profile();
        }
        Ok(opts)
    }

    pub async fn connect(&self, dev: &DeviceEntry) -> Result<SshSession> {
        let opts = self.connect_options(dev)?;
        let mut last = None;
        for attempt in 1..=2 {
            match SshSession::connect(dev.address, opts.clone()).await {
                Ok(s) => return Ok(s),
                Err(e) if e.is_connection_lost() || matches!(e, hive_core::SessionError::Connect { .. }) => {
                    tracing::warn!(device = %dev.name, attempt, error = %e, "connect failed");
                    last = Some(e);
                }
                Err(e) => return Err(e).with_context(|| format!("connecting to {} ({})", dev.name, dev.address)),
            }
        }
        Err(last.expect("at least one attempt")).with_context(|| format!("connecting to {} ({})", dev.name, dev.address))
    }

    /// Connect and identify the device (forced driver if the inventory says so).
    pub async fn open(&self, dev: &DeviceEntry) -> Result<Opened> {
        let mut session = self.connect(dev).await?;
        let (driver, info) = self
            .registry
            .detect(&mut session, dev.driver.as_deref())
            .await?
            .ok_or_else(|| anyhow!("{}: no compiled-in driver recognises this device ({:?})", dev.name, self.registry.ids()))?;
        Ok(Opened { session, driver, info })
    }

    /// Merged and secret-resolved desired config for a device.
    pub fn desired(&self, dev: &DeviceEntry) -> Result<DeviceConfig> {
        let layers = Layers::load(&self.config_dir)?;
        let mut cfg = layers.resolve(&dev.name, &self.inventory.groups_of(dev))?;
        resolve_config(&mut cfg, &CliResolver)?;
        Ok(cfg)
    }
}

pub async fn close(s: &mut SshSession) {
    let _ = s.close().await;
}
