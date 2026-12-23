use std::io::{Read, Write};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use helix_pty::{LocalPty, SpawnSpec};
use tokio::sync::{mpsc, oneshot};

use crate::{
    Command, CommandHost, Output, Process, PtyChannel, PtyEvent, PtyReader, PtyWriter, Result,
    ShellError,
};

/// How often the exit watcher polls the child (the ConPTY reader may never hit EOF).
const EXIT_POLL: Duration = Duration::from_millis(100);
/// After the child exited, output that stays quiet this long is considered drained.
const DRAIN_QUIET: Duration = Duration::from_millis(50);
const READ_CHUNK: usize = 8 * 1024;

type SharedPty = Arc<Mutex<PtySlot>>;

/// Holds the pty; `None` once closed. Dropping a `LocalPty` kills the child and tears
/// the pty down, waiting for that at most `helix_pty::TEARDOWN_WAIT`.
struct PtySlot(Option<LocalPty>);

/// portable-pty's PATH search matches the bare name first, so `docker` finds the
/// extensionless shell script beside `docker.exe` (os error 193). Resolve a bare
/// program name to `<name>.exe` / `<name>.com` on `path` ourselves; anything with a
/// separator or an extension, or not found, is returned unchanged.
#[cfg_attr(not(windows), allow(dead_code))]
fn resolve_windows_program(program: &str, path: Option<&std::ffi::OsStr>) -> String {
    let has_sep = program.contains(['/', '\\']);
    if has_sep || std::path::Path::new(program).extension().is_some() {
        return program.to_string();
    }
    let Some(path) = path else {
        return program.to_string();
    };
    for dir in std::env::split_paths(path) {
        for ext in ["exe", "com"] {
            let candidate = dir.join(format!("{program}.{ext}"));
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }
    program.to_string()
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn closed() -> ShellError {
    ShellError::Transport("pty closed".into())
}

fn spawn_error(program: &str, e: std::io::Error) -> ShellError {
    if e.kind() == std::io::ErrorKind::NotFound {
        ShellError::NotFound(program.to_string())
    } else {
        ShellError::Io(e)
    }
}

/// The stdout of a spawned command; keeps the process tree guard alive with it.
struct TreeStdout {
    inner: tokio::process::ChildStdout,
    _tree: Arc<tree::TreeGuard>,
}

impl tokio::io::AsyncRead for TreeStdout {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

/// Stops a spawned command together with the processes it started. Killing only the
/// child leaves its children running (`cmd.exe` → `ping`, `sh` → `sleep`).
#[cfg(windows)]
mod tree {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    /// A job object with "kill on close" that holds the child (and so everything it
    /// starts). Closing it, when the guard drops, stops them all.
    pub(super) struct TreeGuard(Option<HANDLE>);

    // SAFETY: the job handle is only closed, once, in `drop`.
    unsafe impl Send for TreeGuard {}
    unsafe impl Sync for TreeGuard {}

    impl TreeGuard {
        /// Best effort: without a job (it could not be made) only the child is killed.
        pub(super) fn attach(child: &tokio::process::Child) -> Self {
            let Some(process) = child.raw_handle() else {
                return Self(None);
            };
            // SAFETY: plain Win32 calls on a fresh job and the child's live handle; the
            // job is closed again on every failure.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return Self(None);
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let set = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if set == 0 || AssignProcessToJobObject(job, process as HANDLE) == 0 {
                    CloseHandle(job);
                    return Self(None);
                }
                Self(Some(job))
            }
        }

        /// The child ended; on Windows the job still stops what it left running.
        pub(super) fn exited(&self) {}
    }

    impl Drop for TreeGuard {
        fn drop(&mut self) {
            if let Some(job) = self.0.take() {
                // SAFETY: the handle came from CreateJobObjectW and is closed only here.
                unsafe {
                    CloseHandle(job);
                }
            }
        }
    }
}

#[cfg(unix)]
mod tree {
    use std::sync::atomic::{AtomicBool, Ordering};

    /// The child leads its own process group (`process_group(0)`). Dropped before the
    /// child was reaped, the group gets `SIGKILL`. Not after: the group id could belong
    /// to another group by then.
    pub(super) struct TreeGuard {
        pgid: Option<i32>,
        exited: AtomicBool,
    }

    impl TreeGuard {
        pub(super) fn attach(child: &tokio::process::Child) -> Self {
            Self {
                pgid: child.id().and_then(|id| i32::try_from(id).ok()),
                exited: AtomicBool::new(false),
            }
        }

        /// The child was reaped: never signal its group id again.
        pub(super) fn exited(&self) {
            self.exited.store(true, Ordering::SeqCst);
        }
    }

    impl Drop for TreeGuard {
        fn drop(&mut self) {
            if let Some(pgid) = self.pgid
                && pgid > 0
                && !self.exited.load(Ordering::SeqCst)
            {
                // SAFETY: a plain kill(2) on the child's own process group.
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }
    }
}

/// Runs programs on this computer. `env` is added to the environment of every `exec`
/// and `spawn` (not `open_pty`).
#[derive(Debug, Clone, Default)]
pub struct LocalHost {
    env: Vec<(String, String)>,
}

impl LocalHost {
    /// A host whose `exec` and `spawn` add `vars` to the child's environment.
    pub fn with_env<I, K, V>(vars: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        Self {
            env: vars
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        }
    }

    /// Run `cmd.argv` directly (no intermediate shell), killing it on timeout.
    pub async fn exec(&self, cmd: &Command) -> Result<Output> {
        let Some((program, args)) = cmd.argv.split_first() else {
            return Err(ShellError::Transport("empty command".into()));
        };
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let child = command.spawn().map_err(|e| spawn_error(program, e))?;
        match tokio::time::timeout(cmd.timeout, child.wait_with_output()).await {
            Err(_) => Err(ShellError::Timeout(cmd.timeout)),
            Ok(Err(e)) => Err(ShellError::Io(e)),
            Ok(Ok(out)) => Ok(Output {
                status: out.status.code(),
                stdout: out.stdout,
                stderr: out.stderr,
            }),
        }
    }

    /// Run `argv` directly (no intermediate shell) with piped stdio; see `CommandHost::spawn`.
    ///
    /// Dropping the `Process` before the command ended stops it and everything it
    /// started: on Windows the child runs in a job object that is closed (which also
    /// stops what it left running after it ended), on Unix in its own process group
    /// that gets `SIGKILL`.
    pub async fn spawn(&self, argv: &[String]) -> Result<Process> {
        self.spawn_with(argv, false).await
    }

    /// `spawn`, but on Windows `argv[1..]` go on the command line as they are, separated
    /// by spaces, without the quoting Rust adds (`cmd.exe /C` has rules of its own).
    /// Elsewhere the same as `spawn`.
    pub async fn spawn_raw(&self, argv: &[String]) -> Result<Process> {
        self.spawn_with(argv, true).await
    }

    async fn spawn_with(&self, argv: &[String], raw: bool) -> Result<Process> {
        let Some((program, args)) = argv.split_first() else {
            return Err(ShellError::Transport("empty command".into()));
        };
        let mut command = tokio::process::Command::new(program);
        if raw && cfg!(windows) {
            #[cfg(windows)]
            for arg in args {
                command.raw_arg(arg);
            }
        } else {
            command.args(args);
        }
        #[cfg(unix)]
        command.process_group(0);
        command
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = command.spawn().map_err(|e| spawn_error(program, e))?;
        let tree = Arc::new(tree::TreeGuard::attach(&child));
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        // Read stderr alongside, so a chatty command never blocks on a full stderr pipe.
        let (stderr_tx, mut stderr_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let stderr_task = tokio::spawn(async move {
            let mut buf = vec![0u8; READ_CHUNK];
            loop {
                match tokio::io::AsyncReadExt::read(&mut stderr, &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if stderr_tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let done_tree = tree.clone();
        let done = async move {
            let status = child.wait().await?;
            done_tree.exited();
            // Up to its end, or until a process left running in the background that
            // holds it open stays quiet.
            let mut stderr = Vec::new();
            while let Ok(Some(chunk)) =
                tokio::time::timeout(crate::EXIT_DRAIN_IDLE, stderr_rx.recv()).await
            {
                stderr.extend(chunk);
            }
            stderr_task.abort();
            Ok(Output {
                status: status.code(),
                stdout: Vec::new(),
                stderr,
            })
        };
        Ok(Process {
            stdin: Some(Box::new(stdin)),
            stdout: Box::new(TreeStdout {
                inner: stdout,
                _tree: tree,
            }),
            done: Box::pin(done),
        })
    }

    /// Spawn `argv` directly (no intermediate shell) in a local pty.
    ///
    /// Dropping both halves of the channel (or calling `close`) kills the child.
    pub async fn open_pty(&self, argv: &[String], cols: u16, rows: u16) -> Result<PtyChannel> {
        let Some((program, args)) = argv.split_first() else {
            return Err(ShellError::Transport("empty command".into()));
        };
        #[cfg(windows)]
        let program = &resolve_windows_program(program, std::env::var_os("PATH").as_deref());
        let spec = SpawnSpec {
            program: program.clone(),
            args: args.to_vec(),
            cwd: None,
            env: vec![],
        };
        let (mut pty, output) =
            LocalPty::spawn(&spec, cols, rows).map_err(|e| ShellError::Transport(e.to_string()))?;
        let input = pty
            .take_writer()
            .ok_or_else(|| ShellError::Transport("pty writer unavailable".into()))?;
        let pty: SharedPty = Arc::new(Mutex::new(PtySlot(Some(pty))));

        let (input_tx, input_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || write_loop(input, input_rx));

        let (data_tx, data_rx) = mpsc::channel::<Vec<u8>>(64);
        std::thread::spawn(move || read_loop(output, data_tx));

        let (exit_tx, exit_rx) = oneshot::channel();
        tokio::spawn(watch_exit(Arc::downgrade(&pty), exit_tx));

        Ok(PtyChannel {
            writer: Box::new(LocalPtyWriter {
                input: Mutex::new(Some(input_tx)),
                pty: Arc::clone(&pty),
            }),
            reader: Box::new(LocalPtyReader {
                data: data_rx,
                data_closed: false,
                exit_rx,
                exit: None,
                done: false,
                _pty: pty,
            }),
        })
    }
}

#[async_trait::async_trait]
impl CommandHost for LocalHost {
    async fn exec(&self, cmd: &Command) -> Result<Output> {
        LocalHost::exec(self, cmd).await
    }

    async fn open_pty(&self, argv: &[String], cols: u16, rows: u16) -> Result<PtyChannel> {
        LocalHost::open_pty(self, argv, cols, rows).await
    }

    async fn spawn(&self, argv: &[String]) -> Result<Process> {
        LocalHost::spawn(self, argv).await
    }
}

/// Blocking writes on a dedicated thread; ends when the queue's sender is dropped.
fn write_loop(mut input: Box<dyn Write + Send>, queue: std::sync::mpsc::Receiver<Vec<u8>>) {
    while let Ok(data) = queue.recv() {
        if input.write_all(&data).and_then(|()| input.flush()).is_err() {
            break;
        }
    }
}

/// Blocking reads on a dedicated thread; ends on EOF/error (the pty was dropped) or
/// when the receiving half is gone.
fn read_loop(mut output: Box<dyn Read + Send>, data: mpsc::Sender<Vec<u8>>) {
    let mut buf = vec![0u8; READ_CHUNK];
    loop {
        match output.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if data.blocking_send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        }
    }
}

/// Polls the child until it exits; stops early once the pty is closed or dropped
/// (then `exit` is dropped and the reader reports `Exit(None)`).
async fn watch_exit(pty: Weak<Mutex<PtySlot>>, exit: oneshot::Sender<Option<u32>>) {
    loop {
        tokio::time::sleep(EXIT_POLL).await;
        if exit.is_closed() {
            return;
        }
        let Some(pty) = pty.upgrade() else { return };
        let status = match lock(&pty).0.as_mut() {
            None => return,
            Some(p) => p.try_wait(),
        };
        match status {
            Ok(None) => {}
            Ok(Some(code)) => {
                let _ = exit.send(Some(code));
                return;
            }
            Err(_) => {
                let _ = exit.send(None);
                return;
            }
        }
    }
}

struct LocalPtyWriter {
    /// `None` after `close`.
    input: Mutex<Option<std::sync::mpsc::Sender<Vec<u8>>>>,
    pty: SharedPty,
}

#[async_trait::async_trait]
impl PtyWriter for LocalPtyWriter {
    async fn write(&self, data: &[u8]) -> Result<()> {
        match lock(&self.input).as_ref() {
            Some(tx) => tx.send(data.to_vec()).map_err(|_| closed()),
            None => Err(closed()),
        }
    }

    async fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        match lock(&self.pty).0.as_ref() {
            Some(p) => p
                .resize(cols, rows)
                .map_err(|e| ShellError::Transport(e.to_string())),
            None => Err(closed()),
        }
    }

    async fn close(&self) -> Result<()> {
        lock(&self.input).take();
        let pty = lock(&self.pty).0.take();
        // Dropping the pty kills the child; the teardown waits at most TEARDOWN_WAIT.
        drop(pty);
        Ok(())
    }
}

struct LocalPtyReader {
    data: mpsc::Receiver<Vec<u8>>,
    data_closed: bool,
    exit_rx: oneshot::Receiver<Option<u32>>,
    /// Set once the watcher reported (or gave up); `exit_rx` is not polled after that.
    exit: Option<Option<u32>>,
    done: bool,
    /// Keeps the child alive while the reader is in use.
    _pty: SharedPty,
}

#[async_trait::async_trait]
impl PtyReader for LocalPtyReader {
    async fn next(&mut self) -> Option<PtyEvent> {
        loop {
            if self.done {
                return None;
            }
            if let Some(code) = self.exit {
                if !self.data_closed {
                    // Heuristic: the ConPTY reader may never hit EOF, so after the exit
                    // output that stays quiet for DRAIN_QUIET counts as drained. Output
                    // arriving later than that is dropped.
                    match tokio::time::timeout(DRAIN_QUIET, self.data.recv()).await {
                        Ok(Some(d)) => return Some(PtyEvent::Data(d)),
                        Ok(None) => self.data_closed = true,
                        Err(_) => {}
                    }
                }
                self.done = true;
                return Some(PtyEvent::Exit(code));
            }
            tokio::select! {
                d = self.data.recv(), if !self.data_closed => match d {
                    Some(d) => return Some(PtyEvent::Data(d)),
                    None => self.data_closed = true,
                },
                code = &mut self.exit_rx => self.exit = Some(code.unwrap_or(None)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn sh(script: &str) -> Vec<String> {
        if cfg!(windows) {
            vec!["cmd".into(), "/C".into(), script.into()]
        } else {
            vec!["sh".into(), "-c".into(), script.into()]
        }
    }

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn echo_stdin() -> Vec<String> {
        if cfg!(windows) {
            // findstr prints every input line that matches "^" (all of them).
            vec!["findstr".into(), "^".into()]
        } else {
            vec!["cat".into()]
        }
    }

    #[tokio::test]
    async fn spawn_streams_stdin_to_stdout() {
        let mut p = LocalHost::default().spawn(&echo_stdin()).await.unwrap();
        let mut stdin = p.stdin.take().unwrap();
        stdin.write_all(b"one\ntwo\n").await.unwrap();
        drop(stdin);
        let mut out = Vec::new();
        p.stdout.read_to_end(&mut out).await.unwrap();
        let text = String::from_utf8_lossy(&out).replace('\r', "");
        assert_eq!(text, "one\ntwo\n");
        let done = p.done.await.unwrap();
        assert_eq!(done.status, Some(0));
        assert!(done.stdout.is_empty());
    }

    #[tokio::test]
    async fn spawn_reports_stderr_and_status() {
        let argv: Vec<String> = if cfg!(windows) {
            vec![
                "cmd".into(),
                "/C".into(),
                "echo oops 1>&2 & exit /b 3".into(),
            ]
        } else {
            vec!["sh".into(), "-c".into(), "echo oops >&2; exit 3".into()]
        };
        let mut p = LocalHost::default().spawn(&argv).await.unwrap();
        drop(p.stdin.take());
        let mut out = Vec::new();
        p.stdout.read_to_end(&mut out).await.unwrap();
        let done = p.done.await.unwrap();
        assert_eq!(done.status, Some(3));
        assert!(String::from_utf8_lossy(&done.stderr).contains("oops"));
    }

    /// Reads stdout until a full line has come.
    async fn first_line(p: &mut Process) -> String {
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        while !line.ends_with(b"\n") {
            let n = p.stdout.read(&mut byte).await.unwrap();
            assert!(n > 0, "stdout ended before a line: {line:?}");
            line.push(byte[0]);
        }
        String::from_utf8_lossy(&line).trim().to_string()
    }

    /// Whether the process `pid` still runs.
    fn alive(pid: u32) -> bool {
        if cfg!(windows) {
            let out = std::process::Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
        } else {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .status()
                .unwrap()
                .success()
        }
    }

    #[tokio::test]
    async fn dropping_a_spawned_process_stops_its_children_too() {
        // The command starts a child that prints its pid and waits 30 s.
        let argv: Vec<String> = if cfg!(windows) {
            vec![
                "cmd.exe".into(),
                "/C".into(),
                "powershell.exe -NoProfile -NonInteractive -Command $PID; Start-Sleep 30".into(),
            ]
        } else {
            vec!["sh".into(), "-c".into(), "sleep 30 & echo $!; wait".into()]
        };
        let mut p = LocalHost::default().spawn(&argv).await.unwrap();
        let pid: u32 = first_line(&mut p).await.parse().unwrap();
        assert!(alive(pid));
        drop(p);
        let deadline = Instant::now() + Duration::from_secs(10);
        while alive(pid) {
            assert!(Instant::now() < deadline, "child {pid} still runs");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn spawn_raw_keeps_the_command_line_as_it_is() {
        // With `spawn`, Rust would quote the last argument and escape its quotes.
        let argv: Vec<String> = ["cmd.exe", "/D", "/C", "echo \"a & b\""]
            .map(String::from)
            .to_vec();
        let mut p = LocalHost::default().spawn_raw(&argv).await.unwrap();
        drop(p.stdin.take());
        let mut out = Vec::new();
        p.stdout.read_to_end(&mut out).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&out).trim(), "\"a & b\"");
        assert_eq!(p.done.await.unwrap().status, Some(0));
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn spawn_raw_is_spawn_elsewhere() {
        let argv: Vec<String> = ["sh", "-c", "echo 'a b'"].map(String::from).to_vec();
        let mut p = LocalHost::default().spawn_raw(&argv).await.unwrap();
        let mut out = Vec::new();
        p.stdout.read_to_end(&mut out).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&out), "a b\n");
    }

    #[tokio::test]
    async fn spawn_unknown_program_is_not_found() {
        let err = LocalHost::default()
            .spawn(&["helix-no-such-program-xyz".to_string()])
            .await
            .err()
            .expect("spawn should fail");
        assert!(matches!(err, ShellError::NotFound(_)), "{err:?}");
    }

    #[tokio::test]
    async fn exec_and_spawn_add_the_extra_env() {
        let host = LocalHost::with_env([("HELIX_TEST_VAR", "hello-env")]);
        let script = if cfg!(windows) {
            "echo %HELIX_TEST_VAR%"
        } else {
            "echo $HELIX_TEST_VAR"
        };
        let out = host.exec(&Command::new(sh(script))).await.unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("hello-env"));

        let mut p = host.spawn(&sh(script)).await.unwrap();
        drop(p.stdin.take());
        let mut buf = Vec::new();
        p.stdout.read_to_end(&mut buf).await.unwrap();
        p.done.await.unwrap();
        assert!(String::from_utf8_lossy(&buf).contains("hello-env"));

        // The default host does not add it.
        let out = LocalHost::default()
            .exec(&Command::new(sh(script)))
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&out.stdout).contains("hello-env"));
    }

    #[tokio::test]
    async fn echo_succeeds() {
        let out = LocalHost::default()
            .exec(&Command::new(sh("echo hi")))
            .await
            .unwrap();
        assert_eq!(out.status, Some(0));
        assert!(out.stdout.starts_with(b"hi"));
    }

    #[tokio::test]
    async fn exit_code_is_reported() {
        let script = if cfg!(windows) { "exit /B 3" } else { "exit 3" };
        let out = LocalHost::default()
            .exec(&Command::new(sh(script)))
            .await
            .unwrap();
        assert_eq!(out.status, Some(3));
    }

    #[tokio::test]
    async fn stderr_is_captured() {
        let out = LocalHost::default()
            .exec(&Command::new(sh("echo oops 1>&2")))
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&out.stderr).contains("oops"));
        assert!(out.stdout.is_empty());
    }

    #[tokio::test]
    async fn unknown_program_is_not_found() {
        let err = LocalHost::default()
            .exec(&Command::new(["helix-no-such-program-xyz"]))
            .await
            .unwrap_err();
        assert!(matches!(err, ShellError::NotFound(_)), "{err:?}");
    }

    #[tokio::test]
    async fn timeout_kills_slow_command() {
        let argv: Vec<String> = if cfg!(windows) {
            ["ping", "-n", "10", "127.0.0.1"].map(String::from).to_vec()
        } else {
            ["sleep", "10"].map(String::from).to_vec()
        };
        let start = Instant::now();
        let err = LocalHost::default()
            .exec(&Command::new(argv).timeout(Duration::from_millis(200)))
            .await
            .unwrap_err();
        assert!(matches!(err, ShellError::Timeout(_)), "{err:?}");
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[tokio::test]
    async fn empty_argv_is_transport_error() {
        let err = LocalHost::default()
            .exec(&Command::new(Vec::<String>::new()))
            .await
            .unwrap_err();
        assert!(matches!(err, ShellError::Transport(_)), "{err:?}");
    }

    #[test]
    fn resolver_prefers_exe_over_extensionless_script() {
        let dir = std::env::temp_dir().join(format!("helix-resolve-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("docker"), "#!/bin/sh").unwrap();
        std::fs::write(dir.join("docker.exe"), "").unwrap();
        std::fs::write(dir.join("only.com"), "").unwrap();
        let path =
            std::env::join_paths([std::path::PathBuf::from("/nonexistent-helix"), dir.clone()])
                .unwrap();
        let got = resolve_windows_program("docker", Some(&path));
        assert_eq!(std::path::PathBuf::from(&got), dir.join("docker.exe"));
        let got = resolve_windows_program("only", Some(&path));
        assert_eq!(std::path::PathBuf::from(&got), dir.join("only.com"));
        // unchanged: has extension, has separator, not found, no PATH
        assert_eq!(
            resolve_windows_program("docker.exe", Some(&path)),
            "docker.exe"
        );
        assert_eq!(resolve_windows_program("a/docker", Some(&path)), "a/docker");
        assert_eq!(
            resolve_windows_program("a\\docker", Some(&path)),
            "a\\docker"
        );
        assert_eq!(resolve_windows_program("nope", Some(&path)), "nope");
        assert_eq!(resolve_windows_program("docker", None), "docker");
        let _ = std::fs::remove_dir_all(&dir);
    }

    const PTY_TIMEOUT: Duration = Duration::from_secs(10);

    fn interactive_shell() -> (Vec<String>, &'static str) {
        if cfg!(windows) {
            (vec!["cmd".into()], "\r")
        } else {
            (vec!["sh".into()], "\n")
        }
    }

    fn long_running() -> Vec<String> {
        if cfg!(windows) {
            ["ping", "-n", "30", "127.0.0.1"].map(String::from).to_vec()
        } else {
            ["sh", "-c", "sleep 30"].map(String::from).to_vec()
        }
    }

    /// Drains events until `Exit`, returning (all data, exit code).
    ///
    /// On Windows, ConPTY sends a cursor-position query (`ESC[6n`) at start and may hold
    /// back the child's output until the terminal answers. In the app xterm.js answers;
    /// here we reply `ESC[1;1R` ourselves when the query shows up.
    async fn drain(ch: &mut PtyChannel, out: &mut String) -> Option<u32> {
        loop {
            match ch.reader.next().await.expect("stream ended before Exit") {
                PtyEvent::Data(d) => {
                    let before = out.contains("\x1b[6n");
                    out.push_str(&String::from_utf8_lossy(&d));
                    if !before && out.contains("\x1b[6n") {
                        ch.writer.write(b"\x1b[1;1R").await.unwrap();
                    }
                }
                PtyEvent::Exit(code) => return code,
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pty_echo_then_exit_then_none() {
        tokio::time::timeout(PTY_TIMEOUT, async {
            let mut ch = LocalHost::default()
                .open_pty(&sh("echo hello"), 80, 24)
                .await
                .unwrap();
            let mut out = String::new();
            let code = drain(&mut ch, &mut out).await;
            assert!(out.contains("hello"), "output was: {out:?}");
            assert_eq!(code, Some(0));
            assert_eq!(ch.reader.next().await, None);
        })
        .await
        .expect("test timed out");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pty_exit_code_is_reported() {
        tokio::time::timeout(PTY_TIMEOUT, async {
            let mut ch = LocalHost::default()
                .open_pty(&sh("exit 4"), 80, 24)
                .await
                .unwrap();
            let code = drain(&mut ch, &mut String::new()).await;
            assert_eq!(code, Some(4));
        })
        .await
        .expect("test timed out");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pty_interactive_input_is_executed() {
        tokio::time::timeout(PTY_TIMEOUT, async {
            let (argv, nl) = interactive_shell();
            let mut ch = LocalHost::default().open_pty(&argv, 80, 24).await.unwrap();
            if cfg!(windows) {
                // Answer ConPTY's startup cursor-position query up front (see `drain`).
                ch.writer.write(b"\x1b[1;1R").await.unwrap();
            }
            // The typed line is echoed back by the terminal, so escape the marker in the
            // command (`^` in cmd, empty quotes in sh): only the command's output matches.
            let echo = if cfg!(windows) {
                "echo ping-4^2"
            } else {
                "echo ping-4''2"
            };
            ch.writer
                .write(format!("{echo}{nl}").as_bytes())
                .await
                .unwrap();
            let mut out = String::new();
            while !out.contains("ping-42") {
                match ch.reader.next().await.expect("stream ended early") {
                    PtyEvent::Data(d) => out.push_str(&String::from_utf8_lossy(&d)),
                    PtyEvent::Exit(code) => panic!("exited early ({code:?}): {out:?}"),
                }
            }
            ch.writer
                .write(format!("exit{nl}").as_bytes())
                .await
                .unwrap();
            let code = drain(&mut ch, &mut out).await;
            assert_eq!(code, Some(0), "output was: {out:?}");
        })
        .await
        .expect("test timed out");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pty_resize_is_ok() {
        tokio::time::timeout(PTY_TIMEOUT, async {
            let (argv, _) = interactive_shell();
            let ch = LocalHost::default().open_pty(&argv, 80, 24).await.unwrap();
            ch.writer.resize(100, 40).await.unwrap();
        })
        .await
        .expect("test timed out");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pty_drop_does_not_wait_for_slow_teardown() {
        // ESC[6n is deliberately left unanswered: the pty answers it itself while
        // closing, and dropping waits at most TEARDOWN_WAIT for the teardown.
        let limit = helix_pty::TEARDOWN_WAIT + Duration::from_secs(1);
        let start = Instant::now();
        tokio::time::timeout(limit, async {
            let mut ch = LocalHost::default()
                .open_pty(&long_running(), 80, 24)
                .await
                .unwrap();
            let _ = tokio::time::timeout(Duration::from_millis(300), ch.reader.next()).await;
            drop(ch);
        })
        .await
        .expect("dropping the channel blocked");
        assert!(start.elapsed() < limit);
        assert!(helix_pty::wait_for_teardowns(helix_pty::TEARDOWN_WAIT));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pty_drop_without_exit_stops_process() {
        // Sentinel: the child appends a line to a file in a loop (cmd: every ~1 s via
        // `ping -n 2`, sh: every 100 ms). Once it is killed the file stops growing.
        let file = std::env::temp_dir().join(format!(
            "helix-shell-sentinel-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = file.display().to_string();
        let script = if cfg!(windows) {
            format!("for /L %i in (1,0,2) do @(echo x>>{path} & ping -n 2 127.0.0.1 >nul)")
        } else {
            format!("while :; do echo x >> '{path}'; sleep 0.1; done")
        };
        let len = || std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);

        let ch = LocalHost::default()
            .open_pty(&sh(&script), 80, 24)
            .await
            .unwrap();
        if cfg!(windows) {
            // cmd does not get going until ConPTY's ESC[6n query is answered (see `drain`).
            ch.writer.write(b"\x1b[1;1R").await.unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while len() == 0 {
            assert!(Instant::now() < deadline, "sentinel child never started");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let start = Instant::now();
        drop(ch);
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "dropping the channel blocked"
        );

        // Allow an in-flight append to land, then require the file to stay unchanged
        // for longer than two loop intervals.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let after_drop = len();
        tokio::time::sleep(Duration::from_millis(2500)).await;
        let later = len();
        let _ = std::fs::remove_file(&file);
        assert_eq!(after_drop, later, "child kept running after drop");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pty_close_stops_process_and_ends_stream() {
        tokio::time::timeout(PTY_TIMEOUT, async {
            let mut ch = LocalHost::default()
                .open_pty(&long_running(), 80, 24)
                .await
                .unwrap();
            ch.writer.close().await.unwrap();
            drain(&mut ch, &mut String::new()).await;
            assert_eq!(ch.reader.next().await, None);
            assert!(ch.writer.write(b"x").await.is_err());
        })
        .await
        .expect("test timed out");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pty_empty_argv_is_transport_error() {
        let err = LocalHost::default()
            .open_pty(&[], 80, 24)
            .await
            .err()
            .unwrap();
        assert!(matches!(err, ShellError::Transport(_)), "{err:?}");
    }
}
