//! SSH connections for Helix: authentication, host key verification, interactive
//! shells, jump hosts and connection sharing. UI-free; built on russh.

mod client;
mod error;
pub mod forward;
mod host;
pub mod keys;
pub mod known_hosts;
pub mod pool;
mod remote;
mod shell;

pub use client::{ConnectOptions, Credentials, SshClient, Target, Via};
pub use error::{Result, SshError};
pub use host::{ClientRef, SshHost};
pub use keys::{KeyError, KeyInfo};
pub use known_hosts::{HostKeyCheck, KnownHosts};
pub use remote::{ForwardEvents, OpenConnection, RemoteForwardGuard, RemoteTarget};
pub use russh::keys::{PrivateKey, PublicKey};
pub use shell::{ShellEvent, ShellReader, ShellWriter, SplitEvent};
