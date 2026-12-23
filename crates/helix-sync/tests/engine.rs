//! The sync cycle with two (or three) devices and a bare repository over `file://`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use helix_core::{
    Node, NodeId, NodeKind, ScriptDialect, SecretRef, ShellDialect, Snippet, SnippetId,
};
use helix_sync::engine::{GITATTRIBUTES, GITIGNORE, Phase};
use helix_sync::{Engine, Git, GitError, Remote, SyncError, SyncReport};
use helix_vault::{ExposeSecret, ItemKind, KdfParams, SecretKind, SecretMeta, SecretString, Vault};
use tokio_util::sync::CancellationToken;

const KDF: KdfParams = KdfParams::INSECURE_FAST;

fn pw(s: &str) -> SecretString {
    SecretString::from(s.to_string())
}

/// A bare repository and a git runner that ignores the user's global config.
struct World {
    dir: tempfile::TempDir,
    git: Git,
    remote: Remote,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("global-config");
    std::fs::write(&global, "").unwrap();
    let git = Git::new()
        .allow_file_protocol()
        .env("GIT_CONFIG_GLOBAL", global.display().to_string());
    let bare = dir.path().join("remote.git");
    std::fs::create_dir(&bare).unwrap();
    git.run(&bare, &["init", "-q", "--bare"]).unwrap();
    let url = format!("file://{}", bare.display().to_string().replace('\\', "/"));
    World {
        git,
        remote: Remote { url, token: None },
        dir,
    }
}

/// One computer: its vault folder and the vault behind a lock, as the app holds it.
struct Device {
    root: PathBuf,
    access: Arc<Mutex<Option<Vault>>>,
}

impl Device {
    fn with<T>(&self, f: impl FnOnce(&Vault) -> T) -> T {
        f(self.access.lock().unwrap().as_ref().expect("unlocked"))
    }

    fn git(&self, world: &World, args: &[&str]) -> String {
        world.git.run(&self.root, args).unwrap().text()
    }
}

impl World {
    fn engine(&self) -> Engine {
        Engine::new(self.git.clone())
    }

    fn bare(&self) -> PathBuf {
        self.dir.path().join("remote.git")
    }

    fn new_device(&self, name: &str) -> Device {
        let root = self.dir.path().join(name).join("vault");
        let vault = Vault::create(&root, &pw("master"), KDF).unwrap();
        device(root, vault)
    }

    fn clone_device(&self, name: &str) -> Device {
        let root = self.dir.path().join(name).join("vault");
        let cloned = self
            .engine()
            .clone_vault(
                &root,
                &self.remote,
                &pw("master"),
                &CancellationToken::new(),
            )
            .unwrap();
        let (vault, backup) = cloned.install(&root).unwrap();
        assert_eq!(backup, None);
        device(root, vault)
    }

    fn sync(&self, device: &Device) -> SyncReport {
        self.engine()
            .sync(&*device.access, &self.remote, &CancellationToken::new())
            .unwrap()
    }

    fn enable(&self, device: &Device) -> Result<SyncReport, SyncError> {
        self.engine()
            .enable(&*device.access, &self.remote, &CancellationToken::new())
    }

    fn remote_files(&self) -> Vec<String> {
        let out = self
            .git
            .run(&self.bare(), &["ls-tree", "-r", "--name-only", "main"])
            .unwrap();
        out.text().lines().map(str::to_string).collect()
    }
}

fn device(root: PathBuf, vault: Vault) -> Device {
    Device {
        root,
        access: Arc::new(Mutex::new(Some(vault))),
    }
}

fn shell(name: &str, parent: Option<NodeId>) -> Node {
    Node {
        id: NodeId::new(),
        parent,
        name: name.into(),
        tags: vec![],
        kind: NodeKind::LocalShell {
            dialect: ShellDialect::Sh,
        },
    }
}

/// Writes a snippet with a chosen `updated_at` (the vault's own saves use the clock).
fn put_snippet(vault: &Vault, id: SnippetId, name: &str, at: i64) {
    let snippet = Snippet {
        id,
        name: name.into(),
        body: "echo".into(),
        dialect: ScriptDialect::Sh,
    };
    let bytes = vault
        .seal("snippet", &id.to_string(), at, &snippet)
        .unwrap();
    let file = vault.root().join(ItemKind::Snippet.path(&id.to_string()));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    helix_vault::atomic_write(&file, &bytes).unwrap();
}

fn names(vault: &Vault) -> Vec<String> {
    let mut names: Vec<String> = vault
        .load_nodes()
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    names.sort();
    names
}

#[test]
fn enable_pushes_and_a_second_device_clones() {
    let world = world();
    let a = world.new_device("a");
    a.with(|v| {
        v.save_node(&shell("nas", None)).unwrap();
        v.save_known_hosts("nas ssh-ed25519 AAAA\n").unwrap();
        v.save_sync_token(&pw("glpat-secret")).unwrap();
    });
    let report = world.enable(&a).unwrap();
    // vault.json, the node and known_hosts.
    assert_eq!(report.pushed, 3);
    assert_eq!(
        std::fs::read_to_string(a.root.join(".gitignore")).unwrap(),
        GITIGNORE
    );
    let files = world.remote_files();
    assert!(files.contains(&"vault.json".to_string()), "{files:?}");
    assert!(files.contains(&".gitattributes".to_string()));
    assert!(!files.iter().any(|f| f.contains("sync_token")), "{files:?}");
    let config = std::fs::read_to_string(a.root.join(".git").join("config")).unwrap();
    assert!(!config.contains("file://"), "{config}");
    assert_eq!(
        a.git(&world, &["log", "-1", "--format=%an <%ae> %s"]),
        "Helix <helix@local> Helix sync"
    );

    let b = world.clone_device("b");
    b.with(|v| {
        assert_eq!(names(v), ["nas"]);
        assert_eq!(v.known_hosts().unwrap(), "nas ssh-ed25519 AAAA\n");
        assert!(v.sync_token().unwrap().is_none());
        assert_eq!(v.vault_id().unwrap(), a.with(|a| a.vault_id().unwrap()));
    });
    // Nothing left over next to the vault folder.
    let siblings: Vec<_> = std::fs::read_dir(b.root.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(siblings, ["vault"]);
    // A sync with nothing new does nothing.
    assert_eq!(world.sync(&b), SyncReport::default());
}

#[test]
fn a_fetch_runs_no_automatic_maintenance_inside_the_network_timeout() {
    let world = world();
    let a = world.new_device("a");
    world.enable(&a).unwrap();
    // A clone's only command that would start `maintenance run --auto` (gc) is the fetch.
    let trace = world.dir.path().join("trace.txt");
    let git = world
        .git
        .clone()
        .env("GIT_TRACE", trace.display().to_string());
    let root = world.dir.path().join("b").join("vault");
    Engine::new(git)
        .clone_vault(
            &root,
            &world.remote,
            &pw("master"),
            &CancellationToken::new(),
        )
        .unwrap();
    let trace = std::fs::read_to_string(trace).unwrap();
    assert!(trace.contains("built-in: git fetch"), "{trace}");
    assert!(!trace.contains("maintenance run"), "{trace}");
    assert!(!trace.contains("gc --auto"), "{trace}");
}

#[test]
fn plain_trust_files_left_behind_are_never_committed() {
    let world = world();
    let a = world.new_device("a");
    world.enable(&a).unwrap();
    // A migration that could not delete the old plain files leaves them in the folder.
    std::fs::write(a.root.join("known_hosts"), "nas ssh-ed25519 AAAA\n").unwrap();
    std::fs::write(a.root.join("rdp_certs"), "{}").unwrap();
    a.with(|v| v.save_node(&shell("nas", None)).unwrap());
    world.sync(&a);
    let files = world.remote_files();
    assert!(files.iter().any(|f| f.starts_with("nodes/")), "{files:?}");
    assert!(!files.contains(&"known_hosts".to_string()), "{files:?}");
    assert!(!files.contains(&"rdp_certs".to_string()), "{files:?}");
}

#[test]
fn a_clone_moves_the_old_vault_aside_and_fails_cleanly() {
    let world = world();
    let a = world.new_device("a");
    world.enable(&a).unwrap();
    let engine = world.engine();
    let root = world.dir.path().join("b").join("vault");
    let old = Vault::create(&root, &pw("old"), KDF).unwrap();
    old.save_node(&shell("mine", None)).unwrap();
    drop(old);

    // A wrong password leaves nothing behind and the old vault as it was.
    let err = engine
        .clone_vault(
            &root,
            &world.remote,
            &pw("wrong"),
            &CancellationToken::new(),
        )
        .err()
        .unwrap();
    assert_eq!(err, SyncError::WrongPassword);
    let siblings = || -> Vec<String> {
        let mut s: Vec<String> = std::fs::read_dir(root.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        s.sort();
        s
    };
    assert_eq!(siblings(), ["vault"]);

    let cloned = engine
        .clone_vault(
            &root,
            &world.remote,
            &pw("master"),
            &CancellationToken::new(),
        )
        .unwrap();
    let (vault, backup) = cloned.install(&root).unwrap();
    let backup = backup.unwrap();
    assert!(
        backup
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("vault.bak-")
    );
    assert_eq!(vault.root(), root);
    assert!(names(&vault).is_empty());
    let old = Vault::unlock(&backup, &pw("old")).unwrap();
    assert_eq!(names(&old), ["mine"]);

    // An empty repository holds no vault.
    let empty = world.dir.path().join("empty.git");
    std::fs::create_dir(&empty).unwrap();
    world.git.run(&empty, &["init", "-q", "--bare"]).unwrap();
    let remote = Remote {
        url: format!("file://{}", empty.display().to_string().replace('\\', "/")),
        token: None,
    };
    let other = world.dir.path().join("c").join("vault");
    let err = engine
        .clone_vault(&other, &remote, &pw("master"), &CancellationToken::new())
        .err()
        .unwrap();
    assert_eq!(err, SyncError::NoVault);
    assert!(!other.parent().unwrap().exists() || siblings_of(&other).is_empty());
}

fn siblings_of(path: &Path) -> Vec<String> {
    std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn both_sides_edited_the_last_writer_wins_and_the_loser_is_kept() {
    let world = world();
    let a = world.new_device("a");
    let id = SnippetId::new();
    a.with(|v| put_snippet(v, id, "base", 100));
    world.enable(&a).unwrap();
    let b = world.clone_device("b");

    a.with(|v| put_snippet(v, id, "from a", 300));
    b.with(|v| put_snippet(v, id, "from b", 200));
    world.sync(&a);
    let report = world.sync(&b);
    assert_eq!(report.conflicts, 1);
    assert_eq!(report.pulled, 1);
    assert_eq!(report.changed_ids, [id.to_string()]);
    b.with(|v| {
        assert_eq!(v.load_snippets().unwrap()[0].name, "from a");
        let copies = v.conflict_copies().unwrap();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].name, "from b");
        assert_eq!(copies[0].copy_at, 200);
        assert_eq!(copies[0].current_at, Some(300));
    });
    // The merge commit has two parents; the copy stays on this device.
    assert_eq!(
        b.git(&world, &["rev-list", "--parents", "-n", "1", "HEAD"])
            .split(' ')
            .count(),
        3
    );
    assert!(!world.remote_files().iter().any(|f| f.contains("conflict")));
    // A picks up the merge by a fast-forward.
    let report = world.sync(&a);
    assert_eq!(report.conflicts, 0);
    a.with(|v| assert_eq!(v.load_snippets().unwrap()[0].name, "from a"));
}

#[test]
fn a_losing_version_with_a_negative_time_still_gets_a_listed_copy() {
    let world = world();
    let a = world.new_device("a");
    let id = SnippetId::new();
    a.with(|v| put_snippet(v, id, "base", 100));
    world.enable(&a).unwrap();
    let b = world.clone_device("b");

    a.with(|v| put_snippet(v, id, "from a", 300));
    // A version from a broken (or hostile) device, sealed with a negative `updated_at`.
    b.with(|v| put_snippet(v, id, "from b", -5));
    world.sync(&a);
    assert_eq!(world.sync(&b).conflicts, 1);
    b.with(|v| {
        assert_eq!(v.load_snippets().unwrap()[0].name, "from a");
        let copies = v.conflict_copies().unwrap();
        assert_eq!(copies.len(), 1);
        assert_eq!((copies[0].name.as_str(), copies[0].copy_at), ("from b", -5));
    });
}

#[test]
fn a_new_conflict_copy_never_replaces_an_older_one_with_the_same_name() {
    let world = world();
    let a = world.new_device("a");
    let id = SnippetId::new();
    a.with(|v| put_snippet(v, id, "base", 100));
    world.enable(&a).unwrap();
    let b = world.clone_device("b");

    a.with(|v| put_snippet(v, id, "from a", 300));
    b.with(|v| {
        put_snippet(v, id, "from b", 200);
        // A copy from an earlier conflict, at the same time as the version about to lose.
        let older = Snippet {
            id,
            name: "older copy".into(),
            body: "echo".into(),
            dialect: ScriptDialect::Sh,
        };
        let bytes = v.seal("snippet", &id.to_string(), 200, &older).unwrap();
        let path = v
            .root()
            .join(ItemKind::Snippet.conflict_path(&id.to_string(), 200));
        std::fs::write(path, bytes).unwrap();
    });
    world.sync(&a);
    assert_eq!(world.sync(&b).conflicts, 1);
    b.with(|v| {
        let mut copies: Vec<String> = v
            .conflict_copies()
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        copies.sort();
        assert_eq!(copies, ["from b", "older copy"]);
    });
}

#[test]
fn a_conflict_copy_that_cannot_be_written_never_costs_the_local_edit() {
    let world = world();
    let a = world.new_device("a");
    let id = SnippetId::new();
    a.with(|v| put_snippet(v, id, "base", 100));
    world.enable(&a).unwrap();
    let b = world.clone_device("b");

    a.with(|v| put_snippet(v, id, "from a", 300));
    b.with(|v| put_snippet(v, id, "from b", 200));
    world.sync(&a);
    // A folder where B's losing version must go: writing the conflict copy fails.
    let blocker = b
        .root
        .join(ItemKind::Snippet.conflict_path(&id.to_string(), 200));
    std::fs::create_dir(&blocker).unwrap();
    let result = world
        .engine()
        .sync(&*b.access, &world.remote, &CancellationToken::new());
    assert!(result.is_err(), "{result:?}");
    b.with(|v| assert_eq!(v.load_snippets().unwrap()[0].name, "from b"));

    // Once the copy can be written the merge goes through as usual.
    std::fs::remove_dir(&blocker).unwrap();
    assert_eq!(world.sync(&b).conflicts, 1);
    b.with(|v| {
        assert_eq!(v.load_snippets().unwrap()[0].name, "from a");
        let copies = v.conflict_copies().unwrap();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].name, "from b");
    });
}

#[test]
fn a_remote_version_that_does_not_open_never_replaces_a_readable_one() {
    let world = world();
    let a = world.new_device("a");
    let id = SnippetId::new();
    a.with(|v| {
        put_snippet(v, id, "mine", 100);
        v.save_known_hosts("nas ssh-ed25519 AAAA\n").unwrap();
    });
    world.enable(&a).unwrap();
    let b = world.clone_device("b");
    // A buggy device (or anyone with write access) pushes files that do not open.
    let snippet = ItemKind::Snippet.path(&id.to_string());
    for path in [snippet.as_str(), "known_hosts.enc"] {
        std::fs::write(a.root.join(path), b"\x00not sealed").unwrap();
    }
    world.sync(&a);
    let pushed = a.git(&world, &["rev-parse", "HEAD"]);

    // B is only behind, yet it does not fast-forward: its own merge keeps the readable
    // versions and names the others.
    let report = world.sync(&b);
    assert_eq!(report.unreadable, ["known_hosts.enc".to_string(), snippet]);
    assert_eq!(report.pulled, 0);
    assert!(report.changed_ids.is_empty());
    b.with(|v| {
        assert_eq!(v.known_hosts().unwrap(), "nas ssh-ed25519 AAAA\n");
        assert_eq!(v.load_snippets().unwrap()[0].name, "mine");
    });
    let parents = b.git(&world, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert!(
        parents.ends_with(&pushed),
        "a merge with A's commit: {parents}"
    );

    // B's push repaired the remote; A gets the readable versions back.
    world.sync(&a);
    a.with(|v| {
        assert_eq!(v.known_hosts().unwrap(), "nas ssh-ed25519 AAAA\n");
        assert_eq!(v.load_snippets().unwrap()[0].name, "mine");
    });
}

#[test]
fn an_edit_wins_over_a_delete_and_brings_its_parents_back() {
    let world = world();
    let a = world.new_device("a");
    let top = shell("top", None);
    let mid = shell("mid", Some(top.id));
    a.with(|v| {
        v.save_node(&top).unwrap();
        v.save_node(&mid).unwrap();
    });
    world.enable(&a).unwrap();
    let b = world.clone_device("b");

    // A deletes the chain; B adds a child under `mid` meanwhile.
    a.with(|v| {
        v.delete_node(mid.id).unwrap();
        v.delete_node(top.id).unwrap();
    });
    world.sync(&a);
    b.with(|v| v.save_node(&shell("leaf", Some(mid.id))).unwrap());
    let report = world.sync(&b);
    let restored: Vec<String> = report.restored.iter().map(|r| r.id.clone()).collect();
    let mut want = vec![top.id.to_string(), mid.id.to_string()];
    want.sort();
    assert_eq!(restored, want);
    b.with(|v| assert_eq!(names(v), ["leaf", "mid", "top"]));
    world.sync(&a);
    a.with(|v| assert_eq!(names(v), ["leaf", "mid", "top"]));
}

#[test]
fn an_edit_during_the_fetch_is_kept() {
    let world = world();
    let a = world.new_device("a");
    world.enable(&a).unwrap();
    let b = world.clone_device("b");
    a.with(|v| v.save_node(&shell("from a", None)).unwrap());
    world.sync(&a);

    // While B fetches (outside the lock) the user saves a node on B.
    let access = b.access.clone();
    let edited = Arc::new(AtomicUsize::new(0));
    let count = edited.clone();
    let engine = world.engine().with_phase_hook(Arc::new(move |phase| {
        if phase == Phase::Fetched && count.fetch_add(1, Ordering::SeqCst) == 0 {
            let guard = access.lock().unwrap();
            guard
                .as_ref()
                .unwrap()
                .save_node(&shell("during fetch", None))
                .unwrap();
        }
    }));
    engine
        .sync(&*b.access, &world.remote, &CancellationToken::new())
        .unwrap();
    assert_eq!(edited.load(Ordering::SeqCst), 1);
    b.with(|v| assert_eq!(names(v), ["during fetch", "from a"]));
    assert!(b.git(&world, &["status", "--porcelain"]).is_empty());
    world.sync(&a);
    a.with(|v| assert_eq!(names(v), ["during fetch", "from a"]));
}

#[test]
fn a_rejected_push_is_retried_then_given_up() {
    let world = world();
    let a = world.new_device("a");
    world.enable(&a).unwrap();
    let b = world.clone_device("b");
    let a = Arc::new(a);

    // Before B's first push, A pushes: B's push is rejected and B starts over.
    let pushes = Arc::new(AtomicUsize::new(0));
    let hook = {
        let (pushes, a, remote, git) = (
            pushes.clone(),
            a.clone(),
            world.remote.clone(),
            world.git.clone(),
        );
        move |always: bool| {
            let (pushes, a, remote, git) = (pushes.clone(), a.clone(), remote.clone(), git.clone());
            Arc::new(move |phase: Phase| {
                if phase == Phase::BeforePush {
                    let n = pushes.fetch_add(1, Ordering::SeqCst);
                    if always || n == 0 {
                        a.with(|v| v.save_node(&shell(&format!("a{n}"), None)).unwrap());
                        Engine::new(git.clone())
                            .sync(&*a.access, &remote, &CancellationToken::new())
                            .unwrap();
                    }
                }
            })
        }
    };
    b.with(|v| v.save_node(&shell("b", None)).unwrap());
    world
        .engine()
        .with_phase_hook(hook(false))
        .sync(&*b.access, &world.remote, &CancellationToken::new())
        .unwrap();
    assert_eq!(pushes.load(Ordering::SeqCst), 2);
    b.with(|v| assert_eq!(names(v), ["a0", "b"]));

    pushes.store(0, Ordering::SeqCst);
    b.with(|v| v.save_node(&shell("b2", None)).unwrap());
    let err = world
        .engine()
        .with_phase_hook(hook(true))
        .sync(&*b.access, &world.remote, &CancellationToken::new())
        .unwrap_err();
    assert_eq!(err, SyncError::Rejected);
    assert_eq!(pushes.load(Ordering::SeqCst), 4);
}

#[test]
fn another_vault_is_refused() {
    let world = world();
    let a = world.new_device("a");
    world.enable(&a).unwrap();
    let c = world.new_device("c");
    assert_eq!(world.enable(&c).unwrap_err(), SyncError::ForeignVault);
    // C's own data is untouched.
    c.with(|v| assert!(v.load_nodes().unwrap().is_empty()));
}

#[test]
fn a_password_changed_elsewhere_is_reported_and_the_vault_keeps_working() {
    let world = world();
    let a = world.new_device("a");
    a.with(|v| v.save_node(&shell("nas", None)).unwrap());
    world.enable(&a).unwrap();
    let b = world.clone_device("b");

    a.with(|v| v.change_password(&pw("new master"), KDF).unwrap());
    world.sync(&a);
    let report = world.sync(&b);
    assert!(report.password_changed);
    assert_eq!(report.pulled, 1);
    b.with(|v| {
        assert_eq!(names(v), ["nas"]);
        v.save_node(&shell("after", None)).unwrap();
    });
    Vault::unlock(&b.root, &pw("new master")).unwrap();
    // Only B changed something now: no banner.
    assert!(!world.sync(&b).password_changed);
}

#[test]
fn crlf_bytes_arrive_unchanged() {
    let world = world();
    let a = world.new_device("a");
    world.enable(&a).unwrap();
    let b = world.clone_device("b");
    let id = SnippetId::new().to_string();
    let path = ItemKind::Snippet.path(&id);
    let bytes = b"\x00\r\nline\r\n\r\nend\n\r".to_vec();
    let file = a.root.join(&path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, &bytes).unwrap();
    world.sync(&a);
    world.sync(&b);
    assert_eq!(std::fs::read(b.root.join(&path)).unwrap(), bytes);
}

#[test]
fn a_half_finished_merge_is_cleaned_up() {
    let world = world();
    let a = world.new_device("a");
    world.enable(&a).unwrap();
    let b = world.clone_device("b");
    a.with(|v| v.save_node(&shell("a", None)).unwrap());
    world.sync(&a);
    b.with(|v| v.save_node(&shell("b", None)).unwrap());
    // B crashed in the middle of a merge: MERGE_HEAD is set, a file is half handled.
    b.git(&world, &["add", "-A"]);
    b.git(&world, &["commit", "-q", "-m", "local"]);
    world
        .git
        .run_network(
            &b.root,
            &[
                "fetch",
                "-q",
                &world.remote.url,
                "+refs/heads/main:refs/remotes/helix/main",
            ],
            None,
            &CancellationToken::new(),
        )
        .unwrap();
    b.git(
        &world,
        &[
            "merge",
            "-q",
            "--no-ff",
            "--no-commit",
            "-s",
            "ours",
            "refs/remotes/helix/main",
        ],
    );
    assert!(b.root.join(".git").join("MERGE_HEAD").exists());

    world.sync(&b);
    assert!(!b.root.join(".git").join("MERGE_HEAD").exists());
    b.with(|v| assert_eq!(names(v), ["a", "b"]));
    world.sync(&a);
    a.with(|v| assert_eq!(names(v), ["a", "b"]));
}

#[test]
fn histories_without_a_common_commit_still_merge() {
    let world = world();
    let a = world.new_device("a");
    a.with(|v| v.save_node(&shell("a", None)).unwrap());
    // B is a copy of A's vault folder made before sync was on (same vault id, no .git).
    a.with(|v| v.ensure_vault_id().unwrap());
    let b_root = world.dir.path().join("b").join("vault");
    copy_dir(&a.root, &b_root);
    let b = device(
        b_root.clone(),
        Vault::unlock(&b_root, &pw("master")).unwrap(),
    );
    b.with(|v| v.save_node(&shell("b", None)).unwrap());

    world.enable(&a).unwrap();
    world.enable(&b).unwrap();
    b.with(|v| assert_eq!(names(v), ["a", "b"]));
    world.sync(&a);
    a.with(|v| assert_eq!(names(v), ["a", "b"]));
}

#[test]
fn a_locked_vault_stops_the_sync() {
    let world = world();
    let a = world.new_device("a");
    world.enable(&a).unwrap();
    // A cancelled sync (the vault is being locked) stops at the fetch.
    let cancel = CancellationToken::new();
    cancel.cancel();
    let err = world
        .engine()
        .sync(&*a.access, &world.remote, &cancel)
        .unwrap_err();
    assert_eq!(err, SyncError::Git(GitError::Cancelled));
    *a.access.lock().unwrap() = None;
    let err = world
        .engine()
        .sync(&*a.access, &world.remote, &CancellationToken::new())
        .unwrap_err();
    assert_eq!(err, SyncError::Locked);
}

#[test]
fn the_token_reaches_git_only_through_askpass() {
    // The token is not on the command line: a URL with a token is never built.
    let remote = Remote {
        url: "https://git.example.com/v.git".into(),
        token: Some(pw("glpat-secret")),
    };
    assert!(!format!("{remote:?}").contains("glpat"));
    assert_eq!(remote.token.unwrap().expose_secret(), "glpat-secret");
}

#[test]
fn a_remote_cannot_plant_files_outside_the_vault() {
    let world = world();
    let a = world.new_device("a");
    a.with(|v| v.save_sync_token(&pw("token-of-a")).unwrap());
    world.enable(&a).unwrap();
    let token = std::fs::read(a.root.join("sync_token.enc")).unwrap();
    let b = world.clone_device("b");
    b.with(|v| v.save_node(&shell("from-b", None)).unwrap());
    world.sync(&b);

    // Someone with write access commits a token, a conflict copy, a temp file, an
    // unknown file and other Git settings.
    let rogue = world.dir.path().join("rogue");
    world
        .git
        .run(
            world.dir.path(),
            &["clone", "-q", &world.remote.url, "rogue"],
        )
        .unwrap();
    let id = NodeId::new().to_string();
    let planted = [
        "sync_token.enc".to_string(),
        format!("nodes/{id}.conflict-5.json.enc"),
        "vault.json.tmp".to_string(),
        "notes.txt".to_string(),
    ];
    for path in &planted {
        std::fs::write(rogue.join(path), b"planted").unwrap();
    }
    std::fs::write(rogue.join(".gitignore"), "").unwrap();
    std::fs::write(
        rogue.join(".gitattributes"),
        "* text
",
    )
    .unwrap();
    world.git.run(&rogue, &["add", "-A", "-f"]).unwrap();
    world.git.run(&rogue, &["commit", "-q", "-m", "x"]).unwrap();
    world
        .git
        .run(&rogue, &["push", "-q", "origin", "main"])
        .unwrap();

    // A clone ignores them.
    let c = world.clone_device("c");
    for path in &planted {
        assert!(!c.root.join(path).exists(), "{path}");
    }
    assert_eq!(
        std::fs::read_to_string(c.root.join(".gitignore")).unwrap(),
        GITIGNORE
    );
    c.with(|v| assert_eq!(names(v), ["from-b"]));

    // A was only behind (a fast-forward before): B's node arrives, nothing else.
    let report = world.sync(&a);
    assert_eq!(report.pulled, 1);
    a.with(|v| assert_eq!(names(v), ["from-b"]));
    assert_eq!(std::fs::read(a.root.join("sync_token.enc")).unwrap(), token);
    for path in &planted[1..] {
        assert!(!a.root.join(path).exists(), "{path}");
    }
    assert_eq!(
        std::fs::read_to_string(a.root.join(".gitignore")).unwrap(),
        GITIGNORE
    );
    assert_eq!(
        std::fs::read_to_string(a.root.join(".gitattributes")).unwrap(),
        GITATTRIBUTES
    );
    // A's push takes them off the remote again; every device keeps syncing.
    let files = world.remote_files();
    for path in &planted {
        assert!(!files.contains(path), "{path} in {files:?}");
    }
    assert!(files.contains(&".gitignore".to_string()));
    world.sync(&b);
    world.sync(&c);
    b.with(|v| assert_eq!(names(v), ["from-b"]));
    assert_eq!(world.sync(&a), SyncReport::default());
}

#[test]
fn remote_git_attributes_never_change_the_bytes() {
    for attributes in [
        "* working-tree-encoding=UTF-16LE\n* ident\n",
        // Set without a value: git refuses it as an encoding.
        "* working-tree-encoding\n",
    ] {
        attributes_keep_the_bytes(attributes);
    }
}

/// Someone with write access commits `attributes`, which would rewrite files on
/// checkout, and an item with a keyword `ident` expands: every device still has each
/// synced file exactly as it is in the repository.
fn attributes_keep_the_bytes(attributes: &str) {
    let world = world();
    let a = world.new_device("a");
    a.with(|v| {
        v.save_node(&shell("nas", None)).unwrap();
        v.save_known_hosts("nas ssh-ed25519 AAAA\n").unwrap();
    });
    world.enable(&a).unwrap();
    let rogue = world.dir.path().join("rogue");
    world
        .git
        .run(
            world.dir.path(),
            &["clone", "-q", &world.remote.url, "rogue"],
        )
        .unwrap();
    // The rogue's own commit stores the bytes as they are.
    std::fs::write(
        rogue.join(".git").join("info").join("attributes"),
        "* -text -ident -working-tree-encoding\n",
    )
    .unwrap();
    let item = ItemKind::Snippet.path(&SnippetId::new().to_string());
    std::fs::create_dir_all(rogue.join("snippets")).unwrap();
    std::fs::write(rogue.join(&item), b"$Id$ \xff\xfe\x00\r\n").unwrap();
    std::fs::write(rogue.join(".gitattributes"), attributes).unwrap();
    world.git.run(&rogue, &["add", "-A"]).unwrap();
    world.git.run(&rogue, &["commit", "-q", "-m", "x"]).unwrap();
    world
        .git
        .run(&rogue, &["push", "-q", "origin", "main"])
        .unwrap();
    let blobs: Vec<(String, Vec<u8>)> = world
        .remote_files()
        .into_iter()
        .filter(|path| helix_sync::merge::is_synced(path))
        .map(|path| {
            let spec = format!("main:{path}");
            let blob = world.git.run(&world.bare(), &["cat-file", "blob", &spec]);
            (path, blob.unwrap().stdout)
        })
        .collect();
    // The files plus the markers in `nodes/` and `secrets/`.
    assert_eq!(blobs.len(), 6, "{attributes}: {blobs:?}");
    let same = |device: &Device| {
        for (path, blob) in &blobs {
            let file = std::fs::read(device.root.join(path)).unwrap();
            assert_eq!(&file, blob, "{attributes}: {path}");
        }
    };

    let c = world.clone_device("c");
    same(&c);
    c.with(|v| assert_eq!(v.known_hosts().unwrap(), "nas ssh-ed25519 AAAA\n"));
    world.sync(&a);
    same(&a);
    world.sync(&c);
    same(&c);
}

#[test]
fn a_vault_folder_without_a_repository_is_not_synced() {
    // Sync is on in the settings, but this vault never was a repository (a copied
    // settings file): nothing is written, and git never looks in a parent folder.
    let world = world();
    let a = world.new_device("a");
    let err = world
        .engine()
        .sync(&*a.access, &world.remote, &CancellationToken::new())
        .unwrap_err();
    assert!(matches!(err, SyncError::Vault(_)), "{err:?}");
    assert!(!a.root.join(".git").exists());
    assert!(!a.root.join(".gitignore").exists());
}

#[test]
fn a_stale_index_lock_is_removed() {
    let world = world();
    let a = world.new_device("a");
    world.enable(&a).unwrap();
    a.with(|v| v.save_node(&shell("a", None)).unwrap());
    let lock = a.root.join(".git").join("index.lock");
    // A fresh lock may belong to a git that runs right now: left alone.
    std::fs::write(&lock, b"").unwrap();
    let err = world
        .engine()
        .sync(&*a.access, &world.remote, &CancellationToken::new())
        .unwrap_err();
    assert!(
        matches!(err, SyncError::Git(GitError::Failed(_))),
        "{err:?}"
    );
    assert!(lock.exists());
    // One older than the network timeout was left by a crash: removed.
    let old = SystemTime::now() - Duration::from_secs(120);
    std::fs::File::options()
        .write(true)
        .open(&lock)
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert_eq!(world.sync(&a).pushed, 1);
    assert!(!lock.exists());
}

#[test]
fn a_missing_item_folder_stops_the_sync_instead_of_deleting_its_items() {
    let world = world();
    let a = world.new_device("a");
    a.with(|v| {
        v.save_node(&shell("nas", None)).unwrap();
        let meta = SecretMeta {
            id: SecretRef::new(),
            label: "pw".into(),
            kind: SecretKind::Password,
        };
        v.save_secret(&meta, &pw("secret")).unwrap();
        put_snippet(v, SnippetId::new(), "s", 100);
    });
    world.enable(&a).unwrap();
    for kind in ItemKind::ALL {
        let dir = a.root.join(kind.dir());
        let aside = a.root.with_file_name("aside");
        std::fs::rename(&dir, &aside).unwrap();
        let result = world
            .engine()
            .sync(&*a.access, &world.remote, &CancellationToken::new());
        let prefix = format!("{}/", kind.dir());
        assert!(
            world.remote_files().iter().any(|f| f.starts_with(&prefix)),
            "{prefix} was deleted on the remote: {result:?}"
        );
        assert_eq!(result, Err(SyncError::MissingFolder(kind.dir())));
        std::fs::rename(&aside, &dir).unwrap();
    }
    assert_eq!(world.sync(&a), SyncReport::default());
}

#[test]
fn a_folder_recreated_by_a_save_still_stops_the_sync() {
    let world = world();
    let a = world.new_device("a");
    a.with(|v| v.save_node(&shell("nas", None)).unwrap());
    world.enable(&a).unwrap();
    let before = world.remote_files();
    std::fs::remove_dir_all(a.root.join(ItemKind::Node.dir())).unwrap();
    // The save makes the folder again, without its marker.
    a.with(|v| v.save_node(&shell("new", None)).unwrap());
    let result = world
        .engine()
        .sync(&*a.access, &world.remote, &CancellationToken::new());
    assert_eq!(result, Err(SyncError::MissingFolder(ItemKind::Node.dir())));
    assert_eq!(world.remote_files(), before);
}

#[test]
fn a_pull_brings_the_folder_marker_to_the_other_device() {
    let world = world();
    let a = world.new_device("a");
    world.enable(&a).unwrap();
    a.with(|v| v.save_node(&shell("nas", None)).unwrap());
    world.sync(&a);
    let b = world.clone_device("b");
    let marker = format!("{}/.helix-folder", ItemKind::Node.dir());
    assert!(b.root.join(&marker).is_file());
    // A kind that appears later reaches b through a pull, not the clone.
    a.with(|v| put_snippet(v, SnippetId::new(), "s", 100));
    world.sync(&a);
    world.sync(&b);
    let marker = format!("{}/.helix-folder", ItemKind::Snippet.dir());
    assert!(b.root.join(&marker).is_file());
    assert_eq!(world.sync(&b), SyncReport::default());
}

#[test]
fn deleting_the_last_item_of_a_kind_still_syncs() {
    let world = world();
    let a = world.new_device("a");
    let node = shell("nas", None);
    a.with(|v| v.save_node(&node).unwrap());
    world.enable(&a).unwrap();
    let b = world.clone_device("b");
    a.with(|v| v.delete_node(node.id).unwrap());
    // The vault keeps the (now empty) folder, so the guard lets the delete through.
    assert!(a.root.join("nodes").is_dir());
    assert_eq!(world.sync(&a).pushed, 1);
    let nodes: Vec<String> = world
        .remote_files()
        .into_iter()
        .filter(|f| f.starts_with("nodes/"))
        .collect();
    assert_eq!(nodes, ["nodes/.helix-folder"]);
    // A fast-forward that empties the folder lets git remove it; HEAD has no such
    // files either, so the next syncs go on.
    world.sync(&b);
    b.with(|v| assert!(names(v).is_empty()));
    world.sync(&b);
    world.sync(&a);
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}
