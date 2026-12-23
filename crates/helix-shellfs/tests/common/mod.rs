#![allow(dead_code)]
//! Helpers shared by the live tests (Docker containers and WSL distributions).

use helix_fs::transfer::{self, Choice, Conflict, Event, Mode, Observer, Transfer};
use helix_fs::{FileSystem, FsError, FsPath, Kind, LocalFs};
use helix_shellfs::ShellFileSystem;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

pub struct Quiet;

#[async_trait::async_trait]
impl Observer for Quiet {
    fn event(&self, _event: Event) {}
    async fn conflict(&self, _conflict: Conflict) -> Choice {
        Choice::Cancel
    }
}

pub fn p(s: &str) -> FsPath {
    FsPath::new(s).unwrap()
}

/// Creates the test tree under `root` (run as the default user, from any folder).
pub fn setup_script(root: &str) -> String {
    format!(
        "mkdir -p '{root}/sub' && cd '{root}' && echo hi > 'a b.txt' && echo x > .hidden          && echo y > ./-dash && ln -s 'a b.txt' link && ln -s missing broken && chmod 640 'a b.txt'"
    )
}

/// Every FileSystem operation under `root`, which holds `setup_script(root)`.
pub async fn exercise_fs(fs: &ShellFileSystem, root: &str, label: &str) {
    // list: spaces, dotfiles, a leading dash, links, a broken link
    let mut entries = fs.list(&p(root)).await.unwrap();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["-dash", ".hidden", "a b.txt", "broken", "link", "sub"],
        "{label}"
    );
    let get = |n: &str| entries.iter().find(|e| e.name == n).unwrap().clone();
    assert_eq!(get("a b.txt").kind, Kind::File);
    assert_eq!(get("a b.txt").size, Some(3));
    assert_eq!(get("a b.txt").mode, Some(0o640));
    assert!(get(".hidden").hidden);
    assert_eq!(get("sub").kind, Kind::Dir);
    assert_eq!(get("link").resolved, Some(Kind::File));
    assert_eq!(get("link").link_target.as_deref(), Some("a b.txt"));
    assert_eq!(get("broken").resolved, None);
    assert!(
        matches!(
            fs.list(&p(&format!("{root}/nope"))).await,
            Err(FsError::NotFound(_))
        ),
        "{label}"
    );
    assert!(
        fs.list(&p(&format!("{root}/sub")))
            .await
            .unwrap()
            .is_empty(),
        "{label}"
    );

    // stat, realpath
    assert_eq!(
        fs.stat(&p(&format!("{root}/a b.txt"))).await.unwrap().size,
        Some(3)
    );
    assert_eq!(
        fs.realpath(&p(&format!("{root}/link")))
            .await
            .unwrap()
            .as_str(),
        &format!("{root}/a b.txt")
    );
    assert!(matches!(
        fs.realpath(&p(&format!("{root}/broken"))).await,
        Err(FsError::NotFound(_))
    ));
    assert!(matches!(
        fs.stat(&p(&format!("{root}/nope"))).await,
        Err(FsError::NotFound(_))
    ));

    // write then read a binary file of a few MB
    let data: Vec<u8> = (0..3 * 1024 * 1024u32)
        .map(|i| (i * 31 % 251) as u8)
        .collect();
    let mut w = fs.open_write(&p(&format!("{root}/bin.dat"))).await.unwrap();
    w.write_all(&data).await.unwrap();
    w.shutdown().await.unwrap();
    let mut back = Vec::new();
    fs.open_read(&p(&format!("{root}/bin.dat")))
        .await
        .unwrap()
        .read_to_end(&mut back)
        .await
        .unwrap();
    assert!(
        back == data,
        "{label}: binary round trip differs ({} vs {} bytes)",
        back.len(),
        data.len()
    );
    let mut none = Vec::new();
    let err = fs
        .open_read(&p(&format!("{root}/nope")))
        .await
        .unwrap()
        .read_to_end(&mut none)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{label}");

    // open_write returns only once the file exists: a set_mode right after it (a
    // separate command, as the transfer engine does on replace) is never lost.
    for i in 0..5 {
        let path = p(&format!("{root}/mode-{i}.txt"));
        let mut w = fs.open_write(&path).await.unwrap();
        fs.set_mode(&path, 0o700).await.unwrap();
        w.write_all(b"content").await.unwrap();
        w.shutdown().await.unwrap();
        assert_eq!(fs.stat(&path).await.unwrap().mode, Some(0o700), "{label}");
        assert_eq!(fs.stat(&path).await.unwrap().size, Some(7), "{label}");
        fs.remove(&path, false).await.unwrap();
    }

    // /proc: entries vanish between the glob and the stat; the listing still works
    let procs = fs.list(&p("/proc")).await.expect("list /proc");
    assert!(!procs.is_empty(), "{label}");

    // mkdir, copy, rename, chmod, set_modified, remove
    fs.mkdir(&p(&format!("{root}/new"))).await.unwrap();
    assert!(matches!(
        fs.mkdir(&p(&format!("{root}/new"))).await,
        Err(FsError::AlreadyExists(_))
    ));
    fs.copy(
        &p(&format!("{root}/a b.txt")),
        &p(&format!("{root}/new/copy.txt")),
    )
    .await
    .unwrap();
    fs.rename(
        &p(&format!("{root}/new/copy.txt")),
        &p(&format!("{root}/new/moved.txt")),
    )
    .await
    .unwrap();
    fs.set_mode(&p(&format!("{root}/new/moved.txt")), 0o600)
        .await
        .unwrap();
    assert_eq!(
        fs.stat(&p(&format!("{root}/new/moved.txt")))
            .await
            .unwrap()
            .mode,
        Some(0o600)
    );
    fs.set_modified(&p(&format!("{root}/new/moved.txt")), 1_600_000_000)
        .await
        .unwrap();
    assert_eq!(
        fs.stat(&p(&format!("{root}/new/moved.txt")))
            .await
            .unwrap()
            .modified,
        Some(1_600_000_000)
    );
    assert!(matches!(
        fs.remove(&p(&format!("{root}/new")), false).await,
        Err(FsError::NotEmpty(_))
    ));
    fs.remove(&p(&format!("{root}/new")), true).await.unwrap();
    fs.remove(&p(&format!("{root}/-dash")), false)
        .await
        .unwrap();
    assert!(matches!(
        fs.remove(&p(&format!("{root}/-dash")), false).await,
        Err(FsError::NotFound(_))
    ));

    // transfer engine: up and back down
    let local = tempfile::tempdir().unwrap();
    std::fs::write(local.path().join("up.bin"), &data).unwrap();
    std::fs::create_dir(local.path().join("back")).unwrap();
    let local_root = LocalFs::from_native(local.path()).unwrap();
    let up = Transfer {
        src: &LocalFs,
        dst: fs,
        same_fs: false,
        sources: vec![local_root.join("up.bin")],
        target_dir: p(root),
        mode: Mode::Copy,
    };
    assert_eq!(
        transfer::run(up, &Quiet, &CancellationToken::new())
            .await
            .copied,
        1,
        "{label}"
    );
    let down = Transfer {
        src: fs,
        dst: &LocalFs,
        same_fs: false,
        sources: vec![p(&format!("{root}/up.bin"))],
        target_dir: local_root.join("back"),
        mode: Mode::Copy,
    };
    assert_eq!(
        transfer::run(down, &Quiet, &CancellationToken::new())
            .await
            .copied,
        1,
        "{label}"
    );
    assert!(
        std::fs::read(local.path().join("back/up.bin")).unwrap() == data,
        "{label}"
    );
}

/// Permission errors as a user without access: `locked` (mode 000) and `ro` (mode 555)
/// exist and belong to someone else.
pub async fn exercise_permissions(nobody: &ShellFileSystem, locked: &str, ro: &str, label: &str) {
    assert!(
        matches!(
            nobody.list(&p(locked)).await,
            Err(FsError::PermissionDenied(_))
        ),
        "{label}"
    );
    assert!(
        matches!(
            nobody.mkdir(&p(&format!("{ro}/d"))).await,
            Err(FsError::PermissionDenied(_))
        ),
        "{label}"
    );
    // open_write waits until the file is open, so an open error surfaces right away.
    let err = nobody
        .open_write(&p(&format!("{ro}/f")))
        .await
        .err()
        .expect("opening a file in a read-only folder should fail");
    assert!(
        matches!(err, FsError::PermissionDenied(_)),
        "{label}: {err}"
    );
}
