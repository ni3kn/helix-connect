//! An SFTP server that serves a temp folder, connected through an in-memory pipe.
//! SFTP path `/x` is `<root>/x`; the home folder is `/`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use helix_sftp::SftpFs;
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode, Version,
};
use russh_sftp::server::Handler;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

/// Starts a server on `root` and returns a connected client.
pub async fn connect(root: &Path) -> SftpFs {
    let (client, server) = tokio::io::duplex(1 << 20);
    russh_sftp::server::run(server, DirServer::new(root.to_path_buf())).await;
    SftpFs::connect(client, ()).await.unwrap()
}

/// Like [`connect`], but the pipe runs through a task; aborting it drops the connection.
pub async fn connect_cuttable(root: &Path) -> (SftpFs, tokio::task::JoinHandle<()>) {
    let (client, mut near) = tokio::io::duplex(1 << 20);
    let (mut far, server) = tokio::io::duplex(1 << 20);
    russh_sftp::server::run(server, DirServer::new(root.to_path_buf())).await;
    let pipe = tokio::spawn(async move {
        let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
    });
    (SftpFs::connect(client, ()).await.unwrap(), pipe)
}

enum Open {
    File(tokio::fs::File),
    /// A folder's entries (with `.` and `..`) still to be sent, at most 2 per `readdir` reply.
    Dir(Vec<File>),
}

struct DirServer {
    root: PathBuf,
    handles: HashMap<String, Open>,
    next: u64,
}

impl DirServer {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            handles: HashMap::new(),
            next: 0,
        }
    }

    fn local(&self, path: &str) -> PathBuf {
        let rel = path.trim_start_matches('/');
        if rel.is_empty() || rel == "." {
            self.root.clone()
        } else {
            self.root.join(rel)
        }
    }

    fn handle(&mut self, open: Open) -> String {
        self.next += 1;
        let id = self.next.to_string();
        self.handles.insert(id.clone(), open);
        id
    }
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".into(),
        language_tag: "en-US".into(),
    }
}

/// Paths containing "denied" are refused, like a folder without permission.
fn denied(path: &str) -> bool {
    path.contains("denied")
}

fn io_status(e: std::io::Error) -> StatusCode {
    match e.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

/// Attributes like OpenSSH sends them: type bits, size, mtime, permissions, uid/gid.
fn attrs(meta: &std::fs::Metadata) -> FileAttributes {
    let mut a = FileAttributes::from(meta);
    if meta.file_type().is_symlink() {
        a.set_symlink(true);
    }
    a
}

impl Handler for DirServer {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        let path = if path == "." || path.is_empty() {
            "/".to_string()
        } else {
            // Like OpenSSH: symlinks resolved, a missing path is an error.
            let root = tokio::fs::canonicalize(&self.root)
                .await
                .map_err(io_status)?;
            let real = tokio::fs::canonicalize(self.local(&path))
                .await
                .map_err(io_status)?;
            let rel = real.strip_prefix(&root).map_err(|_| StatusCode::Failure)?;
            format!("/{}", rel.to_string_lossy().replace('\\', "/"))
        };
        Ok(Name {
            id,
            files: vec![File::dummy(path)],
        })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let meta = tokio::fs::metadata(self.local(&path))
            .await
            .map_err(io_status)?;
        Ok(Attrs {
            id,
            attrs: attrs(&meta),
        })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let meta = tokio::fs::symlink_metadata(self.local(&path))
            .await
            .map_err(io_status)?;
        Ok(Attrs {
            id,
            attrs: attrs(&meta),
        })
    }

    async fn fstat(&mut self, id: u32, handle: String) -> Result<Attrs, Self::Error> {
        match self.handles.get(&handle) {
            Some(Open::File(f)) => {
                let meta = f.metadata().await.map_err(io_status)?;
                Ok(Attrs {
                    id,
                    attrs: attrs(&meta),
                })
            }
            _ => Err(StatusCode::Failure),
        }
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let mut options = tokio::fs::OpenOptions::new();
        options
            .read(pflags.contains(OpenFlags::READ))
            .write(pflags.contains(OpenFlags::WRITE))
            .create(pflags.contains(OpenFlags::CREATE))
            .truncate(pflags.contains(OpenFlags::TRUNCATE));
        let file = options
            .open(self.local(&filename))
            .await
            .map_err(io_status)?;
        Ok(Handle {
            id,
            handle: self.handle(Open::File(file)),
        })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let Some(Open::File(file)) = self.handles.get_mut(&handle) else {
            return Err(StatusCode::Failure);
        };
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(io_status)?;
        let mut data = vec![0u8; len as usize];
        let n = file.read(&mut data).await.map_err(io_status)?;
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(n);
        Ok(Data { id, data })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let Some(Open::File(file)) = self.handles.get_mut(&handle) else {
            return Err(StatusCode::Failure);
        };
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(io_status)?;
        file.write_all(&data).await.map_err(io_status)?;
        Ok(ok(id))
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, Self::Error> {
        if let Some(Open::File(mut file)) = self.handles.remove(&handle) {
            file.flush().await.map_err(io_status)?;
        }
        Ok(ok(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
        if denied(&path) {
            return Err(StatusCode::PermissionDenied);
        }
        let dir = self.local(&path);
        let mut read = tokio::fs::read_dir(&dir).await.map_err(io_status)?;
        let own = tokio::fs::metadata(&dir).await.map_err(io_status)?;
        let mut files = vec![File::new(".", attrs(&own)), File::new("..", attrs(&own))];
        while let Some(item) = read.next_entry().await.map_err(io_status)? {
            let meta = tokio::fs::symlink_metadata(item.path())
                .await
                .map_err(io_status)?;
            let name = item.file_name().to_string_lossy().to_string();
            let mut a = attrs(&meta);
            if name.contains("notype") {
                // Some servers send no permissions, and so no type bits.
                a.permissions = None;
            }
            files.push(File::new(name, a));
        }
        files.reverse();
        Ok(Handle {
            id,
            handle: self.handle(Open::Dir(files)),
        })
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, Self::Error> {
        match self.handles.get_mut(&handle) {
            Some(Open::Dir(rest)) if rest.is_empty() => Err(StatusCode::Eof),
            Some(Open::Dir(rest)) => {
                let files = (0..2).filter_map(|_| rest.pop()).collect();
                Ok(Name { id, files })
            }
            _ => Err(StatusCode::Failure),
        }
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        if denied(&path) {
            return Err(StatusCode::PermissionDenied);
        }
        // Like OpenSSH: an existing path is a generic failure, not a special code.
        tokio::fs::create_dir(self.local(&path))
            .await
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => StatusCode::Failure,
                _ => io_status(e),
            })?;
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        tokio::fs::remove_dir(self.local(&path))
            .await
            .map_err(io_status)?;
        Ok(ok(id))
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
        tokio::fs::remove_file(self.local(&filename))
            .await
            .map_err(io_status)?;
        Ok(ok(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, Self::Error> {
        // SFTP v3: renaming onto an existing target fails with a plain Failure.
        if tokio::fs::symlink_metadata(self.local(&newpath))
            .await
            .is_ok()
        {
            return Err(StatusCode::Failure);
        }
        tokio::fs::rename(self.local(&oldpath), self.local(&newpath))
            .await
            .map_err(io_status)?;
        Ok(ok(id))
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: String,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        #[cfg(unix)]
        if let Some(mode) = attrs.permissions {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(
                self.local(&path),
                std::fs::Permissions::from_mode(mode & 0o7777),
            )
            .await
            .map_err(io_status)?;
        }
        // Like OpenSSH: SFTP v3 sends atime and mtime together.
        if let (Some(_), Some(mtime)) = (attrs.atime, attrs.mtime) {
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime.into());
            std::fs::OpenOptions::new()
                .write(true)
                .open(self.local(&path))
                .and_then(|f| f.set_modified(time))
                .map_err(io_status)?;
        }
        #[cfg(not(unix))]
        let _ = (&path, &attrs);
        Ok(ok(id))
    }

    async fn readlink(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        let target = tokio::fs::read_link(self.local(&path))
            .await
            .map_err(io_status)?;
        Ok(Name {
            id,
            files: vec![File::dummy(target.to_string_lossy())],
        })
    }
}
