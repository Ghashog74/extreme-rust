//! Desired state in layers: `global → group(s) → device`.
//!
//! Layout on disk:
//!
//! ```text
//! config/global.yaml
//! config/groups/<group>.yaml
//! config/devices/<device>.yaml
//! ```
//!
//! Merge rules, applied from the lowest to the highest priority layer:
//! * mappings are merged key by key, recursively;
//! * any other value (scalar, list) replaces the lower one;
//! * an explicit `null` removes the key inherited from lower layers.
//!
//! Groups are applied in the order given by the inventory (ascending
//! `priority`, then name), so a higher-priority group wins over a lower one,
//! and the device file always wins.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_yaml::{Mapping, Value};

use crate::model::DeviceConfig;

#[derive(Debug, thiserror::Error)]
pub enum LayerError {
    #[error("cannot read {path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("invalid YAML in {path}: {source}")]
    Yaml { path: PathBuf, source: serde_yaml::Error },
    #[error("merged config for `{device}` is invalid: {source}")]
    Invalid { device: String, source: serde_yaml::Error },
}

#[derive(Debug, Clone, Default)]
pub struct Layers {
    pub global: Option<Value>,
    pub groups: BTreeMap<String, Value>,
    pub devices: BTreeMap<String, Value>,
}

impl Layers {
    /// Load a config directory. Missing files and folders are fine.
    pub fn load(dir: &Path) -> Result<Self, LayerError> {
        let mut layers = Layers { global: read_yaml(&dir.join("global.yaml"))?, ..Default::default() };
        for (sub, map) in [("groups", &mut layers.groups), ("devices", &mut layers.devices)] {
            let folder = dir.join(sub);
            let Ok(entries) = std::fs::read_dir(&folder) else { continue };
            for entry in entries {
                let path = entry.map_err(|source| LayerError::Io { path: folder.clone(), source })?.path();
                let is_yaml = path.extension().is_some_and(|e| e == "yaml" || e == "yml");
                if let (true, Some(stem)) = (is_yaml, path.file_stem().and_then(|s| s.to_str()))
                    && let Some(v) = read_yaml(&path)?
                {
                    map.insert(stem.to_string(), v);
                }
            }
        }
        Ok(layers)
    }

    /// Merged desired config for `device`, `groups` ordered lowest priority first.
    pub fn resolve(&self, device: &str, groups: &[String]) -> Result<DeviceConfig, LayerError> {
        let mut acc = Value::Mapping(Mapping::new());
        let chain = self
            .global
            .iter()
            .chain(groups.iter().filter_map(|g| self.groups.get(g)))
            .chain(self.devices.get(device));
        for layer in chain {
            merge(&mut acc, layer.clone());
        }
        serde_yaml::from_value(acc).map_err(|source| LayerError::Invalid { device: device.to_string(), source })
    }
}

fn read_yaml(path: &Path) -> Result<Option<Value>, LayerError> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(LayerError::Io { path: path.to_path_buf(), source }),
    };
    let v: Value = serde_yaml::from_str(&text).map_err(|source| LayerError::Yaml { path: path.to_path_buf(), source })?;
    Ok(if v.is_null() { None } else { Some(v) })
}

/// Deep-merge `over` into `base` (see module docs).
pub fn merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Mapping(b), Value::Mapping(o)) => {
            for (k, v) in o {
                if v.is_null() {
                    b.remove(&k);
                } else if let Some(existing) = b.get_mut(&k) {
                    merge(existing, v);
                } else {
                    b.insert(k, v);
                }
            }
        }
        (b, o) => *b = o,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Band, ChannelSetting};

    fn y(s: &str) -> Value {
        serde_yaml::from_str(s).unwrap()
    }

    #[test]
    fn device_beats_group_beats_global() {
        let mut l = Layers {
            global: Some(y("cloud_management: false\nradios: { 5ghz: { width: 80, channel: auto, dfs: true } }")),
            ..Default::default()
        };
        l.groups.insert("etage".into(), y("radios: { 5ghz: { dfs: false } }"));
        l.groups.insert("prio".into(), y("radios: { 5ghz: { dfs: true } }"));
        l.devices.insert("ap1".into(), y("radios: { 5ghz: { channel: 36 } }\nhostname: ap1"));

        let c = l.resolve("ap1", &["etage".into()]).unwrap();
        let r = &c.radios[&Band::Ghz5];
        assert_eq!(r.channel, Some(ChannelSetting::Fixed(36)), "device layer wins");
        assert_eq!(r.dfs, Some(false), "group layer wins over global");
        assert_eq!(r.width.map(|w| w.mhz()), Some(80), "global value kept");
        assert_eq!(c.cloud_management, Some(false));

        let c = l.resolve("ap1", &["etage".into(), "prio".into()]).unwrap();
        assert_eq!(c.radios[&Band::Ghz5].dfs, Some(true), "later group (higher priority) wins");
    }

    #[test]
    fn null_unsets_inherited_value() {
        let mut l = Layers { global: Some(y("hostname: x\nradios: { 5ghz: { channel: 36 } }")), ..Default::default() };
        l.devices.insert("ap1".into(), y("radios: { 5ghz: { channel: null } }"));
        let c = l.resolve("ap1", &[]).unwrap();
        assert_eq!(c.radios[&Band::Ghz5].channel, None);
    }

    #[test]
    fn typos_are_errors() {
        let l = Layers { global: Some(y("radio: {}")), ..Default::default() };
        assert!(l.resolve("ap1", &[]).is_err());
    }
}
