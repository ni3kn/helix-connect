use std::time::{Duration, Instant};

use helix_pty::{LocalPty, SpawnSpec, TEARDOWN_WAIT, wait_for_teardowns};

fn shell() -> SpawnSpec {
    let program = if cfg!(windows) { "cmd.exe" } else { "sh" };
    SpawnSpec {
        program: program.into(),
        args: vec![],
        cwd: None,
        env: vec![],
    }
}

/// Opens a pty, optionally answers ConPTY's `ESC[6n`, drops it, and checks that both
/// the drop and the whole teardown finish quickly.
fn drop_is_quick(answer_dsr: bool) {
    let (mut pty, reader) = LocalPty::spawn(&shell(), 80, 24).unwrap();
    if answer_dsr {
        pty.write(b"\x1b[1;1R").unwrap();
    }
    std::thread::sleep(Duration::from_millis(300));
    drop(reader); // nobody reads the output anymore, like a closed tab

    let start = Instant::now();
    drop(pty);
    let dropped = start.elapsed();
    assert!(
        dropped < TEARDOWN_WAIT + Duration::from_millis(500),
        "drop took {dropped:?} (answer_dsr: {answer_dsr})"
    );
    assert!(
        wait_for_teardowns(TEARDOWN_WAIT),
        "teardown still running after drop + {TEARDOWN_WAIT:?} (answer_dsr: {answer_dsr})"
    );
}

#[test]
fn drop_tears_down_quickly_with_and_without_dsr_answer() {
    drop_is_quick(false);
    drop_is_quick(true);
}

#[test]
fn wait_for_teardowns_is_true_without_ptys() {
    // Runs alongside the test above; it only has to come back `true` eventually.
    assert!(wait_for_teardowns(Duration::from_secs(10)));
}
