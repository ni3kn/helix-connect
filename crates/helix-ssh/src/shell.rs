use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use russh::client::Msg;
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf};

use crate::error::Result;

pub(crate) fn split(channel: Channel<Msg>) -> (ShellWriter, ShellReader) {
    let (read, write) = channel.split();
    let closed = Arc::new(AtomicBool::new(false));
    (
        ShellWriter {
            write: Arc::new(write),
            closed: closed.clone(),
        },
        ShellReader {
            read,
            exit_status: None,
            finished: false,
            closed,
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellEvent {
    /// Terminal output (stdout and stderr interleaved, as a terminal shows them).
    Data(Vec<u8>),
    /// The channel closed; the exit status if the server sent one. Always the last event.
    Exit(Option<u32>),
}

/// Like `ShellEvent`, but with stdout and stderr kept apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplitEvent {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    /// The channel closed; the exit status if the server sent one. Always the last event.
    Exit(Option<u32>),
}

pub struct ShellReader {
    read: ChannelReadHalf,
    exit_status: Option<u32>,
    finished: bool,
    /// Set once the channel is gone, so the writer never sends a second CLOSE.
    closed: Arc<AtomicBool>,
}

impl ShellReader {
    /// Next output or the final `Exit`; `None` after `Exit` has been returned.
    pub async fn next(&mut self) -> Option<ShellEvent> {
        if self.finished {
            return None;
        }
        loop {
            match self.read.wait().await {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                    return Some(ShellEvent::Data(data.to_vec()));
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    self.exit_status = Some(exit_status)
                }
                Some(ChannelMsg::Close) | None => {
                    self.finished = true;
                    self.closed.store(true, Ordering::SeqCst);
                    return Some(ShellEvent::Exit(self.exit_status));
                }
                Some(_) => {}
            }
        }
    }
}

impl ShellReader {
    /// Like `next`, but stderr (`ExtendedData` with type 1) is reported separately.
    pub async fn next_split(&mut self) -> Option<SplitEvent> {
        if self.finished {
            return None;
        }
        loop {
            match self.read.wait().await {
                Some(ChannelMsg::Data { data }) => return Some(SplitEvent::Stdout(data.to_vec())),
                Some(ChannelMsg::ExtendedData { data, ext }) => {
                    return Some(if ext == 1 {
                        SplitEvent::Stderr(data.to_vec())
                    } else {
                        SplitEvent::Stdout(data.to_vec())
                    });
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    self.exit_status = Some(exit_status)
                }
                Some(ChannelMsg::Close) | None => {
                    self.finished = true;
                    self.closed.store(true, Ordering::SeqCst);
                    return Some(SplitEvent::Exit(self.exit_status));
                }
                Some(_) => {}
            }
        }
    }
}

pub struct ShellWriter {
    write: Arc<ChannelWriteHalf<Msg>>,
    closed: Arc<AtomicBool>,
}

impl ShellWriter {
    pub async fn write(&self, data: &[u8]) -> Result<()> {
        Ok(self.write.data_bytes(data.to_vec()).await?)
    }

    /// Sends EOF: the remote command sees the end of its stdin. The channel stays open.
    pub async fn eof(&self) -> Result<()> {
        Ok(self.write.eof().await?)
    }

    pub async fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        Ok(self
            .write
            .window_change(u32::from(cols), u32::from(rows), 0, 0)
            .await?)
    }

    /// Sends `signal TERM`. Without a pty OpenSSH signals the session's whole process
    /// group; closing the channel alone leaves the command running. Nothing once the
    /// channel is closed.
    pub async fn terminate(&self) -> Result<()> {
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        Ok(self.write.signal(russh::Sig::TERM).await?)
    }

    /// Closes the channel. Sends CLOSE at most once, and never after the server
    /// closed the channel (a second CLOSE can make OpenSSH drop the connection).
    pub async fn close(&self) -> Result<()> {
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        Ok(self.write.close().await?)
    }
}

impl Drop for ShellWriter {
    /// russh does not close a dropped channel; do it here, best effort and once.
    fn drop(&mut self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let write = self.write.clone();
            rt.spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(2), write.close()).await;
            });
        }
    }
}

/// Closes a not-yet-split channel when dropped (a cancelled or failed open).
pub(crate) struct ChannelGuard(pub(crate) Option<Channel<Msg>>);

impl ChannelGuard {
    /// The channel is gone on the server side: nothing to close any more.
    pub(crate) fn disarm(&mut self) {
        self.0 = None;
    }

    pub(crate) fn channel(&mut self) -> &mut Channel<Msg> {
        self.0.as_mut().expect("guard disarmed")
    }

    pub(crate) fn into_split(mut self) -> (ShellWriter, ShellReader) {
        split(self.0.take().expect("guard disarmed"))
    }
}

impl Drop for ChannelGuard {
    fn drop(&mut self) {
        if let (Some(channel), Ok(rt)) = (self.0.take(), tokio::runtime::Handle::try_current()) {
            rt.spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(2), channel.close()).await;
            });
        }
    }
}
