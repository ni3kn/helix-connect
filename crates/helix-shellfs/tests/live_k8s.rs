//! Live tests against pods in a real cluster (kind). Ignored by default; with a cluster:
//! `HELIX_K8S_CONTEXT=kind-helix cargo test -p helix-shellfs --test live_k8s -- --ignored`

mod common;

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use common::{exercise_fs, exercise_permissions, setup_script};
use helix_env::k8s::{self, K8sError, Kubectl};
use helix_fs::FsError;
use helix_shell::{Command, CommandHost, LocalHost, Output};
use helix_shellfs::{ExecClassifier, ShellFileSystem};

fn kubectl() -> Kubectl {
    Kubectl {
        context: Some(std::env::var("HELIX_K8S_CONTEXT").unwrap_or_else(|_| "kind-helix".into())),
        sudo: false,
    }
}

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A namespace for one test; deleted (without waiting) when the test ends.
struct NsGuard(String);

impl NsGuard {
    fn new() -> Self {
        Self(format!(
            "helix-fs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ))
    }
}

impl Drop for NsGuard {
    fn drop(&mut self) {
        let argv = kubectl().argv(&[
            "delete",
            "ns",
            &self.0,
            "--wait=false",
            "--ignore-not-found",
        ]);
        let _ = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output();
    }
}

/// Runs kubectl with `args`; it must succeed.
async fn kubectl_ok(args: &[&str], timeout: Duration) -> Output {
    let out = LocalHost::default()
        .exec(&Command::new(kubectl().argv(args)).timeout(timeout))
        .await
        .expect("kubectl did not start");
    assert!(
        out.success(),
        "kubectl {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

/// A pod `name` with one container `main`. `main` holds YAML for the container (after
/// its name, indented by four spaces), `extra` YAML for the pod spec (two spaces).
fn pod(name: &str, main: &str, extra: &str) -> String {
    format!(
        "---\napiVersion: v1\nkind: Pod\nmetadata:\n  name: {name}\nspec:\n  terminationGracePeriodSeconds: 0\n{extra}  containers:\n  - name: main\n{main}"
    )
}

/// A pod whose container `main` sleeps in `image`.
fn sleeping(name: &str, image: &str) -> String {
    pod(
        name,
        &format!("    image: {image}\n    command: [\"sleep\", \"3600\"]\n"),
        "",
    )
}

/// Creates the test namespace with `pods` (YAML documents) and waits until they are
/// Ready (pulling an image can take a while).
async fn start(ns: &NsGuard, pods: &[String]) {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    write!(
        file,
        "apiVersion: v1\nkind: Namespace\nmetadata:\n  name: {}\n",
        ns.0
    )
    .unwrap();
    for p in pods {
        // The pods go in the test namespace.
        write!(
            file,
            "{}",
            p.replacen(
                "metadata:\n",
                &format!("metadata:\n  namespace: {}\n", ns.0),
                1
            )
        )
        .unwrap();
    }
    file.flush().unwrap();
    let path = file.path().to_string_lossy().to_string();
    kubectl_ok(&["apply", "-f", &path], Duration::from_secs(60)).await;
    kubectl_ok(
        &[
            "wait",
            "--for=condition=Ready",
            "pod",
            "--all",
            "-n",
            &ns.0,
            "--timeout=300s",
        ],
        Duration::from_secs(320),
    )
    .await;
}

/// Runs `script` in the container `main` of `pod` (as the image's user).
async fn sh(ns: &str, pod: &str, script: &str) {
    kubectl_ok(
        &[
            "-n", ns, "exec", pod, "-c", "main", "--", "sh", "-c", script,
        ],
        Duration::from_secs(30),
    )
    .await;
}

/// The classifier of the app, minus its UI texts.
fn classifier() -> ExecClassifier {
    Arc::new(|out: &Output| {
        Some(match k8s::exec_failure(out)? {
            K8sError::NoShell => FsError::Unsupported("no POSIX shell (sh)".into()),
            e => FsError::Disconnected(e.to_string()),
        })
    })
}

async fn open(ns: &str, pod: &str) -> helix_fs::Result<ShellFileSystem> {
    ShellFileSystem::open(
        Arc::new(LocalHost::default()) as Arc<dyn CommandHost>,
        kubectl().exec_prefix(ns, pod, "main"),
        classifier(),
    )
    .await
}

/// Every FileSystem operation in a pod of `image`.
async fn exercise(image: &str) {
    let ns = NsGuard::new();
    start(&ns, &[sleeping("fs", image)]).await;
    sh(&ns.0, "fs", &setup_script("/t")).await;
    let fs = open(&ns.0, "fs").await.expect("open failed");
    exercise_fs(&fs, "/t", image).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a Kubernetes cluster (kind)"]
async fn live_k8s_busybox_alpine() {
    exercise("alpine:3.20").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a Kubernetes cluster (kind)"]
async fn live_k8s_gnu_debian() {
    exercise("debian:stable-slim").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a Kubernetes cluster (kind)"]
async fn live_k8s_permissions_as_nobody() {
    // kubectl exec has no --user: the pod runs as nobody, and a root init container
    // makes the folders nobody may not touch.
    let ns = NsGuard::new();
    let main = "    image: alpine:3.20\n    command: [\"sleep\", \"3600\"]\n    securityContext:\n      runAsUser: 65534\n      runAsGroup: 65534\n    volumeMounts:\n    - name: u\n      mountPath: /u\n";
    let extra = "  volumes:\n  - name: u\n    emptyDir: {}\n  initContainers:\n  - name: setup\n    image: alpine:3.20\n    command: [\"sh\", \"-c\", \"mkdir -p /u/locked /u/ro && chmod 000 /u/locked && chmod 555 /u/ro\"]\n    securityContext:\n      runAsUser: 0\n    volumeMounts:\n    - name: u\n      mountPath: /u\n";
    start(&ns, &[pod("nobody", main, extra)]).await;
    let fs = open(&ns.0, "nobody").await.expect("open as nobody failed");
    exercise_permissions(&fs, "/u/locked", "/u/ro", "k8s nobody").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a Kubernetes cluster (kind)"]
async fn live_k8s_no_shell_is_unsupported() {
    // The pause image runs forever and has no shell at all.
    let ns = NsGuard::new();
    start(
        &ns,
        &[pod("pause", "    image: registry.k8s.io/pause:3.9\n", "")],
    )
    .await;
    let err = open(&ns.0, "pause").await.err().expect("open should fail");
    assert_eq!(err, FsError::Unsupported("no POSIX shell (sh)".into()));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a Kubernetes cluster (kind)"]
async fn live_k8s_missing_pod_is_disconnected() {
    let err = open("default", "helix-no-such-pod")
        .await
        .err()
        .expect("open should fail");
    assert!(matches!(err, FsError::Disconnected(_)), "{err:?}");
}
