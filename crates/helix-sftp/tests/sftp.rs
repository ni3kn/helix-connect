mod support;

use helix_fs::transfer::{self, Choice, Conflict, Event, Mode, Observer, Transfer};
use helix_fs::{FileSystem, FsError, FsPath, Kind, LocalFs};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

fn p(s: &str) -> FsPath {
    FsPath::new(s).unwrap()
}

#[tokio::test]
async fn lists_stats_and_reads_home() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), b"abc").unwrap();
    std::fs::write(dir.path().join(".env"), b"").unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    let fs = support::connect(dir.path()).await;
    assert_eq!(fs.home().await.unwrap(), FsPath::root());
    let mut entries = fs.list(&FsPath::root()).await.unwrap();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, [".env", "a.txt", "sub"]);
    assert!(entries[0].hidden);
    assert_eq!(entries[1].kind, Kind::File);
    assert_eq!(entries[1].size, Some(3));
    assert_eq!(entries[2].kind, Kind::Dir);
    assert_eq!(fs.stat(&p("/a.txt")).await.unwrap().size, Some(3));
    assert!(matches!(
        fs.stat(&p("/nope")).await,
        Err(FsError::NotFound(_))
    ));
    assert!(fs.caps().chmod && !fs.caps().server_copy);
}

#[tokio::test]
async fn writes_reads_renames_and_removes() {
    let dir = tempfile::tempdir().unwrap();
    let fs = support::connect(dir.path()).await;
    let mut w = fs.open_write(&p("/f.bin")).await.unwrap();
    w.write_all(b"hello sftp").await.unwrap();
    w.shutdown().await.unwrap();
    let mut r = fs.open_read(&p("/f.bin")).await.unwrap();
    let mut out = Vec::new();
    r.read_to_end(&mut out).await.unwrap();
    assert_eq!(out, b"hello sftp");

    fs.mkdir(&p("/d")).await.unwrap();
    assert!(matches!(
        fs.mkdir(&p("/d")).await,
        Err(FsError::AlreadyExists(_))
    ));
    fs.rename(&p("/f.bin"), &p("/d/g.bin")).await.unwrap();
    assert!(dir.path().join("d/g.bin").exists());
    assert!(matches!(
        fs.remove(&p("/d"), false).await,
        Err(FsError::NotEmpty(_))
    ));
    fs.remove(&p("/d"), true).await.unwrap();
    assert!(!dir.path().join("d").exists());
    assert!(matches!(
        fs.copy(&p("/x"), &p("/y")).await,
        Err(FsError::Unsupported(_))
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn chmod_and_symlinks() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("real")).unwrap();
    std::fs::write(dir.path().join("f"), b"x").unwrap();
    std::os::unix::fs::symlink("real", dir.path().join("link")).unwrap();
    let fs = support::connect(dir.path()).await;
    fs.set_mode(&p("/f"), 0o600).await.unwrap();
    let mode = std::fs::metadata(dir.path().join("f"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let link = fs.stat(&p("/link")).await.unwrap();
    assert_eq!(link.kind, Kind::Symlink);
    assert_eq!(link.resolved, Some(Kind::Dir));
    assert_eq!(link.link_target.as_deref(), Some("real"));
    let listed = fs.list(&FsPath::root()).await.unwrap();
    let link = listed.iter().find(|e| e.name == "link").unwrap();
    assert_eq!(link.effective_kind(), Kind::Dir);
    assert!(
        link.owner.is_some(),
        "uid as a number when the server sends no names"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn realpath_resolves_links_through_linked_folders() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("real")).unwrap();
    std::fs::write(dir.path().join("real/f"), b"x").unwrap();
    std::os::unix::fs::symlink("real", dir.path().join("via")).unwrap();
    std::os::unix::fs::symlink("../via/f", dir.path().join("real/link")).unwrap();
    std::os::unix::fs::symlink("nowhere", dir.path().join("dead")).unwrap();
    let fs = support::connect(dir.path()).await;
    assert_eq!(fs.realpath(&p("/via/link")).await.unwrap(), p("/real/f"));
    assert!(fs.realpath(&p("/dead")).await.is_err());
}

#[tokio::test]
async fn recursive_remove_of_nested_folders() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("d/a/b")).unwrap();
    std::fs::write(dir.path().join("d/a/b/f"), b"x").unwrap();
    std::fs::create_dir(dir.path().join("d/c")).unwrap();
    let fs = support::connect(dir.path()).await;
    fs.remove(&p("/d"), true).await.unwrap();
    assert!(!dir.path().join("d").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn recursive_remove_removes_links_not_targets() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("keep")).unwrap();
    std::fs::write(dir.path().join("keep/f"), b"x").unwrap();
    std::fs::create_dir(dir.path().join("d")).unwrap();
    std::os::unix::fs::symlink("../keep", dir.path().join("d/link")).unwrap();
    let fs = support::connect(dir.path()).await;
    fs.remove(&p("/d"), true).await.unwrap();
    assert!(!dir.path().join("d").exists());
    assert!(dir.path().join("keep/f").exists());
}

#[tokio::test]
async fn entries_without_type_bits_are_stat_ed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("notype/inner")).unwrap();
    std::fs::write(dir.path().join("notype/inner/f"), b"x").unwrap();
    std::fs::create_dir(dir.path().join("notype2")).unwrap();
    let fs = support::connect(dir.path()).await;
    let listed = fs.list(&FsPath::root()).await.unwrap();
    assert!(listed.iter().all(|e| e.kind == Kind::Dir));
    fs.remove(&p("/notype"), true).await.unwrap();
    assert!(!dir.path().join("notype").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn broken_symlink_has_no_size_or_target_kind() {
    let dir = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("missing", dir.path().join("dead")).unwrap();
    let fs = support::connect(dir.path()).await;
    let stat = fs.stat(&p("/dead")).await.unwrap();
    assert_eq!(stat.kind, Kind::Symlink);
    assert_eq!(stat.size, None);
    assert_eq!(stat.resolved, None);
    let listed = fs.list(&FsPath::root()).await.unwrap();
    assert_eq!(listed[0].size, None);
}

#[tokio::test]
async fn a_closed_connection_is_disconnected() {
    let dir = tempfile::tempdir().unwrap();
    let (fs, pipe) = support::connect_cuttable(dir.path()).await;
    fs.list(&FsPath::root()).await.unwrap();
    pipe.abort();
    let _ = pipe.await;
    // The first call may still see the pipe close; every call after it finds the session closed.
    let _ = fs.list(&FsPath::root()).await;
    let error = fs.list(&FsPath::root()).await.unwrap_err();
    assert!(matches!(error, FsError::Disconnected(_)), "{error:?}");
}

#[tokio::test]
async fn maps_server_errors() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("full")).unwrap();
    std::fs::write(dir.path().join("full/f"), b"x").unwrap();
    std::fs::write(dir.path().join("a"), b"a").unwrap();
    std::fs::write(dir.path().join("b"), b"b").unwrap();
    let fs = support::connect(dir.path()).await;
    assert!(matches!(
        fs.remove(&p("/full"), false).await,
        Err(FsError::NotEmpty(_))
    ));
    assert!(matches!(
        fs.rename(&p("/a"), &p("/b")).await,
        Err(FsError::AlreadyExists(_))
    ));
    assert!(matches!(
        fs.rename(&p("/nope"), &p("/c")).await,
        Err(FsError::NotFound(_))
    ));
    assert!(matches!(
        fs.mkdir(&p("/denied")).await,
        Err(FsError::PermissionDenied(_))
    ));
    assert!(matches!(
        fs.list(&p("/denied")).await,
        Err(FsError::PermissionDenied(_))
    ));
}

struct Quiet;

#[async_trait::async_trait]
impl Observer for Quiet {
    fn event(&self, _event: Event) {}
    async fn conflict(&self, _conflict: Conflict) -> Choice {
        Choice::Cancel
    }
}

#[tokio::test]
async fn twenty_megabytes_up_and_down_unchanged() {
    let local = tempfile::tempdir().unwrap();
    let remote = tempfile::tempdir().unwrap();
    let data: Vec<u8> = (0..20 * 1024 * 1024u32)
        .map(|i| (i * 31 % 251) as u8)
        .collect();
    std::fs::write(local.path().join("big.bin"), &data).unwrap();
    std::fs::create_dir(local.path().join("back")).unwrap();
    let sftp = support::connect(remote.path()).await;
    let local_root = LocalFs::from_native(local.path()).unwrap();

    let up = Transfer {
        src: &LocalFs,
        dst: &sftp,
        same_fs: false,
        sources: vec![local_root.join("big.bin")],
        target_dir: FsPath::root(),
        mode: Mode::Copy,
    };
    let summary = transfer::run(up, &Quiet, &CancellationToken::new()).await;
    assert_eq!(summary.copied, 1);
    assert_eq!(std::fs::read(remote.path().join("big.bin")).unwrap(), data);

    let down = Transfer {
        src: &sftp,
        dst: &LocalFs,
        same_fs: false,
        sources: vec![p("/big.bin")],
        target_dir: local_root.join("back"),
        mode: Mode::Copy,
    };
    let summary = transfer::run(down, &Quiet, &CancellationToken::new()).await;
    assert_eq!(summary.copied, 1);
    assert_eq!(
        std::fs::read(local.path().join("back/big.bin")).unwrap(),
        data
    );
}

#[tokio::test]
async fn set_modified_sets_the_file_time() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("f"), b"x").unwrap();
    let fs = support::connect(dir.path()).await;
    fs.set_modified(&p("/f"), 1_600_000_000).await.unwrap();
    let modified = std::fs::metadata(dir.path().join("f"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert_eq!(modified, 1_600_000_000);
    assert_eq!(
        fs.stat(&p("/f")).await.unwrap().modified,
        Some(1_600_000_000)
    );
}
