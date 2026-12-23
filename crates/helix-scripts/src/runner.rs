//! Runs one script on many targets: at most `concurrency` at once, output in batches,
//! each target cancellable and retryable on its own (spec §4). Generic over how a
//! target starts (`Launch`) and where events go (`RunSink`), so it runs without Tauri.

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use helix_shell::{EXIT_DRAIN_IDLE, Output, Process, ShellError};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::launch::{START_MARKER, TempScript, decode_stderr};

/// Without the start marker in this much stdout, the runner stops looking and passes
/// everything on (F7).
pub const MARKER_SEARCH_LIMIT: usize = 64 * 1024;

/// How one target starts. The app resolves the host, the prefix and the dialect.
pub trait Launch: Send + Sync + 'static {
    type Error: fmt::Display + Send + Sync + 'static;

    /// Starts the process (host, prefix, argv, temp file). Called again on a retry.
    fn launch(&self) -> impl Future<Output = Result<Launched, Self::Error>> + Send;

    /// stdout closed without the start marker: the interpreter never started. `output`
    /// holds what came instead (its `stdout` filled in) and the exit status.
    fn not_started(&self, output: Output) -> Self::Error;

    /// The process was lost after it started (for example the connection dropped).
    fn lost(&self, error: ShellError) -> Self::Error;
}

/// A started process and what belongs to it while it runs.
pub struct Launched {
    pub process: Process,
    /// Written to stdin, which is closed afterwards (also when `None`). May hold
    /// rendered secrets: never logged.
    pub stdin: Option<Vec<u8>>,
    /// Removes the `.cmd` file once the target is done, cancelled or failed.
    pub guard: Option<TempScript>,
    /// The interpreter writes `START_MARKER` first (sh, pwsh).
    pub marker: bool,
}

/// Where a run reports to. Called from the runner's tasks; must not block, and must
/// not call back into the `RunHandle`.
pub trait RunSink<E>: Send + Sync + 'static {
    fn event(&self, target: usize, event: TargetEvent<E>);
}

impl<E, F> RunSink<E> for F
where
    F: Fn(usize, TargetEvent<E>) + Send + Sync + 'static,
{
    fn event(&self, target: usize, event: TargetEvent<E>) {
        self(target, event)
    }
}

/// What happens to one target. Every attempt is `Queued`, then (unless cancelled in
/// the queue) `Running` and `Output`s, and ends with exactly one final event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetEvent<E> {
    Queued,
    Running,
    /// stdout in batches; stderr (decoded) once at the end.
    Output(Vec<u8>),
    /// `code` is `None` when a signal ended the process.
    Exited {
        code: Option<u32>,
        duration: Duration,
    },
    Failed {
        error: E,
        duration: Duration,
    },
    /// `duration` is `None` when the target was still queued.
    Cancelled {
        duration: Option<Duration>,
    },
}

impl<E> TargetEvent<E> {
    /// Exited, Failed or Cancelled: the last event of an attempt.
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::Exited { .. } | Self::Failed { .. } | Self::Cancelled { .. }
        )
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Output(_) => "output",
            Self::Exited { .. } => "exited",
            Self::Failed { .. } => "failed",
            Self::Cancelled { .. } => "cancelled",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RunOptions {
    /// Targets running at once.
    pub concurrency: usize,
    /// Output waits at most this long before it is passed on...
    pub batch_interval: Duration,
    /// ...or until this much has come.
    pub batch_bytes: usize,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            concurrency: 8,
            batch_interval: Duration::from_millis(16),
            batch_bytes: 64 * 1024,
        }
    }
}

/// Controls a run. Dropping it cancels every target.
pub struct RunHandle {
    run: Arc<dyn Control>,
}

impl RunHandle {
    /// Cancels one target, queued or running; nothing when it is done.
    pub fn cancel(&self, target: usize) {
        self.run.cancel(target);
    }

    pub fn cancel_all(&self) {
        self.run.cancel_all();
    }

    /// Queues a finished target again (after Trust host key…, or Run again); nothing
    /// while it is queued or running.
    pub fn retry(&self, target: usize) {
        self.run.clone().retry(target);
    }

    /// Targets that are queued or running.
    pub fn active(&self) -> usize {
        self.run.active()
    }
}

impl Drop for RunHandle {
    fn drop(&mut self) {
        self.run.cancel_all();
    }
}

impl fmt::Debug for RunHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunHandle")
            .field("active", &self.active())
            .finish()
    }
}

/// Starts every target (each one `Queued` first). Needs a Tokio runtime.
pub fn start<L, S>(targets: Vec<L>, sink: S, options: RunOptions) -> RunHandle
where
    L: Launch,
    S: RunSink<L::Error>,
{
    let slots = targets.iter().map(|_| Slot::default()).collect();
    let run = Arc::new(Run {
        gate: Gate::new(options.concurrency),
        targets,
        sink,
        options,
        slots: Mutex::new(slots),
    });
    {
        let mut slots = run.slots();
        for target in 0..run.targets.len() {
            run.enqueue(&mut slots, target);
        }
    }
    RunHandle { run }
}

trait Control: Send + Sync {
    fn cancel(&self, target: usize);
    fn cancel_all(&self);
    fn retry(self: Arc<Self>, target: usize);
    fn active(&self) -> usize;
}

#[derive(Default)]
struct Slot {
    cancel: CancellationToken,
    active: bool,
}

struct Run<L, S> {
    targets: Vec<L>,
    sink: S,
    options: RunOptions,
    gate: Arc<Gate>,
    /// Queued and final events are sent under this lock, so a retry can never come
    /// before the final event of the previous attempt.
    slots: Mutex<Vec<Slot>>,
}

enum Outcome<E> {
    Exited(Option<u32>),
    Failed(E),
}

impl<L: Launch, S: RunSink<L::Error>> Run<L, S> {
    fn slots(&self) -> MutexGuard<'_, Vec<Slot>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn enqueue(self: &Arc<Self>, slots: &mut [Slot], target: usize) {
        let cancel = CancellationToken::new();
        slots[target] = Slot {
            cancel: cancel.clone(),
            active: true,
        };
        self.sink.event(target, TargetEvent::Queued);
        // The place in the queue is taken here, not when the task first runs.
        let turn = self.gate.join();
        tokio::spawn(self.clone().run_target(target, cancel, turn));
    }

    async fn run_target(
        self: Arc<Self>,
        target: usize,
        cancel: CancellationToken,
        turn: oneshot::Receiver<Permit>,
    ) {
        let mut started = None;
        let outcome = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            outcome = self.attempt(target, turn, &mut started) => Some(outcome),
        };
        // The process (and its temp file) is gone by now.
        let elapsed = started.map(|s: Instant| s.elapsed());
        let event = match outcome {
            None => TargetEvent::Cancelled { duration: elapsed },
            Some(Outcome::Exited(code)) => TargetEvent::Exited {
                code,
                duration: elapsed.unwrap_or_default(),
            },
            Some(Outcome::Failed(error)) => TargetEvent::Failed {
                error,
                duration: elapsed.unwrap_or_default(),
            },
        };
        let mut slots = self.slots();
        self.sink.event(target, event);
        slots[target].active = false;
    }

    async fn attempt(
        &self,
        target: usize,
        turn: oneshot::Receiver<Permit>,
        started: &mut Option<Instant>,
    ) -> Outcome<L::Error> {
        let _permit = turn.await.expect("the gate answers every waiter");
        *started = Some(Instant::now());
        self.sink.event(target, TargetEvent::Running);
        let launch = &self.targets[target];
        let Launched {
            process,
            stdin,
            guard: _guard,
            marker,
        } = match launch.launch().await {
            Ok(launched) => launched,
            Err(error) => return Outcome::Failed(error),
        };
        let Process {
            stdin: pipe,
            mut stdout,
            mut done,
        } = process;
        // Feed stdin while reading stdout: a process that stops early must not block
        // the writer, and its broken pipe is not an error (its output tells why).
        let feed = async move {
            if let Some(mut pipe) = pipe {
                if let Some(bytes) = stdin {
                    let _ = pipe.write_all(&bytes).await;
                }
                let _ = pipe.shutdown().await;
            }
        };
        let mut exit = None;
        let pump = self.pump(target, &mut stdout, marker, &mut done, &mut exit);
        let ((), pumped) = tokio::join!(feed, pump);
        let unstarted = match pumped {
            Ok(unstarted) => unstarted,
            Err(error) => return Outcome::Failed(launch.lost(ShellError::Io(error))),
        };
        let exit = match exit {
            Some(exit) => exit,
            None => done.await,
        };
        let output = match exit {
            Ok(output) => output,
            Err(error) => return Outcome::Failed(launch.lost(error)),
        };
        if let Some(stdout) = unstarted {
            return Outcome::Failed(launch.not_started(Output { stdout, ..output }));
        }
        if !output.stderr.is_empty() {
            self.sink
                .event(target, TargetEvent::Output(decode_stderr(&output.stderr)));
        }
        Outcome::Exited(output.status.map(|code| code as u32))
    }

    /// Reads stdout to its end and passes it on in batches, while waiting for `done`
    /// (its result goes to `exit`). After the exit, stdout that stays quiet for
    /// `EXIT_DRAIN_IDLE` counts as ended: a process the script left running in the
    /// background may hold it open. Returns what came when the marker never did (the
    /// interpreter did not start), else `None`.
    async fn pump(
        &self,
        target: usize,
        stdout: &mut (dyn AsyncRead + Send + Unpin),
        marker: bool,
        done: &mut (impl Future<Output = helix_shell::Result<Output>> + Unpin),
        exit: &mut Option<helix_shell::Result<Output>>,
    ) -> std::io::Result<Option<Vec<u8>>> {
        let mut searching = marker;
        let mut before = Vec::new();
        let mut batch = Batch::new(&self.options);
        let mut buf = vec![0u8; 8 * 1024];
        loop {
            let quiet_until = exit.is_some().then(|| Instant::now() + EXIT_DRAIN_IDLE);
            // In order: output that is ready always goes first, the quiet timer last.
            // Disabled branches are built but never polled: their deadlines do not matter.
            let read = tokio::select! {
                biased;
                read = stdout.read(&mut buf) => read,
                _ = tokio::time::sleep_until(batch.deadline.unwrap_or_else(Instant::now)),
                    if batch.deadline.is_some() =>
                {
                    self.flush(target, &mut batch);
                    continue;
                }
                result = &mut *done, if exit.is_none() => {
                    *exit = Some(result);
                    continue;
                }
                _ = tokio::time::sleep_until(quiet_until.unwrap_or_else(Instant::now)),
                    if quiet_until.is_some() => break,
            };
            let n = read?;
            if n == 0 {
                break;
            }
            if !searching {
                if batch.push(&buf[..n]) {
                    self.flush(target, &mut batch);
                }
                continue;
            }
            before.extend_from_slice(&buf[..n]);
            let rest = if let Some(at) = find(&before, START_MARKER) {
                // Whatever came before the marker (a login banner) is dropped.
                before.split_off(at + START_MARKER.len())
            } else if before.len() > MARKER_SEARCH_LIMIT {
                std::mem::take(&mut before)
            } else {
                continue;
            };
            searching = false;
            before = Vec::new();
            if batch.push(&rest) {
                self.flush(target, &mut batch);
            }
        }
        self.flush(target, &mut batch);
        Ok(searching.then_some(before))
    }

    fn flush(&self, target: usize, batch: &mut Batch) {
        batch.deadline = None;
        if !batch.pending.is_empty() {
            self.sink.event(
                target,
                TargetEvent::Output(std::mem::take(&mut batch.pending)),
            );
        }
    }
}

/// Hands out at most `concurrency` permits, in the order `join` was called (a
/// semaphore queues a task only when it first polls, which the scheduler orders).
struct Gate {
    queue: Mutex<Queue>,
}

struct Queue {
    free: usize,
    /// Dropped receivers (cancelled in the queue) are skipped when a permit frees up.
    waiters: VecDeque<oneshot::Sender<Permit>>,
}

/// A running slot; dropping it passes the slot to the next waiter.
struct Permit(Option<Arc<Gate>>);

impl Gate {
    fn new(concurrency: usize) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(Queue {
                free: concurrency.max(1),
                waiters: VecDeque::new(),
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Joins the back of the queue; the receiver gets a permit on its turn.
    fn join(self: &Arc<Self>) -> oneshot::Receiver<Permit> {
        let (tx, rx) = oneshot::channel();
        let mut queue = self.lock();
        if queue.free > 0 {
            queue.free -= 1;
            // `rx` is alive, so this cannot fail.
            let _ = tx.send(Permit(Some(self.clone())));
        } else {
            queue.waiters.push_back(tx);
        }
        rx
    }

    fn release(self: &Arc<Self>) {
        let mut queue = self.lock();
        while let Some(waiter) = queue.waiters.pop_front() {
            match waiter.send(Permit(Some(self.clone()))) {
                Ok(()) => return,
                // That waiter was cancelled: disarm the permit (dropping it here would
                // release again under the lock) and try the next.
                Err(mut permit) => permit.0 = None,
            }
        }
        queue.free += 1;
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Some(gate) = self.0.take() {
            gate.release();
        }
    }
}

struct Batch {
    pending: Vec<u8>,
    deadline: Option<Instant>,
    interval: Duration,
    limit: usize,
}

impl Batch {
    fn new(options: &RunOptions) -> Self {
        Self {
            pending: Vec::new(),
            deadline: None,
            interval: options.batch_interval,
            limit: options.batch_bytes,
        }
    }

    /// Adds output; true when the batch is full.
    fn push(&mut self, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return false;
        }
        if self.deadline.is_none() {
            self.deadline = Some(Instant::now() + self.interval);
        }
        self.pending.extend_from_slice(bytes);
        self.pending.len() >= self.limit
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

impl<L: Launch, S: RunSink<L::Error>> Control for Run<L, S> {
    fn cancel(&self, target: usize) {
        if let Some(slot) = self.slots().get(target) {
            slot.cancel.cancel();
        }
    }

    fn cancel_all(&self) {
        for slot in self.slots().iter() {
            slot.cancel.cancel();
        }
    }

    fn retry(self: Arc<Self>, target: usize) {
        let mut slots = self.slots();
        if slots.get(target).is_some_and(|slot| !slot.active) {
            self.enqueue(&mut slots, target);
        }
    }

    fn active(&self) -> usize {
        self.slots().iter().filter(|slot| slot.active).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_marker_anywhere() {
        assert_eq!(find(b"ab\x02helix\x03cd", START_MARKER), Some(2));
        assert_eq!(find(b"\x02helix", START_MARKER), None);
        assert_eq!(find(b"", START_MARKER), None);
    }

    #[test]
    fn a_batch_is_full_at_its_limit_and_starts_its_timer_once() {
        let mut batch = Batch::new(&RunOptions {
            batch_bytes: 4,
            ..RunOptions::default()
        });
        assert!(!batch.push(b""));
        assert!(batch.deadline.is_none());
        assert!(!batch.push(b"ab"));
        let deadline = batch.deadline;
        assert!(deadline.is_some());
        assert!(batch.push(b"cd"));
        assert_eq!(batch.deadline, deadline);
    }

    #[test]
    fn events_know_whether_they_are_final() {
        assert!(!TargetEvent::<()>::Queued.is_final());
        assert!(!TargetEvent::<()>::Output(vec![]).is_final());
        assert!(TargetEvent::<()>::Cancelled { duration: None }.is_final());
        assert!(
            TargetEvent::Failed {
                error: (),
                duration: Duration::ZERO
            }
            .is_final()
        );
    }
}
