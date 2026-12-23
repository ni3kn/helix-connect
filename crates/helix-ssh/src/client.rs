use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse, Msg};
use russh::keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{Channel, ChannelMsg, ChannelOpenFailure, ChannelStream, MethodKind, Preferred};
use secrecy::{ExposeSecret, SecretString};

use crate::error::{Result, SshError};
use crate::keys::describe;
use crate::known_hosts::{HostKeyCheck, KnownHosts};
use crate::remote::{self, ForwardEvents, RemoteForwardGuard, RemoteTarget, RouteTable};
use crate::shell::{ChannelGuard, ShellReader, ShellWriter};

/// Where to connect and as whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub user: String,
}

pub enum Credentials {
    Password(SecretString),
    Key(Arc<PrivateKey>),
    /// The running ssh-agent: Windows OpenSSH agent or Pageant, `SSH_AUTH_SOCK` on Unix.
    Agent,
}

#[derive(Debug, Clone, Copy)]
pub struct ConnectOptions {
    /// Covers TCP connect, key exchange and authentication.
    pub timeout: Duration,
    pub keepalive: Option<Duration>,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(15),
            keepalive: Some(Duration::from_secs(30)),
        }
    }
}

/// How the TCP connection reaches the target.
pub enum Via<'a> {
    Direct,
    /// Through a `direct-tcpip` channel of an existing connection (jump host).
    Jump(&'a SshClient),
}

/// The russh client handler: checks the host key (and records what the server presented,
/// so a rejected key can be reported with details), and routes the channels the server
/// opens for remote forwards.
pub(crate) struct ClientHandler {
    host: String,
    port: u16,
    known_hosts: KnownHosts,
    rejected: Arc<Mutex<Option<SshError>>>,
    /// Shared with the `SshClient`, which adds and removes the routes.
    routes: RouteTable,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    /// A connection to a remote forward: handled by its route in a task of its own, so
    /// the session goes on meanwhile. Without a route the channel is refused.
    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<Msg>,
        connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        match self.routes.pick(connected_address, connected_port) {
            Some(route) => {
                tokio::spawn(remote::serve(route, channel, reply));
            }
            None => reply.reject(ChannelOpenFailure::ConnectFailed).await,
        }
        Ok(())
    }

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            // Host certificates need a CA setup Helix does not offer yet.
            return Ok(false);
        };
        let error = match self.known_hosts.check(&self.host, self.port, key) {
            HostKeyCheck::Trusted => return Ok(true),
            HostKeyCheck::Unknown => SshError::HostKeyUnknown {
                host: self.host.clone(),
                port: self.port,
                key: Box::new(describe(key)),
            },
            HostKeyCheck::Changed { known } => SshError::HostKeyChanged {
                host: self.host.clone(),
                port: self.port,
                key: Box::new(describe(key)),
                known,
            },
        };
        *self.rejected.lock().unwrap() = Some(error);
        Ok(false)
    }
}

/// An authenticated SSH connection. Channels (shells, tunnels) can be opened concurrently.
pub struct SshClient {
    /// Shared with the guards of remote forwards, which cancel them later.
    handle: Arc<Handle<ClientHandler>>,
    routes: RouteTable,
    target: Target,
    /// Also bounds opening channels, so a stalled server cannot hang a tab.
    timeout: Duration,
}

impl SshClient {
    pub async fn connect(
        target: &Target,
        via: Via<'_>,
        known_hosts: &KnownHosts,
        credentials: &Credentials,
        options: &ConnectOptions,
    ) -> Result<Self> {
        let timed_out = || SshError::Timeout {
            host: target.host.clone(),
            port: target.port,
        };
        tokio::time::timeout(
            options.timeout,
            Self::connect_inner(target, via, known_hosts, credentials, options),
        )
        .await
        .map_err(|_| timed_out())?
    }

    async fn connect_inner(
        target: &Target,
        via: Via<'_>,
        known_hosts: &KnownHosts,
        credentials: &Credentials,
        options: &ConnectOptions,
    ) -> Result<Self> {
        let config = Arc::new(client::Config {
            keepalive_interval: options.keepalive,
            inactivity_timeout: None,
            preferred: Preferred {
                key: known_hosts
                    .preferred_algorithms(&target.host, target.port, &Preferred::DEFAULT.key)
                    .into(),
                ..Preferred::DEFAULT
            },
            ..Default::default()
        });
        let rejected = Arc::new(Mutex::new(None));
        let routes = RouteTable::default();
        let handler = ClientHandler {
            host: target.host.clone(),
            port: target.port,
            known_hosts: known_hosts.clone(),
            rejected: rejected.clone(),
            routes: routes.clone(),
        };
        let unreachable = |reason: String| SshError::Unreachable {
            host: target.host.clone(),
            port: target.port,
            reason,
        };
        let connected = match via {
            Via::Direct => {
                let tcp = tokio::net::TcpStream::connect((target.host.as_str(), target.port))
                    .await
                    .map_err(|e| unreachable(e.to_string()))?;
                let _ = tcp.set_nodelay(true);
                client::connect_stream(config, tcp, handler).await
            }
            Via::Jump(jump) => {
                let tunnel = jump
                    .open_tunnel(&target.host, target.port)
                    .await
                    .map_err(|e| unreachable(format!("via {}: {e}", jump.target.host)))?;
                client::connect_stream(config, tunnel, handler).await
            }
        };
        let mut handle = match connected {
            Ok(handle) => handle,
            Err(e) => {
                return Err(rejected
                    .lock()
                    .unwrap()
                    .take()
                    .unwrap_or(SshError::Protocol(e)));
            }
        };
        if !authenticate(&mut handle, &target.user, credentials).await? {
            return Err(SshError::AuthFailed {
                user: target.user.clone(),
                host: target.host.clone(),
            });
        }
        Ok(Self {
            handle: Arc::new(handle),
            routes,
            target: target.clone(),
            timeout: options.timeout,
        })
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    /// Opens an interactive shell with a pseudo-terminal of `cols` x `rows`.
    pub async fn open_shell(&self, cols: u16, rows: u16) -> Result<(ShellWriter, ShellReader)> {
        tokio::time::timeout(self.timeout, self.open_shell_inner(cols, rows))
            .await
            .map_err(|_| SshError::Timeout {
                host: self.target.host.clone(),
                port: self.target.port,
            })?
    }

    async fn open_shell_inner(&self, cols: u16, rows: u16) -> Result<(ShellWriter, ShellReader)> {
        // The guard closes the channel when the open fails or the timeout drops this future.
        let mut guard = ChannelGuard(Some(self.handle.channel_open_session().await?));
        let channel = guard.channel();
        channel
            .request_pty(
                false,
                "xterm-256color",
                u32::from(cols),
                u32::from(rows),
                0,
                0,
                &[],
            )
            .await?;
        channel.request_shell(false).await?;
        Ok(guard.into_split())
    }

    /// Runs `command` in a session channel, with a pty of cols x rows if given.
    /// The channel's data and exit status arrive through the reader.
    pub async fn open_exec(
        &self,
        command: &str,
        pty: Option<(u16, u16)>,
    ) -> Result<(ShellWriter, ShellReader)> {
        let timed_out = || SshError::Timeout {
            host: self.target.host.clone(),
            port: self.target.port,
        };
        let deadline = tokio::time::Instant::now() + self.timeout;
        let channel = tokio::time::timeout_at(deadline, self.handle.channel_open_session())
            .await
            .map_err(|_| timed_out())??;
        // The guard closes the channel on every early exit, including a cancelled future.
        let mut guard = ChannelGuard(Some(channel));
        let setup = async {
            let channel = guard.channel();
            if let Some((cols, rows)) = pty {
                channel
                    .request_pty(
                        false,
                        "xterm-256color",
                        u32::from(cols),
                        u32::from(rows),
                        0,
                        0,
                        &[],
                    )
                    .await?;
            }
            channel.exec(true, command).await?;
            loop {
                match channel.wait().await {
                    Some(ChannelMsg::Success) => return Ok(true),
                    Some(ChannelMsg::Failure) => return Err(SshError::ExecRefused),
                    None => return Ok(false),
                    Some(_) => {}
                }
            }
        };
        match tokio::time::timeout_at(deadline, setup).await {
            Ok(Ok(true)) => Ok(guard.into_split()),
            Ok(Ok(false)) => {
                guard.disarm();
                Err(SshError::ExecRefused)
            }
            Ok(Err(e)) => Err(e),
            Err(_) => Err(timed_out()),
        }
    }

    /// Opens a TCP connection to `host:port` as seen from this server. A server that never
    /// answers the channel open gives `SshError::Timeout` after `self.timeout`.
    pub async fn open_tunnel(&self, host: &str, port: u16) -> Result<ChannelStream<Msg>> {
        let open = self
            .handle
            .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0);
        let channel = tokio::time::timeout(self.timeout, open)
            .await
            .map_err(|_| SshError::Timeout {
                host: self.target.host.clone(),
                port: self.target.port,
            })??;
        Ok(channel.into_stream())
    }

    /// Asks the server to listen on `address:port` and send each connection to `target`
    /// on this side; `events` counts the connections and keeps the last error. The route
    /// is in place before the request goes out, so a connection that arrives right after
    /// the answer always finds it.
    pub async fn remote_forward(
        &self,
        address: &str,
        port: u16,
        target: RemoteTarget,
        events: ForwardEvents,
    ) -> Result<RemoteForwardGuard> {
        // Dropped on every early exit (also a cancelled future): the route goes again.
        let guard = RemoteForwardGuard::new(
            self.routes.clone(),
            self.handle.clone(),
            address,
            port,
            target,
            events,
        );
        let request = self.handle.tcpip_forward(address, u32::from(port));
        match tokio::time::timeout(self.timeout, request).await {
            Ok(Ok(_)) => Ok(guard),
            Ok(Err(russh::Error::RequestDenied)) => {
                guard.refused();
                Err(SshError::RemoteForwardRefused {
                    address: address.to_string(),
                    port,
                })
            }
            Ok(Err(e)) => Err(SshError::Protocol(e)),
            Err(_) => Err(SshError::Timeout {
                host: self.target.host.clone(),
                port: self.target.port,
            }),
        }
    }

    /// Opens a session channel running `name` (e.g. `sftp`) and returns it as a stream.
    pub async fn open_subsystem(&self, name: &str) -> Result<ChannelStream<Msg>> {
        tokio::time::timeout(self.timeout, async {
            let mut channel = self.handle.channel_open_session().await?;
            channel.request_subsystem(true, name).await?;
            // Wait for the server's answer, so a refused subsystem is a clear error
            // instead of a protocol that never starts.
            loop {
                match channel.wait().await {
                    Some(ChannelMsg::Success) => break,
                    Some(ChannelMsg::Failure) | None => {
                        return Err(SshError::SubsystemUnavailable(name.to_string()));
                    }
                    Some(_) => {}
                }
            }
            Ok(channel.into_stream())
        })
        .await
        .map_err(|_| SshError::Timeout {
            host: self.target.host.clone(),
            port: self.target.port,
        })?
    }
}

async fn authenticate(
    handle: &mut Handle<ClientHandler>,
    user: &str,
    credentials: &Credentials,
) -> Result<bool> {
    match credentials {
        Credentials::Password(password) => {
            let result = handle
                .authenticate_password(user, password.expose_secret())
                .await?;
            match result {
                AuthResult::Success => Ok(true),
                // Many servers only take passwords through keyboard-interactive.
                AuthResult::Failure {
                    remaining_methods, ..
                } if remaining_methods.contains(&MethodKind::KeyboardInteractive) => {
                    keyboard_interactive(handle, user, password).await
                }
                AuthResult::Failure { .. } => Ok(false),
            }
        }
        Credentials::Key(key) => {
            let hash = rsa_hash(handle, key.public_key()).await?;
            let result = handle
                .authenticate_publickey(user, PrivateKeyWithHashAlg::new(key.clone(), hash))
                .await?;
            Ok(result.success())
        }
        Credentials::Agent => agent(handle, user).await,
    }
}

/// Signature hash for RSA keys; `None` for other key types. When the server does not say
/// what it supports (no ext-info), SHA-256: modern servers refuse SHA-1 (`ssh-rsa`).
async fn rsa_hash(handle: &Handle<ClientHandler>, key: &PublicKey) -> Result<Option<HashAlg>> {
    if !key.algorithm().is_rsa() {
        return Ok(None);
    }
    Ok(handle
        .best_supported_rsa_hash()
        .await?
        .unwrap_or(Some(HashAlg::Sha256)))
}

/// Gives the password to a single hidden "password" prompt, once. Rounds without prompts
/// are answered empty. Anything else (2FA codes, "new password", visible prompts) is not
/// ours to answer, so authentication fails instead of handing the password to it.
async fn keyboard_interactive(
    handle: &mut Handle<ClientHandler>,
    user: &str,
    password: &SecretString,
) -> Result<bool> {
    let mut reply = handle
        .authenticate_keyboard_interactive_start(user, None)
        .await?;
    let mut answered = false;
    for _ in 0..4 {
        let prompts = match reply {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => prompts,
        };
        let answers = match prompts.as_slice() {
            [] => vec![],
            [prompt]
                if !answered
                    && !prompt.echo
                    && prompt.prompt.to_lowercase().contains("password") =>
            {
                answered = true;
                vec![password.expose_secret().to_string()]
            }
            _ => return Ok(false),
        };
        reply = handle
            .authenticate_keyboard_interactive_respond(answers)
            .await?;
    }
    Ok(matches!(reply, KeyboardInteractiveAuthResponse::Success))
}

async fn agent(handle: &mut Handle<ClientHandler>, user: &str) -> Result<bool> {
    let agents = connect_agents().await;
    if agents.is_empty() {
        return Err(SshError::Agent(NO_AGENT.into()));
    }
    let mut tried: Vec<PublicKey> = Vec::new();
    // Connecting to Pageant always succeeds; it is only looked up on the first request.
    let mut answered = false;
    for mut agent in agents {
        // An agent that is running but empty is skipped, so the next one gets a turn.
        let Ok(identities) = agent.request_identities().await else {
            continue;
        };
        answered = true;
        for identity in identities {
            let key = identity.public_key().into_owned();
            // A key and its certificate show up as the same key; offering it twice only
            // burns one of the server's few allowed attempts (MaxAuthTries).
            if tried.iter().any(|k| k.key_data() == key.key_data()) {
                continue;
            }
            tried.push(key.clone());
            let hash = rsa_hash(handle, &key).await?;
            let result = handle
                .authenticate_publickey_with(user, key, hash, &mut agent)
                .await
                .map_err(|e| SshError::Agent(e.to_string()))?;
            match result {
                AuthResult::Success => return Ok(true),
                AuthResult::Failure {
                    remaining_methods, ..
                } if !remaining_methods.contains(&MethodKind::PublicKey) => return Ok(false),
                AuthResult::Failure { .. } => {}
            }
        }
    }
    if !answered {
        return Err(SshError::Agent(NO_AGENT.into()));
    }
    if tried.is_empty() {
        return Err(SshError::Agent("The SSH agent holds no keys".into()));
    }
    Ok(false)
}

type DynAgent = russh::keys::agent::client::AgentClient<
    Box<dyn russh::keys::agent::client::AgentStream + Send + Unpin + 'static>,
>;

#[cfg(windows)]
const NO_AGENT: &str = "No SSH agent is running (OpenSSH agent or Pageant)";
#[cfg(unix)]
const NO_AGENT: &str = "No SSH agent found (SSH_AUTH_SOCK is not set or not reachable)";

/// Every reachable agent, in the order they are tried.
#[cfg(windows)]
async fn connect_agents() -> Vec<DynAgent> {
    use russh::keys::agent::client::AgentClient;
    // Windows' built-in OpenSSH agent first, then Pageant (PuTTY, KeePass, 1Password, ...).
    let mut agents = Vec::new();
    if let Ok(agent) = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await {
        agents.push(agent.dynamic());
    }
    if let Ok(agent) = AgentClient::connect_pageant().await {
        agents.push(agent.dynamic());
    }
    agents
}

#[cfg(unix)]
async fn connect_agents() -> Vec<DynAgent> {
    use russh::keys::agent::client::AgentClient;
    match AgentClient::connect_env().await {
        Ok(agent) => vec![agent.dynamic()],
        Err(_) => vec![],
    }
}
