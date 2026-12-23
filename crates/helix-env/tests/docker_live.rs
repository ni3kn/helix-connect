//! Live test against the local Docker daemon. Ignored by default; run with
//! `cargo test -p helix-env -- --ignored` while Docker (Desktop) is running.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use helix_env::docker::{self, ContainerState};
use helix_shell::{Command, LocalHost, PtyEvent};

/// Removes the test container when dropped, also when the test fails.
struct ContainerGuard(String);

impl Drop for ContainerGuard {
    fn drop(&mut self) {
        let _ = std::process::Command::new("docker")
            .args(["rm", "-f", &self.0])
            .output();
    }
}

fn unique_name() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("helix-it-{}-{}", std::process::id(), nanos % 1_000_000_000)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a running Docker daemon"]
async fn live_docker_list_and_shell() {
    let name = unique_name();
    let run = LocalHost::default()
        .exec(
            &Command::new([
                "docker", "run", "-d", "--name", &name, "alpine", "sleep", "300",
            ])
            .timeout(Duration::from_secs(120)),
        )
        .await
        .expect("docker run failed to start");
    let _guard = ContainerGuard(name.clone());
    assert!(
        run.success(),
        "docker run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    assert!(
        docker::detect(&LocalHost::default()).await,
        "docker not detected"
    );

    let containers = docker::list(&LocalHost::default(), false)
        .await
        .expect("list failed");
    let c = containers
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("{name} missing from {containers:?}"));
    assert_eq!(c.state, ContainerState::Running);

    tokio::time::timeout(Duration::from_secs(30), async {
        let mut ch = LocalHost::default()
            .open_pty(&docker::exec_shell_argv(&name, false), 80, 24)
            .await
            .expect("open_pty failed");
        if cfg!(windows) {
            // Answer ConPTY's startup cursor-position query (xterm.js does this in the app).
            ch.writer.write(b"\x1b[1;1R").await.unwrap();
        }
        // Split the marker so the echoed input line does not match, only the output.
        ch.writer.write(b"echo it-''ok\n").await.unwrap();
        let mut out = String::new();
        while !out.contains("it-ok") {
            match ch.reader.next().await.expect("stream ended early") {
                PtyEvent::Data(d) => out.push_str(&String::from_utf8_lossy(&d)),
                PtyEvent::Exit(code) => panic!("exited early ({code:?}): {out:?}"),
            }
        }
        ch.writer.write(b"exit\n").await.unwrap();
        // Data until the final Exit; a stream that ends without Exit fails the test.
        while let PtyEvent::Data(_) = ch.reader.next().await.expect("stream ended before Exit") {}
    })
    .await
    .expect("terminal test timed out");
}
