//! Local pseudo-terminals (ConPTY on Windows, openpty on Unix).

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use helix_core::ShellDialect;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

#[derive(Debug, thiserror::Error)]
pub enum PtyError {
    #[error("pty error: {0}")]
    Pty(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, PtyError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
}

impl SpawnSpec {
    pub fn shell(dialect: ShellDialect) -> Self {
        let args: Vec<String> = match dialect {
            ShellDialect::Pwsh | ShellDialect::WindowsPowershell => vec!["-NoLogo".into()],
            ShellDialect::Bash => vec!["-l".into()],
            ShellDialect::Cmd | ShellDialect::Sh => vec![],
        };
        Self {
            program: dialect.program().into(),
            args,
            cwd: None,
            env: vec![],
        }
    }
}

/// How long dropping a [`LocalPty`] waits for its teardown, and how long the app waits
/// for all of them on exit. With the DSR answered the teardown takes milliseconds.
pub const TEARDOWN_WAIT: Duration = Duration::from_secs(2);

/// Answer to ConPTY's startup cursor query (`ESC[6n`, sent because portable-pty creates
/// the pseudo console with `PSEUDOCONSOLE_INHERIT_CURSOR`). Unanswered, closing the
/// pseudo console blocks for ~90 s.
#[cfg(windows)]
const DSR_REPLY: &[u8] = b"\x1b[1;1R";

/// Number of `LocalPty`s that are open or still tearing down.
static LIVE: Mutex<usize> = Mutex::new(0);
static LIVE_CHANGED: Condvar = Condvar::new();

/// Counts one live pty; dropping it (at the very end of the teardown) uncounts it.
struct LiveToken;

impl LiveToken {
    fn new() -> Self {
        *lock(&LIVE) += 1;
        LiveToken
    }
}

impl Drop for LiveToken {
    fn drop(&mut self) {
        *lock(&LIVE) -= 1;
        LIVE_CHANGED.notify_all();
    }
}

/// Blocks until no `LocalPty` is open or tearing down (`true`), or `timeout` passes
/// (`false`). Used on app exit, so a process that is about to end leaves no ConPTY
/// host behind.
pub fn wait_for_teardowns(timeout: Duration) -> bool {
    let live = lock(&LIVE);
    let (live, _) = LIVE_CHANGED
        .wait_timeout_while(live, timeout, |n| *n > 0)
        .unwrap_or_else(|e| e.into_inner());
    *live == 0
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type SharedInput = Arc<Mutex<Box<dyn Write + Send>>>;

/// The caller's handle to the pty input; the pty keeps its own so it can answer the
/// cursor query while closing.
struct PtyInput(SharedInput, Arc<AtomicBool>);

impl Write for PtyInput {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if !buf.is_empty() {
            self.1.store(true, Ordering::Relaxed);
        }
        lock(&self.0).write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        lock(&self.0).flush()
    }
}

pub struct LocalPty {
    /// `None` only while dropping.
    master: Option<Box<dyn MasterPty + Send>>,
    input: SharedInput,
    /// Set once any input has been written to the pty.
    input_written: Arc<AtomicBool>,
    input_taken: bool,
    child: Box<dyn Child + Send + Sync>,
    /// `None` only while dropping (moved into the teardown thread).
    live: Option<LiveToken>,
}

/// Environment variables set by Linux AppImages that redirect dynamic linking to the
/// bundle's older libraries; strip them from child shells so host tools use host libs.
const APPIMAGE_ENV_VARS: &[&str] = &[
    "LD_LIBRARY_PATH",
    "LD_PRELOAD",
    "GSETTINGS_SCHEMA_DIR",
    "GTK_PATH",
    "QT_PLUGIN_PATH",
];

fn strip_appimage_env(cmd: &mut CommandBuilder, in_appimage: bool) {
    if in_appimage {
        for var in APPIMAGE_ENV_VARS {
            cmd.env_remove(var);
        }
    }
}

impl LocalPty {
    /// Spawns `spec` in a new PTY. The returned reader yields the terminal output
    /// and blocks, so callers read it on a dedicated thread.
    pub fn spawn(spec: &SpawnSpec, cols: u16, rows: u16) -> Result<(Self, Box<dyn Read + Send>)> {
        let pair = native_pty_system()
            .openpty(size(cols, rows))
            .map_err(pty_err)?;
        let mut cmd = CommandBuilder::new(&spec.program);
        cmd.args(&spec.args);
        if let Some(cwd) = &spec.cwd {
            cmd.cwd(cwd);
        }
        strip_appimage_env(&mut cmd, std::env::var_os("APPIMAGE").is_some());
        for (key, value) in &spec.env {
            cmd.env(key, value);
        }
        let child = pair.slave.spawn_command(cmd).map_err(pty_err)?;
        drop(pair.slave);
        let reader = pair.master.try_clone_reader().map_err(pty_err)?;
        let writer = pair.master.take_writer().map_err(pty_err)?;
        Ok((
            Self {
                master: Some(pair.master),
                input: Arc::new(Mutex::new(writer)),
                input_written: Arc::new(AtomicBool::new(false)),
                input_taken: false,
                child,
                live: Some(LiveToken::new()),
            },
            reader,
        ))
    }

    /// Hands the input writer to the caller (e.g. a dedicated writer thread), since
    /// writes can block. After this, [`LocalPty::write`] is no longer available.
    pub fn take_writer(&mut self) -> Option<Box<dyn Write + Send>> {
        if self.input_taken {
            return None;
        }
        self.input_taken = true;
        Some(Box::new(PtyInput(
            Arc::clone(&self.input),
            Arc::clone(&self.input_written),
        )))
    }

    /// Blocking write; fails once the writer has been taken.
    pub fn write(&mut self, data: &[u8]) -> Result<()> {
        if self.input_taken {
            return Err(PtyError::Pty("writer already taken".into()));
        }
        if !data.is_empty() {
            self.input_written.store(true, Ordering::Relaxed);
        }
        let mut input = lock(&self.input);
        input.write_all(data)?;
        input.flush()?;
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        match &self.master {
            Some(master) => master.resize(size(cols, rows)).map_err(pty_err),
            None => Err(PtyError::Pty("pty closed".into())),
        }
    }

    /// Kills the child now (also done on drop). The pty itself is torn down on drop.
    pub fn kill(&mut self) -> Result<()> {
        self.child.kill()?;
        Ok(())
    }

    /// `Some(exit_code)` once the process has exited.
    pub fn try_wait(&mut self) -> Result<Option<u32>> {
        Ok(self.child.try_wait()?.map(|status| status.exit_code()))
    }
}

impl Drop for LocalPty {
    /// Kills the child, then tears the pty down on its own thread and waits for that at
    /// most [`TEARDOWN_WAIT`], so a stuck teardown never stalls the caller for long.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let Some(master) = self.master.take() else {
            return;
        };
        let input = Arc::clone(&self.input);
        let input_written = Arc::clone(&self.input_written);
        let live = self.live.take();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            teardown(master, input, input_written);
            drop(live);
            let _ = done_tx.send(());
        });
        let _ = done_rx.recv_timeout(TEARDOWN_WAIT);
    }
}

/// Windows: start draining the output, answer a pending `ESC[6n` unless input was written,
/// then close the pseudo console while that thread keeps draining. The output pipe only
/// reaches EOF once `ClosePseudoConsole` has run, and before Windows 11 24H2 that call can
/// block while nobody reads the output, so draining has to run *during* the close.
#[cfg(windows)]
fn teardown(master: Box<dyn MasterPty + Send>, input: SharedInput, input_written: Arc<AtomicBool>) {
    let drain = master.try_clone_reader().ok().map(|mut output| {
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while matches!(output.read(&mut buf), Ok(n) if n > 0) {}
        })
    });
    // Once input has flowed, xterm.js (or the caller) has already answered `ESC[6n`, and a
    // late `ESC[1;1R` could reach a still-attached grandchild (e.g. ssh) as an F3 key.
    if !input_written.load(Ordering::Relaxed) {
        // If a write is stuck holding the lock, the DSR is skipped and the close relies on
        // draining alone (untested path).
        if let Ok(mut writer) = input.try_lock() {
            let _ = writer.write_all(DSR_REPLY);
            let _ = writer.flush();
        }
    }
    drop(master); // ClosePseudoConsole
    drop(input);
    if let Some(drain) = drain {
        let _ = drain.join();
    }
}

#[cfg(not(windows))]
fn teardown(
    master: Box<dyn MasterPty + Send>,
    input: SharedInput,
    _input_written: Arc<AtomicBool>,
) {
    drop(master);
    drop(input);
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn pty_err(e: impl std::fmt::Display) -> PtyError {
    PtyError::Pty(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_appimage_env_clears_library_overrides_only_in_appimage() {
        let mut outside = CommandBuilder::new("sh");
        outside.env("LD_LIBRARY_PATH", "/tmp/.mount_Helix/usr/lib");
        strip_appimage_env(&mut outside, false);
        assert_eq!(
            outside.get_env("LD_LIBRARY_PATH"),
            Some(std::ffi::OsStr::new("/tmp/.mount_Helix/usr/lib"))
        );

        let mut inside = CommandBuilder::new("sh");
        inside.env("LD_LIBRARY_PATH", "/tmp/.mount_Helix/usr/lib");
        inside.env("KEEP_ME", "1");
        strip_appimage_env(&mut inside, true);
        assert_eq!(inside.get_env("LD_LIBRARY_PATH"), None);
        assert_eq!(inside.get_env("KEEP_ME"), Some(std::ffi::OsStr::new("1")));
    }
}
