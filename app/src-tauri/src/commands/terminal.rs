use std::any::Any;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::{Sender, UnboundedReceiver};
use tokio::sync::{Semaphore, oneshot, watch};

use helix_core::{NodeId, NodeKind, ShellDialect};
use helix_pty::{LocalPty, SpawnSpec};
use helix_shell::{PtyEvent, PtyReader, PtyWriter};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Manager, State};

use crate::error::{ApiError, ApiResult};
use crate::input::InputQueue;
use crate::sessions::SessionId;
use crate::ssh;
use crate::state::AppState;
use crate::terminal_session::{Credit, PtyInput, TermSession};

const BATCH_INTERVAL: Duration = Duration::from_millis(8);
const BATCH_MAX: usize = 64 * 1024;
const EXIT_POLL: Duration = Duration::from_millis(200);
/// Output chunks buffered towards the webview. When full, the reader stops
/// reading, so flow control (e.g. the SSH window) slows the program down instead of
/// Helix's memory growing.
const OUTPUT_CHUNKS: usize = 64;
/// Lets ConPTY emit its final bytes before the console is closed.
const EXIT_GRACE: Duration = Duration::from_millis(100);

/// Opens a terminal for a local shell (`node_id: None` = the platform default shell)
/// or an SSH host. Async because an SSH connection can take seconds.
#[tauri::command]
pub async fn term_open(
    app: AppHandle,
    state: State<'_, AppState>,
    node_id: Option<NodeId>,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
    on_exit: Channel<Option<u32>>,
) -> ApiResult<SessionId> {
    state.require_unlocked()?;
    let epoch = state.sessions.epoch();
    let kind = match node_id {
        None => None,
        Some(id) => Some(state.with_vault(|vault| {
            vault
                .load_nodes()?
                .into_iter()
                .find(|n| n.id == id)
                .map(|n| n.kind)
                .ok_or_else(|| ApiError::new("not_found", "Node does not exist"))
        })?),
    };
    match (node_id, kind) {
        (_, None) => open_local(
            &app,
            &state,
            ShellDialect::platform_default(),
            cols,
            rows,
            on_data,
            on_exit,
        ),
        (_, Some(NodeKind::LocalShell { dialect })) => {
            open_local(&app, &state, dialect, cols, rows, on_data, on_exit)
        }
        (Some(id), Some(NodeKind::Ssh(_))) => {
            open_ssh(&app, &state, epoch, id, cols, rows, on_data, on_exit).await
        }
        (
            _,
            Some(NodeKind::Wsl {
                distro,
                user,
                start_dir,
            }),
        ) => {
            crate::commands::wsl::open_terminal(
                &app,
                &state,
                epoch,
                crate::commands::wsl::WslTarget::saved(distro, user, start_dir),
                cols,
                rows,
                on_data,
                on_exit,
            )
            .await
        }
        _ => Err(ApiError::new(
            "unsupported",
            "Only local shells, SSH hosts and WSL distributions can be opened in this version",
        )),
    }
}

fn open_local(
    app: &AppHandle,
    state: &AppState,
    dialect: ShellDialect,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
    on_exit: Channel<Option<u32>>,
) -> ApiResult<SessionId> {
    let (mut pty, reader) = LocalPty::spawn(&SpawnSpec::shell(dialect), cols, rows)?;
    let writer = pty
        .take_writer()
        .ok_or_else(|| ApiError::new("pty_failed", "Terminal input is unavailable"))?;
    let (credit, permits) = Credit::new();
    let id = state.sessions.insert(TermSession::Local {
        pty,
        input: InputQueue::spawn(writer),
        credit,
    });
    let (tx, rx) = tokio::sync::mpsc::channel(OUTPUT_CHUNKS);
    spawn_reader(reader, tx);
    let exit_tx = spawn_batcher(
        rx,
        permits,
        move |batch| on_data.send(InvokeResponseBody::Raw(batch)).is_ok(),
        move |code| {
            let _ = on_exit.send(code);
        },
    );
    spawn_exit_watcher(app.clone(), id, exit_tx);
    Ok(id)
}

/// An SSH host's login shell, run like any other pty channel. The lease stays with the
/// session and keeps the pooled connection alive.
#[allow(clippy::too_many_arguments)]
async fn open_ssh(
    app: &AppHandle,
    state: &AppState,
    epoch: u64,
    node_id: NodeId,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
    on_exit: Channel<Option<u32>>,
) -> ApiResult<SessionId> {
    let lease = ssh::acquire(state, node_id).await?;
    let (writer, reader) = lease.client.open_shell(cols, rows).await?;
    run_channel(
        app,
        state,
        epoch,
        Box::new(writer),
        Box::new(reader),
        Box::new(lease),
        on_data,
        on_exit,
    )
}

/// Registers a pty channel (an SSH shell, or a program in a pty on a command host) as a
/// `TermSession::Pty` and runs it with `spawn_pty_tasks`. `guard` stays alive with the
/// session (e.g. the SSH lease or the command host).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_channel(
    app: &AppHandle,
    state: &AppState,
    epoch: u64,
    writer: Box<dyn PtyWriter>,
    reader: Box<dyn PtyReader>,
    guard: Box<dyn Any + Send>,
    on_data: Channel<InvokeResponseBody>,
    on_exit: Channel<Option<u32>>,
) -> ApiResult<SessionId> {
    let (input_tx, input_rx) = tokio::sync::mpsc::unbounded_channel();
    let (closed_tx, closed_rx) = watch::channel(());
    let (credit, permits) = Credit::new();
    let session = TermSession::Pty {
        input: input_tx,
        _closed: closed_tx,
        _guard: guard,
        credit,
    };
    // Opening took a while: the vault may have locked, or the page reloaded (and nobody
    // knows this session any more). Then the pty is closed instead of kept.
    let inserted = if state.is_unlocked() {
        state.sessions.insert_if_current(epoch, session).ok()
    } else {
        None
    };
    let Some(id) = inserted else {
        // Dropping the writer closes the pty (kills the local child or closes the channel).
        drop(writer);
        return Err(if state.is_unlocked() {
            ApiError::new("cancelled", "The terminal was closed while connecting")
        } else {
            ApiError::new("vault_locked", "The vault is locked")
        });
    };
    let app = app.clone();
    spawn_pty_tasks(
        writer,
        reader,
        input_rx,
        closed_rx,
        permits,
        move |batch| on_data.send(InvokeResponseBody::Raw(batch)).is_ok(),
        move |code| {
            let _ = on_exit.send(code);
        },
        move || app.state::<AppState>().sessions.remove(id).is_some(),
    );
    Ok(id)
}

/// The Tauri-free core of a pty-channel session. One task owns the writer and sends
/// `input` to it in order; one reads the output, batches it into `on_data` (which returns
/// false once nobody listens) and, when the program ends, calls `unregister` and reports
/// the exit to `on_exit` after the last output, but only if the session was still
/// registered.
///
/// `closed` fires when the session is dropped (a user close, a lock or a reload): both
/// tasks then stop, also in the middle of a write the other side does not take (flow
/// control), the writer is closed and no exit is reported.
#[allow(clippy::too_many_arguments)]
fn spawn_pty_tasks(
    writer: Box<dyn PtyWriter>,
    mut reader: Box<dyn PtyReader>,
    mut input: UnboundedReceiver<PtyInput>,
    closed: watch::Receiver<()>,
    credit: Arc<Semaphore>,
    on_data: impl FnMut(Vec<u8>) -> bool + Send + 'static,
    on_exit: impl FnOnce(Option<u32>) + Send + 'static,
    unregister: impl FnOnce() -> bool + Send + 'static,
) {
    let mut writer_closed = closed.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            let msg = tokio::select! {
                msg = input.recv() => msg,
                _ = writer_closed.changed() => None,
            };
            let Some(msg) = msg else { break };
            let sent = tokio::select! {
                sent = async {
                    match msg {
                        PtyInput::Data(data) => writer.write(&data).await,
                        PtyInput::Resize(cols, rows) => writer.resize(cols, rows).await,
                    }
                } => sent,
                _ = writer_closed.changed() => break,
            };
            if sent.is_err() {
                break;
            }
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), writer.close()).await;
    });

    let (out_tx, out_rx) = tokio::sync::mpsc::channel(OUTPUT_CHUNKS);
    let exit_tx = spawn_batcher(out_rx, credit, on_data, on_exit);
    let mut closed = closed;
    tauri::async_runtime::spawn(async move {
        loop {
            let event = tokio::select! {
                event = reader.next() => event,
                // Closed by the user: no exit to report.
                _ = closed.changed() => break,
            };
            let code = match event {
                Some(PtyEvent::Data(bytes)) => {
                    let sent = tokio::select! {
                        sent = out_tx.send(bytes) => sent.is_ok(),
                        _ = closed.changed() => break,
                    };
                    if sent {
                        continue;
                    }
                    // The webview stopped listening: end the session like an exit.
                    None
                }
                Some(PtyEvent::Exit(code)) => code,
                None => None,
            };
            // Lets the batcher flush the remaining output before the exit.
            drop(out_tx);
            // Still registered: the program ended. A user close has already removed
            // it, and then no exit is reported.
            if unregister() {
                let _ = exit_tx.send(code);
            }
            break;
        }
    });
}

// Deliberately a plain sync command (not `async`): sync commands run in invocation order on
// the main thread, whereas each async command becomes its own task and two quick keystrokes
// could be enqueued out of order. The body is only a brief lock plus a non-blocking send.
#[tauri::command]
pub fn term_input(
    state: State<'_, AppState>,
    session_id: SessionId,
    data: String,
) -> ApiResult<()> {
    // Sessions keep running while locked, but nobody may type into them.
    state.require_unlocked()?;
    // No touch: xterm answers the server's queries through here, which is not user activity.
    // Only enqueues: a writer thread (local) or task (pty channel) does the blocking write.
    state.sessions.with(session_id, |s| {
        let queued = match s {
            TermSession::Local { input, .. } => input.enqueue(data.into_bytes()),
            TermSession::Pty { input, .. } => input.send(PtyInput::Data(data.into_bytes())).is_ok(),
        };
        if queued {
            Ok(())
        } else {
            Err(ApiError::new("pty_failed", "Terminal input has closed"))
        }
    })
}

#[tauri::command(async)]
pub fn term_resize(
    state: State<'_, AppState>,
    session_id: SessionId,
    cols: u16,
    rows: u16,
) -> ApiResult<()> {
    state.require_unlocked()?;
    state.sessions.with(session_id, |s| match s {
        TermSession::Local { pty, .. } => Ok(pty.resize(cols, rows)?),
        TermSession::Pty { input, .. } => input
            .send(PtyInput::Resize(cols, rows))
            .map_err(|_| ApiError::new("pty_failed", "Terminal has closed")),
    })
}

/// The webview handled one output batch. Allowed while locked: sessions keep running.
#[tauri::command]
pub fn term_ack(state: State<'_, AppState>, session_id: SessionId) {
    // A session that is gone needs no credit.
    let _ = state.sessions.with(session_id, |s| {
        match s {
            TermSession::Local { credit, .. } | TermSession::Pty { credit, .. } => credit.ack(),
        }
        Ok(())
    });
}

#[tauri::command(async)]
pub fn term_close(state: State<'_, AppState>, session_id: SessionId) {
    // Dropping the session kills the local process (or closes the pty channel) and the
    // input queue; an in-progress write is not waited on.
    state.sessions.remove(session_id);
}

/// Reads a local pty on its own thread (the reads block) and forwards the chunks.
fn spawn_reader(mut reader: Box<dyn Read + Send>, tx: Sender<Vec<u8>>) {
    std::thread::spawn(move || {
        let mut buf = vec![0u8; BATCH_MAX];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
}

/// Batches output chunks from `rx` onto `on_data`, which returns false once nobody
/// listens. Each batch takes a permit from `credit` (given back by `term_ack`), so a slow
/// webview stops the reader instead of piling output up. The returned sender is the "done"
/// signal: once every sender of `rx` is gone and the last batch is flushed, the exit code
/// (if one is sent) goes to `on_exit`. Dropping it without sending means the session was
/// closed by the user, so no exit message is emitted.
fn spawn_batcher(
    mut rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    credit: Arc<Semaphore>,
    mut on_data: impl FnMut(Vec<u8>) -> bool + Send + 'static,
    on_exit: impl FnOnce(Option<u32>) + Send + 'static,
) -> oneshot::Sender<Option<u32>> {
    let (exit_tx, exit_rx) = oneshot::channel();
    tauri::async_runtime::spawn(async move {
        while let Some(mut batch) = rx.recv().await {
            // An error means the session is gone: flush the rest without waiting.
            if let Ok(permit) = credit.acquire().await {
                permit.forget();
            }
            let deadline = tokio::time::Instant::now() + BATCH_INTERVAL;
            while batch.len() < BATCH_MAX {
                match tokio::time::timeout_at(deadline, rx.recv()).await {
                    Ok(Some(more)) => batch.extend_from_slice(&more),
                    _ => break,
                }
            }
            if !on_data(batch) {
                // Dropping `rx` tells the reader nobody is listening.
                return;
            }
        }
        if let Ok(code) = exit_rx.await {
            on_exit(code);
        }
    });
    exit_tx
}

#[derive(Debug, PartialEq, Eq)]
enum WatchAction {
    Continue,
    /// Child ended (or the session failed): report this exit code, `None` if unknown.
    Exited(Option<u32>),
    /// Session was closed by the user; stop quietly.
    Stop,
}

fn classify_poll(poll: ApiResult<Option<u32>>) -> WatchAction {
    match poll {
        Ok(None) => WatchAction::Continue,
        Ok(Some(code)) => WatchAction::Exited(Some(code)),
        Err(e) if e.code == "not_found" => WatchAction::Stop,
        Err(_) => WatchAction::Exited(None),
    }
}

/// ConPTY keeps the output pipe open after the child exits, so exit is detected by polling.
fn spawn_exit_watcher(app: AppHandle, id: SessionId, exit_tx: oneshot::Sender<Option<u32>>) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(EXIT_POLL);
            let state = app.state::<AppState>();
            let poll = state.sessions.with(id, |s| match s {
                TermSession::Local { pty, .. } => Ok(pty.try_wait()?),
                TermSession::Pty { .. } => Ok(None),
            });
            match classify_poll(poll) {
                WatchAction::Continue => {}
                WatchAction::Stop => break, // dropping exit_tx suppresses on_exit
                WatchAction::Exited(code) => {
                    std::thread::sleep(EXIT_GRACE);
                    // Dropping the PTY closes the console, ending the reader; the
                    // batcher then flushes remaining output before sending the exit.
                    state.sessions.remove(id);
                    let _ = exit_tx.send(code);
                    break;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_poll_cases() {
        assert_eq!(classify_poll(Ok(None)), WatchAction::Continue);
        assert_eq!(classify_poll(Ok(Some(3))), WatchAction::Exited(Some(3)));
        assert_eq!(
            classify_poll(Err(ApiError::new("not_found", "gone"))),
            WatchAction::Stop
        );
        assert_eq!(
            classify_poll(Err(ApiError::new("io", "boom"))),
            WatchAction::Exited(None)
        );
    }
}

/// The pty-channel lifecycle (`spawn_pty_tasks`) with a fake pty, no Tauri app.
#[cfg(test)]
mod pty_tasks_tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Instant;
    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

    const WAIT: Duration = Duration::from_secs(5);

    #[derive(Default)]
    struct WriterLog {
        written: Mutex<Vec<u8>>,
        resizes: Mutex<Vec<(u16, u16)>>,
        writes_started: AtomicUsize,
        closes: AtomicUsize,
    }

    /// Records everything; with `stuck`, a write never completes (no flow-control window).
    struct FakeWriter {
        log: Arc<WriterLog>,
        stuck: bool,
    }

    #[async_trait::async_trait]
    impl PtyWriter for FakeWriter {
        async fn write(&self, data: &[u8]) -> helix_shell::Result<()> {
            self.log.writes_started.fetch_add(1, Ordering::SeqCst);
            if self.stuck {
                std::future::pending::<()>().await;
            }
            self.log.written.lock().unwrap().extend_from_slice(data);
            Ok(())
        }
        async fn resize(&self, cols: u16, rows: u16) -> helix_shell::Result<()> {
            self.log.resizes.lock().unwrap().push((cols, rows));
            Ok(())
        }
        async fn close(&self) -> helix_shell::Result<()> {
            self.log.closes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    /// Plays the events the test sends; ends when the test drops the sender.
    struct FakeReader {
        events: tokio::sync::mpsc::UnboundedReceiver<PtyEvent>,
        dropped: Arc<AtomicBool>,
    }

    #[async_trait::async_trait]
    impl PtyReader for FakeReader {
        async fn next(&mut self) -> Option<PtyEvent> {
            self.events.recv().await
        }
    }

    impl Drop for FakeReader {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Seen {
        Data(Vec<u8>),
        Exit(Option<u32>),
    }

    struct Harness {
        log: Arc<WriterLog>,
        reader_dropped: Arc<AtomicBool>,
        events: UnboundedSender<PtyEvent>,
        /// What the session holds: dropping both is what a user close does.
        input: Option<UnboundedSender<PtyInput>>,
        closed: Option<watch::Sender<()>>,
        credit: Option<Credit>,
        /// Whether the session is still registered (what `unregister` removes).
        registered: Arc<AtomicBool>,
        seen: std::sync::mpsc::Receiver<Seen>,
    }

    impl Harness {
        fn start(stuck: bool) -> Self {
            let log = Arc::new(WriterLog::default());
            let reader_dropped = Arc::new(AtomicBool::new(false));
            let (events, events_rx) = unbounded_channel();
            let (input, input_rx) = unbounded_channel();
            let (closed, closed_rx) = watch::channel(());
            let registered = Arc::new(AtomicBool::new(true));
            let (seen_tx, seen) = std::sync::mpsc::channel();
            let exit_tx = seen_tx.clone();
            let (credit, permits) = Credit::new();
            let reg = registered.clone();
            spawn_pty_tasks(
                Box::new(FakeWriter {
                    log: log.clone(),
                    stuck,
                }),
                Box::new(FakeReader {
                    events: events_rx,
                    dropped: reader_dropped.clone(),
                }),
                input_rx,
                closed_rx,
                permits,
                move |batch| seen_tx.send(Seen::Data(batch)).is_ok(),
                move |code| {
                    let _ = exit_tx.send(Seen::Exit(code));
                },
                move || reg.swap(false, Ordering::SeqCst),
            );
            Self {
                log,
                reader_dropped,
                events,
                input: Some(input),
                closed: Some(closed),
                credit: Some(credit),
                registered,
                seen,
            }
        }

        /// A user close: the session leaves the registry and is dropped.
        fn close_session(&mut self) {
            self.registered.store(false, Ordering::SeqCst);
            self.input = None;
            self.closed = None;
            self.credit = None;
        }

        /// Everything delivered until the exit (or until nothing came for a while).
        fn collect(&self, quiet: Duration) -> Vec<Seen> {
            let mut out = Vec::new();
            while let Ok(s) = self.seen.recv_timeout(quiet) {
                let exit = matches!(s, Seen::Exit(_));
                out.push(s);
                if exit {
                    break;
                }
            }
            out
        }
    }

    fn eventually(what: &str, check: impl Fn() -> bool) {
        let deadline = Instant::now() + WAIT;
        while !check() {
            assert!(Instant::now() < deadline, "timed out waiting for: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn data_of(seen: &[Seen]) -> Vec<u8> {
        seen.iter()
            .filter_map(|s| match s {
                Seen::Data(d) => Some(d.clone()),
                Seen::Exit(_) => None,
            })
            .flatten()
            .collect()
    }

    #[test]
    fn output_waits_for_the_webview_and_flushes_once_the_session_is_gone() {
        let (credit, permits) = Credit::new();
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let (seen_tx, seen) = std::sync::mpsc::channel();
        let _exit = spawn_batcher(
            rx,
            permits,
            move |batch| seen_tx.send(batch.len()).is_ok(),
            |_| {},
        );
        // Full batches, so each chunk is delivered on its own.
        let reader = std::thread::spawn(move || {
            for _ in 0..10 {
                tx.blocking_send(vec![0; BATCH_MAX]).unwrap();
            }
        });
        // Exactly `n` more batches arrive, however slow the machine is.
        let delivers = |n: usize| {
            for i in 0..n {
                assert!(seen.recv_timeout(WAIT).is_ok(), "batch {i} of {n}");
            }
            assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
        };
        delivers(4); // nothing acknowledged
        assert!(!reader.is_finished(), "the reader is held back");
        credit.ack();
        delivers(1);
        drop(credit);
        delivers(5);
        reader.join().unwrap();
    }

    #[test]
    fn output_is_delivered_before_the_exit() {
        let h = Harness::start(false);
        h.events.send(PtyEvent::Data(b"hello ".to_vec())).unwrap();
        h.events.send(PtyEvent::Data(b"world".to_vec())).unwrap();
        h.events.send(PtyEvent::Exit(Some(3))).unwrap();
        let seen = h.collect(WAIT);
        assert_eq!(seen.last(), Some(&Seen::Exit(Some(3))));
        assert_eq!(data_of(&seen), b"hello world");
        assert!(!h.registered.load(Ordering::SeqCst), "session was removed");
    }

    #[test]
    fn exit_is_reported_when_the_reader_ends_while_registered() {
        let mut h = Harness::start(false);
        h.events.send(PtyEvent::Data(b"x".to_vec())).unwrap();
        // The reader ends without an exit status (e.g. the channel vanished).
        h.events = unbounded_channel().0;
        let seen = h.collect(WAIT);
        assert_eq!(seen, vec![Seen::Data(b"x".to_vec()), Seen::Exit(None)]);
    }

    #[test]
    fn no_exit_after_a_user_close() {
        let mut h = Harness::start(false);
        h.events.send(PtyEvent::Data(b"a".to_vec())).unwrap();
        eventually("output", || {
            !h.collect(Duration::from_millis(50)).is_empty()
        });
        h.close_session();
        let _ = h.events.send(PtyEvent::Exit(Some(0)));
        eventually("reader stopped", || h.reader_dropped.load(Ordering::SeqCst));
        let seen = h.collect(Duration::from_millis(200));
        assert!(!seen.contains(&Seen::Exit(Some(0))), "{seen:?}");
        assert!(!seen.iter().any(|s| matches!(s, Seen::Exit(_))), "{seen:?}");
    }

    #[test]
    fn no_exit_when_already_unregistered() {
        let h = Harness::start(false);
        // Removed from the registry (e.g. by a lock) but its tasks still see the end.
        h.registered.store(false, Ordering::SeqCst);
        h.events.send(PtyEvent::Exit(Some(0))).unwrap();
        eventually("reader stopped", || h.reader_dropped.load(Ordering::SeqCst));
        let seen = h.collect(Duration::from_millis(200));
        assert!(!seen.iter().any(|s| matches!(s, Seen::Exit(_))), "{seen:?}");
    }

    #[test]
    fn input_and_resizes_reach_the_writer_in_order() {
        let h = Harness::start(false);
        let input = h.input.as_ref().unwrap();
        input.send(PtyInput::Data(b"ls".to_vec())).unwrap();
        input.send(PtyInput::Resize(100, 30)).unwrap();
        input.send(PtyInput::Data(b"\r".to_vec())).unwrap();
        eventually("writes", || {
            h.log.written.lock().unwrap().as_slice() == b"ls\r"
        });
        assert_eq!(*h.log.resizes.lock().unwrap(), vec![(100, 30)]);
        assert_eq!(h.log.closes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_user_close_stops_a_stuck_write_and_closes_once() {
        let mut h = Harness::start(true);
        h.input
            .as_ref()
            .unwrap()
            .send(PtyInput::Data(b"big".to_vec()))
            .unwrap();
        eventually("write started", || {
            h.log.writes_started.load(Ordering::SeqCst) == 1
        });
        h.close_session();
        eventually("writer closed", || h.log.closes.load(Ordering::SeqCst) == 1);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(h.log.closes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn dropping_the_session_stops_both_tasks() {
        let mut h = Harness::start(false);
        // Neither task has anything to do: the reader waits for output, the writer for input.
        std::thread::sleep(Duration::from_millis(50));
        assert!(!h.reader_dropped.load(Ordering::SeqCst));
        assert_eq!(h.log.closes.load(Ordering::SeqCst), 0);
        h.close_session();
        eventually("reader stopped", || h.reader_dropped.load(Ordering::SeqCst));
        eventually("writer closed", || h.log.closes.load(Ordering::SeqCst) == 1);
        assert!(
            !h.collect(Duration::from_millis(100))
                .iter()
                .any(|s| matches!(s, Seen::Exit(_)))
        );
    }
}
