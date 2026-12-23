//! Live tests against a real WSL distribution. Ignored by default; on Windows with WSL:
//! `HELIX_WSL_DISTRO=Ubuntu cargo test -p helix-shellfs --test live_wsl -- --ignored`
//! (the distribution's default user must not be root, and must have `nobody`).

mod common;

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use common::{exercise_fs, exercise_permissions, setup_script};
use helix_env::wsl::{self, WslError};
use helix_fs::{FileSystem, FsError};
use helix_shell::{Command, CommandHost, LocalHost};
use helix_shellfs::{ExecClassifier, ShellFileSystem};

fn distro() -> String {
    std::env::var("HELIX_WSL_DISTRO").unwrap_or_else(|_| "Ubuntu".into())
}

fn host() -> LocalHost {
    LocalHost::with_env([("WSL_UTF8", "1")])
}

/// Removes the test folder (after making it writable again) when the test ends.
struct RootGuard(String);

impl Drop for RootGuard {
    fn drop(&mut self) {
        let _ = std::process::Command::new("wsl.exe")
            .args([
                "-d",
                &distro(),
                "--exec",
                "sh",
                "-c",
                "chmod -R u+rwx -- \"$1\"; rm -rf -- \"$1\"",
                "sh",
                &self.0,
            ])
            .output();
    }
}

fn unique_root() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(
        "/tmp/helix-fs-wsl-{}-{}",
        std::process::id(),
        nanos % 1_000_000_000
    )
}

/// Runs `script` in the distribution as the default user.
async fn sh(script: &str) {
    let mut argv = wsl::exec_prefix(&distro(), None);
    argv.extend(["sh".to_string(), "-c".to_string(), script.to_string()]);
    let out = host().exec(&Command::new(argv)).await.unwrap();
    assert!(
        out.success(),
        "{script}: {}",
        wsl::decode_output(&[out.stdout.as_slice(), out.stderr.as_slice()].concat())
    );
}

fn classifier() -> ExecClassifier {
    Arc::new(|out| wsl::exec_failure(out).map(|e| FsError::Disconnected(e.to_string())))
}

async fn open(user: Option<&str>) -> helix_fs::Result<ShellFileSystem> {
    ShellFileSystem::open(
        Arc::new(host()) as Arc<dyn CommandHost>,
        wsl::exec_prefix(&distro(), user),
        classifier(),
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires WSL with a distribution (HELIX_WSL_DISTRO, default Ubuntu)"]
async fn live_wsl_file_operations() {
    let root = unique_root();
    let _guard = RootGuard(root.clone());
    sh(&setup_script(&root)).await;
    let fs = open(None).await.expect("open failed");
    assert!(
        fs.home().await.unwrap().as_str().starts_with('/'),
        "home is a Linux path"
    );
    assert!(
        !fs.home().await.unwrap().as_str().starts_with("/mnt/"),
        "home is not the Windows folder"
    );
    exercise_fs(&fs, &root, "wsl").await;
    sh(&format!(
        "mkdir -p '{root}/u/locked' '{root}/u/ro' && chmod 000 '{root}/u/locked' && chmod 555 '{root}/u/ro'"
    ))
    .await;
    let nobody = open(Some("nobody")).await.expect("open as nobody failed");
    exercise_permissions(
        &nobody,
        &format!("{root}/u/locked"),
        &format!("{root}/u/ro"),
        "wsl",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires WSL with a distribution (HELIX_WSL_DISTRO, default Ubuntu)"]
async fn live_wsl_list_and_errors() {
    let distros = wsl::list(&host()).await.expect("list failed");
    assert!(
        distros
            .iter()
            .any(|d| d.name.eq_ignore_ascii_case(&distro())),
        "{distros:?}"
    );
    assert_eq!(
        wsl::resolve_start_dir(&host(), "helix-no-such-distro", None, "~").await,
        Err(WslError::DistroNotFound)
    );
    assert_eq!(
        wsl::resolve_start_dir(&host(), &distro(), Some("helix-no-such-user"), "~").await,
        Err(WslError::UserNotFound)
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires WSL with a distribution (HELIX_WSL_DISTRO, default Ubuntu)"]
async fn live_wsl_start_folder() {
    let root = unique_root();
    let _guard = RootGuard(root.clone());
    sh(&format!("mkdir -p '{root}/a b'")).await;
    let home = wsl::resolve_start_dir(&host(), &distro(), None, "~")
        .await
        .unwrap()
        .expect("home resolves");
    assert!(
        home.starts_with('/') && !home.starts_with("/mnt/"),
        "{home}"
    );
    assert_eq!(
        wsl::resolve_start_dir(&host(), &distro(), None, &format!("{root}/a b"))
            .await
            .unwrap(),
        Some(format!("{root}/a b"))
    );
    assert_eq!(
        wsl::resolve_start_dir(&host(), &distro(), None, "~/helix-no-such-folder")
            .await
            .unwrap(),
        None
    );
}
