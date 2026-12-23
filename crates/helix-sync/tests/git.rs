//! The git runner against local repositories (`file://`, allowed by the test flag).

use std::path::Path;
use std::time::{Duration, Instant};

use helix_sync::{Git, GitError};
use tokio_util::sync::CancellationToken;

/// A runner that ignores the user's global git config.
fn git(dir: &Path) -> Git {
    let global = dir.join("empty-global-config");
    std::fs::write(&global, "").unwrap();
    Git::new()
        .allow_file_protocol()
        .env("GIT_CONFIG_GLOBAL", global.display().to_string())
}

fn url(path: &Path) -> String {
    format!("file://{}", path.display().to_string().replace('\\', "/"))
}

fn commit_file(git: &Git, repo: &Path, name: &str, text: &str) {
    std::fs::write(repo.join(name), text).unwrap();
    git.run(repo, &["add", "-A"]).unwrap();
    git.run(repo, &["commit", "-q", "-m", "Helix sync"])
        .unwrap();
}

fn never() -> CancellationToken {
    CancellationToken::new()
}

#[test]
fn git_is_new_enough() {
    let (major, minor, _) = Git::new().version().unwrap();
    assert!((major, minor) >= (2, 30));
}

#[test]
fn push_fetch_and_an_empty_remote() {
    let dir = tempfile::tempdir().unwrap();
    let git = git(dir.path());
    let bare = dir.path().join("bare.git");
    std::fs::create_dir(&bare).unwrap();
    git.run(&bare, &["init", "-q", "--bare"]).unwrap();
    let a = dir.path().join("a");
    std::fs::create_dir(&a).unwrap();
    git.run(&a, &["init", "-q"]).unwrap();
    commit_file(&git, &a, "f", "1");
    assert_eq!(
        git.run(&a, &["branch", "--show-current"]).unwrap().text(),
        "main"
    );

    // An empty repository lists nothing and has no main to fetch.
    let listed = git
        .run_network(&a, &["ls-remote", &url(&bare)], None, &never())
        .unwrap();
    assert!(listed.stdout.is_empty());
    let fetch = [
        "fetch",
        "-q",
        &url(&bare),
        "+refs/heads/main:refs/remotes/helix/main",
    ];
    assert_eq!(
        git.run_network(&a, &fetch, None, &never()).unwrap_err(),
        GitError::NoBranch
    );

    git.run_network(
        &a,
        &["push", "-q", &url(&bare), "main:main"],
        None,
        &never(),
    )
    .unwrap();
    let head = git.run(&a, &["rev-parse", "HEAD"]).unwrap().text();
    let listed = git
        .run_network(
            &a,
            &["ls-remote", &url(&bare), "refs/heads/main"],
            None,
            &never(),
        )
        .unwrap();
    assert_eq!(listed.text(), format!("{head}\trefs/heads/main"));

    let b = dir.path().join("b");
    std::fs::create_dir(&b).unwrap();
    git.run(&b, &["init", "-q"]).unwrap();
    git.run_network(&b, &fetch, None, &never()).unwrap();
    assert_eq!(
        git.run(&b, &["rev-parse", "refs/remotes/helix/main"])
            .unwrap()
            .text(),
        head
    );
    // The URL is given per call, never stored.
    let config = std::fs::read_to_string(b.join(".git").join("config")).unwrap();
    assert!(!config.contains("file://"), "{config}");
}

#[test]
fn a_push_behind_the_remote_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let git = git(dir.path());
    let bare = dir.path().join("bare.git");
    std::fs::create_dir(&bare).unwrap();
    git.run(&bare, &["init", "-q", "--bare"]).unwrap();
    for name in ["a", "b"] {
        let repo = dir.path().join(name);
        std::fs::create_dir(&repo).unwrap();
        git.run(&repo, &["init", "-q"]).unwrap();
        commit_file(&git, &repo, name, name);
    }
    let push = ["push", "-q", &url(&bare), "main:main"];
    git.run_network(&dir.path().join("a"), &push, None, &never())
        .unwrap();
    assert_eq!(
        git.run_network(&dir.path().join("b"), &push, None, &never())
            .unwrap_err(),
        GitError::Rejected
    );
}

#[test]
fn file_urls_need_the_test_flag() {
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("g");
    std::fs::write(&global, "").unwrap();
    let strict = Git::new().env("GIT_CONFIG_GLOBAL", global.display().to_string());
    let err = strict
        .run_network(dir.path(), &["ls-remote", &url(dir.path())], None, &never())
        .unwrap_err();
    assert_eq!(err, GitError::Failed("transport 'file' not allowed".into()));
}

#[test]
fn hooks_never_run() {
    let dir = tempfile::tempdir().unwrap();
    let git = git(dir.path());
    let repo = dir.path().join("r");
    std::fs::create_dir(&repo).unwrap();
    git.run(&repo, &["init", "-q"]).unwrap();
    let hook = repo.join(".git").join("hooks").join("pre-commit");
    std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    commit_file(&git, &repo, "f", "1");
}

#[test]
fn line_endings_stay_as_they_are() {
    let dir = tempfile::tempdir().unwrap();
    let git = git(dir.path());
    let repo = dir.path().join("r");
    std::fs::create_dir(&repo).unwrap();
    git.run(&repo, &["init", "-q"]).unwrap();
    commit_file(&git, &repo, "x.enc", "a\r\nb\n");
    let batch = git
        .run_input(&repo, &["cat-file", "--batch"], b"HEAD:x.enc\n")
        .unwrap();
    let text = String::from_utf8(batch.stdout).unwrap();
    assert!(text.ends_with(" blob 5\na\r\nb\n\n"), "{text:?}");
}

/// A server that accepts the connection and never answers: git hangs in the TLS
/// handshake until it is killed.
fn silent_server() -> (std::net::TcpListener, String) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}/vault.git", listener.local_addr().unwrap());
    (listener, url)
}

#[test]
fn a_network_call_times_out() {
    let dir = tempfile::tempdir().unwrap();
    let git = git(dir.path()).network_timeout(Duration::from_secs(1));
    let (_server, url) = silent_server();
    let started = Instant::now();
    let err = git
        .run_network(dir.path(), &["ls-remote", &url], None, &never())
        .unwrap_err();
    assert!(matches!(err, GitError::Offline { .. }), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_network_call_can_be_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let git = git(dir.path());
    let (_server, url) = silent_server();
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        trigger.cancel();
    });
    let started = Instant::now();
    let err = git
        .run_network(dir.path(), &["ls-remote", &url], None, &cancel)
        .unwrap_err();
    assert_eq!(err, GitError::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(10));
}
