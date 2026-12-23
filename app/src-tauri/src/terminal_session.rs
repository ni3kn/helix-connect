use std::any::Any;
use std::sync::Arc;

use helix_pty::LocalPty;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{Semaphore, watch};

use crate::input::InputQueue;

/// Output batches the webview may have pending before the batcher waits.
const UNACKED_BATCHES: usize = 4;

/// The brake on terminal output: the batcher takes a permit per batch, `term_ack` gives it
/// back. Dropped with the session, which ends the brake: nothing acknowledges any more, so
/// the last output flushes freely and a blocked reader gets on.
pub struct Credit(Arc<Semaphore>);

impl Credit {
    pub fn new() -> (Self, Arc<Semaphore>) {
        let permits = Arc::new(Semaphore::new(UNACKED_BATCHES));
        (Self(permits.clone()), permits)
    }

    pub fn ack(&self) {
        self.0.add_permits(1);
    }
}

impl Drop for Credit {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// A running terminal tab.
pub enum TermSession {
    /// A local shell: the pty (resize, exit polling, kill on drop) plus the queue
    /// feeding its writer thread.
    Local {
        pty: LocalPty,
        input: InputQueue,
        credit: Credit,
    },
    /// A pty channel: an SSH login shell, or a program in a pty on a command host (e.g. a
    /// shell in a Docker container, local or over SSH). Input and resizes go, in order,
    /// to a task that owns the writer. Dropping the session drops `_closed`, which stops
    /// the channel's tasks even when a write is stuck (flow control) and closes the pty;
    /// `_guard` keeps what the pty needs alive meanwhile (the SSH lease, the host).
    Pty {
        input: UnboundedSender<PtyInput>,
        _closed: watch::Sender<()>,
        _guard: Box<dyn Any + Send>,
        credit: Credit,
    },
}

pub enum PtyInput {
    Data(Vec<u8>),
    Resize(u16, u16),
}
