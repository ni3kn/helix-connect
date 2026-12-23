use crate::keys::KeyInfo;

#[derive(Debug, thiserror::Error)]
pub enum SshError {
    #[error("Could not reach {host}:{port}: {reason}")]
    Unreachable {
        host: String,
        port: u16,
        reason: String,
    },
    #[error("Connecting to {host}:{port} timed out")]
    Timeout { host: String, port: u16 },
    /// First connection: the user has to confirm the key before Helix trusts it.
    #[error("The host key of {host}:{port} is not known yet")]
    HostKeyUnknown {
        host: String,
        port: u16,
        key: Box<KeyInfo>,
    },
    /// The server presents a different key than the one stored for it.
    #[error("The host key of {host}:{port} has changed")]
    HostKeyChanged {
        host: String,
        port: u16,
        key: Box<KeyInfo>,
        known: Vec<KeyInfo>,
    },
    #[error("Authentication failed for {user}@{host}")]
    AuthFailed { user: String, host: String },
    #[error("SSH agent: {0}")]
    Agent(String),
    /// The server refused the subsystem (e.g. SFTP is turned off).
    #[error("The server does not offer {0}")]
    SubsystemUnavailable(String),
    /// The server refused to run the command (exec request).
    #[error("The server refused to run the command")]
    ExecRefused,
    /// The server refused to listen for a remote forward (`tcpip-forward`): the port is in
    /// use, or forwarding is off. The server gives no reason.
    #[error("The server refused to listen on {}", crate::remote::endpoint(address, *port))]
    RemoteForwardRefused { address: String, port: u16 },
    #[error("SSH error: {0}")]
    Protocol(#[from] russh::Error),
}

pub type Result<T> = std::result::Result<T, SshError>;
