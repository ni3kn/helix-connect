//! An in-memory file system with injectable failures, for tests.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use async_trait::async_trait;
use tokio::io::AsyncWrite;

use crate::error::{FsError, Result};
use crate::path::FsPath;
use crate::types::{Caps, Entry, FileSystem, Kind, Reader, Writer};

#[derive(Clone)]
enum Node {
    Dir,
    File(Vec<u8>),
}

#[derive(Default)]
struct State {
    nodes: BTreeMap<String, Node>,
    modes: HashMap<String, u32>,
    /// Set modification times; files without one report 0.
    mtimes: HashMap<String, i64>,
    fail_read: HashMap<String, FsError>,
    fail_copy: HashMap<String, FsError>,
    hang_read: Option<String>,
    hang_list: Option<String>,
    hang_remove: Option<String>,
    hang_rename_to: Option<String>,
    reported_size: HashMap<String, u64>,
    /// Paths are compared ignoring ASCII case, like the Windows disk. Stored lower-case.
    case_insensitive: bool,
    /// `copy` works (a server-side copy) and `caps().server_copy` says so.
    server_copy: bool,
    /// Successful server-side copies.
    copies: u64,
    /// Everything at or below this path is on another device: renames across fail.
    device: Option<FsPath>,
    /// `stat` panics for this path.
    panic_stat: Option<String>,
    /// Removing this path drops the connection: that call and all later
    /// removes and renames fail with `Disconnected`.
    offline_on_remove: Option<String>,
    /// Renaming onto this path drops the connection, like `offline_on_remove`.
    offline_on_rename_to: Option<String>,
    offline: bool,
}

/// Paths are plain `FsPath` strings; the root always exists.
#[derive(Clone, Default)]
pub struct FakeFs {
    state: Arc<Mutex<State>>,
}

impl FakeFs {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Compares paths ignoring ASCII case, like the Windows disk. Call it first.
    pub fn case_insensitive(self) -> Self {
        self.lock().case_insensitive = true;
        self
    }

    /// Supports a server-side `copy` of files.
    pub fn server_copy(self) -> Self {
        self.lock().server_copy = true;
        self
    }

    /// A server-side copy of `path` writes half the file, then fails with `error`.
    pub fn fail_copy(self, path: &str, error: FsError) -> Self {
        let key = self.key(path);
        self.lock().fail_copy.insert(key, error);
        self
    }

    /// Puts `path` and everything below it on another device: renames across fail.
    pub fn device(self, path: &str) -> Self {
        let path = FsPath::new(&self.key(path)).unwrap();
        self.lock().device = Some(path);
        self
    }

    /// `stat` of `path` panics.
    pub fn panic_on_stat(self, path: &str) -> Self {
        let key = self.key(path);
        self.lock().panic_stat = Some(key);
        self
    }

    /// The connection drops when `path` is removed.
    pub fn offline_on_remove(self, path: &str) -> Self {
        let key = self.key(path);
        self.lock().offline_on_remove = Some(key);
        self
    }

    /// The connection drops when something is renamed onto `path`.
    pub fn offline_on_rename_to(self, path: &str) -> Self {
        let key = self.key(path);
        self.lock().offline_on_rename_to = Some(key);
        self
    }

    /// Drops the connection when `path` matches `trigger`; fails if it is down.
    fn check_online(&self, trigger: impl Fn(&State) -> bool) -> Result<()> {
        let mut state = self.lock();
        if !state.offline && trigger(&state) {
            state.offline = true;
        }
        if state.offline {
            return Err(FsError::Disconnected("connection lost".into()));
        }
        Ok(())
    }

    /// Successful server-side copies so far.
    pub fn copies(&self) -> u64 {
        self.lock().copies
    }

    /// The mode last set on `path`.
    pub fn mode(&self, path: &str) -> Option<u32> {
        let key = self.key(path);
        self.lock().modes.get(&key).copied()
    }

    fn key(&self, path: &str) -> String {
        if self.lock().case_insensitive {
            path.to_ascii_lowercase()
        } else {
            path.to_string()
        }
    }

    fn norm(&self, path: &FsPath) -> FsPath {
        FsPath::new(&self.key(path.as_str())).unwrap()
    }

    /// Gives the file at `path` this modification time (Unix seconds).
    pub fn modified(self, path: &str, unix_secs: i64) -> Self {
        let key = self.key(path);
        self.lock().mtimes.insert(key, unix_secs);
        self
    }

    /// Adds a file (and its parent folders).
    pub fn file(self, path: &str, bytes: &[u8]) -> Self {
        let path = FsPath::new(&self.key(path)).unwrap();
        self.add_parents(&path);
        self.lock()
            .nodes
            .insert(path.to_string(), Node::File(bytes.to_vec()));
        self
    }

    pub fn dir(self, path: &str) -> Self {
        let path = FsPath::new(&self.key(path)).unwrap();
        self.add_parents(&path);
        self.lock().nodes.insert(path.to_string(), Node::Dir);
        self
    }

    /// Opening `path` for reading fails with `error`.
    pub fn fail_read(self, path: &str, error: FsError) -> Self {
        let key = self.key(path);
        self.lock().fail_read.insert(key, error);
        self
    }

    /// Reading `path` never returns, like a dead connection.
    pub fn hang_read(self, path: &str) -> Self {
        let key = self.key(path);
        self.lock().hang_read = Some(key);
        self
    }

    /// Listing `path` never returns.
    pub fn hang_list(self, path: &str) -> Self {
        let key = self.key(path);
        self.lock().hang_list = Some(key);
        self
    }

    /// Removing `path` never returns.
    pub fn hang_remove(self, path: &str) -> Self {
        let key = self.key(path);
        self.lock().hang_remove = Some(key);
        self
    }

    /// Renaming something onto `path` never returns.
    pub fn hang_rename_to(self, path: &str) -> Self {
        let key = self.key(path);
        self.lock().hang_rename_to = Some(key);
        self
    }

    /// `stat` reports `size` for `path`, whatever its content.
    pub fn report_size(self, path: &str, size: u64) -> Self {
        let key = self.key(path);
        self.lock().reported_size.insert(key, size);
        self
    }

    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        let key = self.key(path);
        match self.lock().nodes.get(&key) {
            Some(Node::File(bytes)) => Some(bytes.clone()),
            _ => None,
        }
    }

    pub fn exists(&self, path: &str) -> bool {
        let key = self.key(path);
        key == "/" || self.lock().nodes.contains_key(&key)
    }

    /// Every path in the file system, in order (as stored).
    pub fn paths(&self) -> Vec<String> {
        self.lock().nodes.keys().cloned().collect()
    }

    fn add_parents(&self, path: &FsPath) {
        let mut parent = path.parent();
        while let Some(p) = parent {
            if !p.is_root() {
                self.lock().nodes.entry(p.to_string()).or_insert(Node::Dir);
            }
            parent = p.parent();
        }
    }

    fn entry(&self, path: &FsPath) -> Result<Entry> {
        if path.is_root() {
            return Ok(entry("".into(), Kind::Dir, None, None));
        }
        let key = self.key(path.as_str());
        let state = self.lock();
        let mode = state.modes.get(&key).copied();
        let mtime = state.mtimes.get(&key).copied().unwrap_or(0);
        match state.nodes.get(&key) {
            Some(Node::Dir) => Ok(entry(path.name().into(), Kind::Dir, None, mode)),
            Some(Node::File(bytes)) => {
                let size = state
                    .reported_size
                    .get(&key)
                    .copied()
                    .unwrap_or(bytes.len() as u64);
                let mut e = entry(path.name().into(), Kind::File, Some(size), mode);
                e.modified = Some(mtime);
                Ok(e)
            }
            None => Err(FsError::NotFound(path.to_string())),
        }
    }

    fn require_parent(&self, path: &FsPath) -> Result<()> {
        match path.parent() {
            Some(p) if !p.is_root() && !self.exists(p.as_str()) => {
                Err(FsError::NotFound(p.to_string()))
            }
            _ => Ok(()),
        }
    }

    fn on_device(&self, path: &FsPath) -> bool {
        let path = self.norm(path);
        self.lock()
            .device
            .as_ref()
            .is_some_and(|d| path.starts_with(d))
    }
}

fn entry(name: String, kind: Kind, size: Option<u64>, mode: Option<u32>) -> Entry {
    Entry {
        hidden: name.starts_with('.'),
        name,
        kind,
        link_target: None,
        resolved: None,
        size,
        modified: Some(0),
        mode: Some(mode.unwrap_or(0o644)),
        owner: None,
        group: None,
    }
}

/// Appends every write to the file in the shared state, so a partial file is visible.
struct FakeWriter {
    fs: FakeFs,
    path: String,
}

impl AsyncWrite for FakeWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut state = self.fs.lock();
        match state.nodes.get_mut(&self.path) {
            Some(Node::File(bytes)) => {
                bytes.extend_from_slice(buf);
                Poll::Ready(Ok(buf.len()))
            }
            _ => Poll::Ready(Err(io::Error::new(io::ErrorKind::NotFound, "file removed"))),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[async_trait]
impl FileSystem for FakeFs {
    fn caps(&self) -> Caps {
        Caps {
            chmod: true,
            owner: false,
            server_copy: self.lock().server_copy,
        }
    }

    async fn list(&self, dir: &FsPath) -> Result<Vec<Entry>> {
        let listed = self.key(dir.as_str());
        if self.lock().hang_list.as_ref() == Some(&listed) {
            std::future::pending::<()>().await;
        }
        let dir = self.norm(dir);
        {
            let state = self.lock();
            if !dir.is_root() && !matches!(state.nodes.get(dir.as_str()), Some(Node::Dir)) {
                return Err(FsError::NotFound(dir.to_string()));
            }
            // Like Unix: a folder without the owner's x bit cannot be looked into.
            if state
                .modes
                .get(dir.as_str())
                .is_some_and(|m| m & 0o100 == 0)
            {
                return Err(FsError::PermissionDenied(dir.to_string()));
            }
        }
        let children: Vec<FsPath> = self
            .lock()
            .nodes
            .keys()
            .filter_map(|k| FsPath::new(k).ok())
            .filter(|p| p.parent().as_ref() == Some(&dir))
            .collect();
        children.iter().map(|p| self.entry(p)).collect()
    }

    async fn realpath(&self, path: &FsPath) -> Result<FsPath> {
        // FakeFs has no symlinks: the path is its own real path, if it exists.
        self.entry(path)?;
        Ok(self.norm(path))
    }

    async fn stat(&self, path: &FsPath) -> Result<Entry> {
        let key = self.key(path.as_str());
        if self.lock().panic_stat.as_deref() == Some(key.as_str()) {
            panic!("FakeFs: stat of {path} panics");
        }
        self.entry(path)
    }

    async fn open_read(&self, path: &FsPath) -> Result<Reader> {
        let key = self.key(path.as_str());
        if let Some(e) = self.lock().fail_read.get(&key) {
            return Err(e.clone());
        }
        if self.lock().hang_read.as_deref() == Some(key.as_str()) {
            return Ok(Box::new(Hung));
        }
        match self.read(path.as_str()) {
            Some(bytes) => Ok(Box::new(io::Cursor::new(bytes))),
            None => Err(FsError::NotFound(path.to_string())),
        }
    }

    async fn open_write(&self, path: &FsPath) -> Result<Writer> {
        let path = self.norm(path);
        self.require_parent(&path)?;
        if matches!(self.lock().nodes.get(path.as_str()), Some(Node::Dir)) {
            return Err(FsError::AlreadyExists(path.to_string()));
        }
        self.lock().mtimes.remove(path.as_str());
        self.lock()
            .nodes
            .insert(path.to_string(), Node::File(Vec::new()));
        Ok(Box::new(FakeWriter {
            fs: self.clone(),
            path: path.to_string(),
        }))
    }

    async fn mkdir(&self, path: &FsPath) -> Result<()> {
        let path = self.norm(path);
        self.require_parent(&path)?;
        let mut state = self.lock();
        if state.nodes.contains_key(path.as_str()) {
            return Err(FsError::AlreadyExists(path.to_string()));
        }
        state.nodes.insert(path.to_string(), Node::Dir);
        Ok(())
    }

    async fn rename(&self, from: &FsPath, to: &FsPath) -> Result<()> {
        let key = self.norm(to).to_string();
        if self.lock().hang_rename_to.as_deref() == Some(key.as_str()) {
            std::future::pending::<()>().await;
        }
        self.check_online(|s| s.offline_on_rename_to.as_deref() == Some(key.as_str()))?;
        if self.on_device(from) != self.on_device(to) {
            return Err(FsError::Io(format!(
                "Cannot move {from} across drives; copy instead"
            )));
        }
        let (from, to) = (self.norm(from), self.norm(to));
        let mut state = self.lock();
        let moved: Vec<(String, Node)> = state
            .nodes
            .iter()
            .filter(|(k, _)| FsPath::new(k).is_ok_and(|p| p.starts_with(&from)))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if moved.is_empty() {
            return Err(FsError::NotFound(from.to_string()));
        }
        for (key, node) in moved {
            state.nodes.remove(&key);
            let rest = &key[from.as_str().len()..];
            let new_key = format!("{}{rest}", to.as_str());
            if let Some(t) = state.mtimes.remove(&key) {
                state.mtimes.insert(new_key.clone(), t);
            }
            // Permissions belong to the file, not the path.
            match state.modes.remove(&key) {
                Some(m) => state.modes.insert(new_key.clone(), m),
                None => state.modes.remove(&new_key),
            };
            state.nodes.insert(new_key, node);
        }
        Ok(())
    }

    async fn copy(&self, from: &FsPath, to: &FsPath) -> Result<()> {
        if !self.lock().server_copy {
            return Err(FsError::Unsupported(format!("server-side copy of {from}")));
        }
        let (from, to) = (self.norm(from), self.norm(to));
        self.require_parent(&to)?;
        let mut state = self.lock();
        let Some(Node::File(bytes)) = state.nodes.get(from.as_str()).cloned() else {
            return Err(FsError::NotFound(from.to_string()));
        };
        if matches!(state.nodes.get(to.as_str()), Some(Node::Dir)) {
            return Err(FsError::AlreadyExists(to.to_string()));
        }
        if let Some(e) = state.fail_copy.get(from.as_str()).cloned() {
            let half = bytes[..bytes.len() / 2].to_vec();
            state.nodes.insert(to.to_string(), Node::File(half));
            return Err(e);
        }
        state.nodes.insert(to.to_string(), Node::File(bytes));
        state.copies += 1;
        Ok(())
    }

    async fn remove(&self, path: &FsPath, recursive: bool) -> Result<()> {
        let path = self.norm(path);
        let key = path.to_string();
        if self.lock().hang_remove.as_deref() == Some(key.as_str()) {
            std::future::pending::<()>().await;
        }
        self.check_online(|s| s.offline_on_remove.as_deref() == Some(key.as_str()))?;
        let mut state = self.lock();
        let inside: Vec<String> = state
            .nodes
            .keys()
            .filter(|k| FsPath::new(k).is_ok_and(|p| p.starts_with(&path) && p != path))
            .cloned()
            .collect();
        if !state.nodes.contains_key(path.as_str()) {
            return Err(FsError::NotFound(path.to_string()));
        }
        if !inside.is_empty() && !recursive {
            return Err(FsError::NotEmpty(path.to_string()));
        }
        for key in inside {
            state.nodes.remove(&key);
            state.modes.remove(&key);
            state.mtimes.remove(&key);
        }
        state.nodes.remove(path.as_str());
        state.modes.remove(path.as_str());
        state.mtimes.remove(path.as_str());
        Ok(())
    }

    async fn set_mode(&self, path: &FsPath, mode: u32) -> Result<()> {
        self.entry(path)?;
        let key = self.key(path.as_str());
        self.lock().modes.insert(key, mode);
        Ok(())
    }

    async fn set_modified(&self, path: &FsPath, unix_secs: i64) -> Result<()> {
        self.entry(path)?;
        let key = self.key(path.as_str());
        self.lock().mtimes.insert(key, unix_secs);
        Ok(())
    }

    async fn home(&self) -> Result<FsPath> {
        Ok(FsPath::root())
    }

    fn sanitize_name(&self, name: &str) -> String {
        name.replace(':', "_")
    }

    fn same_path(&self, a: &FsPath, b: &FsPath) -> bool {
        if self.lock().case_insensitive {
            a.as_str().eq_ignore_ascii_case(b.as_str())
        } else {
            a == b
        }
    }

    fn same_device(&self, a: &FsPath, b: &FsPath) -> bool {
        self.on_device(a) == self.on_device(b)
    }
}

/// A reader that never gets data.
struct Hung;

impl tokio::io::AsyncRead for Hung {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        _: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::task::Poll::Pending
    }
}
