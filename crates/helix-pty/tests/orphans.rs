//! Reproduces orphaned ConPTY hosts: a pty whose `ESC[6n` is never answered is dropped
//! and the process exits right after. Run manually:
//! `cargo test -p helix-pty --test orphans -- --ignored`
#![cfg(windows)]

use std::process::Command;
use std::time::{Duration, Instant};

use helix_pty::{LocalPty, SpawnSpec};

const HELPER_ENV: &str = "HELIX_PTY_ORPHAN_HELPER";
const HELPER_LIMIT: Duration = Duration::from_secs(20);

/// Only does something inside the helper process started by the test below.
#[test]
#[ignore = "helper process for no_orphaned_conhost_after_drop_and_exit"]
fn orphan_helper() {
    if std::env::var_os(HELPER_ENV).is_none() {
        return;
    }
    let spec = SpawnSpec {
        program: "cmd.exe".into(),
        args: vec![],
        cwd: None,
        env: vec![],
    };
    let (pty, reader) = LocalPty::spawn(&spec, 80, 24).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    drop(reader);
    drop(pty);
    std::process::exit(0);
}

#[test]
#[ignore = "Windows-only; counts orphaned conhost processes, run manually"]
fn no_orphaned_conhost_after_drop_and_exit() {
    let exe = std::env::current_exe().unwrap();
    let mut helper = Command::new(exe)
        .args(["orphan_helper", "--exact", "--ignored", "--test-threads=1"])
        .env(HELPER_ENV, "1")
        .spawn()
        .unwrap();
    let pid = helper.id();

    let start = Instant::now();
    let mut hung = false;
    loop {
        if helper.try_wait().unwrap().is_some() {
            break;
        }
        if start.elapsed() > HELPER_LIMIT {
            hung = true;
            let _ = helper.kill();
            let _ = helper.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let took = start.elapsed();
    std::thread::sleep(Duration::from_millis(500));

    let orphans = conhosts_of(pid);
    for orphan in &orphans {
        let _ = Command::new("taskkill")
            .args(["/F", "/PID", &orphan.to_string()])
            .output();
    }
    assert!(
        !hung && orphans.is_empty(),
        "hung: {hung} (limit {HELPER_LIMIT:?}); orphaned conhost processes left \
         (now killed): {orphans:?}; helper took {took:?}"
    );
}

/// Living `conhost.exe` processes whose parent was `parent` (the parent id survives its exit).
fn conhosts_of(parent: u32) -> Vec<u32> {
    let filter = format!("Name='conhost.exe' AND ParentProcessId={parent}");
    let script = format!(
        "Get-CimInstance Win32_Process -Filter \"{filter}\" | ForEach-Object {{ $_.ProcessId }}"
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "listing conhost processes failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect()
}
