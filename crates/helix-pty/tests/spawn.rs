use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use helix_pty::{LocalPty, SpawnSpec};

/// Reads from the PTY on a background thread until `needle` shows up or the timeout hits.
fn read_until(reader: Box<dyn Read + Send>, needle: &str, timeout: Duration) -> String {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + timeout;
    let mut out = String::new();
    while Instant::now() < deadline {
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(100)) {
            out.push_str(&String::from_utf8_lossy(&chunk));
            if out.contains(needle) {
                break;
            }
        }
    }
    out
}

/// Spawns and, on Windows, answers ConPTY's startup cursor-position query (`ESC[6n`).
/// ConPTY withholds all child output until the terminal replies; in production xterm.js does that.
fn spawn(spec: &SpawnSpec) -> (LocalPty, Box<dyn Read + Send>) {
    let (mut pty, reader) = LocalPty::spawn(spec, 80, 24).unwrap();
    if cfg!(windows) {
        pty.write(b"\x1b[1;1R").unwrap();
    }
    (pty, reader)
}

fn one_shot(text: &str) -> SpawnSpec {
    if cfg!(windows) {
        SpawnSpec {
            program: "cmd.exe".into(),
            args: vec!["/c".into(), format!("echo {text}")],
            cwd: None,
            env: vec![],
        }
    } else {
        SpawnSpec {
            program: "sh".into(),
            args: vec!["-c".into(), format!("echo {text}")],
            cwd: None,
            env: vec![],
        }
    }
}

#[test]
fn captures_output() {
    let (_pty, reader) = spawn(&one_shot("helix-pty-ok"));
    let out = read_until(reader, "helix-pty-ok", Duration::from_secs(10));
    assert!(out.contains("helix-pty-ok"), "output was: {out:?}");
}

#[test]
fn interactive_input_is_executed() {
    let spec = if cfg!(windows) {
        SpawnSpec {
            program: "cmd.exe".into(),
            args: vec![],
            cwd: None,
            env: vec![],
        }
    } else {
        SpawnSpec {
            program: "sh".into(),
            args: vec![],
            cwd: None,
            env: vec![],
        }
    };
    let (mut pty, reader) = spawn(&spec);
    // The echoed input contains "6*7" but never "42", so seeing "42" proves execution.
    let line: &[u8] = if cfg!(windows) {
        b"set /a 6*7\r\n"
    } else {
        b"echo $((6*7))\n"
    };
    pty.write(line).unwrap();
    let out = read_until(reader, "42", Duration::from_secs(10));
    assert!(out.contains("42"), "output was: {out:?}");
}

#[test]
fn reports_exit_and_resizes() {
    let (mut pty, _reader) = spawn(&one_shot("bye"));
    pty.resize(120, 40).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut code = None;
    while Instant::now() < deadline && code.is_none() {
        code = pty.try_wait().unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(code, Some(0));
}

#[test]
fn shell_spec_uses_dialect_program() {
    let spec = SpawnSpec::shell(helix_core::ShellDialect::Cmd);
    assert_eq!(spec.program, "cmd.exe");
}

#[test]
fn taken_writer_delivers_input() {
    let spec = if cfg!(windows) {
        SpawnSpec {
            program: "cmd.exe".into(),
            args: vec![],
            cwd: None,
            env: vec![],
        }
    } else {
        SpawnSpec {
            program: "sh".into(),
            args: vec![],
            cwd: None,
            env: vec![],
        }
    };
    let (mut pty, reader) = spawn(&spec);
    let mut writer = pty.take_writer().expect("writer available once");
    assert!(pty.take_writer().is_none());
    assert!(pty.write(b"x").is_err());
    let line: &[u8] = if cfg!(windows) {
        b"set /a 6*7\r\n"
    } else {
        b"echo $((6*7))\n"
    };
    writer.write_all(line).unwrap();
    writer.flush().unwrap();
    let out = read_until(reader, "42", Duration::from_secs(10));
    assert!(out.contains("42"), "output was: {out:?}");
}
