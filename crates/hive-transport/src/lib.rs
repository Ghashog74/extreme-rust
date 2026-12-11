//! SSH transport: an interactive PTY shell implementing [`hive_core::Session`].
//!
//! * algorithms are configurable by name ([`SshAlgorithms`]), with a broad
//!   default that also accepts legacy devices (`hmac-sha1`, `aes*-ctr`,
//!   `diffie-hellman-group14-sha1`, `ssh-rsa`);
//! * the host key is pinned by SHA-256 fingerprint and stays pinned across
//!   [`Session::reconnect`] to a new address;
//! * prompts, pagers, confirmations and error lines come from the driver's
//!   [`CliProfile`].

mod cli;
mod terminal;

use std::borrow::Cow;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use hive_core::secret::Secret;
use hive_core::{CliProfile, Session, SessionError, SshAlgorithms};
use russh::client::{self, Handle};
use russh::keys::{Algorithm, HashAlg, PublicKeyOrCertificate};
use russh::{ChannelMsg, Preferred, cipher, kex, mac};
use tokio::time::{Instant, timeout, timeout_at};
use tracing::{debug, trace, warn};

pub use cli::{Cli, Tail};
pub use terminal::Screen;

/// Algorithms offered when nothing is configured, most preferred first.
pub fn default_algorithms() -> SshAlgorithms {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect();
    SshAlgorithms {
        kex: s(&[
            "mlkem768x25519-sha256",
            "curve25519-sha256",
            "curve25519-sha256@libssh.org",
            "ecdh-sha2-nistp256",
            "diffie-hellman-group-exchange-sha256",
            "diffie-hellman-group16-sha512",
            "diffie-hellman-group14-sha256",
            "diffie-hellman-group14-sha1",
        ]),
        host_key: s(&[
            "ssh-ed25519",
            "ecdsa-sha2-nistp256",
            "ecdsa-sha2-nistp384",
            "rsa-sha2-512",
            "rsa-sha2-256",
            "ssh-rsa",
        ]),
        cipher: s(&[
            "chacha20-poly1305@openssh.com",
            "aes256-gcm@openssh.com",
            "aes128-gcm@openssh.com",
            "aes256-ctr",
            "aes192-ctr",
            "aes128-ctr",
        ]),
        mac: s(&[
            "hmac-sha2-256-etm@openssh.com",
            "hmac-sha2-512-etm@openssh.com",
            "hmac-sha2-256",
            "hmac-sha2-512",
            "hmac-sha1-etm@openssh.com",
            "hmac-sha1",
        ]),
    }
}

#[derive(Debug, Clone)]
pub enum HostKeyPolicy {
    /// Accept only this fingerprint (`SHA256:…`).
    Pinned(String),
    /// First contact: accept and report the fingerprint
    /// ([`SshSession::host_key`]) so the caller can pin it.
    TrustOnFirstUse,
}

#[derive(Debug, Clone)]
pub struct ConnectOptions {
    pub port: u16,
    pub username: String,
    pub password: Secret,
    pub algorithms: SshAlgorithms,
    pub host_key: HostKeyPolicy,
    pub connect_timeout: Duration,
    pub cli: CliProfile,
}

impl ConnectOptions {
    pub fn new(username: impl Into<String>, password: Secret) -> Self {
        ConnectOptions {
            port: 22,
            username: username.into(),
            password,
            algorithms: default_algorithms(),
            host_key: HostKeyPolicy::TrustOnFirstUse,
            connect_timeout: Duration::from_secs(10),
            cli: CliProfile::default(),
        }
    }
}

struct Client {
    expected: Option<String>,
    seen: Arc<Mutex<Option<String>>>,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        let fp = key.fingerprint(HashAlg::Sha256).to_string();
        let ok = self.expected.as_ref().is_none_or(|e| e == &fp);
        *self.seen.lock().expect("host key lock") = Some(fp);
        Ok(ok)
    }
}

fn preferred(algs: &SshAlgorithms) -> Result<Preferred, SessionError> {
    let bad = |kind: &str, name: &str| SessionError::Transport(format!("unsupported {kind} algorithm `{name}`"));
    let mut kex_list: Vec<kex::Name> =
        algs.kex.iter().map(|n| kex::Name::try_from(n.as_str()).map_err(|_| bad("kex", n))).collect::<Result<_, _>>()?;
    // Protocol extensions russh needs to advertise alongside the real KEX list.
    kex_list.extend([kex::EXTENSION_SUPPORT_AS_CLIENT, kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT]);
    let key: Vec<Algorithm> = algs
        .host_key
        .iter()
        .map(|n| n.parse::<Algorithm>().map_err(|_| bad("host key", n)))
        .collect::<Result<_, _>>()?;
    let cipher: Vec<cipher::Name> = algs
        .cipher
        .iter()
        .map(|n| cipher::Name::try_from(n.as_str()).map_err(|_| bad("cipher", n)))
        .collect::<Result<_, _>>()?;
    let mac: Vec<mac::Name> =
        algs.mac.iter().map(|n| mac::Name::try_from(n.as_str()).map_err(|_| bad("mac", n))).collect::<Result<_, _>>()?;
    Ok(Preferred {
        kex: Cow::Owned(kex_list),
        key: Cow::Owned(key),
        cipher: Cow::Owned(cipher),
        mac: Cow::Owned(mac),
        ..Preferred::default()
    })
}

/// An interactive shell on a device.
pub struct SshSession {
    address: IpAddr,
    opts: ConnectOptions,
    handle: Handle<Client>,
    channel: russh::Channel<client::Msg>,
    cli: Cli,
    screen: Screen,
    host_key: String,
    banner: String,
    alive: bool,
}

impl SshSession {
    /// Connect, authenticate, open a PTY shell and wait for the first prompt.
    pub async fn connect(address: IpAddr, opts: ConnectOptions) -> Result<Self, SessionError> {
        let cli = Cli::compile(&opts.cli)?;
        let conn_err = |message: String| SessionError::Connect { address: address.to_string(), message };

        let config = Arc::new(client::Config {
            preferred: preferred(&opts.algorithms)?,
            inactivity_timeout: None,
            keepalive_interval: Some(Duration::from_secs(15)),
            nodelay: true,
            ..Default::default()
        });
        let expected = match &opts.host_key {
            HostKeyPolicy::Pinned(fp) => Some(fp.clone()),
            HostKeyPolicy::TrustOnFirstUse => None,
        };
        let seen = Arc::new(Mutex::new(None));
        let handler = Client { expected: expected.clone(), seen: seen.clone() };

        let connecting = client::connect(config, (address, opts.port), handler);
        let mut handle = match timeout(opts.connect_timeout, connecting).await {
            Err(_) => return Err(conn_err(format!("timeout after {:?}", opts.connect_timeout))),
            Ok(Err(e)) => {
                let actual = seen.lock().expect("host key lock").clone();
                if let (Some(expected), Some(actual)) = (expected, actual)
                    && expected != actual
                {
                    return Err(SessionError::HostKeyMismatch { address: address.to_string(), expected, actual });
                }
                return Err(conn_err(e.to_string()));
            }
            Ok(Ok(h)) => h,
        };
        let host_key = seen.lock().expect("host key lock").clone().unwrap_or_default();

        let auth = timeout(opts.connect_timeout, handle.authenticate_password(&opts.username, opts.password.expose()))
            .await
            .map_err(|_| conn_err("authentication timeout".into()))?
            .map_err(|e| conn_err(e.to_string()))?;
        if !auth.success() {
            return Err(SessionError::Auth { address: address.to_string(), user: opts.username.clone() });
        }

        let channel = handle.channel_open_session().await.map_err(|e| conn_err(e.to_string()))?;
        // Wide terminal so long commands are not wrapped in the echo.
        channel.request_pty(true, "vt100", 512, 48, 0, 0, &[]).await.map_err(|e| conn_err(e.to_string()))?;
        channel.request_shell(true).await.map_err(|e| conn_err(e.to_string()))?;

        let mut s = SshSession {
            address,
            opts,
            handle,
            channel,
            cli,
            screen: Screen::default(),
            host_key,
            banner: String::new(),
            alive: true,
        };
        let timeout = s.cli.profile.command_timeout;
        s.banner = s.read_until_prompt("<login>", timeout).await?;
        s.run_setup().await;
        debug!(%address, host_key = %s.host_key, "session ready");
        Ok(s)
    }

    /// SHA-256 fingerprint of the server's host key (`SHA256:…`).
    pub fn host_key(&self) -> &str {
        &self.host_key
    }

    /// Text printed before the first prompt.
    pub fn banner(&self) -> &str {
        &self.banner
    }

    /// Send `command` and return everything shown during `dur`, without
    /// answering anything; then send Ctrl-C to abandon any pending question.
    /// Used to discover what an unknown command prints (confirmations…).
    pub async fn peek(&mut self, command: &str, dur: Duration) -> Result<String, SessionError> {
        self.screen.clear();
        self.send(command).await?;
        let deadline = Instant::now() + dur;
        while let Ok(msg) = timeout_at(deadline, self.channel.wait()).await {
            match msg {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => self.screen.feed(&data),
                Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => {
                    self.alive = false;
                    return Ok(self.screen.text() + "
<session closed by device>");
                }
                Some(_) => {}
            }
        }
        let text = self.screen.text();
        let _ = self.send_raw(&[0x03]).await;
        Ok(text)
    }

    async fn run_setup(&mut self) {
        for cmd in self.cli.profile.setup_commands.clone() {
            if let Err(e) = self.exec(&cmd).await {
                warn!(address = %self.address, command = %cmd, error = %e, "setup command failed");
            }
        }
    }

    async fn send(&mut self, text: &str) -> Result<(), SessionError> {
        let mut bytes = text.as_bytes().to_vec();
        bytes.extend_from_slice(self.cli.profile.newline.as_bytes());
        self.send_raw(&bytes).await
    }

    async fn send_raw(&mut self, bytes: &[u8]) -> Result<(), SessionError> {
        self.channel.data(bytes).await.map_err(|e| {
            self.alive = false;
            SessionError::Transport(e.to_string())
        })
    }

    /// Read until the prompt shows up on the last line; answers pagers and
    /// confirmations on the way. Returns the raw screen text.
    async fn read_until_prompt(&mut self, command: &str, limit: Duration) -> Result<String, SessionError> {
        let deadline = Instant::now() + limit;
        loop {
            let msg = match timeout_at(deadline, self.channel.wait()).await {
                Err(_) => {
                    // The screen is not logged: it holds the echo of the command, possibly a secret.
                    trace!(last_line = %self.screen.last_line(), "timeout");
                    return Err(SessionError::Timeout { command: command.into(), after: limit });
                }
                Ok(m) => m,
            };
            match msg {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                    self.screen.feed(&data);
                }
                Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => {
                    self.alive = false;
                    return Err(SessionError::Disconnected);
                }
                Some(_) => continue,
            }
            match self.cli.tail(&self.screen.last_line()) {
                Tail::Nothing => {}
                Tail::Pager => {
                    self.screen.drop_last_line();
                    let cont = self.cli.profile.pager_continue.clone();
                    self.send_raw(cont.as_bytes()).await?;
                }
                Tail::Confirm(reply) => {
                    debug!(line = %self.screen.last_line(), %reply, "answering confirmation");
                    self.screen.drop_last_line();
                    self.send(&reply).await?;
                }
                Tail::Prompt => {
                    // A prompt-looking line may be followed by more output:
                    // only stop when the device goes quiet.
                    match timeout(Duration::from_millis(150), self.channel.wait()).await {
                        Err(_) => return Ok(self.screen.text()),
                        Ok(Some(ChannelMsg::Data { data })) | Ok(Some(ChannelMsg::ExtendedData { data, .. })) => {
                            self.screen.feed(&data)
                        }
                        Ok(Some(ChannelMsg::Eof)) | Ok(Some(ChannelMsg::Close)) | Ok(None) => {
                            self.alive = false;
                            return Err(SessionError::Disconnected);
                        }
                        Ok(Some(_)) => {}
                    }
                }
            }
        }
    }
}

#[async_trait]
impl Session for SshSession {
    fn address(&self) -> IpAddr {
        self.address
    }

    async fn exec(&mut self, command: &str) -> Result<String, SessionError> {
        let t = self.cli.profile.command_timeout;
        self.exec_timeout(command, t).await
    }

    async fn exec_timeout(&mut self, command: &str, limit: Duration) -> Result<String, SessionError> {
        if !self.alive {
            return Err(SessionError::Disconnected);
        }
        self.screen.clear();
        self.send(command).await?;
        let raw = self.read_until_prompt(command, limit).await?;
        let out = self.cli.clean(command, &raw);
        if let Some(message) = self.cli.error_in(&out) {
            return Err(SessionError::Rejected { command: command.into(), message, output: out });
        }
        Ok(out)
    }

    async fn send_detached(&mut self, command: &str) -> Result<(), SessionError> {
        if !self.alive {
            return Err(SessionError::Disconnected);
        }
        self.send(command).await?;
        // Give the device a moment to read the line before we stop caring.
        tokio::time::sleep(Duration::from_millis(500)).await;
        self.alive = false;
        Ok(())
    }

    async fn reconnect(&mut self, address: IpAddr) -> Result<(), SessionError> {
        let _ = self.close().await;
        let mut opts = self.opts.clone();
        if !self.host_key.is_empty() {
            opts.host_key = HostKeyPolicy::Pinned(self.host_key.clone());
        }
        opts.cli = self.cli.profile.clone();
        *self = SshSession::connect(address, opts).await?;
        Ok(())
    }

    fn set_cli_profile(&mut self, profile: &CliProfile) -> Result<(), SessionError> {
        self.cli = Cli::compile(profile)?;
        Ok(())
    }

    async fn close(&mut self) -> Result<(), SessionError> {
        self.alive = false;
        let _ = self.channel.close().await;
        self.handle
            .disconnect(russh::Disconnect::ByApplication, "bye", "en")
            .await
            .map_err(|e| SessionError::Transport(e.to_string()))
    }
}
