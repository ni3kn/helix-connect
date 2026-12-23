//! Live tests against real containers. Ignored by default; run with
//! `cargo test -p helix-shellfs --test live_docker -- --ignored` while Docker runs.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use helix_fs::FsError;
use helix_shell::{Command, CommandHost, LocalHost};
use helix_shellfs::{ShellFileSystem, no_classifier};

mod common;

use common::{exercise_fs, exercise_permissions, setup_script};

struct ContainerGuard(String);

impl Drop for ContainerGuard {
    fn drop(&mut self) {
        let _ = std::process::Command::new("docker")
            .args(["rm", "-f", &self.0])
            .output();
    }
}

fn unique_name(tag: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(
        "helix-fs-{tag}-{}-{}",
        std::process::id(),
        nanos % 1_000_000_000
    )
}

/// Starts `image` with `cmd` (empty: the image's own command) and returns its guard.
async fn start(image: &str, cmd: &[&str], tag: &str) -> ContainerGuard {
    let name = unique_name(tag);
    let mut argv = vec!["docker", "run", "-d", "--name", &name, image];
    argv.extend(cmd);
    let out = LocalHost::default()
        .exec(&Command::new(argv).timeout(Duration::from_secs(300)))
        .await
        .expect("docker run did not start");
    let guard = ContainerGuard(name);
    assert!(
        out.success(),
        "docker run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    guard
}

/// Runs `script` in the container as root.
async fn sh(name: &str, script: &str) {
    let out = LocalHost::default()
        .exec(&Command::new(["docker", "exec", name, "sh", "-c", script]))
        .await
        .unwrap();
    assert!(
        out.success(),
        "{script}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

async fn open_with(prefix: &[&str]) -> helix_fs::Result<ShellFileSystem> {
    ShellFileSystem::open(
        Arc::new(LocalHost::default()) as Arc<dyn CommandHost>,
        prefix.iter().map(|s| s.to_string()).collect(),
        no_classifier(),
    )
    .await
}

async fn open(name: &str) -> helix_fs::Result<ShellFileSystem> {
    open_with(&["docker", "exec", "-i", name]).await
}

/// As `nobody` (uid 65534), so permission checks apply.
async fn open_as_nobody(name: &str) -> helix_fs::Result<ShellFileSystem> {
    open_with(&["docker", "exec", "-i", "-u", "65534", name]).await
}

/// Every FileSystem operation on one image.
async fn exercise(image: &str, tag: &str) {
    let guard = start(image, &["sleep", "600"], tag).await;
    let name = guard.0.clone();
    sh(&name, &setup_script("/t")).await;
    let fs = open(&name).await.expect("open failed");
    exercise_fs(&fs, "/t", image).await;
    sh(
        &name,
        "mkdir -p /u/locked /u/ro && chmod 000 /u/locked && chmod 555 /u/ro",
    )
    .await;
    let nobody = open_as_nobody(&name).await.expect("open as nobody failed");
    exercise_permissions(&nobody, "/u/locked", "/u/ro", image).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a running Docker daemon"]
async fn live_busybox_alpine() {
    exercise("alpine", "alpine").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a running Docker daemon"]
async fn live_gnu_debian() {
    exercise("debian:stable-slim", "debian").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a running Docker daemon"]
async fn live_no_shell_is_unsupported() {
    // The pause image runs forever and has no shell at all.
    let guard = start("registry.k8s.io/pause:3.9", &[], "pause").await;
    let err = open(&guard.0).await.err().expect("open should fail");
    assert_eq!(err, FsError::Unsupported("no POSIX shell (sh)".into()));
}
