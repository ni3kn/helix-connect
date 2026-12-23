//! The launch specs on real shells of this computer: `sh` on Unix; `cmd`,
//! `powershell.exe` and (when installed) `pwsh` on Windows.

use std::path::Path;
use std::time::{Duration, Instant};

use helix_core::ScriptDialect;
use helix_scripts::launch::{
    LaunchSpec, LocalShells, Place, Platform, START_MARKER, decode_stderr, launch_spec,
};
use helix_scripts::runner::{self, Launch, Launched, RunOptions, TargetEvent};
use helix_shell::{LocalHost, Output, Process, ShellError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A script on this computer through the runner, as the app starts one.
struct LocalScript {
    dialect: ScriptDialect,
    body: &'static str,
    platform: Platform,
}

impl Launch for LocalScript {
    type Error = String;

    async fn launch(&self) -> Result<Launched, String> {
        let place = local(self.platform, "pwsh", &std::env::temp_dir());
        let spec = launch_spec(self.dialect, self.body, &place).map_err(|e| e.to_string())?;
        let process = start(&spec).await.map_err(|e| e.to_string())?;
        Ok(Launched {
            process,
            // `start` wrote it already.
            stdin: None,
            guard: spec.temp_file,
            marker: spec.marker,
        })
    }

    fn not_started(&self, output: Output) -> String {
        format!("not started: {output:?}")
    }

    fn lost(&self, error: ShellError) -> String {
        error.to_string()
    }
}

/// A script that leaves a silent process running in the background, holding stdout and
/// stderr, ends with its own exit and output, not when that process ends.
#[tokio::test]
async fn a_background_process_does_not_keep_the_run_going() {
    let script = if cfg!(windows) {
        LocalScript {
            dialect: ScriptDialect::Cmd,
            body: "start /b cmd /c \"ping -n 30 127.0.0.1 >nul\"\necho hi\n",
            platform: Platform::Windows,
        }
    } else {
        LocalScript {
            dialect: ScriptDialect::Sh,
            body: "sleep 30 &\necho hi\n",
            platform: Platform::Unix,
        }
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let began = Instant::now();
    let _handle = runner::start(
        vec![script],
        move |_, event| {
            let _ = tx.send(event);
        },
        RunOptions::default(),
    );
    let mut out = Vec::new();
    let end = loop {
        let event = tokio::time::timeout(Duration::from_secs(15), rx.recv())
            .await
            .expect("the run ends before the background process does")
            .unwrap();
        match event {
            TargetEvent::Output(bytes) => out.extend(bytes),
            event if event.is_final() => break event,
            _ => {}
        }
    };
    assert!(
        matches!(end, TargetEvent::Exited { code: Some(0), .. }),
        "{end:?}"
    );
    assert_eq!(String::from_utf8_lossy(&out).trim(), "hi");
    assert!(began.elapsed() < Duration::from_secs(15));
}

struct Ran {
    status: Option<i32>,
    /// stdout without the marker.
    out: String,
    /// stderr, decoded (`decode_stderr`).
    err: String,
}

fn local(platform: Platform, pwsh: &str, temp_dir: &Path) -> Place {
    Place::Local(LocalShells {
        platform,
        pwsh: pwsh.into(),
        temp_dir: temp_dir.to_path_buf(),
    })
}

async fn start(spec: &LaunchSpec) -> helix_shell::Result<Process> {
    let host = LocalHost::default();
    let mut process = if spec.raw_args {
        host.spawn_raw(&spec.argv).await?
    } else {
        host.spawn(&spec.argv).await?
    };
    let mut stdin = process.stdin.take().expect("stdin");
    if let Some(body) = &spec.stdin {
        stdin.write_all(body).await.unwrap();
    }
    drop(stdin);
    Ok(process)
}

/// Runs the spec to its end, like the runner: stdin, stdout to its end, then `done`.
async fn run(spec: LaunchSpec) -> Ran {
    let mut process = start(&spec).await.expect("the shell starts");
    let mut out = Vec::new();
    process.stdout.read_to_end(&mut out).await.unwrap();
    let done = process.done.await.unwrap();
    if spec.marker {
        assert!(
            out.starts_with(START_MARKER),
            "no marker: {:?}",
            String::from_utf8_lossy(&out)
        );
        out.drain(..START_MARKER.len());
    }
    drop(spec);
    Ran {
        status: done.status,
        out: String::from_utf8(out).expect("UTF-8 output"),
        err: String::from_utf8(decode_stderr(&done.stderr)).expect("UTF-8 stderr"),
    }
}

/// Waits (at most 10 s) until `check` holds.
async fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(unix)]
mod unix {
    use super::*;

    async fn sh(body: &str) -> Ran {
        let place = local(Platform::Unix, "pwsh", &std::env::temp_dir());
        run(launch_spec(ScriptDialect::Sh, body, &place).unwrap()).await
    }

    #[tokio::test]
    async fn sh_runs_the_script_from_stdin() {
        let ran = sh("echo out1\necho err1 >&2\necho out2\nexit 3\necho never\n").await;
        assert_eq!(ran.status, Some(3));
        assert_eq!(ran.out, "out1\nerr1\nout2\n");
        assert_eq!(ran.err, "");
    }

    #[tokio::test]
    async fn sh_keeps_utf8_and_multi_line_blocks() {
        let ran = sh("echo 'é ✓'\nif true; then\n  echo line1\n  echo line2\nfi\n").await;
        assert_eq!(ran.status, Some(0));
        assert_eq!(ran.out, "é ✓\nline1\nline2\n");
    }

    #[tokio::test]
    async fn a_command_in_the_script_cannot_eat_the_rest_of_it() {
        let ran = sh("echo one\nhead -n1\necho three\n").await;
        assert_eq!(ran.out, "one\nthree\n");
    }

    #[tokio::test]
    async fn an_unknown_command_is_output_not_a_missing_interpreter() {
        let ran = sh("nosuchcmd-helix\necho after $?\n").await;
        assert_eq!(ran.status, Some(0));
        assert!(ran.out.contains("not found"), "{}", ran.out);
        assert!(ran.out.ends_with("after 127\n"), "{}", ran.out);
    }

    #[tokio::test]
    async fn cancelling_stops_the_script_and_what_it_started() {
        let place = local(Platform::Unix, "pwsh", &std::env::temp_dir());
        let spec = launch_spec(ScriptDialect::Sh, "sleep 30 & echo $!\nwait\n", &place).unwrap();
        let mut process = start(&spec).await.unwrap();
        let mut seen = Vec::new();
        let mut byte = [0u8; 1];
        while !seen.ends_with(b"\n") {
            assert_eq!(process.stdout.read(&mut byte).await.unwrap(), 1);
            seen.push(byte[0]);
        }
        let pid = String::from_utf8_lossy(&seen[START_MARKER.len()..])
            .trim()
            .to_string();
        let alive = |pid: &str| {
            std::process::Command::new("kill")
                .args(["-0", pid])
                .status()
                .unwrap()
                .success()
        };
        assert!(alive(&pid));
        drop(process);
        eventually("sleep stopped", || !alive(&pid)).await;
    }
}

#[cfg(windows)]
mod windows {
    use super::*;

    /// `powershell.exe`, and `pwsh` when it is installed (it is not on every machine).
    fn powershells() -> Vec<&'static str> {
        let mut programs = vec!["powershell.exe"];
        let path = std::env::var_os("PATH");
        if helix_scripts::launch::local_pwsh(Platform::Windows, path.as_deref()) == "pwsh" {
            programs.push("pwsh");
        } else {
            eprintln!("pwsh is not installed: only powershell.exe is tested");
        }
        programs
    }

    async fn ps(program: &str, body: &str) -> Ran {
        let place = local(Platform::Windows, program, &std::env::temp_dir());
        run(launch_spec(ScriptDialect::Pwsh, body, &place).unwrap()).await
    }

    fn lines(text: &str) -> Vec<&str> {
        text.lines().map(str::trim_end).collect()
    }

    #[tokio::test]
    async fn powershell_exit_codes_follow_the_script() {
        for program in powershells() {
            let ran = ps(program, "Write-Output 'a'\nexit 3\nWrite-Output 'b'\n").await;
            assert_eq!(
                (ran.status, lines(&ran.out)),
                (Some(3), vec!["a"]),
                "{program}"
            );
            let ran = ps(program, "Write-Output 'fine'\n").await;
            assert_eq!(ran.status, Some(0), "{program}");
            let ran = ps(program, "cmd /c exit 4\n").await;
            assert_eq!(ran.status, Some(4), "{program}: a native exit code");
        }
    }

    #[tokio::test]
    async fn a_throw_ends_the_script_with_its_error_after_the_output() {
        for program in powershells() {
            let ran = ps(
                program,
                "Write-Output 'before'\nthrow 'boom é'\nWrite-Output 'after'\n",
            )
            .await;
            assert_eq!(ran.status, Some(1), "{program}");
            assert_eq!(lines(&ran.out), ["before"], "{program}");
            assert!(ran.err.contains("boom é"), "{program}: {}", ran.err);
            assert!(!ran.err.contains("CLIXML"), "{program}: {}", ran.err);
        }
    }

    #[tokio::test]
    async fn an_unknown_command_fails_but_the_script_goes_on() {
        for program in powershells() {
            let ran = ps(
                program,
                "Write-Output 'before'\nnosuchcmd-helix arg\nWrite-Output 'after'\n",
            )
            .await;
            assert_eq!(ran.status, Some(1), "{program}");
            let out = lines(&ran.out);
            assert_eq!(out.first(), Some(&"before"), "{program}: {}", ran.out);
            assert_eq!(out.last(), Some(&"after"), "{program}: {}", ran.out);
            assert!(
                ran.out.contains("nosuchcmd-helix"),
                "{program}: {}",
                ran.out
            );
        }
    }

    #[tokio::test]
    async fn errors_and_output_stay_in_order() {
        for program in powershells() {
            let ran = ps(program, "Write-Error 'err1'\nWrite-Output 'out1'\ncmd /c 'echo e2 1>&2'\nWrite-Output 'out2'\n").await;
            assert_eq!(ran.status, Some(1), "{program}");
            assert_eq!(lines(&ran.out), ["err1", "out1", "e2", "out2"], "{program}");
        }
    }

    #[tokio::test]
    async fn powershell_keeps_utf8_and_multi_line_blocks() {
        for program in powershells() {
            let ran = ps(program, "Write-Output 'é ✓'\r\nif ($true) {\r\n  Write-Output 'line1'\r\n  Write-Output 'line2'\r\n}\r\n").await;
            assert_eq!(ran.status, Some(0), "{program}");
            assert_eq!(lines(&ran.out), ["é ✓", "line1", "line2"], "{program}");
        }
    }

    /// A temp folder with a space and cmd's special characters in its name.
    fn awkward_temp() -> (tempfile::TempDir, std::path::PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("temp dir & (x)");
        std::fs::create_dir(&dir).unwrap();
        (root, dir)
    }

    fn leftovers(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().count()
    }

    async fn cmd(dir: &Path, body: &str) -> Ran {
        let place = local(Platform::Windows, "pwsh", dir);
        run(launch_spec(ScriptDialect::Cmd, body, &place).unwrap()).await
    }

    #[tokio::test]
    async fn cmd_runs_the_file_and_removes_it() {
        let (_root, dir) = awkward_temp();
        let ran = cmd(&dir, "echo a\nexit /b 3\necho b\n").await;
        assert_eq!((ran.status, lines(&ran.out)), (Some(3), vec!["a"]));
        assert_eq!(leftovers(&dir), 0, "the file is gone after the run");
    }

    #[tokio::test]
    async fn cmd_merges_stderr_in_order_and_keeps_utf8() {
        let (_root, dir) = awkward_temp();
        let ran = cmd(
            &dir,
            "echo e1 1>&2\necho o1\necho é ✓\nif 1==1 (\n  echo line1\n)\n",
        )
        .await;
        assert_eq!(ran.status, Some(0));
        assert_eq!(lines(&ran.out), ["e1", "o1", "é ✓", "line1"]);
        assert_eq!(ran.err, "");
    }

    #[tokio::test]
    async fn cmd_reports_the_last_errorlevel() {
        let (_root, dir) = awkward_temp();
        assert_eq!(cmd(&dir, "cmd /c exit 5\n").await.status, Some(5));
        let ran = cmd(&dir, "nosuchcmd-helix\necho after %ERRORLEVEL%\n").await;
        assert_eq!(ran.status, Some(0));
        assert_eq!(lines(&ran.out).last(), Some(&"after 9009"));
    }

    #[tokio::test]
    async fn the_cmd_file_is_gone_after_a_cancel() {
        let (_root, dir) = awkward_temp();
        let place = local(Platform::Windows, "pwsh", &dir);
        let spec = launch_spec(
            ScriptDialect::Cmd,
            "echo started\nping -n 30 127.0.0.1 >nul\n",
            &place,
        )
        .unwrap();
        let mut process = start(&spec).await.unwrap();
        let mut seen = [0u8; 7];
        process.stdout.read_exact(&mut seen).await.unwrap();
        assert_eq!(&seen, b"started");
        assert_eq!(leftovers(&dir), 1);
        // Cancel: the process goes first, then the guard.
        drop(process);
        drop(spec);
        eventually("the file is removed", || leftovers(&dir) == 0).await;
    }

    #[tokio::test]
    async fn the_cmd_file_is_gone_after_a_failed_start() {
        let (_root, dir) = awkward_temp();
        let place = local(Platform::Windows, "pwsh", &dir);
        let mut spec = launch_spec(ScriptDialect::Cmd, "echo x\n", &place).unwrap();
        assert_eq!(leftovers(&dir), 1);
        spec.argv[0] = "helix-no-such-cmd.exe".into();
        assert!(start(&spec).await.is_err());
        drop(spec);
        assert_eq!(leftovers(&dir), 0);
    }
}
