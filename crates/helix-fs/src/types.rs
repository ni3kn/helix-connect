use async_trait::async_trait;
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::error::{FsError, Result};
use crate::path::FsPath;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    File,
    Dir,
    Symlink,
    /// Sockets, devices, pipes: listed, never transferred.
    Other,
}

/// One item in a folder listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    /// Where a symlink points, as stored (may be relative).
    pub link_target: Option<String>,
    /// The kind of a symlink's target; `None` for a broken link or a non-link.
    pub resolved: Option<Kind>,
    /// Bytes; only for files (and links to files).
    pub size: Option<u64>,
    /// Unix seconds.
    pub modified: Option<i64>,
    /// Permission bits (`0o755`), where the file system has them.
    pub mode: Option<u32>,
    pub owner: Option<String>,
    pub group: Option<String>,
    /// A dotfile, or hidden by a Windows attribute.
    pub hidden: bool,
}

impl Entry {
    /// The kind after following a symlink; a broken link counts as `Other`.
    pub fn effective_kind(&self) -> Kind {
        match self.kind {
            Kind::Symlink => self.resolved.unwrap_or(Kind::Other),
            kind => kind,
        }
    }
}

/// What a file system supports beyond the basics, so the UI can hide what does not apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Caps {
    pub chmod: bool,
    pub owner: bool,
    /// `copy` duplicates a file without sending its bytes through Helix.
    pub server_copy: bool,
}

pub type Reader = Box<dyn AsyncRead + Send + Unpin>;
pub type Writer = Box<dyn AsyncWrite + Send + Unpin>;

#[async_trait]
pub trait FileSystem: Send + Sync {
    fn caps(&self) -> Caps;
    /// Entries of `dir`, without `.` and `..`, in no particular order.
    async fn list(&self, dir: &FsPath) -> Result<Vec<Entry>>;
    /// The entry at `path` itself (a symlink is reported as a symlink, with `resolved`).
    async fn stat(&self, path: &FsPath) -> Result<Entry>;
    async fn open_read(&self, path: &FsPath) -> Result<Reader>;
    /// Creates `path` or truncates it. The engine calls `shutdown` when done.
    async fn open_write(&self, path: &FsPath) -> Result<Writer>;
    /// Creates one folder; `AlreadyExists` if something is there.
    async fn mkdir(&self, path: &FsPath) -> Result<()>;
    /// Moves within this file system. Callers check that `to` is free first.
    async fn rename(&self, from: &FsPath, to: &FsPath) -> Result<()>;
    /// Copies one file within this file system; only if `caps().server_copy`.
    async fn copy(&self, from: &FsPath, to: &FsPath) -> Result<()>;
    /// Removes a file, link or folder; a non-empty folder needs `recursive`.
    async fn remove(&self, path: &FsPath, recursive: bool) -> Result<()>;
    /// Sets permission bits; only if `caps().chmod`.
    async fn set_mode(&self, path: &FsPath, mode: u32) -> Result<()>;
    /// Sets the modification time of a file (Unix seconds). The engine calls it after a
    /// copy so the copy keeps the original's time; `Unsupported` by default.
    async fn set_modified(&self, path: &FsPath, _unix_secs: i64) -> Result<()> {
        Err(FsError::Unsupported(format!("setting the time of {path}")))
    }
    async fn home(&self) -> Result<FsPath>;
    /// The absolute path of `path` with every symlink resolved, as the file system itself
    /// sees it. Fails if the path does not exist (e.g. a dangling link).
    async fn realpath(&self, path: &FsPath) -> Result<FsPath>;
    /// `name` made valid for this file system (same string if it already is).
    fn sanitize_name(&self, name: &str) -> String;
    /// `a` and `b` name the same item. Exact by default; a case-insensitive file system
    /// (the Windows disk) ignores case.
    fn same_path(&self, a: &FsPath, b: &FsPath) -> bool {
        a == b
    }
    /// A rename from `a` to `b` can stay on one device (no copy needed). True by default;
    /// on Windows two drive letters are two devices.
    fn same_device(&self, _a: &FsPath, _b: &FsPath) -> bool {
        true
    }
    /// True only for the local disk backend.
    fn is_local(&self) -> bool {
        false
    }
    /// Tags a file downloaded from a remote host (e.g. Windows Mark-of-the-Web
    /// `Zone.Identifier`). Best-effort no-op on non-local or unsupported filesystems.
    async fn mark_remote_download(&self, _path: &FsPath) {}
}

/// A name the user typed for a new folder or a rename: one segment, not `.` or `..`.
pub fn check_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(FsError::InvalidPath(name.to_string()));
    }
    Ok(())
}
