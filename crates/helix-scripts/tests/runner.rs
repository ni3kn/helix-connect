//! The runner against `FakeHost` and a test `Launch` whose processes the test drives:
//! no real shells, no fixed sleeps.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use helix_scripts::launch::START_MARKER;
use helix_scripts::runner::{Launch, Launched, RunHandle, RunOptions, TargetEvent, start};
use helix_shell::testing::FakeHost;
use helix_shell::{CommandHost, Output, Process, ShellError};
use tokio::io::{AsyncRead, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio::sync::{mpsc, oneshot};

type Event = (usize, TargetEvent<String>);

/// A process the test drives: write to `stdout`, then drop it and send the result.
struct Started {
    target: usize,
    stdout: DuplexStream,
    done: oneshot::Sender<helix_shell::Result<Output>>,
}

impl Started {
    async fn finish(mut self, status: Option<i32>) {
        let _ = self.stdout.shutdown().await;
        drop(self.stdout);
        let _ = self.done.send(Ok(Output {
            status,
            ..Output::default()
        }));
    }
}

#[derive(Default)]
struct Ctl {
    live: AtomicUsize,
    max: AtomicUsize,
    launches: AtomicUsize,
}

/// Counts a live process; the runner dropping the process drops this.
struct Live(Arc<Ctl>);

impl Drop for Live {
    fn drop(&mut self) {
        self.0.live.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Tracked {
    inner: DuplexStream,
    _live: Live,
}

impl AsyncRead for Tracked {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

enum Behavior {
    /// `FakeHost::spawn(argv)` with `stdin`; the wrapper writes the marker.
    Fake {
        host: Arc<FakeHost>,
        argv: Vec<String>,
        stdin: Vec<u8>,
        marker: bool,
    },
    Fail(String),
    Driven {
        ctl: Arc<Ctl>,
        started: mpsc::UnboundedSender<Started>,
    },
}

struct TestLaunch {
    target: usize,
    behavior: Behavior,
}

impl Launch for TestLaunch {
    type Error = String;

    async fn launch(&self) -> Result<Launched, String> {
        match &self.behavior {
            Behavior::Fake {
                host,
                argv,
                stdin,
                marker,
            } => {
                let process = host.spawn(argv).await.map_err(|e| e.to_string())?;
                Ok(Launched {
                    process,
                    stdin: Some(stdin.clone()),
                    guard: None,
                    marker: *marker,
                })
            }
            Behavior::Fail(message) => Err(message.clone()),
            Behavior::Driven { ctl, started } => {
                ctl.launches.fetch_add(1, Ordering::SeqCst);
                let live = ctl.live.fetch_add(1, Ordering::SeqCst) + 1;
                ctl.max.fetch_max(live, Ordering::SeqCst);
                let (writer, reader) = tokio::io::duplex(1024);
                let (done_tx, done_rx) = oneshot::channel();
                started
                    .send(Started {
                        target: self.target,
                        stdout: writer,
                        done: done_tx,
                    })
                    .unwrap();
                Ok(Launched {
                    process: Process {
                        stdin: None,
                        stdout: Box::new(Tracked {
                            inner: reader,
                            _live: Live(ctl.clone()),
                        }),
                        done: Box::pin(async move {
                            done_rx
                                .await
                                .unwrap_or(Err(ShellError::Transport("dropped".into())))
                        }),
                    },
                    stdin: None,
                    guard: None,
                    marker: false,
                })
            }
        }
    }

    fn not_started(&self, output: Output) -> String {
        format!(
            "not started ({:?}): {}",
            output.status,
            String::from_utf8_lossy(&output.stdout)
        )
    }

    fn lost(&self, error: ShellError) -> String {
        format!("lost: {error}")
    }
}

fn run(targets: Vec<Behavior>, options: RunOptions) -> (RunHandle, mpsc::UnboundedReceiver<Event>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let targets = targets
        .into_iter()
        .enumerate()
        .map(|(target, behavior)| TestLaunch { target, behavior })
        .collect();
    let handle = start(
        targets,
        move |target, event| {
            let _ = tx.send((target, event));
        },
        options,
    );
    (handle, rx)
}

async fn next(rx: &mut mpsc::UnboundedReceiver<Event>) -> Event {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("no event within 10 s")
        .expect("sink closed")
}

async fn next_started(rx: &mut mpsc::UnboundedReceiver<Started>) -> Started {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("no launch within 10 s")
        .expect("launcher gone")
}

/// Events until every target in `targets` has had a final event.
async fn until_final(rx: &mut mpsc::UnboundedReceiver<Event>, targets: usize) -> Vec<Event> {
    let mut events = Vec::new();
    let mut finals = 0;
    while finals < targets {
        let event = next(rx).await;
        if event.1.is_final() {
            finals += 1;
        }
        events.push(event);
    }
    events
}

fn fake(host: &Arc<FakeHost>, argv: &[&str], stdin: &[u8], marker: bool) -> Behavior {
    Behavior::Fake {
        host: host.clone(),
        argv: argv.iter().map(|s| s.to_string()).collect(),
        stdin: stdin.to_vec(),
        marker,
    }
}

fn driven(ctl: &Arc<Ctl>, started: &mpsc::UnboundedSender<Started>) -> Behavior {
    Behavior::Driven {
        ctl: ctl.clone(),
        started: started.clone(),
    }
}

fn output(bytes: &[u8]) -> TargetEvent<String> {
    TargetEvent::Output(bytes.to_vec())
}

#[tokio::test]
async fn one_target_strips_the_marker_writes_stdin_and_appends_stderr() {
    let host = Arc::new(FakeHost::new());
    let mut stdout = b"motd from .bashrc\n".to_vec();
    stdout.extend_from_slice(START_MARKER);
    stdout.extend_from_slice(b"hello\n");
    host.reply_spawn(
        &["sh", "-c", "wrapper"],
        &stdout,
        Output {
            status: Some(3),
            stdout: vec![],
            stderr: b"oops\n".to_vec(),
        },
    );
    let (_handle, mut rx) = run(
        vec![fake(&host, &["sh", "-c", "wrapper"], b"echo hello\n", true)],
        RunOptions::default(),
    );
    assert_eq!(next(&mut rx).await, (0, TargetEvent::Queued));
    assert_eq!(next(&mut rx).await, (0, TargetEvent::Running));
    assert_eq!(next(&mut rx).await, (0, output(b"hello\n")));
    assert_eq!(next(&mut rx).await, (0, output(b"oops\n")));
    let (0, TargetEvent::Exited { code, .. }) = next(&mut rx).await else {
        panic!("expected an exit")
    };
    assert_eq!(code, Some(3));
    assert_eq!(
        host.stdin_of(&["sh", "-c", "wrapper"]).unwrap(),
        b"echo hello\n"
    );
}

#[tokio::test]
async fn powershell_clixml_on_stderr_is_decoded() {
    let host = Arc::new(FakeHost::new());
    host.reply_spawn(
        &["pwsh"],
        START_MARKER,
        Output {
            status: Some(1),
            stdout: vec![],
            stderr: b"#< CLIXML\r\n<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\"><S S=\"Error\">boom_x000D__x000A_</S></Objs>".to_vec(),
        },
    );
    let (_handle, mut rx) = run(
        vec![fake(&host, &["pwsh"], b"throw 'boom'", true)],
        RunOptions::default(),
    );
    let events = until_final(&mut rx, 1).await;
    assert!(events.contains(&(0, output(b"boom\r\n"))), "{events:?}");
}

#[tokio::test]
async fn without_the_marker_the_interpreter_did_not_start() {
    let host = Arc::new(FakeHost::new());
    host.reply_spawn(
        &["pwsh"],
        b"sh: 1: pwsh: not found\n",
        Output {
            status: Some(127),
            ..Output::default()
        },
    );
    let (_handle, mut rx) = run(
        vec![fake(&host, &["pwsh"], b"Get-Date", true)],
        RunOptions::default(),
    );
    let events = until_final(&mut rx, 1).await;
    assert_eq!(events.len(), 3, "{events:?}");
    let (0, TargetEvent::Failed { error, .. }) = &events[2] else {
        panic!("expected a failure: {events:?}")
    };
    assert_eq!(error, "not started (Some(127)): sh: 1: pwsh: not found\n");
}

#[tokio::test]
async fn gives_up_on_the_marker_after_64_kib_and_passes_everything() {
    let host = Arc::new(FakeHost::new());
    let noise: Vec<u8> = (0..70 * 1024).map(|i| b'a' + (i % 26) as u8).collect();
    host.reply_spawn(
        &["sh"],
        &noise,
        Output {
            status: Some(0),
            ..Output::default()
        },
    );
    let (_handle, mut rx) = run(
        vec![fake(&host, &["sh"], b"true", true)],
        RunOptions::default(),
    );
    let events = until_final(&mut rx, 1).await;
    let passed: Vec<u8> = events
        .iter()
        .filter_map(|(_, e)| match e {
            TargetEvent::Output(bytes) => Some(bytes.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(passed, noise);
    assert!(matches!(
        events.last(),
        Some((0, TargetEvent::Exited { code: Some(0), .. }))
    ));
}

#[tokio::test]
async fn a_signal_gives_no_exit_code() {
    let host = Arc::new(FakeHost::new());
    host.reply_spawn(&["sh"], START_MARKER, Output::default());
    let (_handle, mut rx) = run(
        vec![fake(&host, &["sh"], b"kill -9 $$", true)],
        RunOptions::default(),
    );
    let events = until_final(&mut rx, 1).await;
    assert!(matches!(
        events.last(),
        Some((0, TargetEvent::Exited { code: None, .. }))
    ));
}

#[tokio::test]
async fn a_failed_launch_does_not_stop_the_others() {
    let host = Arc::new(FakeHost::new());
    host.reply_spawn(
        &["sh"],
        START_MARKER,
        Output {
            status: Some(0),
            ..Output::default()
        },
    );
    let (_handle, mut rx) = run(
        vec![
            Behavior::Fail("boom".into()),
            fake(&host, &["missing"], b"", true),
            fake(&host, &["sh"], b"true", true),
        ],
        RunOptions::default(),
    );
    let events = until_final(&mut rx, 3).await;
    let last = |target: usize| {
        events
            .iter()
            .rev()
            .find(|(t, _)| *t == target)
            .map(|(_, e)| e.clone())
            .unwrap()
    };
    assert!(matches!(last(0), TargetEvent::Failed { error, .. } if error == "boom"));
    assert!(
        matches!(last(1), TargetEvent::Failed { error, .. } if error == "program not found: missing")
    );
    assert!(matches!(last(2), TargetEvent::Exited { code: Some(0), .. }));
}

#[tokio::test]
async fn a_lost_process_fails() {
    let ctl = Arc::new(Ctl::default());
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let (_handle, mut rx) = run(vec![driven(&ctl, &started_tx)], RunOptions::default());
    let process = next_started(&mut started).await;
    drop(process.stdout);
    let _ = process
        .done
        .send(Err(ShellError::Transport("connection reset".into())));
    let events = until_final(&mut rx, 1).await;
    assert!(matches!(
        events.last(),
        Some((0, TargetEvent::Failed { error, .. })) if error == "lost: connection reset"
    ));
}

/// After the exit, output that is ready when the quiet time has passed too (the runner
/// was not scheduled meanwhile) is still read, never dropped.
#[tokio::test(start_paused = true)]
async fn output_ready_when_the_quiet_time_passed_is_still_read() {
    // Without an order between the two, about every other run would lose it.
    for _ in 0..20 {
        let ctl = Arc::new(Ctl::default());
        let (started_tx, mut started) = mpsc::unbounded_channel();
        let (_handle, mut rx) = run(vec![driven(&ctl, &started_tx)], RunOptions::default());
        let Started {
            mut stdout, done, ..
        } = next_started(&mut started).await;
        let _ = done.send(Ok(Output {
            status: Some(0),
            ..Output::default()
        }));
        // The clock is paused: this is the runner's quiet deadline too.
        let quiet = tokio::time::Instant::now() + helix_shell::EXIT_DRAIN_IDLE;
        // The runner takes the exit and waits, quiet timer armed.
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        // Both timers fire in one turn; this test runs first, so when the runner runs
        // again, output is ready and its quiet time has passed.
        tokio::time::sleep_until(quiet).await;
        stdout.write_all(b"late").await.unwrap();
        let events = until_final(&mut rx, 1).await;
        let passed: Vec<u8> = events
            .iter()
            .filter_map(|(_, e)| match e {
                TargetEvent::Output(bytes) => Some(bytes.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(passed, b"late");
        drop(stdout);
    }
}

#[tokio::test]
async fn a_background_process_holding_stdout_does_not_keep_the_run_going() {
    let ctl = Arc::new(Ctl::default());
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let (_handle, mut rx) = run(vec![driven(&ctl, &started_tx)], RunOptions::default());
    let Started {
        mut stdout, done, ..
    } = next_started(&mut started).await;
    stdout.write_all(b"before exit\n").await.unwrap();
    let _ = done.send(Ok(Output {
        status: Some(0),
        ..Output::default()
    }));
    // Output still coming after the exit is kept.
    stdout.write_all(b"after exit\n").await.unwrap();
    // `stdout` stays open, as a process the script started in the background keeps it.
    let events = until_final(&mut rx, 1).await;
    let passed: Vec<u8> = events
        .iter()
        .filter_map(|(_, e)| match e {
            TargetEvent::Output(bytes) => Some(bytes.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(passed, b"before exit\nafter exit\n");
    assert!(matches!(
        events.last(),
        Some((0, TargetEvent::Exited { code: Some(0), .. }))
    ));
    drop(stdout);
}

#[tokio::test]
async fn never_more_than_eight_at_once_and_in_order() {
    let ctl = Arc::new(Ctl::default());
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let targets = (0..10).map(|_| driven(&ctl, &started_tx)).collect();
    let (handle, mut rx) = run(targets, RunOptions::default());
    let mut running = Vec::new();
    for expected in 0..8 {
        let process = next_started(&mut started).await;
        assert_eq!(process.target, expected);
        running.push(process);
    }
    assert_eq!(ctl.live.load(Ordering::SeqCst), 8);
    assert_eq!(handle.active(), 10);
    // Each finished process lets the next one in.
    running.remove(0).finish(Some(0)).await;
    let ninth = next_started(&mut started).await;
    assert_eq!(ninth.target, 8);
    running.push(ninth);
    running.remove(0).finish(Some(0)).await;
    running.push(next_started(&mut started).await);
    for process in running {
        process.finish(Some(0)).await;
    }
    let events = until_final(&mut rx, 10).await;
    assert_eq!(ctl.max.load(Ordering::SeqCst), 8);
    assert_eq!(ctl.launches.load(Ordering::SeqCst), 10);
    let queued: Vec<usize> = events
        .iter()
        .filter(|(_, e)| *e == TargetEvent::Queued)
        .map(|(t, _)| *t)
        .collect();
    assert_eq!(queued, (0..10).collect::<Vec<_>>());
    assert_eq!(handle.active(), 0);
}

/// On a multi-thread runtime (as in the app) the scheduler must not decide who goes
/// first: the first eight targets get the slots, and each freed slot goes to the
/// next queued target.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queued_targets_start_in_order_on_a_multi_thread_runtime() {
    for _ in 0..50 {
        let ctl = Arc::new(Ctl::default());
        let (started_tx, mut started) = mpsc::unbounded_channel();
        let targets = (0..16).map(|_| driven(&ctl, &started_tx)).collect();
        let (handle, mut rx) = run(targets, RunOptions::default());
        let mut running = Vec::new();
        for _ in 0..8 {
            running.push(next_started(&mut started).await);
        }
        let mut first: Vec<usize> = running.iter().map(|p| p.target).collect();
        first.sort_unstable();
        assert_eq!(first, (0..8).collect::<Vec<_>>());
        for expected in 8..16 {
            running.remove(0).finish(Some(0)).await;
            let process = next_started(&mut started).await;
            assert_eq!(process.target, expected);
            running.push(process);
        }
        for process in running {
            process.finish(Some(0)).await;
        }
        until_final(&mut rx, 16).await;
        assert_eq!(ctl.max.load(Ordering::SeqCst), 8);
        assert_eq!(handle.active(), 0);
    }
}

#[tokio::test]
async fn output_is_batched_up_to_the_byte_limit() {
    let ctl = Arc::new(Ctl::default());
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let options = RunOptions {
        batch_interval: Duration::from_secs(3600),
        batch_bytes: 4,
        ..RunOptions::default()
    };
    let (_handle, mut rx) = run(vec![driven(&ctl, &started_tx)], options);
    let mut process = next_started(&mut started).await;
    assert_eq!(next(&mut rx).await, (0, TargetEvent::Queued));
    assert_eq!(next(&mut rx).await, (0, TargetEvent::Running));
    process.stdout.write_all(b"ab").await.unwrap();
    process.stdout.write_all(b"cd").await.unwrap();
    assert_eq!(next(&mut rx).await, (0, output(b"abcd")));
    process.stdout.write_all(b"e").await.unwrap();
    process.finish(Some(0)).await;
    assert_eq!(next(&mut rx).await, (0, output(b"e")));
    assert!(matches!(
        next(&mut rx).await,
        (0, TargetEvent::Exited { code: Some(0), .. })
    ));
}

#[tokio::test(start_paused = true)]
async fn output_is_flushed_after_the_interval() {
    let ctl = Arc::new(Ctl::default());
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let (_handle, mut rx) = run(vec![driven(&ctl, &started_tx)], RunOptions::default());
    let mut process = next_started(&mut started).await;
    assert_eq!(next(&mut rx).await, (0, TargetEvent::Queued));
    assert_eq!(next(&mut rx).await, (0, TargetEvent::Running));
    let before = tokio::time::Instant::now();
    process.stdout.write_all(b"x").await.unwrap();
    // The process is still running: only the 16 ms timer can flush this.
    assert_eq!(next(&mut rx).await, (0, output(b"x")));
    assert!(before.elapsed() >= Duration::from_millis(16));
    process.finish(Some(0)).await;
    assert!(matches!(
        next(&mut rx).await,
        (0, TargetEvent::Exited { .. })
    ));
}

#[tokio::test]
async fn cancel_while_queued() {
    let ctl = Arc::new(Ctl::default());
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let options = RunOptions {
        concurrency: 1,
        ..RunOptions::default()
    };
    let (handle, mut rx) = run(
        vec![driven(&ctl, &started_tx), driven(&ctl, &started_tx)],
        options,
    );
    let first = next_started(&mut started).await;
    handle.cancel(1);
    let events = until_final(&mut rx, 1).await;
    assert_eq!(
        events.last(),
        Some(&(1, TargetEvent::Cancelled { duration: None }))
    );
    first.finish(Some(0)).await;
    let events = until_final(&mut rx, 1).await;
    assert!(matches!(
        events.last(),
        Some((0, TargetEvent::Exited { code: Some(0), .. }))
    ));
    assert_eq!(ctl.launches.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_freed_slot_skips_a_target_cancelled_in_the_queue() {
    let ctl = Arc::new(Ctl::default());
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let options = RunOptions {
        concurrency: 1,
        ..RunOptions::default()
    };
    let targets = (0..3).map(|_| driven(&ctl, &started_tx)).collect();
    let (handle, mut rx) = run(targets, options);
    let first = next_started(&mut started).await;
    assert_eq!(first.target, 0);
    handle.cancel(1);
    first.finish(Some(0)).await;
    let third = next_started(&mut started).await;
    assert_eq!(third.target, 2);
    third.finish(Some(0)).await;
    let events = until_final(&mut rx, 3).await;
    assert!(events.contains(&(1, TargetEvent::Cancelled { duration: None })));
    assert!(!events.contains(&(1, TargetEvent::Running)));
    assert_eq!(ctl.launches.load(Ordering::SeqCst), 2);
    assert_eq!(handle.active(), 0);
}

#[tokio::test]
async fn cancel_while_running_drops_the_process() {
    let ctl = Arc::new(Ctl::default());
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let (handle, mut rx) = run(
        vec![driven(&ctl, &started_tx), driven(&ctl, &started_tx)],
        RunOptions::default(),
    );
    let _first = next_started(&mut started).await;
    let second = next_started(&mut started).await;
    handle.cancel(0);
    let events = until_final(&mut rx, 1).await;
    assert!(matches!(
        events.last(),
        Some((0, TargetEvent::Cancelled { duration: Some(_) }))
    ));
    assert_eq!(ctl.live.load(Ordering::SeqCst), 1);
    // Cancelling a finished target does nothing.
    handle.cancel(0);
    second.finish(Some(0)).await;
    let events = until_final(&mut rx, 1).await;
    assert_eq!(events.last().unwrap().0, 1);
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn cancel_all_stops_queued_and_running_targets() {
    let ctl = Arc::new(Ctl::default());
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let options = RunOptions {
        concurrency: 2,
        ..RunOptions::default()
    };
    let targets = (0..3).map(|_| driven(&ctl, &started_tx)).collect();
    let (handle, mut rx) = run(targets, options);
    let _a = next_started(&mut started).await;
    let _b = next_started(&mut started).await;
    handle.cancel_all();
    let events = until_final(&mut rx, 3).await;
    let mut finals: Vec<Event> = events.into_iter().filter(|(_, e)| e.is_final()).collect();
    finals.sort_by_key(|(t, _)| *t);
    assert!(matches!(
        finals[0].1,
        TargetEvent::Cancelled { duration: Some(_) }
    ));
    assert!(matches!(
        finals[1].1,
        TargetEvent::Cancelled { duration: Some(_) }
    ));
    assert_eq!(finals[2].1, TargetEvent::Cancelled { duration: None });
    assert_eq!(ctl.live.load(Ordering::SeqCst), 0);
    assert_eq!(handle.active(), 0);
}

#[tokio::test]
async fn dropping_the_handle_cancels_everything() {
    let ctl = Arc::new(Ctl::default());
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let targets = (0..2).map(|_| driven(&ctl, &started_tx)).collect();
    let (handle, mut rx) = run(targets, RunOptions::default());
    let _a = next_started(&mut started).await;
    let _b = next_started(&mut started).await;
    drop(handle);
    let events = until_final(&mut rx, 2).await;
    assert_eq!(
        events
            .iter()
            .filter(|(_, e)| matches!(e, TargetEvent::Cancelled { .. }))
            .count(),
        2
    );
    assert_eq!(ctl.live.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn retry_runs_a_finished_target_again() {
    let host = Arc::new(FakeHost::new());
    let mut stdout = START_MARKER.to_vec();
    stdout.extend_from_slice(b"hi\n");
    host.reply_spawn(
        &["sh"],
        &stdout,
        Output {
            status: Some(3),
            ..Output::default()
        },
    );
    let (handle, mut rx) = run(
        vec![fake(&host, &["sh"], b"echo hi; exit 3", true)],
        RunOptions::default(),
    );
    let first = until_final(&mut rx, 1).await;
    handle.retry(0);
    let second = until_final(&mut rx, 1).await;
    let kinds =
        |events: &[Event]| -> Vec<&'static str> { events.iter().map(|(_, e)| e.kind()).collect() };
    assert_eq!(kinds(&first), ["queued", "running", "output", "exited"]);
    assert_eq!(kinds(&second), kinds(&first));
    assert_eq!(host.calls().len(), 2);
}

#[tokio::test]
async fn retry_of_a_running_target_does_nothing() {
    let ctl = Arc::new(Ctl::default());
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let (handle, mut rx) = run(vec![driven(&ctl, &started_tx)], RunOptions::default());
    let process = next_started(&mut started).await;
    handle.retry(0);
    handle.retry(7);
    process.finish(Some(0)).await;
    let events = until_final(&mut rx, 1).await;
    assert_eq!(events.len(), 3, "{events:?}");
    assert!(rx.try_recv().is_err());
    assert_eq!(ctl.launches.load(Ordering::SeqCst), 1);
}
