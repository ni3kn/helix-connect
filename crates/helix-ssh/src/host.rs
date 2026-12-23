//! A `CommandHost` over an SSH connection.

use std::sync::Arc;

use helix_shell::{
    Command, CommandHost, Output, PtyChannel, PtyEvent, PtyReader, PtyWriter, ShellError, join,
};

use crate::client::SshClient;
use crate::shell::{ShellEvent, ShellReader, ShellWriter, SplitEvent};

/// Whatever keeps an SSH connection alive and gives access to its client
/// (in the app: the pool lease). Keeps this crate free of the pool's key type.
pub trait ClientRef: Send + Sync + 'static {
    fn client(&self) -> &SshClient;
}

/// A command host on an SSH connection.
pub struct SshHost<R: ClientRef> {
    conn: Arc<R>,
}

impl<R: ClientRef> SshHost<R> {
    pub fn new(conn: R) -> Self {
        Self {
            conn: Arc::new(conn),
        }
    }
}

/// How long a cancelled spawn waits for its `signal TERM` to go out.
const CANCEL_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

fn transport(e: crate::SshError) -> ShellError {
    ShellError::Transport(e.to_string())
}

#[async_trait::async_trait]
impl<R: ClientRef> CommandHost for SshHost<R> {
    async fn spawn(&self, argv: &[String]) -> helix_shell::Result<helix_shell::Process> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (writer, mut reader) = self
            .conn
            .client()
            .open_exec(&join(argv), None)
            .await
            .map_err(transport)?;
        let writer = Arc::new(writer);
        let (stdin, mut stdin_rx) = tokio::io::duplex(64 * 1024);
        let (mut stdout_tx, stdout) = tokio::io::duplex(64 * 1024);
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        // Held by `stdout` and `done`: once both are dropped (the Process is gone) the
        // sender drops and `gone` fires, also when the channel never sends anything.
        let (alive, mut gone) = tokio::sync::oneshot::channel::<()>();
        let alive = Arc::new(alive);

        // stdin -> channel; the end of stdin becomes EOF on the channel.
        let input = {
            let writer = writer.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 32 * 1024];
                loop {
                    match stdin_rx.read(&mut buf).await {
                        Ok(0) | Err(_) => {
                            let _ = writer.eof().await;
                            break;
                        }
                        Ok(n) => {
                            if writer.write(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            })
        };

        // channel -> stdout and stderr; the exit status completes `done`. Stops at the
        // exit or when the Process is gone; dropping the last writer then closes the
        // channel, once (and not at all if the server already closed it).
        let conn = self.conn.clone();
        tokio::spawn(async move {
            let _conn = conn;
            let mut out = Output::default();
            let mut finished = false;
            let mut cancelled = false;
            let mut stdout_open = true;
            loop {
                let ev = tokio::select! {
                    ev = reader.next_split() => ev,
                    _ = &mut gone => {
                        cancelled = true;
                        break;
                    }
                };
                let Some(ev) = ev else { break };
                match ev {
                    SplitEvent::Stdout(d) => {
                        // A dropped stdout discards output; `done` may still be awaited.
                        if stdout_open && stdout_tx.write_all(&d).await.is_err() {
                            stdout_open = false;
                        }
                    }
                    SplitEvent::Stderr(d) => out.stderr.extend(d),
                    SplitEvent::Exit(status) => {
                        out.status = status.map(|s| s as i32);
                        finished = true;
                        break;
                    }
                }
            }
            drop(stdout_tx);
            input.abort();
            if cancelled {
                // The Process was dropped while the command ran: stop it, then close.
                let _ = tokio::time::timeout(CANCEL_WAIT, writer.terminate()).await;
            }
            if finished {
                let _ = done_tx.send(out);
            }
            drop(writer);
        });

        let done_alive = alive.clone();
        Ok(helix_shell::Process {
            stdin: Some(Box::new(stdin)),
            stdout: Box::new(Stdout {
                inner: stdout,
                _alive: alive,
            }),
            done: Box::pin(async move {
                let _alive = done_alive;
                done_rx
                    .await
                    .map_err(|_| ShellError::Transport("the channel closed early".into()))
            }),
        })
    }

    async fn exec(&self, cmd: &Command) -> helix_shell::Result<Output> {
        let deadline = tokio::time::Instant::now() + cmd.timeout;
        let timed_out = || ShellError::Timeout(cmd.timeout);
        let (writer, mut reader) = tokio::time::timeout_at(
            deadline,
            self.conn.client().open_exec(&join(&cmd.argv), None),
        )
        .await
        .map_err(|_| timed_out())?
        .map_err(transport)?;
        let read = async {
            let mut out = Output::default();
            while let Some(ev) = reader.next_split().await {
                match ev {
                    SplitEvent::Stdout(d) => out.stdout.extend(d),
                    SplitEvent::Stderr(d) => out.stderr.extend(d),
                    SplitEvent::Exit(status) => {
                        out.status = status.map(|s| s as i32);
                        break;
                    }
                }
            }
            out
        };
        // On timeout `writer` is dropped at the end of this function, which closes the
        // channel exactly once (also when this future is cancelled from outside).
        let _writer = writer;
        tokio::time::timeout_at(deadline, read)
            .await
            .map_err(|_| timed_out())
    }

    async fn open_pty(
        &self,
        argv: &[String],
        cols: u16,
        rows: u16,
    ) -> helix_shell::Result<PtyChannel> {
        let (writer, reader) = self
            .conn
            .client()
            .open_exec(&join(argv), Some((cols, rows)))
            .await
            .map_err(transport)?;
        Ok(PtyChannel {
            writer: Box::new(Leased {
                inner: writer,
                _conn: self.conn.clone(),
            }),
            reader: Box::new(Leased {
                inner: reader,
                _conn: self.conn.clone(),
            }),
        })
    }
}

/// The stdout of a spawned process; while it (or `done`) lives, the pump keeps going.
///
/// Contract of `SshHost::spawn`: the channel stays open while stdout or `done` is held;
/// holding only stdin is not enough (dropping both closes the channel).
struct Stdout {
    inner: tokio::io::DuplexStream,
    _alive: Arc<tokio::sync::oneshot::Sender<()>>,
}

impl tokio::io::AsyncRead for Stdout {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

/// A pty half that also keeps the connection (lease) alive as long as it lives.
struct Leased<T, R: ClientRef> {
    inner: T,
    _conn: Arc<R>,
}

#[async_trait::async_trait]
impl<T: PtyWriter, R: ClientRef> PtyWriter for Leased<T, R> {
    async fn write(&self, data: &[u8]) -> helix_shell::Result<()> {
        self.inner.write(data).await
    }
    async fn resize(&self, cols: u16, rows: u16) -> helix_shell::Result<()> {
        self.inner.resize(cols, rows).await
    }
    async fn close(&self) -> helix_shell::Result<()> {
        self.inner.close().await
    }
}

#[async_trait::async_trait]
impl<T: PtyReader, R: ClientRef> PtyReader for Leased<T, R> {
    async fn next(&mut self) -> Option<PtyEvent> {
        self.inner.next().await
    }
}

/// An SSH channel's writer as a pty writer (shells and `open_pty`).
#[async_trait::async_trait]
impl PtyWriter for ShellWriter {
    async fn write(&self, data: &[u8]) -> helix_shell::Result<()> {
        ShellWriter::write(self, data).await.map_err(transport)
    }
    async fn resize(&self, cols: u16, rows: u16) -> helix_shell::Result<()> {
        ShellWriter::resize(self, cols, rows)
            .await
            .map_err(transport)
    }
    /// At most one CLOSE, however often this is called.
    async fn close(&self) -> helix_shell::Result<()> {
        ShellWriter::close(self).await.map_err(transport)
    }
}

/// An SSH channel's reader as a pty reader.
#[async_trait::async_trait]
impl PtyReader for ShellReader {
    async fn next(&mut self) -> Option<PtyEvent> {
        Some(match ShellReader::next(self).await? {
            ShellEvent::Data(d) => PtyEvent::Data(d),
            ShellEvent::Exit(s) => PtyEvent::Exit(s),
        })
    }
}
