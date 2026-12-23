//! Command host abstraction: run a command (with timeout) or open a pty.

mod error;
pub mod local;
pub mod quote;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};

pub use error::{Result, ShellError};
pub use local::LocalHost;
pub use quote::{join, quote};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// After a process exited, its output (stdout, stderr) that stays quiet this long is
/// complete: something it started in the background may hold the pipes open.
pub const EXIT_DRAIN_IDLE: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub argv: Vec<String>,
    pub timeout: Duration,
}

impl Command {
    /// `argv[0]` is the program. Timeout = DEFAULT_TIMEOUT.
    pub fn new<I, S>(argv: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            argv: argv.into_iter().map(Into::into).collect(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Output {
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyEvent {
    Data(Vec<u8>),
    Exit(Option<u32>),
}

#[async_trait::async_trait]
pub trait PtyWriter: Send + Sync {
    async fn write(&self, data: &[u8]) -> Result<()>;
    async fn resize(&self, cols: u16, rows: u16) -> Result<()>;
    async fn close(&self) -> Result<()>;
}

#[async_trait::async_trait]
pub trait PtyReader: Send {
    /// Output, then exactly one final `Exit`; `None` after that.
    async fn next(&mut self) -> Option<PtyEvent>;
}

pub struct PtyChannel {
    pub writer: Box<dyn PtyWriter>,
    pub reader: Box<dyn PtyReader>,
}

/// A running command with streaming stdin and stdout (see [`CommandHost::spawn`]).
pub struct Process {
    /// Take it to write; dropping or shutting it down closes stdin (EOF).
    pub stdin: Option<Box<dyn AsyncWrite + Send + Unpin>>,
    pub stdout: Box<dyn AsyncRead + Send + Unpin>,
    /// The exit status and all of stderr (`Output::stdout` stays empty). Resolves once
    /// the command has exited (locally: and stderr is at its end or `EXIT_DRAIN_IDLE`
    /// quiet); read `stdout` meanwhile, or a command that writes a lot can block on a
    /// full pipe.
    pub done: Pin<Box<dyn Future<Output = Result<Output>> + Send>>,
}

#[async_trait::async_trait]
pub trait CommandHost: Send + Sync {
    async fn exec(&self, cmd: &Command) -> Result<Output>;
    async fn open_pty(&self, argv: &[String], cols: u16, rows: u16) -> Result<PtyChannel>;
    /// Starts `argv` with piped stdin, stdout and stderr, without a timeout: a transfer
    /// may take long. Dropping the `Process` stops the command.
    async fn spawn(&self, argv: &[String]) -> Result<Process>;
}
