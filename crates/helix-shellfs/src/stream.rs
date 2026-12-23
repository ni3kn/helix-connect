//! `Reader`/`Writer` over a spawned command, whose exit status decides how they end.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use helix_fs::FsError;
use helix_shell::{Output, Process};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::error::to_io;

type Done = Pin<Box<dyn Future<Output = helix_shell::Result<Output>> + Send>>;
/// Turns the command's result into Ok or the `FsError` to report.
pub(crate) type Check =
    Box<dyn Fn(helix_shell::Result<Output>) -> Result<(), FsError> + Send + Sync>;

/// The error a stream ended with, replayed on every later poll.
#[derive(Default)]
struct Failure(Option<(io::ErrorKind, String)>);

impl Failure {
    fn record(&mut self, e: &io::Error) {
        self.0 = Some((e.kind(), e.to_string()));
    }

    fn replay(&self) -> Option<io::Error> {
        self.0
            .as_ref()
            .map(|(kind, msg)| io::Error::new(*kind, msg.clone()))
    }
}

/// stdout of the command; at its end the exit status decides between EOF and an error,
/// so a failed `cat` never looks like an empty file.
pub(crate) struct ProcessReader {
    stdout: Box<dyn AsyncRead + Send + Unpin>,
    done: Option<Done>,
    check: Check,
    failed: Failure,
}

impl ProcessReader {
    pub(crate) fn new(mut process: Process, check: Check) -> Self {
        drop(process.stdin.take()); // EOF on stdin: the command reads nothing
        Self {
            stdout: process.stdout,
            done: Some(process.done),
            check,
            failed: Failure::default(),
        }
    }
}

impl AsyncRead for ProcessReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(())); // nothing asked for; not the end of the stream
        }
        let this = &mut *self;
        if let Some(e) = this.failed.replay() {
            return Poll::Ready(Err(e));
        }
        let Some(done) = this.done.as_mut() else {
            return Poll::Ready(Ok(())); // finished: EOF
        };
        let before = buf.filled().len();
        ready!(Pin::new(&mut this.stdout).poll_read(cx, buf))?;
        if buf.filled().len() > before {
            return Poll::Ready(Ok(()));
        }
        let result = ready!(done.as_mut().poll(cx));
        this.done = None;
        let result = (this.check)(result).map_err(to_io);
        if let Err(e) = &result {
            this.failed.record(e);
        }
        Poll::Ready(result)
    }
}

/// stdin of the command; `shutdown` closes it and waits for the exit status.
pub(crate) struct ProcessWriter {
    stdin: Option<Box<dyn AsyncWrite + Send + Unpin>>,
    done: Option<Done>,
    check: Check,
    /// Why stdin failed; reported if the command itself did not fail.
    stdin_error: Option<io::Error>,
    failed: Failure,
}

impl ProcessWriter {
    pub(crate) fn new(mut process: Process, check: Check) -> Self {
        Self {
            stdin: process.stdin.take(),
            done: Some(process.done),
            check,
            stdin_error: None,
            failed: Failure::default(),
        }
    }

    /// Waits for the command and reports its result: its classified error first, then
    /// the stdin error. A failure is kept and returned again on later calls.
    fn poll_finish(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(e) = self.failed.replay() {
            return Poll::Ready(Err(e));
        }
        if let Some(done) = self.done.as_mut() {
            let result = ready!(done.as_mut().poll(cx));
            self.done = None;
            if let Err(e) = (self.check)(result) {
                self.stdin_error = Some(to_io(e));
            }
        }
        Poll::Ready(match self.stdin_error.take() {
            Some(e) => {
                self.failed.record(&e);
                Err(e)
            }
            None => Ok(()),
        })
    }
}

impl AsyncWrite for ProcessWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        if let Some(stdin) = this.stdin.as_mut() {
            match ready!(Pin::new(stdin).poll_write(cx, data)) {
                Ok(n) => return Poll::Ready(Ok(n)),
                // The command stopped reading (e.g. `cat >` could not create the file):
                // report why it failed instead of a bare broken pipe.
                Err(e) => {
                    this.stdin = None;
                    this.stdin_error = Some(e);
                }
            }
        }
        ready!(this.poll_finish(cx))?;
        // Never Ok(0) here: write_all would turn that into WriteZero.
        Poll::Ready(Err(io::Error::from(io::ErrorKind::BrokenPipe)))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.stdin.as_mut() {
            Some(stdin) => Pin::new(stdin).poll_flush(cx),
            None => Poll::Ready(self.failed.replay().map_or(Ok(()), Err)),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if let Some(stdin) = this.stdin.as_mut() {
            let result = ready!(Pin::new(stdin).poll_shutdown(cx));
            this.stdin = None; // dropping closes the pipe for good
            if let Err(e) = result {
                this.stdin_error = Some(e);
            }
        }
        this.poll_finish(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{error, no_classifier};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// stdin of a command that is gone: every write and shutdown fails.
    struct BrokenStdin;

    impl AsyncWrite for BrokenStdin {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
        }
    }

    /// Like the check `ShellFileSystem` builds.
    fn check(subject: &'static str) -> Check {
        let classify = no_classifier();
        Box::new(move |result| match result {
            Err(e) => Err(error::shell_error(e, subject)),
            Ok(out) if out.success() => Ok(()),
            Ok(out) => Err(error::classify(&out, subject, &classify)),
        })
    }

    /// A `done` that is Pending once (waking itself) before it resolves.
    fn done_later(status: i32, stderr: &'static str) -> Done {
        let mut polled = false;
        Box::pin(std::future::poll_fn(move |cx| {
            if !polled {
                polled = true;
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            Poll::Ready(Ok(Output {
                status: Some(status),
                stdout: vec![],
                stderr: stderr.as_bytes().to_vec(),
            }))
        }))
    }

    fn process(status: i32, stderr: &'static str) -> Process {
        Process {
            stdin: Some(Box::new(BrokenStdin)),
            stdout: Box::new(tokio::io::empty()),
            done: done_later(status, stderr),
        }
    }

    #[tokio::test]
    async fn a_failed_write_reports_the_classified_error_even_when_done_is_late() {
        let p = process(1, "sh: can't create /ro/f: Permission denied");
        let mut w = ProcessWriter::new(p, check("/ro/f"));
        let e = w.write_all(b"data").await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        // and it stays failed
        let e = w.shutdown().await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        let e = w.shutdown().await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
    }

    #[tokio::test]
    async fn a_failed_stdin_shutdown_is_reported_and_kept() {
        let mut w = ProcessWriter::new(process(0, ""), check("/f"));
        let e = w.shutdown().await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::BrokenPipe);
        let e = w.shutdown().await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::BrokenPipe);
    }

    #[tokio::test]
    async fn a_failed_stdin_shutdown_gives_way_to_the_classified_error() {
        let p = process(1, "sh: can't create /ro/f: Permission denied");
        let mut w = ProcessWriter::new(p, check("/ro/f"));
        let e = w.shutdown().await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
    }

    #[tokio::test]
    async fn a_failed_read_stays_failed() {
        let p = process(1, "cat: can't open '/f': No such file or directory");
        let mut r = ProcessReader::new(p, check("/f"));
        let mut buf = [0u8; 8];
        let e = r.read(&mut buf).await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        let e = r.read(&mut buf).await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn an_empty_buffer_is_not_the_end_of_the_stream() {
        let p = process(1, "cat: can't open '/f': No such file or directory");
        let mut r = ProcessReader::new(p, check("/f"));
        assert_eq!(r.read(&mut []).await.unwrap(), 0);
        assert!(r.done.is_some(), "the exit status was not consumed");
        let e = r.read(&mut [0u8; 8]).await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }
}
