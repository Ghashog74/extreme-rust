//! The interactive CLI session a driver talks to.
//!
//! The core only sees this trait; `hive-transport` implements it over SSH and
//! `hive_core::mock` implements it over a simulated device.

use std::net::IpAddr;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, thiserror::Error)]
pub enum SessionError {
    #[error("cannot connect to {address}: {message}")]
    Connect { address: String, message: String },
    #[error("authentication failed for {user}@{address}")]
    Auth { address: String, user: String },
    #[error("host key mismatch for {address}: expected {expected}, got {actual}")]
    HostKeyMismatch { address: String, expected: String, actual: String },
    #[error("timeout after {after:?} waiting for `{command}`")]
    Timeout { command: String, after: Duration },
    #[error("session closed by peer")]
    Disconnected,
    /// The device rejected the command (matched an error pattern).
    #[error("command `{command}` rejected: {message}")]
    Rejected { command: String, message: String, output: String },
    #[error("transport error: {0}")]
    Transport(String),
}

impl SessionError {
    /// Replace the command text (which may hold a secret) by `shown`.
    pub fn redacted(self, shown: &str) -> Self {
        match self {
            SessionError::Timeout { after, .. } => SessionError::Timeout { command: shown.into(), after },
            SessionError::Rejected { message, .. } => {
                SessionError::Rejected { command: shown.into(), message, output: String::new() }
            }
            other => other,
        }
    }

    /// Errors that a reconnect could cure.
    pub fn is_connection_lost(&self) -> bool {
        matches!(self, SessionError::Disconnected | SessionError::Timeout { .. } | SessionError::Transport(_))
    }
}

#[async_trait]
pub trait Session: Send {
    /// Address currently connected to.
    fn address(&self) -> IpAddr;

    /// Run one command and return its output (echo and prompt stripped,
    /// pagination already handled). Fails with [`SessionError::Rejected`] when
    /// the output matches one of the profile's error patterns.
    async fn exec(&mut self, command: &str) -> Result<String, SessionError>;

    /// Like [`Session::exec`] with a specific timeout.
    async fn exec_timeout(&mut self, command: &str, timeout: Duration) -> Result<String, SessionError>;

    /// Send a command without waiting for the prompt: used for commands that
    /// kill the session (management IP change, reboot).
    async fn send_detached(&mut self, command: &str) -> Result<(), SessionError>;

    /// Re-establish the session, possibly on a new address (same credentials,
    /// same pinned host key).
    async fn reconnect(&mut self, address: IpAddr) -> Result<(), SessionError>;

    /// Switch prompt/error/pager rules (after driver detection).
    fn set_cli_profile(&mut self, profile: &CliProfile) -> Result<(), SessionError>;

    async fn close(&mut self) -> Result<(), SessionError>;
}

/// How to drive a vendor CLI. Plain data so drivers don't depend on the
/// transport; regexes are compiled by the transport.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CliProfile {
    /// Regex matched against the last line of output (multi-line mode).
    pub prompt: String,
    /// Output lines matching any of these mean the command failed.
    pub error_patterns: Vec<String>,
    /// Pager prompts (e.g. `--More--`); answered with `pager_continue`.
    pub pager_patterns: Vec<String>,
    pub pager_continue: String,
    /// Sent once after login (disable paging, widen terminal…). Failures are
    /// logged, not fatal.
    pub setup_commands: Vec<String>,
    /// `(regex, reply)` pairs for interactive confirmations (`(y/n)`…).
    pub confirmations: Vec<(String, String)>,
    /// Line terminator sent after each command.
    pub newline: String,
    #[serde(with = "duration_secs")]
    pub command_timeout: Duration,
}

impl Default for CliProfile {
    /// A generic profile good enough to log in and run a detection command on
    /// most network CLIs.
    fn default() -> Self {
        CliProfile {
            prompt: r"(?m)^[A-Za-z0-9_.@:~()/\[\] -]+[#>$%]\s*$".into(),
            error_patterns: vec![],
            pager_patterns: vec![r"--\s*[Mm]ore\s*--".into()],
            pager_continue: " ".into(),
            setup_commands: vec![],
            confirmations: vec![],
            newline: "\n".into(),
            command_timeout: Duration::from_secs(30),
        }
    }
}

mod duration_secs {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_f64(d.as_secs_f64())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        Ok(Duration::from_secs_f64(f64::deserialize(d)?))
    }
}

/// SSH algorithm preferences, by IANA/OpenSSH name, most preferred first.
/// Empty list = transport default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshAlgorithms {
    pub kex: Vec<String>,
    pub host_key: Vec<String>,
    pub cipher: Vec<String>,
    pub mac: Vec<String>,
}

impl SshAlgorithms {
    fn is_empty(&self) -> bool {
        self.kex.is_empty() && self.host_key.is_empty() && self.cipher.is_empty() && self.mac.is_empty()
    }

    /// Fields set in `self` win, others come from `base`.
    pub fn or(&self, base: &SshAlgorithms) -> SshAlgorithms {
        if self.is_empty() {
            return base.clone();
        }
        let pick = |a: &Vec<String>, b: &Vec<String>| if a.is_empty() { b.clone() } else { a.clone() };
        SshAlgorithms {
            kex: pick(&self.kex, &base.kex),
            host_key: pick(&self.host_key, &base.host_key),
            cipher: pick(&self.cipher, &base.cipher),
            mac: pick(&self.mac, &base.mac),
        }
    }
}
