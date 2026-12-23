//! Small operations the UI runs directly (rename, delete, permissions), kept here so the
//! Tauri commands stay thin.

use crate::error::{FsError, Result};
use crate::names::exists;
use crate::path::FsPath;
use crate::types::{FileSystem, Kind};

/// Renames without ever replacing: `AlreadyExists` if `to` is taken.
pub async fn rename_new(fs: &dyn FileSystem, from: &FsPath, to: &FsPath) -> Result<()> {
    if from == to {
        return Ok(());
    }
    // On a case-insensitive file system a case-only change finds the file itself.
    if !fs.same_path(from, to) && exists(fs, to).await? {
        return Err(FsError::AlreadyExists(to.to_string()));
    }
    fs.rename(from, to).await
}

/// Removes every path; folders with everything in them. Stops at the first error.
pub async fn remove_all(fs: &dyn FileSystem, paths: &[FsPath]) -> Result<()> {
    for path in paths {
        let entry = fs.stat(path).await?;
        fs.remove(path, entry.kind == Kind::Dir).await?;
    }
    Ok(())
}

/// Sets `mode` on every path and, with `recursive`, on everything inside folders (not
/// following symlinks). A folder is changed after its contents: a mode without the x bit
/// would otherwise lock Helix out of the folder before it got to the children.
pub async fn set_mode_all(
    fs: &dyn FileSystem,
    paths: &[FsPath],
    mode: u32,
    recursive: bool,
) -> Result<()> {
    // `true`: the folder's children are already on the stack (above it), so set it now.
    let mut stack: Vec<(FsPath, bool)> = paths.iter().map(|p| (p.clone(), false)).collect();
    while let Some((path, listed)) = stack.pop() {
        if !listed && recursive && fs.stat(&path).await?.kind == Kind::Dir {
            let children = fs.list(&path).await?;
            stack.push((path.clone(), true));
            for child in children {
                if child.kind != Kind::Symlink {
                    stack.push((path.join(&child.name), false));
                }
            }
            continue;
        }
        fs.set_mode(&path, mode).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LocalFs;

    fn at(dir: &tempfile::TempDir, rel: &str) -> FsPath {
        let base = LocalFs::from_native(dir.path()).unwrap();
        rel.split('/')
            .filter(|s| !s.is_empty())
            .fold(base, |p, s| p.join(s))
    }

    #[tokio::test]
    async fn rename_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), b"a").unwrap();
        std::fs::write(dir.path().join("b"), b"b").unwrap();
        let err = rename_new(&LocalFs, &at(&dir, "a"), &at(&dir, "b"))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "already_exists");
        assert_eq!(std::fs::read(dir.path().join("b")).unwrap(), b"b");
        rename_new(&LocalFs, &at(&dir, "a"), &at(&dir, "c"))
            .await
            .unwrap();
        assert!(dir.path().join("c").exists());
    }

    #[tokio::test]
    async fn case_only_rename_is_allowed_where_case_is_ignored() {
        use crate::testing::FakeFs;
        let p = |s: &str| FsPath::new(s).unwrap();
        let fs = FakeFs::new().case_insensitive().file("/d/a.txt", b"a");
        rename_new(&fs, &p("/d/a.txt"), &p("/d/A.txt"))
            .await
            .unwrap();
        // Case-sensitive: `A.txt` is another file and must not be replaced.
        let fs = FakeFs::new().file("/d/a.txt", b"a").file("/d/A.txt", b"A");
        let err = rename_new(&fs, &p("/d/a.txt"), &p("/d/A.txt"))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "already_exists");
    }

    #[tokio::test]
    async fn remove_all_takes_folders_with_contents() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("d/e")).unwrap();
        std::fs::write(dir.path().join("d/e/f"), b"").unwrap();
        std::fs::write(dir.path().join("g"), b"").unwrap();
        remove_all(&LocalFs, &[at(&dir, "d"), at(&dir, "g")])
            .await
            .unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn set_mode_all_recurses() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("d/e")).unwrap();
        std::fs::write(dir.path().join("d/e/f"), b"").unwrap();
        set_mode_all(&LocalFs, &[at(&dir, "d")], 0o750, true)
            .await
            .unwrap();
        let mode = |p: &str| {
            std::fs::metadata(dir.path().join(p))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode("d"), 0o750);
        assert_eq!(mode("d/e/f"), 0o750);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn set_mode_all_reaches_children_when_the_folder_loses_its_x_bit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("d/e")).unwrap();
        std::fs::write(dir.path().join("d/e/f"), b"").unwrap();
        let result = set_mode_all(&LocalFs, &[at(&dir, "d")], 0o644, true).await;
        let mode = |p: &str| {
            std::fs::symlink_metadata(dir.path().join(p))
                .map(|m| m.permissions().mode() & 0o777)
                .ok()
        };
        let d_mode = mode("d");
        // `d` lost its x bit: restore it alone so its children can be inspected.
        let restore = |p: &str| {
            let _ = std::fs::set_permissions(
                dir.path().join(p),
                std::fs::Permissions::from_mode(0o755),
            );
        };
        restore("d");
        let e_mode = mode("d/e");
        // `d/e` lost its x bit too: restore it so `d/e/f` can be inspected.
        restore("d/e");
        let f_mode = mode("d/e/f");
        result.unwrap();
        assert_eq!(d_mode, Some(0o644));
        assert_eq!(e_mode, Some(0o644));
        assert_eq!(f_mode, Some(0o644));
    }
}
