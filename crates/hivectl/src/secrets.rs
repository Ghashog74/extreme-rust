//! Secret resolution for the CLI: environment variables and the system
//! keyring (Windows Credential Manager, macOS Keychain, Secret Service).

use hive_core::secret::{Secret, SecretError, SecretRef, SecretResolver};

/// Keyring service used when a reference has no `service/` prefix.
pub const SERVICE: &str = "hivectl";

pub struct CliResolver;

/// `service/account` or just `account` (default service).
fn split(name: &str) -> (&str, &str) {
    name.split_once('/').unwrap_or((SERVICE, name))
}

impl SecretResolver for CliResolver {
    fn resolve(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        match reference {
            SecretRef::Env(var) => std::env::var(var).map(Secret::new).map_err(|_| SecretError::MissingEnv(var.clone())),
            SecretRef::Keyring(name) => {
                let (service, account) = split(name);
                let entry = keyring::Entry::new(service, account)
                    .map_err(|e| SecretError::Backend { reference: name.clone(), message: e.to_string() })?;
                match entry.get_password() {
                    Ok(p) => Ok(Secret::new(p)),
                    Err(keyring::Error::NoEntry) => Err(SecretError::MissingKeyring(name.clone())),
                    Err(e) => Err(SecretError::Backend { reference: name.clone(), message: e.to_string() }),
                }
            }
        }
    }
}

pub fn store(name: &str, value: &str) -> anyhow::Result<()> {
    let (service, account) = split(name);
    keyring::Entry::new(service, account)?.set_password(value)?;
    Ok(())
}

pub fn delete(name: &str) -> anyhow::Result<()> {
    let (service, account) = split(name);
    keyring::Entry::new(service, account)?.delete_credential()?;
    Ok(())
}

/// Parse `env:VAR` or `keyring:name` from the command line.
pub fn parse_ref(s: &str) -> Result<SecretRef, String> {
    match s.split_once(':') {
        Some(("env", v)) if !v.is_empty() => Ok(SecretRef::Env(v.into())),
        Some(("keyring", v)) if !v.is_empty() => Ok(SecretRef::Keyring(v.into())),
        _ => Err(format!("expected env:VAR or keyring:NAME, got `{s}`")),
    }
}
