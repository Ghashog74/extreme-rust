//! Secrets: never stored in clear in YAML, never printed.
//!
//! A configuration file only holds a *reference* (`{ env: WIFI_PSK }` or
//! `{ keyring: hivectl/wifi-maison }`). References are resolved right before
//! planning by a [`SecretResolver`]; resolved values are wrapped in [`Secret`],
//! whose `Debug`/`Display`/`Serialize` impls are redacted.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Written `{ env: VAR }` or `{ keyring: name }` in YAML.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "RefRepr", into = "RefRepr")]
pub enum SecretRef {
    /// Environment variable name.
    Env(String),
    /// System keyring entry `service/account` (or just `account` under the
    /// default `hivectl` service).
    Keyring(String),
}

// serde_yaml maps enums to YAML tags (`!env X`); this keeps the plain map form.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RefRepr {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keyring: Option<String>,
}

impl TryFrom<RefRepr> for SecretRef {
    type Error = &'static str;
    fn try_from(r: RefRepr) -> Result<Self, Self::Error> {
        match (r.env, r.keyring) {
            (Some(e), None) => Ok(SecretRef::Env(e)),
            (None, Some(k)) => Ok(SecretRef::Keyring(k)),
            _ => Err("a secret reference needs exactly one of `env` or `keyring`"),
        }
    }
}

impl From<SecretRef> for RefRepr {
    fn from(r: SecretRef) -> Self {
        match r {
            SecretRef::Env(e) => RefRepr { env: Some(e), keyring: None },
            SecretRef::Keyring(k) => RefRepr { env: None, keyring: Some(k) },
        }
    }
}

impl fmt::Display for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SecretRef::Env(v) => write!(f, "env:{v}"),
            SecretRef::Keyring(k) => write!(f, "keyring:{k}"),
        }
    }
}

/// A resolved secret. Its content is only reachable through [`Secret::expose`].
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// A secret as it appears in a [`crate::DeviceConfig`].
#[derive(Debug, Clone, PartialEq)]
pub enum SecretValue {
    /// Desired side, from YAML, not yet resolved.
    Ref(SecretRef),
    /// Desired side, resolved.
    Resolved(Secret),
    /// Observed side: the device hides the value (encrypted/hashed in its config).
    Unknown,
}

impl SecretValue {
    pub fn resolved(&self) -> Option<&Secret> {
        match self {
            SecretValue::Resolved(s) => Some(s),
            _ => None,
        }
    }

    /// Compare a desired value with an observed one. `None` = cannot tell.
    pub fn matches(desired: &SecretValue, observed: &SecretValue) -> Option<bool> {
        match (desired, observed) {
            (SecretValue::Resolved(d), SecretValue::Resolved(o)) => Some(d == o),
            (SecretValue::Ref(a), SecretValue::Ref(b)) => Some(a == b),
            _ => None,
        }
    }
}

impl Serialize for SecretValue {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            SecretValue::Ref(r) => r.serialize(s),
            SecretValue::Resolved(_) => s.serialize_str("<redacted>"),
            SecretValue::Unknown => s.serialize_str("<unknown>"),
        }
    }
}

impl<'de> Deserialize<'de> for SecretValue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum In {
            Ref(SecretRef),
            Plain(serde::de::IgnoredAny),
        }
        match In::deserialize(d)? {
            In::Ref(r) => Ok(SecretValue::Ref(r)),
            In::Plain(_) => Err(serde::de::Error::custom(
                "plain-text secrets are not allowed; use `{ env: VAR }` or `{ keyring: name }`",
            )),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("environment variable `{0}` is not set")]
    MissingEnv(String),
    #[error("keyring entry `{0}` not found")]
    MissingKeyring(String),
    #[error("no keyring backend available for `{0}`")]
    NoKeyring(String),
    #[error("secret backend error for `{reference}`: {message}")]
    Backend { reference: String, message: String },
}

/// Resolves [`SecretRef`]s. The CLI provides an env + system-keyring resolver.
pub trait SecretResolver: Send + Sync {
    fn resolve(&self, reference: &SecretRef) -> Result<Secret, SecretError>;
}

/// Resolves only `env:` references.
#[derive(Debug, Default, Clone, Copy)]
pub struct EnvResolver;

impl SecretResolver for EnvResolver {
    fn resolve(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        match reference {
            SecretRef::Env(var) => std::env::var(var).map(Secret).map_err(|_| SecretError::MissingEnv(var.clone())),
            SecretRef::Keyring(k) => Err(SecretError::NoKeyring(k.clone())),
        }
    }
}

/// Resolve every secret reference found in a configuration, in place.
pub fn resolve_config(config: &mut crate::DeviceConfig, resolver: &dyn SecretResolver) -> Result<(), SecretError> {
    let mut slots: Vec<&mut SecretValue> = Vec::new();
    if let Some(h) = config.hive.as_mut()
        && let Some(p) = h.password.as_mut()
    {
        slots.push(p);
    }
    for ssid in config.ssids.values_mut() {
        if let Some(p) = ssid.security.as_mut().and_then(|s| s.passphrase.as_mut()) {
            slots.push(p);
        }
    }
    for slot in slots {
        if let SecretValue::Ref(r) = slot {
            *slot = SecretValue::Resolved(resolver.resolve(r)?);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_rejected() {
        let err = serde_yaml::from_str::<SecretValue>("\"hunter2\"").unwrap_err();
        assert!(err.to_string().contains("plain-text secrets"));
        let ok: SecretValue = serde_yaml::from_str("{ env: PSK }").unwrap();
        assert_eq!(ok, SecretValue::Ref(SecretRef::Env("PSK".into())));
    }

    #[test]
    fn resolved_is_redacted() {
        let v = SecretValue::Resolved(Secret::new("hunter2"));
        assert_eq!(serde_json::to_string(&v).unwrap(), "\"<redacted>\"");
        assert!(!format!("{v:?}").contains("hunter2"));
    }
}
