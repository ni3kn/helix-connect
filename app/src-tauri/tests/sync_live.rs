//! Live sync against a real HTTPS Git server in Docker (`helix-git-test`, built from
//! `crates/helix-sync/tests/gitserver`), with the built helix-app as `GIT_ASKPASS`.
//! Skipped by default: `cargo test -p helix-app --test sync_live -- --ignored`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use helix_core::{Node, NodeId, NodeKind, ShellDialect};
use helix_sync::{Engine, Git, GitError, Remote, SyncError};
use helix_vault::{KdfParams, SecretString, Vault};
use tokio_util::sync::CancellationToken;

const TOKEN: &str = "helix-test-token";
const IMAGE: &str = "helix-git-test";

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker")
        .args(args)
        .env("MSYS_NO_PATHCONV", "1")
        .output()
        .expect("docker runs");
    assert!(
        out.status.success(),
        "docker {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A running server container; removed on drop.
struct Server {
    name: String,
    port: String,
    ca: PathBuf,
    _dir: tempfile::TempDir,
}

impl Server {
    fn start(test: &str) -> Self {
        let context = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../crates/helix-sync/tests/gitserver")
            .canonicalize()
            .unwrap();
        docker(&["build", "-q", "-t", IMAGE, &context.display().to_string()]);
        let name = format!("helix-git-live-{test}-{}", std::process::id());
        docker(&["run", "-d", "--name", &name, "-p", "127.0.0.1::443", IMAGE]);
        let port = docker(&["port", &name, "443"])
            .lines()
            .next()
            .and_then(|l| l.rsplit(':').next())
            .unwrap()
            .to_string();
        let dir = tempfile::tempdir().unwrap();
        let ca = dir.path().join("cert.pem");
        std::fs::write(&ca, docker(&["exec", &name, "cat", "/etc/helix/cert.pem"])).unwrap();
        Self {
            name,
            port,
            ca,
            _dir: dir,
        }
    }

    fn url(&self, repo: &str) -> String {
        format!("https://127.0.0.1:{}/{repo}", self.port)
    }

    fn logs(&self) -> String {
        let out = Command::new("docker")
            .args(["logs", &self.name])
            .output()
            .unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.name])
            .output();
    }
}

/// git with the built helix-app as askpass, trusting the server's certificate, and
/// without the user's global config.
fn engine(server: &Server, dir: &Path) -> Engine {
    let global = dir.join("global-config");
    std::fs::write(&global, "").unwrap();
    let git = Git::new()
        .askpass(PathBuf::from(env!("CARGO_BIN_EXE_helix-app")))
        .ca_file(server.ca.clone())
        .env("GIT_CONFIG_GLOBAL", global.display().to_string());
    Engine::new(git)
}

fn remote(url: String, token: &str) -> Remote {
    Remote {
        url,
        token: Some(SecretString::from(token.to_string())),
    }
}

fn vault_at(dir: &Path) -> std::sync::Mutex<Option<Vault>> {
    let vault = Vault::create(
        dir,
        &SecretString::from("master".to_string()),
        KdfParams::INSECURE_FAST,
    )
    .unwrap();
    std::sync::Mutex::new(Some(vault))
}

/// Retries until nginx answers (the container needs a moment after `docker run`).
fn wait_ready(engine: &Engine, url: &str, dir: &Path) {
    let start = Instant::now();
    loop {
        let out = engine.git().run_network(
            dir,
            &["ls-remote", url],
            Some(&SecretString::from(TOKEN.to_string())),
            &CancellationToken::new(),
        );
        match out {
            Ok(_) => return,
            Err(_) if start.elapsed() < Duration::from_secs(20) => {
                std::thread::sleep(Duration::from_millis(300));
            }
            Err(e) => panic!("the git server did not come up: {e:?}"),
        }
    }
}

#[test]
#[ignore = "needs Docker"]
fn a_good_token_syncs_and_the_server_sees_oauth2() {
    let server = Server::start("good");
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(&server, dir.path());
    let url = server.url("vault.git");
    wait_ready(&engine, &url, dir.path());

    let a = vault_at(&dir.path().join("a").join("vault"));
    a.lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .save_node(&Node {
            id: NodeId::new(),
            parent: None,
            name: "nas".into(),
            tags: vec![],
            kind: NodeKind::LocalShell {
                dialect: ShellDialect::Sh,
            },
        })
        .unwrap();
    let cancel = CancellationToken::new();
    let report = engine
        .enable(&a, &remote(url.clone(), TOKEN), &cancel)
        .unwrap();
    // vault.json and the node.
    assert_eq!(report.pushed, 2);

    let b_dir = dir.path().join("b").join("vault");
    let cloned = engine
        .clone_vault(
            &b_dir,
            &remote(url.clone(), TOKEN),
            &SecretString::from("master".to_string()),
            &cancel,
        )
        .unwrap();
    let (b, backup) = cloned.install(&b_dir).unwrap();
    assert_eq!(backup, None);
    let names: Vec<String> = b
        .load_nodes()
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(names, ["nas"]);
    let b = std::sync::Mutex::new(Some(b));
    assert_eq!(
        engine.sync(&b, &remote(url, TOKEN), &cancel).unwrap(),
        Default::default()
    );

    // The token reaches the server only as the password of user oauth2.
    let logs = server.logs();
    assert!(logs.contains(" oauth2 "), "{logs}");
    assert!(!logs.contains(TOKEN), "{logs}");
}

#[test]
#[ignore = "needs Docker"]
fn a_bad_token_gives_sync_auth_failed() {
    let server = Server::start("bad");
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(&server, dir.path());
    let url = server.url("vault.git");
    wait_ready(&engine, &url, dir.path());

    let a = vault_at(&dir.path().join("a").join("vault"));
    let cancel = CancellationToken::new();
    // `sync_error` maps this to `sync_auth_failed` (unit test in error.rs).
    let err = engine
        .enable(&a, &remote(url.clone(), "wrong-token"), &cancel)
        .unwrap_err();
    assert_eq!(err, SyncError::Git(GitError::AuthFailed));
    // A 403 counts the same.
    let err = engine
        .enable(&a, &remote(server.url("forbidden/x.git"), TOKEN), &cancel)
        .unwrap_err();
    assert_eq!(err, SyncError::Git(GitError::AuthFailed));
    // Nothing reached the remote.
    let refs = engine
        .git()
        .run_network(
            dir.path(),
            &["ls-remote", &url],
            Some(&SecretString::from(TOKEN.to_string())),
            &cancel,
        )
        .unwrap();
    assert_eq!(refs.text(), "");
    let logs = server.logs();
    assert!(!logs.contains("wrong-token"), "{logs}");
}
