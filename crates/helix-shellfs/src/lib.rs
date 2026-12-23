//! A Helix `FileSystem` inside a container (or anything reachable with an exec prefix),
//! with fixed POSIX `sh` scripts run through a `CommandHost`. Knows nothing about Docker:
//! the caller passes the exec prefix and recognises its own errors (`ExecClassifier`).

use std::sync::Arc;

use helix_fs::{Caps, Entry, FileSystem, FsError, FsPath, Reader, Result, Writer};
use helix_shell::{Command, CommandHost, Output};
use tokio::io::{AsyncRead, AsyncReadExt};

mod error;
mod parse;
mod scripts;
mod stream;

/// Maps a failed command of the exec layer (e.g. Docker's own errors) to an `FsError`;
/// `None`: not recognised, the generic classification applies.
pub type ExecClassifier = Arc<dyn Fn(&Output) -> Option<FsError> + Send + Sync>;

/// A classifier that recognises nothing.
pub fn no_classifier() -> ExecClassifier {
    Arc::new(|_| None)
}

/// A `FileSystem` whose every operation is a fixed `sh` script run behind `prefix`.
pub struct ShellFileSystem {
    host: Arc<dyn CommandHost>,
    prefix: Vec<String>,
    classify: ExecClassifier,
    home: FsPath,
}

impl ShellFileSystem {
    /// Checks that `sh` and the needed tools exist (one command) and finds the start
    /// folder. `Unsupported` when something is missing.
    pub async fn open(
        host: Arc<dyn CommandHost>,
        prefix: Vec<String>,
        classify: ExecClassifier,
    ) -> Result<Self> {
        let mut fs = Self {
            host,
            prefix,
            classify,
            home: FsPath::root(),
        };
        let out = fs.run(scripts::PROBE, &[], "the shell").await?;
        let probe = parse::parse_probe(&out);
        if !probe.missing.is_empty() {
            return Err(FsError::Unsupported(format!(
                "missing tools: {}",
                probe.missing.join(", ")
            )));
        }
        fs.home = parse::start_dir(&probe);
        Ok(fs)
    }

    fn argv(&self, script: &str, args: &[&str]) -> Vec<String> {
        let mut argv = self.prefix.clone();
        argv.extend(["sh", "-c", script, "sh"].map(String::from));
        argv.extend(args.iter().map(|a| a.to_string()));
        argv
    }

    /// Runs a short script (30 s timeout) and returns its stdout.
    async fn run(&self, script: &str, args: &[&str], subject: &str) -> Result<String> {
        let out = self
            .host
            .exec(&Command::new(self.argv(script, args)))
            .await
            .map_err(|e| error::shell_error(e, subject))?;
        if !out.success() {
            return Err(error::classify(&out, subject, &self.classify));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Starts a script without a timeout.
    async fn spawn(
        &self,
        script: &str,
        args: &[&str],
        subject: &str,
    ) -> Result<helix_shell::Process> {
        self.host
            .spawn(&self.argv(script, args))
            .await
            .map_err(|e| error::shell_error(e, subject))
    }

    /// Turns a spawned script's result into Ok or its classified error.
    fn check(&self, subject: &str) -> stream::Check {
        let classify = self.classify.clone();
        let subject = subject.to_string();
        Box::new(move |result| match result {
            Err(e) => Err(error::shell_error(e, &subject)),
            Ok(out) if out.success() => Ok(()),
            Ok(out) => Err(error::classify(&out, &subject, &classify)),
        })
    }

    /// Runs a script that may take long (a big copy or delete) without a timeout:
    /// no stdin, stdout read to its end, then the exit status decides.
    async fn run_long(&self, script: &str, args: &[&str], subject: &str) -> Result<()> {
        let mut process = self.spawn(script, args, subject).await?;
        drop(process.stdin.take());
        let stdout = read_rest(&mut process.stdout, Vec::new()).await;
        let result = process.done.await.map(|mut out| {
            out.stdout = stdout;
            out
        });
        (self.check(subject))(result)
    }
}

/// The rest of `stdout` after `start` (at most 64 KiB, for classifying a failure).
async fn read_rest(stdout: &mut (dyn AsyncRead + Send + Unpin), mut start: Vec<u8>) -> Vec<u8> {
    let mut rest = Vec::new();
    let _ = stdout.take(64 * 1024).read_to_end(&mut rest).await;
    start.extend(rest);
    // Drain anything beyond the limit so the command never blocks on a full pipe.
    let _ = tokio::io::copy(stdout, &mut tokio::io::sink()).await;
    start
}

#[async_trait::async_trait]
impl FileSystem for ShellFileSystem {
    fn caps(&self) -> Caps {
        Caps {
            chmod: true,
            owner: true,
            server_copy: true,
        }
    }

    async fn list(&self, dir: &FsPath) -> Result<Vec<Entry>> {
        let out = self
            .run(scripts::LIST, &[dir.as_str()], dir.as_str())
            .await?;
        Ok(parse::parse_listing(&out))
    }

    async fn stat(&self, path: &FsPath) -> Result<Entry> {
        let out = self
            .run(scripts::STAT, &[path.as_str()], path.as_str())
            .await?;
        let mut entry = parse::parse_listing(&out)
            .into_iter()
            .next()
            .ok_or_else(|| FsError::NotFound(path.to_string()))?;
        if !path.is_root() {
            entry.name = path.name().to_string();
            entry.hidden = entry.name.starts_with('.');
        }
        Ok(entry)
    }

    async fn open_read(&self, path: &FsPath) -> Result<Reader> {
        let process = self
            .spawn(scripts::READ, &[path.as_str()], path.as_str())
            .await?;
        Ok(Box::new(stream::ProcessReader::new(
            process,
            self.check(path.as_str()),
        )))
    }

    async fn open_write(&self, path: &FsPath) -> Result<Writer> {
        // Wait for the marker: once it arrives the file exists, so a following
        // `set_mode` (a separate command) finds it.
        let mut process = self
            .spawn(scripts::WRITE, &[path.as_str()], path.as_str())
            .await?;
        let check = self.check(path.as_str());
        let mut marker = [0u8; 1];
        let first = match process.stdout.read(&mut marker).await {
            Ok(1) if marker[0] == scripts::WRITE_OPENED => {
                return Ok(Box::new(stream::ProcessWriter::new(process, check)));
            }
            Ok(1) => vec![marker[0]],
            _ => Vec::new(),
        };
        // Not opened: the script failed (or something else answered); report why.
        drop(process.stdin.take());
        let stdout = read_rest(&mut process.stdout, first).await;
        let result = process.done.await.map(|mut out| {
            out.stdout = stdout;
            out
        });
        check(result)?;
        Err(FsError::Io(format!("{path}: the file was not opened")))
    }

    async fn mkdir(&self, path: &FsPath) -> Result<()> {
        self.run(scripts::MKDIR, &[path.as_str()], path.as_str())
            .await
            .map(drop)
    }

    async fn rename(&self, from: &FsPath, to: &FsPath) -> Result<()> {
        self.run(
            scripts::RENAME,
            &[from.as_str(), to.as_str()],
            from.as_str(),
        )
        .await
        .map(drop)
    }

    async fn copy(&self, from: &FsPath, to: &FsPath) -> Result<()> {
        self.run_long(scripts::COPY, &[from.as_str(), to.as_str()], from.as_str())
            .await
    }

    async fn remove(&self, path: &FsPath, recursive: bool) -> Result<()> {
        if recursive {
            // A big tree can take longer than the short-op timeout.
            return self
                .run_long(scripts::REMOVE, &[path.as_str(), "1"], path.as_str())
                .await;
        }
        self.run(scripts::REMOVE, &[path.as_str(), "0"], path.as_str())
            .await
            .map(drop)
    }

    async fn set_mode(&self, path: &FsPath, mode: u32) -> Result<()> {
        let octal = format!("{:o}", mode & 0o7777);
        self.run(scripts::CHMOD, &[path.as_str(), &octal], path.as_str())
            .await
            .map(drop)
    }

    async fn set_modified(&self, path: &FsPath, unix_secs: i64) -> Result<()> {
        let stamp = parse::touch_stamp(unix_secs);
        self.run(scripts::TOUCH, &[path.as_str(), &stamp], path.as_str())
            .await
            .map(drop)
    }

    async fn home(&self) -> Result<FsPath> {
        Ok(self.home.clone())
    }

    async fn realpath(&self, path: &FsPath) -> Result<FsPath> {
        let out = self
            .run(scripts::REALPATH, &[path.as_str()], path.as_str())
            .await?;
        let real = out.trim_end_matches(['\n', '\r']);
        if real.is_empty() {
            return Err(FsError::NotFound(path.to_string()));
        }
        FsPath::new(real)
    }

    fn sanitize_name(&self, name: &str) -> String {
        name.replace(['/', '\0'], "_")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_fs::{FileSystem, FsPath, Kind};
    use helix_shell::testing::{FakeHost, FakeReply};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const PREFIX: [&str; 4] = ["docker", "exec", "-i", "web"];

    fn argv<'a>(script: &'a str, args: &[&'a str]) -> Vec<&'a str> {
        let mut v: Vec<&str> = PREFIX.to_vec();
        v.extend(["sh", "-c", script, "sh"]);
        v.extend(args);
        v
    }

    fn ok(stdout: &str) -> FakeReply {
        FakeReply::Ok(Output {
            status: Some(0),
            stdout: stdout.as_bytes().to_vec(),
            stderr: vec![],
        })
    }

    fn failed(status: i32, stderr: &str) -> FakeReply {
        FakeReply::Ok(Output {
            status: Some(status),
            stdout: vec![],
            stderr: stderr.as_bytes().to_vec(),
        })
    }

    /// The `done` result of a spawned script.
    fn exited(status: i32, stderr: &str) -> Output {
        Output {
            status: Some(status),
            stdout: vec![],
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    async fn open(host: &Arc<FakeHost>) -> helix_fs::Result<ShellFileSystem> {
        ShellFileSystem::open(
            host.clone() as Arc<dyn CommandHost>,
            PREFIX.iter().map(|s| s.to_string()).collect(),
            no_classifier(),
        )
        .await
    }

    fn probed() -> Arc<FakeHost> {
        let host = Arc::new(FakeHost::new());
        host.reply(
            &argv(scripts::PROBE, &[]),
            ok("missing:\npwd:/app\nhome:/root\n"),
        );
        host
    }

    #[tokio::test]
    async fn open_runs_the_probe_and_starts_in_the_workdir() {
        let host = probed();
        let fs = open(&host).await.unwrap();
        assert_eq!(fs.home().await.unwrap().as_str(), "/app");
        assert_eq!(host.calls()[0], argv(scripts::PROBE, &[]));
    }

    #[tokio::test]
    async fn open_reports_missing_tools() {
        let host = Arc::new(FakeHost::new());
        host.reply(
            &argv(scripts::PROBE, &[]),
            ok("missing: stat readlink\npwd:/\nhome:/root\n"),
        );
        let err = open(&host).await.err().unwrap();
        assert_eq!(
            err,
            FsError::Unsupported("missing tools: stat, readlink".into())
        );
    }

    #[tokio::test]
    async fn open_without_sh_is_unsupported() {
        let host = Arc::new(FakeHost::new());
        host.reply(
            &argv(scripts::PROBE, &[]),
            failed(127, "OCI runtime exec failed: exec failed: unable to start container process: exec: \"sh\": executable file not found in $PATH: unknown"),
        );
        assert_eq!(
            open(&host).await.err().unwrap(),
            FsError::Unsupported("no POSIX shell (sh)".into())
        );
    }

    #[tokio::test]
    async fn list_passes_the_path_as_an_argument() {
        let host = probed();
        host.reply(
            &argv(scripts::LIST, &["/srv/-x y"]),
            ok("81a4 3 1700000000 root root a\n--links--\n"),
        );
        let fs = open(&host).await.unwrap();
        let entries = fs.list(&FsPath::new("/srv/-x y").unwrap()).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "a");
    }

    #[tokio::test]
    async fn stat_uses_the_path_name() {
        let host = probed();
        host.reply(
            &argv(scripts::STAT, &["/srv/link"]),
            ok("a1ff 4 1700000000 root root /srv/link\n--links--\n41ed 4096\nreal\n/srv/link\n"),
        );
        let fs = open(&host).await.unwrap();
        let e = fs.stat(&FsPath::new("/srv/link").unwrap()).await.unwrap();
        assert_eq!(e.name, "link");
        assert_eq!(e.kind, Kind::Symlink);
        assert_eq!(e.resolved, Some(Kind::Dir));
        assert_eq!(e.link_target.as_deref(), Some("real"));
    }

    #[tokio::test]
    async fn simple_operations_build_the_right_argv() {
        let host = probed();
        let p = |s: &str| FsPath::new(s).unwrap();
        host.reply(&argv(scripts::MKDIR, &["/d"]), ok(""));
        host.reply(&argv(scripts::RENAME, &["/a", "/b"]), ok(""));
        host.reply_spawn(&argv(scripts::COPY, &["/a", "/c"]), b"", exited(0, ""));
        host.reply_spawn(&argv(scripts::REMOVE, &["/d", "1"]), b"", exited(0, ""));
        host.reply(&argv(scripts::REMOVE, &["/a", "0"]), ok(""));
        host.reply(&argv(scripts::CHMOD, &["/a", "755"]), ok(""));
        host.reply(&argv(scripts::TOUCH, &["/a", "202311142213.20"]), ok(""));
        host.reply(&argv(scripts::REALPATH, &["/l"]), ok("/real/target\n"));
        let fs = open(&host).await.unwrap();
        fs.mkdir(&p("/d")).await.unwrap();
        fs.rename(&p("/a"), &p("/b")).await.unwrap();
        fs.copy(&p("/a"), &p("/c")).await.unwrap();
        fs.remove(&p("/d"), true).await.unwrap();
        fs.remove(&p("/a"), false).await.unwrap();
        fs.set_mode(&p("/a"), 0o100755).await.unwrap();
        fs.set_modified(&p("/a"), 1_700_000_000).await.unwrap();
        assert_eq!(
            fs.realpath(&p("/l")).await.unwrap().as_str(),
            "/real/target"
        );
    }

    #[tokio::test]
    async fn failures_are_classified() {
        let host = probed();
        host.reply(
            &argv(scripts::MKDIR, &["/d"]),
            failed(1, "mkdir: can't create directory '/d': File exists"),
        );
        let fs = open(&host).await.unwrap();
        assert_eq!(
            fs.mkdir(&FsPath::new("/d").unwrap()).await.unwrap_err(),
            FsError::AlreadyExists("/d".into())
        );
    }

    #[tokio::test]
    async fn open_read_streams_and_ends_after_exit_zero() {
        let host = probed();
        host.reply_spawn(
            &argv(scripts::READ, &["/f"]),
            b"hello",
            Output {
                status: Some(0),
                ..Default::default()
            },
        );
        let fs = open(&host).await.unwrap();
        let mut r = fs.open_read(&FsPath::new("/f").unwrap()).await.unwrap();
        let mut buf = Vec::new();
        r.read_to_end(&mut buf).await.unwrap();
        assert_eq!(buf, b"hello");
    }

    #[tokio::test]
    async fn open_read_of_a_missing_file_fails_instead_of_being_empty() {
        let host = probed();
        host.reply_spawn(
            &argv(scripts::READ, &["/nope"]),
            b"",
            Output {
                status: Some(1),
                stdout: vec![],
                stderr: b"cat: can't open '/nope': No such file or directory".to_vec(),
            },
        );
        let fs = open(&host).await.unwrap();
        let mut r = fs.open_read(&FsPath::new("/nope").unwrap()).await.unwrap();
        let mut buf = Vec::new();
        let err = r.read_to_end(&mut buf).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn open_write_sends_bytes_and_checks_the_exit_on_shutdown() {
        let host = probed();
        let args = argv(scripts::WRITE, &["/f"]);
        host.reply_spawn(&args, b"R", exited(0, ""));
        let fs = open(&host).await.unwrap();
        let mut w = fs.open_write(&FsPath::new("/f").unwrap()).await.unwrap();
        w.write_all(b"data").await.unwrap();
        w.shutdown().await.unwrap();
        assert_eq!(host.stdin_of(&args).unwrap(), b"data");
    }

    #[tokio::test]
    async fn open_write_failure_after_opening_surfaces_on_shutdown() {
        let host = probed();
        host.reply_spawn(
            &argv(scripts::WRITE, &["/full/f"]),
            b"R",
            exited(1, "cat: write error: Permission denied"),
        );
        let fs = open(&host).await.unwrap();
        let mut w = fs
            .open_write(&FsPath::new("/full/f").unwrap())
            .await
            .unwrap();
        w.write_all(b"x").await.unwrap();
        let err = w.shutdown().await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[tokio::test]
    async fn open_write_that_cannot_open_fails_at_open() {
        let host = probed();
        host.reply_spawn(
            &argv(scripts::WRITE, &["/ro/f"]),
            b"",
            exited(2, "sh: can't create /ro/f: Permission denied"),
        );
        let fs = open(&host).await.unwrap();
        let err = fs.open_write(&FsPath::new("/ro/f").unwrap()).await.err();
        assert_eq!(err, Some(FsError::PermissionDenied("/ro/f".into())));
    }

    #[tokio::test]
    async fn open_write_without_the_marker_but_exit_zero_still_fails() {
        let host = probed();
        host.reply_spawn(&argv(scripts::WRITE, &["/f"]), b"", exited(0, ""));
        let fs = open(&host).await.unwrap();
        let err = fs.open_write(&FsPath::new("/f").unwrap()).await.err();
        assert!(matches!(err, Some(FsError::Io(_))), "{err:?}");
    }

    #[tokio::test]
    async fn open_write_without_sh_reads_dockers_stdout_message() {
        // Docker 29 prints the OCI exec failure on stdout.
        let host = probed();
        host.reply_spawn(
            &argv(scripts::WRITE, &["/f"]),
            b"OCI runtime exec failed: exec failed: unable to start container process: exec: \"sh\": executable file not found in $PATH
",
            exited(127, ""),
        );
        let fs = open(&host).await.unwrap();
        let err = fs.open_write(&FsPath::new("/f").unwrap()).await.err();
        assert_eq!(
            err,
            Some(FsError::Unsupported("no POSIX shell (sh)".into()))
        );
    }

    #[tokio::test]
    async fn copy_runs_without_timeout_and_classifies_failures() {
        let host = probed();
        let p = |s: &str| FsPath::new(s).unwrap();
        host.reply_spawn(&argv(scripts::COPY, &["/big", "/c"]), b"", exited(0, ""));
        host.reply_spawn(
            &argv(scripts::COPY, &["/nope", "/c"]),
            b"",
            exited(1, "cp: can't stat '/nope': No such file or directory"),
        );
        let fs = open(&host).await.unwrap();
        fs.copy(&p("/big"), &p("/c")).await.unwrap();
        assert_eq!(
            fs.copy(&p("/nope"), &p("/c")).await.unwrap_err(),
            FsError::NotFound("/nope".into())
        );
        // spawned (no exec with a timeout), stdin closed
        assert_eq!(
            host.stdin_of(&argv(scripts::COPY, &["/big", "/c"]))
                .unwrap(),
            b""
        );
    }

    #[tokio::test]
    async fn recursive_remove_runs_without_timeout_and_classifies_failures() {
        let host = probed();
        let p = |s: &str| FsPath::new(s).unwrap();
        host.reply_spawn(&argv(scripts::REMOVE, &["/tree", "1"]), b"", exited(0, ""));
        host.reply_spawn(
            &argv(scripts::REMOVE, &["/ro/tree", "1"]),
            b"",
            exited(1, "rm: can't remove '/ro/tree/x': Permission denied"),
        );
        let fs = open(&host).await.unwrap();
        fs.remove(&p("/tree"), true).await.unwrap();
        assert_eq!(
            fs.remove(&p("/ro/tree"), true).await.unwrap_err(),
            FsError::PermissionDenied("/ro/tree".into())
        );
        assert_eq!(
            host.stdin_of(&argv(scripts::REMOVE, &["/tree", "1"]))
                .unwrap(),
            b""
        );
    }

    #[test]
    fn sanitize_replaces_slash_and_nul() {
        // Needs no host: build the struct directly.
        let fs = ShellFileSystem {
            host: Arc::new(FakeHost::new()),
            prefix: vec![],
            classify: no_classifier(),
            home: FsPath::root(),
        };
        assert_eq!(fs.sanitize_name("a/b\0c"), "a_b_c");
        assert!(fs.caps().chmod && fs.caps().owner && fs.caps().server_copy);
    }
}
