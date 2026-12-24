use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;

use crate::error::{FsError, Result};
use crate::path::FsPath;
use crate::types::{Caps, Entry, FileSystem, Kind, Reader, Writer};

/// The disk of the computer Helix runs on.
pub struct LocalFs;

impl LocalFs {
    /// The native path for `path`. On Windows `/C:/x` is `C:\x`, and the root `/` (the
    /// list of drives) has no native path.
    pub fn native(path: &FsPath) -> Result<PathBuf> {
        #[cfg(windows)]
        {
            // A backslash would split a name into folders on Windows: not a valid name.
            if path.as_str().contains('\\') {
                return Err(FsError::InvalidPath(path.to_string()));
            }
            let rest = path.as_str().trim_start_matches('/');
            let (drive, tail) = rest.split_once('/').unwrap_or((rest, ""));
            let is_drive = drive.len() == 2
                && drive.as_bytes()[0].is_ascii_alphabetic()
                && drive.as_bytes()[1] == b':';
            if !is_drive {
                return Err(FsError::InvalidPath(path.to_string()));
            }
            Ok(PathBuf::from(format!(
                "{drive}\\{}",
                tail.replace('/', "\\")
            )))
        }
        #[cfg(not(windows))]
        {
            Ok(PathBuf::from(path.as_str()))
        }
    }

    /// The `FsPath` for an absolute native path, e.g. one dropped from the file manager.
    pub fn from_native(native: &Path) -> Result<FsPath> {
        let text = native
            .to_str()
            .ok_or_else(|| FsError::InvalidPath(native.display().to_string()))?;
        #[cfg(windows)]
        {
            // `\\?\C:\x` is the long-path form of `C:\x`; UNC shares are not supported yet.
            let text = text.strip_prefix(r"\\?\").unwrap_or(text);
            let bytes = text.as_bytes();
            if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
                return Err(FsError::Unsupported(format!(
                    "{text} (only paths on a drive letter)"
                )));
            }
            FsPath::new(&format!("/{}", text.replace('\\', "/")))
        }
        #[cfg(not(windows))]
        {
            FsPath::new(text)
        }
    }

    #[cfg(windows)]
    fn drives() -> Vec<Entry> {
        (b'A'..=b'Z')
            .map(|letter| format!("{}:", letter as char))
            .filter(|drive| Path::new(&format!("{drive}\\")).exists())
            .map(|name| Entry {
                name,
                kind: Kind::Dir,
                link_target: None,
                resolved: None,
                size: None,
                modified: None,
                mode: None,
                owner: None,
                group: None,
                hidden: false,
            })
            .collect()
    }
}

fn kind_of(file_type: std::fs::FileType) -> Kind {
    if file_type.is_symlink() {
        Kind::Symlink
    } else if file_type.is_dir() {
        Kind::Dir
    } else if file_type.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

fn is_hidden(name: &str, _meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if _meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0 {
            return true;
        }
    }
    name.starts_with('.')
}

/// Builds an entry from the link's own metadata, following it once for `resolved`.
async fn entry_for(native: &Path, name: String) -> std::io::Result<Entry> {
    let own = tokio::fs::symlink_metadata(native).await?;
    let kind = kind_of(own.file_type());
    let (resolved, target_meta, link_target) = if kind == Kind::Symlink {
        let target = tokio::fs::metadata(native).await.ok();
        let link_target = tokio::fs::read_link(native)
            .await
            .ok()
            .map(|t| t.to_string_lossy().into_owned());
        (
            target.as_ref().map(|m| kind_of(m.file_type())),
            target,
            link_target,
        )
    } else {
        (None, None, None)
    };
    let meta = target_meta.as_ref().unwrap_or(&own);
    let is_file = meta.is_file();
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o7777)
    };
    #[cfg(not(unix))]
    let mode = None;
    Ok(Entry {
        hidden: is_hidden(&name, &own),
        name,
        kind,
        link_target,
        resolved,
        size: is_file.then_some(meta.len()),
        modified: meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64),
        mode,
        owner: None,
        group: None,
    })
}

#[async_trait]
impl FileSystem for LocalFs {
    fn caps(&self) -> Caps {
        Caps {
            chmod: cfg!(unix),
            owner: false,
            server_copy: true,
        }
    }

    async fn list(&self, dir: &FsPath) -> Result<Vec<Entry>> {
        #[cfg(windows)]
        if dir.is_root() {
            return Ok(Self::drives());
        }
        let native = Self::native(dir)?;
        let mut read = tokio::fs::read_dir(&native)
            .await
            .map_err(|e| FsError::from_io(e, dir))?;
        let mut entries = Vec::new();
        while let Some(item) = read
            .next_entry()
            .await
            .map_err(|e| FsError::from_io(e, dir))?
        {
            let name = item.file_name().to_string_lossy().into_owned();
            // An entry that vanished or cannot be read is left out, not fatal for the list.
            if let Ok(entry) = entry_for(&item.path(), name).await {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    async fn stat(&self, path: &FsPath) -> Result<Entry> {
        #[cfg(windows)]
        if path.is_root() {
            return Ok(Entry {
                name: String::new(),
                kind: Kind::Dir,
                link_target: None,
                resolved: None,
                size: None,
                modified: None,
                mode: None,
                owner: None,
                group: None,
                hidden: false,
            });
        }
        let native = Self::native(path)?;
        entry_for(&native, path.name().to_string())
            .await
            .map_err(|e| FsError::from_io(e, path))
    }

    async fn open_read(&self, path: &FsPath) -> Result<Reader> {
        let file = tokio::fs::File::open(Self::native(path)?)
            .await
            .map_err(|e| FsError::from_io(e, path))?;
        Ok(Box::new(file))
    }

    async fn open_write(&self, path: &FsPath) -> Result<Writer> {
        let file = tokio::fs::File::create(Self::native(path)?)
            .await
            .map_err(|e| FsError::from_io(e, path))?;
        Ok(Box::new(file))
    }

    async fn mkdir(&self, path: &FsPath) -> Result<()> {
        tokio::fs::create_dir(Self::native(path)?)
            .await
            .map_err(|e| FsError::from_io(e, path))
    }

    async fn rename(&self, from: &FsPath, to: &FsPath) -> Result<()> {
        tokio::fs::rename(Self::native(from)?, Self::native(to)?)
            .await
            .map_err(|e| FsError::from_io(e, from))
    }

    async fn copy(&self, from: &FsPath, to: &FsPath) -> Result<()> {
        tokio::fs::copy(Self::native(from)?, Self::native(to)?)
            .await
            .map(|_| ())
            .map_err(|e| FsError::from_io(e, from))
    }

    async fn remove(&self, path: &FsPath, recursive: bool) -> Result<()> {
        let native = Self::native(path)?;
        let meta = tokio::fs::symlink_metadata(&native)
            .await
            .map_err(|e| FsError::from_io(e, path))?;
        let result = if meta.is_dir() {
            if recursive {
                tokio::fs::remove_dir_all(&native).await
            } else {
                tokio::fs::remove_dir(&native).await
            }
        } else {
            match tokio::fs::remove_file(&native).await {
                // A Windows symlink to a folder is removed like a folder.
                Err(_) if meta.file_type().is_symlink() => tokio::fs::remove_dir(&native).await,
                other => other,
            }
        };
        result.map_err(|e| FsError::from_io(e, path))
    }

    async fn set_mode(&self, path: &FsPath, mode: u32) -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(Self::native(path)?, std::fs::Permissions::from_mode(mode))
                .await
                .map_err(|e| FsError::from_io(e, path))
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
            Err(FsError::Unsupported(format!(
                "permissions on {path} (Windows has no Unix permissions)"
            )))
        }
    }

    async fn set_modified(&self, path: &FsPath, unix_secs: i64) -> Result<()> {
        let native = Self::native(path)?;
        let time = if unix_secs >= 0 {
            UNIX_EPOCH + Duration::from_secs(unix_secs as u64)
        } else {
            UNIX_EPOCH - Duration::from_secs(unix_secs.unsigned_abs())
        };
        tokio::task::spawn_blocking(move || {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&native)?
                .set_modified(time)
        })
        .await
        .map_err(|e| FsError::Io(e.to_string()))?
        .map_err(|e| FsError::from_io(e, path))
    }

    async fn home(&self) -> Result<FsPath> {
        let home = dirs::home_dir().ok_or_else(|| FsError::NotFound("the home folder".into()))?;
        Self::from_native(&home)
    }

    async fn realpath(&self, path: &FsPath) -> Result<FsPath> {
        let native = tokio::fs::canonicalize(Self::native(path)?)
            .await
            .map_err(|e| FsError::from_io(e, path))?;
        // from_native strips the `\\?\` prefix Windows puts on canonical paths.
        Self::from_native(&native)
    }

    fn sanitize_name(&self, name: &str) -> String {
        #[cfg(windows)]
        {
            const RESERVED: [&str; 22] = [
                "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
                "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8",
                "LPT9",
            ];
            let mut out: String = name
                .chars()
                .map(|c| match c {
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
                    c if (c as u32) < 32 => '_',
                    c => c,
                })
                .collect();
            while out.ends_with('.') || out.ends_with(' ') {
                out.pop();
            }
            let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
            if RESERVED.contains(&stem.as_str()) {
                out.push('_');
            }
            if out.is_empty() {
                out.push('_');
            }
            out
        }
        #[cfg(not(windows))]
        {
            name.replace(['/', '\0'], "_")
        }
    }

    /// The Windows disk ignores case (for ASCII; good enough to catch the same item).
    fn same_path(&self, a: &FsPath, b: &FsPath) -> bool {
        if cfg!(windows) {
            a.as_str().eq_ignore_ascii_case(b.as_str())
        } else {
            a == b
        }
    }

    /// On Windows each drive letter is its own device.
    fn same_device(&self, a: &FsPath, b: &FsPath) -> bool {
        if cfg!(windows) {
            let drive = |p: &FsPath| p.as_str().split('/').nth(1).unwrap_or("").to_string();
            drive(a).eq_ignore_ascii_case(&drive(b))
        } else {
            true
        }
    }

    fn is_local(&self) -> bool {
        true
    }

    async fn mark_remote_download(&self, path: &FsPath) {
        #[cfg(windows)]
        {
            let Ok(native) = Self::native(path) else {
                return;
            };
            let _ = tokio::task::spawn_blocking(move || write_zone_identifier(&native)).await;
        }
        #[cfg(not(windows))]
        {
            let _ = path;
        }
    }
}

/// Writes a Windows Mark-of-the-Web NTFS Alternate Data Stream (`ZoneId=3`, Internet
/// zone) so Windows and Office treat remote downloads as untrusted. Best-effort: fails
/// harmlessly on filesystems without ADS (FAT32/exFAT).
#[cfg(windows)]
fn write_zone_identifier(path: &Path) -> std::io::Result<()> {
    let mut ads = path.as_os_str().to_os_string();
    ads.push(":Zone.Identifier");
    std::fs::write(ads, b"[ZoneTransfer]\r\nZoneId=3\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn at(dir: &tempfile::TempDir, rel: &str) -> FsPath {
        let base = LocalFs::from_native(dir.path()).unwrap();
        rel.split('/')
            .filter(|s| !s.is_empty())
            .fold(base, |p, s| p.join(s))
    }

    #[tokio::test]
    async fn lists_files_folders_and_hidden_entries() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"abc").unwrap();
        std::fs::write(dir.path().join(".hidden"), b"").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let mut entries = LocalFs.list(&at(&dir, "")).await.unwrap();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, [".hidden", "a.txt", "sub"]);
        assert!(entries[0].hidden);
        assert_eq!(entries[1].kind, Kind::File);
        assert_eq!(entries[1].size, Some(3));
        assert!(entries[1].modified.is_some());
        assert_eq!(entries[2].kind, Kind::Dir);
        assert_eq!(entries[2].size, None);
    }

    #[tokio::test]
    async fn writes_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = at(&dir, "f.bin");
        let mut w = LocalFs.open_write(&path).await.unwrap();
        w.write_all(b"hello").await.unwrap();
        w.shutdown().await.unwrap();
        let mut r = LocalFs.open_read(&path).await.unwrap();
        let mut out = Vec::new();
        r.read_to_end(&mut out).await.unwrap();
        assert_eq!(out, b"hello");
        assert_eq!(LocalFs.stat(&path).await.unwrap().size, Some(5));
    }

    #[tokio::test]
    async fn errors_have_the_right_kind() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("full")).unwrap();
        std::fs::write(dir.path().join("full/x"), b"").unwrap();
        assert!(matches!(
            LocalFs.stat(&at(&dir, "missing")).await,
            Err(FsError::NotFound(_))
        ));
        assert!(matches!(
            LocalFs.mkdir(&at(&dir, "full")).await,
            Err(FsError::AlreadyExists(_))
        ));
        assert!(matches!(
            LocalFs.remove(&at(&dir, "full"), false).await,
            Err(FsError::NotEmpty(_))
        ));
        LocalFs.remove(&at(&dir, "full"), true).await.unwrap();
        assert!(!dir.path().join("full").exists());
    }

    #[tokio::test]
    async fn renames_and_copies() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), b"1").unwrap();
        LocalFs
            .rename(&at(&dir, "a"), &at(&dir, "b"))
            .await
            .unwrap();
        LocalFs.copy(&at(&dir, "b"), &at(&dir, "c")).await.unwrap();
        assert!(!dir.path().join("a").exists());
        assert_eq!(std::fs::read(dir.path().join("c")).unwrap(), b"1");
    }

    #[test]
    fn native_paths_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let fs_path = LocalFs::from_native(dir.path()).unwrap();
        let back = LocalFs::native(&fs_path).unwrap();
        assert_eq!(
            std::fs::canonicalize(back).unwrap(),
            std::fs::canonicalize(dir.path()).unwrap()
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_root_lists_drives_and_names_are_sanitized() {
        let drives = LocalFs.list(&FsPath::root()).await.unwrap();
        assert!(
            drives
                .iter()
                .any(|d| d.name.ends_with(':') && d.kind == Kind::Dir)
        );
        assert_eq!(
            LocalFs::from_native(Path::new(r"C:\Users"))
                .unwrap()
                .as_str(),
            "/C:/Users"
        );
        assert_eq!(
            LocalFs::native(&FsPath::new("/C:/Users").unwrap()).unwrap(),
            PathBuf::from(r"C:\Users")
        );
        assert_eq!(LocalFs.sanitize_name("a:b?.txt"), "a_b_.txt");
        assert_eq!(LocalFs.sanitize_name("CON"), "CON_");
        assert_eq!(LocalFs.sanitize_name("con.txt"), "con.txt_");
        assert_eq!(LocalFs.sanitize_name("name. "), "name");
        assert_eq!(LocalFs.sanitize_name("ok.txt"), "ok.txt");
        assert!(!LocalFs.caps().chmod);
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths_ignore_case_and_reject_backslashes() {
        let p = |s: &str| FsPath::new(s).unwrap();
        assert!(LocalFs.same_path(&p("/c:/users/x"), &p("/C:/Users/X")));
        assert!(!LocalFs.same_path(&p("/C:/a"), &p("/C:/b")));
        assert!(LocalFs.same_device(&p("/C:/a"), &p("/c:/b")));
        assert!(!LocalFs.same_device(&p("/C:/a"), &p("/D:/a")));
        assert!(matches!(
            LocalFs::native(&p("/C:/a\\b")),
            Err(FsError::InvalidPath(_))
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_chmod_and_symlinks() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f"), b"x").unwrap();
        std::fs::create_dir(dir.path().join("d")).unwrap();
        std::os::unix::fs::symlink("d", dir.path().join("link")).unwrap();
        std::os::unix::fs::symlink("nowhere", dir.path().join("broken")).unwrap();
        LocalFs.set_mode(&at(&dir, "f"), 0o640).await.unwrap();
        let mode = std::fs::metadata(dir.path().join("f"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o640);
        let link = LocalFs.stat(&at(&dir, "link")).await.unwrap();
        assert_eq!(link.kind, Kind::Symlink);
        assert_eq!(link.resolved, Some(Kind::Dir));
        assert_eq!(link.link_target.as_deref(), Some("d"));
        assert_eq!(link.effective_kind(), Kind::Dir);
        let broken = LocalFs.stat(&at(&dir, "broken")).await.unwrap();
        assert_eq!(broken.effective_kind(), Kind::Other);
        assert_eq!(LocalFs.sanitize_name("a/b"), "a_b");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn realpath_resolves_links_through_linked_folders() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("real")).unwrap();
        std::fs::write(dir.path().join("real/f"), b"x").unwrap();
        std::os::unix::fs::symlink("real", dir.path().join("via")).unwrap();
        std::os::unix::fs::symlink("../via/f", dir.path().join("real/link")).unwrap();
        let got = LocalFs.realpath(&at(&dir, "via/link")).await.unwrap();
        let want = LocalFs::from_native(&std::fs::canonicalize(dir.path().join("real/f")).unwrap())
            .unwrap();
        assert_eq!(got, want);
        std::os::unix::fs::symlink("nowhere", dir.path().join("dead")).unwrap();
        assert!(LocalFs.realpath(&at(&dir, "dead")).await.is_err());
    }

    #[tokio::test]
    async fn realpath_has_the_same_format_as_other_paths() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f"), b"x").unwrap();
        let got = LocalFs.realpath(&at(&dir, "f")).await.unwrap();
        assert!(!got.as_str().contains('\\') && !got.as_str().contains('?'));
        assert_eq!(got.name(), "f");
        assert!(matches!(
            LocalFs.realpath(&at(&dir, "missing")).await,
            Err(FsError::NotFound(_))
        ));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn mark_remote_download_writes_zone_identifier() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("payload.txt");
        std::fs::write(&file, b"hello").unwrap();
        let fs_path = LocalFs::from_native(&file).unwrap();
        LocalFs.mark_remote_download(&fs_path).await;
        let mut ads = file.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        let content = std::fs::read_to_string(ads).unwrap();
        assert!(content.contains("ZoneId=3"));
    }
}
