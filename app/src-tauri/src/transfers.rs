use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use helix_fs::transfer::{self, Choice, Conflict, Event, Mode, Observer, Transfer};
use helix_fs::{FileSystem, FsPath};
use tokio::sync::{Semaphore, oneshot};
use tokio_util::sync::CancellationToken;

use crate::error::{ApiError, ApiResult};
use crate::state::lock;

pub type JobId = u64;

/// At most this many jobs copy at the same time; the others wait their turn.
const PARALLEL_JOBS: usize = 2;

/// Where a job reports to: the webview's Channels, or a recorder in tests.
pub trait JobSink: Send + Sync + 'static {
    fn event(&self, event: Event);
    fn conflict(&self, conflict: &Conflict);
}

pub struct JobSpec {
    pub src: Arc<dyn FileSystem>,
    pub dst: Arc<dyn FileSystem>,
    pub same_fs: bool,
    pub sources: Vec<FsPath>,
    pub target_dir: FsPath,
    pub mode: Mode,
}

type Answer = Arc<Mutex<Option<oneshot::Sender<Choice>>>>;

struct Running {
    cancel: CancellationToken,
    /// Set while the job waits for the user to resolve a conflict.
    answer: Answer,
}

pub struct Transfers {
    next: AtomicU64,
    jobs: Arc<Mutex<HashMap<JobId, Running>>>,
    slots: Arc<Semaphore>,
}

impl Default for Transfers {
    fn default() -> Self {
        Self {
            next: AtomicU64::new(1),
            jobs: Arc::new(Mutex::new(HashMap::new())),
            slots: Arc::new(Semaphore::new(PARALLEL_JOBS)),
        }
    }
}

impl Transfers {
    /// Queues a job on the current tokio runtime and returns at once.
    pub fn start(&self, spec: JobSpec, sink: Arc<dyn JobSink>) -> JobId {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let cancel = CancellationToken::new();
        let answer: Answer = Arc::new(Mutex::new(None));
        lock(&self.jobs).insert(
            id,
            Running {
                cancel: cancel.clone(),
                answer: answer.clone(),
            },
        );
        let jobs = self.jobs.clone();
        let slots = self.slots.clone();
        tokio::spawn(async move {
            // Removes the job from the map however the task ends, a panic included.
            let mut entry = Entry {
                jobs,
                id,
                sink: sink.clone(),
                cancel: cancel.clone(),
                finished: false,
            };
            let permit = tokio::select! {
                permit = slots.acquire_owned() => permit.ok(),
                _ = cancel.cancelled() => None,
            };
            if permit.is_some() {
                let observer = JobObserver {
                    sink: sink.clone(),
                    answer,
                    cancel: cancel.clone(),
                };
                let job = Transfer {
                    src: spec.src.as_ref(),
                    dst: spec.dst.as_ref(),
                    same_fs: spec.same_fs,
                    sources: spec.sources,
                    target_dir: spec.target_dir,
                    mode: spec.mode,
                };
                transfer::run(job, &observer, &cancel).await;
                entry.finished = true;
            } else {
                // Cancelled while still waiting in the queue.
                sink.event(Event::Finished {
                    copied: 0,
                    skipped: 0,
                    failed: 0,
                    cancelled: true,
                });
                entry.finished = true;
            }
        });
        id
    }

    /// Answers the conflict job `id` is waiting on.
    pub fn resolve(&self, id: JobId, choice: Choice) -> ApiResult<()> {
        let sender = lock(&self.jobs)
            .get(&id)
            .and_then(|job| lock(&job.answer).take());
        match sender {
            Some(sender) => {
                let _ = sender.send(choice);
                Ok(())
            }
            None => Err(ApiError::new(
                "not_found",
                "This transfer is not waiting for an answer",
            )),
        }
    }

    pub fn cancel(&self, id: JobId) -> ApiResult<()> {
        match lock(&self.jobs).get(&id) {
            Some(job) => {
                job.cancel.cancel();
                Ok(())
            }
            None => Err(ApiError::new(
                "not_found",
                "This transfer has already finished",
            )),
        }
    }

    /// Cancels everything, e.g. when the page reloads and nobody watches the jobs.
    pub fn cancel_all(&self) {
        for job in lock(&self.jobs).values() {
            job.cancel.cancel();
        }
    }
}

/// The job's place in the map, given up when its task ends (also by a panic).
/// Dropped before `finished` is set, it reports the job as failed so the UI stops waiting.
struct Entry {
    jobs: Arc<Mutex<HashMap<JobId, Running>>>,
    id: JobId,
    sink: Arc<dyn JobSink>,
    cancel: CancellationToken,
    finished: bool,
}

impl Drop for Entry {
    fn drop(&mut self) {
        if !self.finished {
            self.sink.event(Event::Finished {
                copied: 0,
                skipped: 0,
                failed: 1,
                cancelled: self.cancel.is_cancelled(),
            });
        }
        lock(&self.jobs).remove(&self.id);
    }
}

struct JobObserver {
    sink: Arc<dyn JobSink>,
    answer: Answer,
    cancel: CancellationToken,
}

#[async_trait]
impl Observer for JobObserver {
    fn event(&self, event: Event) {
        self.sink.event(event);
    }

    async fn conflict(&self, conflict: Conflict) -> Choice {
        let (sender, receiver) = oneshot::channel();
        *lock(&self.answer) = Some(sender);
        self.sink.conflict(&conflict);
        let choice = tokio::select! {
            choice = receiver => choice.unwrap_or(Choice::Cancel),
            _ = self.cancel.cancelled() => Choice::Cancel,
        };
        // A cancel leaves the sender behind: drop it so a later resolve is not_found.
        lock(&self.answer).take();
        choice
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_fs::testing::FakeFs;
    use std::time::Duration;

    #[derive(Default)]
    struct Recorder {
        events: Mutex<Vec<Event>>,
        conflicts: Mutex<Vec<Conflict>>,
    }

    impl JobSink for Recorder {
        fn event(&self, event: Event) {
            self.events.lock().unwrap().push(event);
        }
        fn conflict(&self, conflict: &Conflict) {
            self.conflicts.lock().unwrap().push(conflict.clone());
        }
    }

    impl Recorder {
        fn finished(&self) -> usize {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter(|e| matches!(e, Event::Finished { .. }))
                .count()
        }
        fn conflicts(&self) -> usize {
            self.conflicts.lock().unwrap().len()
        }
    }

    async fn until(what: impl Fn() -> bool) {
        for _ in 0..200 {
            if what() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("condition not reached in 2 s");
    }

    fn spec(src: &FakeFs, dst: &FakeFs, source: &str) -> JobSpec {
        JobSpec {
            src: Arc::new(src.clone()),
            dst: Arc::new(dst.clone()),
            same_fs: false,
            sources: vec![FsPath::new(source).unwrap()],
            target_dir: FsPath::new("/t").unwrap(),
            mode: Mode::Copy,
        }
    }

    #[tokio::test]
    async fn a_conflict_waits_for_the_answer() {
        let src = FakeFs::new().file("/s/a", b"new");
        let dst = FakeFs::new().file("/t/a", b"old");
        let transfers = Transfers::default();
        let rec = Arc::new(Recorder::default());
        let id = transfers.start(spec(&src, &dst, "/s/a"), rec.clone());
        until(|| rec.conflicts() == 1).await;
        assert_eq!(rec.finished(), 0);
        transfers.resolve(id, Choice::Replace).unwrap();
        until(|| rec.finished() == 1).await;
        assert_eq!(dst.read("/t/a").unwrap(), b"new");
        assert_eq!(
            transfers.resolve(id, Choice::Skip).unwrap_err().code,
            "not_found"
        );
    }

    #[tokio::test]
    async fn cancel_while_asking_ends_the_job() {
        let src = FakeFs::new().file("/s/a", b"new");
        let dst = FakeFs::new().file("/t/a", b"old");
        let transfers = Transfers::default();
        let rec = Arc::new(Recorder::default());
        let id = transfers.start(spec(&src, &dst, "/s/a"), rec.clone());
        until(|| rec.conflicts() == 1).await;
        transfers.cancel(id).unwrap();
        until(|| rec.finished() == 1).await;
        assert!(matches!(
            rec.events.lock().unwrap().last(),
            Some(Event::Finished {
                cancelled: true,
                ..
            })
        ));
        assert_eq!(dst.read("/t/a").unwrap(), b"old");
    }

    #[tokio::test]
    async fn only_two_jobs_run_at_once() {
        let src = FakeFs::new()
            .file("/s/a", b"1")
            .file("/s/b", b"2")
            .file("/s/c", b"3");
        let dst = FakeFs::new()
            .file("/t/a", b"x")
            .file("/t/b", b"x")
            .file("/t/c", b"x");
        let transfers = Transfers::default();
        let rec = Arc::new(Recorder::default());
        let first = transfers.start(spec(&src, &dst, "/s/a"), rec.clone());
        transfers.start(spec(&src, &dst, "/s/b"), rec.clone());
        transfers.start(spec(&src, &dst, "/s/c"), rec.clone());
        until(|| rec.conflicts() == 2).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(rec.conflicts(), 2, "the third job waits for a free slot");
        transfers.resolve(first, Choice::Skip).unwrap();
        until(|| rec.conflicts() == 3).await;
    }

    fn finished_cancelled(rec: &Recorder) -> usize {
        rec.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Event::Finished {
                        cancelled: true,
                        ..
                    }
                )
            })
            .count()
    }

    fn three() -> (FakeFs, FakeFs) {
        (
            FakeFs::new()
                .file("/s/a", b"1")
                .file("/s/b", b"2")
                .file("/s/c", b"3"),
            FakeFs::new()
                .file("/t/a", b"x")
                .file("/t/b", b"x")
                .file("/t/c", b"x"),
        )
    }

    #[tokio::test]
    async fn cancelling_a_queued_job_finishes_it_once_and_frees_no_slot() {
        let (src, dst) = three();
        let transfers = Transfers::default();
        let rec = Arc::new(Recorder::default());
        let first = transfers.start(spec(&src, &dst, "/s/a"), rec.clone());
        transfers.start(spec(&src, &dst, "/s/b"), rec.clone());
        let third = transfers.start(spec(&src, &dst, "/s/c"), rec.clone());
        until(|| rec.conflicts() == 2).await;
        transfers.cancel(third).unwrap();
        until(|| finished_cancelled(&rec) == 1).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(rec.finished(), 1, "exactly one Finished for the queued job");
        assert_eq!(transfers.cancel(third).unwrap_err().code, "not_found");
        transfers.resolve(first, Choice::Skip).unwrap();
        until(|| rec.finished() == 2).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(rec.conflicts(), 2, "the cancelled job never ran");
    }

    #[tokio::test]
    async fn cancel_all_cancels_a_waiting_job() {
        let (src, dst) = three();
        let transfers = Transfers::default();
        let rec = Arc::new(Recorder::default());
        for name in ["/s/a", "/s/b", "/s/c"] {
            transfers.start(spec(&src, &dst, name), rec.clone());
        }
        until(|| rec.conflicts() == 2).await;
        transfers.cancel_all();
        until(|| finished_cancelled(&rec) == 3).await;
        assert_eq!(rec.conflicts(), 2);
    }

    #[tokio::test]
    async fn a_job_that_panics_is_removed_and_reported_finished() {
        let src = FakeFs::new().file("/s/a", b"1").panic_on_stat("/s/a");
        let dst = FakeFs::new().dir("/t");
        let transfers = Transfers::default();
        let rec = Arc::new(Recorder::default());
        let id = transfers.start(spec(&src, &dst, "/s/a"), rec.clone());
        until(|| !lock(&transfers.jobs).contains_key(&id)).await;
        until(|| rec.finished() == 1).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(rec.finished(), 1, "exactly one Finished");
        assert!(matches!(
            rec.events.lock().unwrap().last(),
            Some(Event::Finished {
                failed: 1,
                cancelled: false,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn unknown_ids_are_not_found() {
        let transfers = Transfers::default();
        assert_eq!(transfers.cancel(99).unwrap_err().code, "not_found");
        assert_eq!(
            transfers.resolve(99, Choice::Skip).unwrap_err().code,
            "not_found"
        );
    }

    #[tokio::test]
    async fn cancel_during_a_conflict_leaves_no_stale_answer() {
        let answer: Answer = Arc::new(Mutex::new(None));
        let cancel = CancellationToken::new();
        cancel.cancel();
        let observer = JobObserver {
            sink: Arc::new(Recorder::default()),
            answer: answer.clone(),
            cancel,
        };
        let (src, dst) = three();
        let probe = Arc::new(Recorder::default());
        let id = Transfers::default().start(spec(&src, &dst, "/s/a"), probe.clone());
        until(|| probe.conflicts() == 1).await;
        let _ = id;
        let conflict = probe.conflicts.lock().unwrap()[0].clone();
        assert!(matches!(observer.conflict(conflict).await, Choice::Cancel));
        assert!(lock(&answer).is_none());
    }
}
