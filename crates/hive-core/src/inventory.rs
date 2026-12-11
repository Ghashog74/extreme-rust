//! Inventory: devices, groups, tags and target selectors (`inventory.yaml`).
//!
//! ```yaml
//! defaults:
//!   username: admin
//!   password: { keyring: admin }
//! groups:
//!   maison: { match: { site: maison } }
//!   etages: { match: { role: etage }, priority: 10 }
//! devices:
//!   - name: AP305C-01
//!     address: 192.168.1.251
//!     tags: { site: maison, role: etage }
//! ```
//!
//! A device belongs to a group when it lists it in `groups:` or when its tags
//! match every `match:` entry of the group.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::model::DeviceInfo;
use crate::secret::SecretRef;
use crate::session::SshAlgorithms;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    #[serde(default)]
    pub defaults: ConnectionSettings,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, GroupDef>,
    #[serde(default)]
    pub devices: Vec<DeviceEntry>,
}

/// SSH settings; on a device they override `defaults` field by field.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<SecretRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshAlgorithms>,
}

impl ConnectionSettings {
    pub fn or(&self, base: &ConnectionSettings) -> ConnectionSettings {
        ConnectionSettings {
            username: self.username.clone().or_else(|| base.username.clone()),
            password: self.password.clone().or_else(|| base.password.clone()),
            port: self.port.or(base.port),
            ssh: match (&self.ssh, &base.ssh) {
                (Some(a), Some(b)) => Some(a.or(b)),
                (a, b) => a.clone().or_else(|| b.clone()),
            },
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupDef {
    /// Tags a device must all carry to be a member.
    #[serde(default, rename = "match", skip_serializing_if = "BTreeMap::is_empty")]
    pub match_tags: BTreeMap<String, String>,
    /// Higher wins when several groups set the same value.
    #[serde(default)]
    pub priority: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceEntry {
    pub name: String,
    pub address: IpAddr,
    /// Forced driver id; auto-detected when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub connection: ConnectionSettings,
    /// Pinned SSH host key (`SHA256:…`), recorded at `device add`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key: Option<String>,
    /// Last detection result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected: Option<DeviceInfo>,
}

fn is_default(c: &ConnectionSettings) -> bool {
    c == &ConnectionSettings::default()
}

#[derive(Debug, thiserror::Error)]
pub enum InventoryError {
    #[error("cannot access {path}: {source}")]
    Io { path: String, source: std::io::Error },
    #[error("invalid inventory {path}: {source}")]
    Yaml { path: String, source: serde_yaml::Error },
    #[error("device `{0}` already exists")]
    Duplicate(String),
    #[error("no device named `{0}`")]
    NotFound(String),
    #[error("unknown group `{0}`")]
    UnknownGroup(String),
    #[error("invalid target `{0}` (expected all, group:X, device:Y, tag:k=v, comma separated)")]
    BadSelector(String),
}

impl Inventory {
    pub fn load(path: &Path) -> Result<Self, InventoryError> {
        let p = path.display().to_string();
        match std::fs::read_to_string(path) {
            Ok(text) => serde_yaml::from_str(&text).map_err(|source| InventoryError::Yaml { path: p, source }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Inventory::default()),
            Err(source) => Err(InventoryError::Io { path: p, source }),
        }
    }

    /// Write atomically (temp file + rename).
    pub fn save(&self, path: &Path) -> Result<(), InventoryError> {
        let p = path.display().to_string();
        let text = serde_yaml::to_string(self).map_err(|source| InventoryError::Yaml { path: p.clone(), source })?;
        let tmp = path.with_extension("yaml.tmp");
        std::fs::write(&tmp, text).map_err(|source| InventoryError::Io { path: p.clone(), source })?;
        std::fs::rename(&tmp, path).map_err(|source| InventoryError::Io { path: p, source })
    }

    pub fn get(&self, name: &str) -> Option<&DeviceEntry> {
        self.devices.iter().find(|d| d.name == name)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut DeviceEntry> {
        self.devices.iter_mut().find(|d| d.name == name)
    }

    pub fn add(&mut self, entry: DeviceEntry) -> Result<(), InventoryError> {
        if self.get(&entry.name).is_some() {
            return Err(InventoryError::Duplicate(entry.name));
        }
        self.devices.push(entry);
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> Result<DeviceEntry, InventoryError> {
        let i = self.devices.iter().position(|d| d.name == name).ok_or_else(|| InventoryError::NotFound(name.into()))?;
        Ok(self.devices.remove(i))
    }

    /// Effective connection settings for a device.
    pub fn connection(&self, device: &DeviceEntry) -> ConnectionSettings {
        device.connection.or(&self.defaults)
    }

    /// Groups of a device, lowest priority first (the order layers are merged in).
    pub fn groups_of(&self, device: &DeviceEntry) -> Vec<String> {
        let mut gs: Vec<(&String, &GroupDef)> = self
            .groups
            .iter()
            .filter(|(name, def)| {
                device.groups.contains(name)
                    || (!def.match_tags.is_empty()
                        && def.match_tags.iter().all(|(k, v)| device.tags.get(k) == Some(v)))
            })
            .collect();
        gs.sort_by(|a, b| a.1.priority.cmp(&b.1.priority).then(a.0.cmp(b.0)));
        gs.into_iter().map(|(n, _)| n.clone()).collect()
    }

    /// Devices matching a selector, in inventory order.
    pub fn select(&self, sel: &Selector) -> Result<Vec<&DeviceEntry>, InventoryError> {
        for t in &sel.0 {
            match t {
                Target::Group(g) if !self.groups.contains_key(g) => return Err(InventoryError::UnknownGroup(g.clone())),
                Target::Device(d) if self.get(d).is_none() => return Err(InventoryError::NotFound(d.clone())),
                _ => {}
            }
        }
        Ok(self.devices.iter().filter(|d| sel.0.iter().any(|t| self.matches(t, d))).collect())
    }

    fn matches(&self, t: &Target, d: &DeviceEntry) -> bool {
        match t {
            Target::All => true,
            Target::Device(n) => &d.name == n,
            Target::Group(g) => self.groups_of(d).contains(g),
            Target::Tag(k, v) => d.tags.get(k) == Some(v),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    All,
    Group(String),
    Device(String),
    Tag(String, String),
}

/// Union of targets: `all`, `group:X`, `device:Y`, `tag:k=v`, comma separated.
/// A bare word is a device name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selector(pub Vec<Target>);

impl FromStr for Selector {
    type Err = InventoryError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || InventoryError::BadSelector(s.to_string());
        let mut out = Vec::new();
        for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let t = match part.split_once(':') {
                None if part == "all" => Target::All,
                None => Target::Device(part.to_string()),
                Some(("group", g)) if !g.is_empty() => Target::Group(g.to_string()),
                Some(("device", d)) if !d.is_empty() => Target::Device(d.to_string()),
                Some(("tag", kv)) => {
                    let (k, v) = kv.split_once('=').ok_or_else(bad)?;
                    Target::Tag(k.to_string(), v.to_string())
                }
                _ => return Err(bad()),
            };
            out.push(t);
        }
        if out.is_empty() { Err(bad()) } else { Ok(Selector(out)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inv() -> Inventory {
        serde_yaml::from_str(
            r#"
defaults: { username: admin, password: { keyring: admin } }
groups:
  maison: { match: { site: maison } }
  etages: { match: { role: etage }, priority: 10 }
  labo: {}
devices:
  - { name: ap1, address: 192.168.1.251, tags: { site: maison, role: etage } }
  - { name: ap2, address: 192.168.1.252, tags: { site: maison }, groups: [labo] }
"#,
        )
        .unwrap()
    }

    #[test]
    fn groups_by_tag_and_explicit() {
        let i = inv();
        assert_eq!(i.groups_of(i.get("ap1").unwrap()), vec!["maison", "etages"]);
        assert_eq!(i.groups_of(i.get("ap2").unwrap()), vec!["labo", "maison"]);
    }

    #[test]
    fn selectors() {
        let i = inv();
        let names = |s: &str| i.select(&s.parse().unwrap()).unwrap().iter().map(|d| d.name.clone()).collect::<Vec<_>>();
        assert_eq!(names("all"), vec!["ap1", "ap2"]);
        assert_eq!(names("group:etages"), vec!["ap1"]);
        assert_eq!(names("tag:site=maison"), vec!["ap1", "ap2"]);
        assert_eq!(names("device:ap2,group:etages"), vec!["ap1", "ap2"]);
        assert!(i.select(&"group:nope".parse().unwrap()).is_err());
        assert!("tag:x".parse::<Selector>().is_err());
    }
}
