//! SFTP as a Helix `FileSystem`, on top of an `sftp` subsystem channel. UI-free.

use std::any::Any;

use async_trait::async_trait;
use helix_fs::{Caps, Entry, FileSystem, FsError, FsPath, Kind, Reader, Result, Writer};
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::fs::Metadata;
use russh_sftp::protocol::StatusCode;
use tokio::io::{AsyncRead, AsyncWrite};

pub struct SftpFs {
    session: SftpSession,
    /// Kept as long as the file system lives, e.g. the pool lease of the SSH connection.
    _guard: Box<dyn Any + Send + Sync>,
}

impl SftpFs {
    /// Starts SFTP on `stream` (an `sftp` subsystem channel).
    pub async fn connect<S>(stream: S, guard: impl Any + Send + Sync) -> Result<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let session = SftpSession::new(stream)
            .await
            .map_err(|e| map_err(e, "the SFTP session"))?;
        Ok(Self {
            session,
            _guard: Box::new(guard),
        })
    }

    async fn entry(&self, path: &str, name: String, own: Metadata) -> Entry {
        let kind = kind_of(&own);
        let (resolved, target, link_target) = if kind == Kind::Symlink {
            let target = self.session.metadata(path).await.ok();
            let link_target = self.session.read_link(path).await.ok();
            (target.as_ref().map(kind_of), target, link_target)
        } else {
            (None, None, None)
        };
        let meta = target.as_ref().unwrap_or(&own);
        Entry {
            hidden: name.starts_with('.'),
            name,
            kind,
            link_target,
            resolved,
            size: (kind_of(meta) == Kind::File).then(|| meta.size.unwrap_or(0)),
            modified: meta.mtime.map(i64::from),
            mode: meta.permissions.map(|m| m & 0o7777),
            owner: own.user.clone().or(own.uid.map(|u| u.to_string())),
            group: own.group.clone().or(own.gid.map(|g| g.to_string())),
        }
    }

    /// Directory listings may come without permissions (and so without type bits);
    /// then ask for the entry itself.
    async fn typed(&self, path: &str, meta: Metadata) -> Metadata {
        if meta.permissions.is_some() {
            return meta;
        }
        self.session.symlink_metadata(path).await.unwrap_or(meta)
    }

    async fn has_entries(&self, dir: &str) -> bool {
        match self.session.read_dir(dir).await {
            Ok(read) => read.into_iter().any(|i| {
                let n = i.file_name();
                n != "." && n != ".."
            }),
            Err(_) => false,
        }
    }

    /// Removes everything inside `dir`, deepest first (links are removed, not followed).
    async fn empty_dir(&self, dir: &str) -> Result<()> {
        let mut stack = vec![(dir.to_string(), false)];
        while let Some((path, visited)) = stack.pop() {
            if visited {
                if path != dir {
                    self.session
                        .remove_dir(path.as_str())
                        .await
                        .map_err(|e| map_err(e, &path))?;
                }
                continue;
            }
            stack.push((path.clone(), true));
            let read = self
                .session
                .read_dir(path.as_str())
                .await
                .map_err(|e| map_err(e, &path))?;
            for item in read {
                let name = item.file_name();
                if name == "." || name == ".." {
                    continue;
                }
                let child = item.path();
                let meta = self.typed(&child, item.metadata()).await;
                if kind_of(&meta) == Kind::Dir {
                    stack.push((child, false));
                } else {
                    self.session
                        .remove_file(child.as_str())
                        .await
                        .map_err(|e| map_err(e, &child))?;
                }
            }
        }
        Ok(())
    }
}

/// By `file_type()`, which compares the whole type field: `is_dir()` and the like test
/// single bits, so a socket or block device would count as a folder.
fn kind_of(meta: &Metadata) -> Kind {
    let file_type = meta.file_type();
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

fn map_err(error: SftpError, subject: &str) -> FsError {
    let subject = subject.to_string();
    match error {
        SftpError::Status(status) => match status.status_code {
            StatusCode::NoSuchFile => FsError::NotFound(subject),
            StatusCode::PermissionDenied => FsError::PermissionDenied(subject),
            StatusCode::NoConnection | StatusCode::ConnectionLost => FsError::Disconnected(subject),
            StatusCode::OpUnsupported => FsError::Unsupported(subject),
            _ => FsError::Io(format!("{subject}: {}", status.error_message)),
        },
        SftpError::IO(message) => FsError::Disconnected(message),
        SftpError::Timeout => FsError::Disconnected("the server did not respond in time".into()),
        // russh-sftp's word for "the channel is gone"; the session cannot be used again.
        SftpError::UnexpectedBehavior(message) if message == "session closed" => {
            FsError::Disconnected(subject)
        }
        other => FsError::Io(format!("{subject}: {other}")),
    }
}

fn is_failure(error: &SftpError) -> bool {
    matches!(error, SftpError::Status(s) if s.status_code == StatusCode::Failure)
}

#[async_trait]
impl FileSystem for SftpFs {
    fn caps(&self) -> Caps {
        Caps {
            chmod: true,
            owner: true,
            server_copy: false,
        }
    }

    async fn list(&self, dir: &FsPath) -> Result<Vec<Entry>> {
        let read = self
            .session
            .read_dir(dir.as_str())
            .await
            .map_err(|e| map_err(e, dir.as_str()))?;
        let mut entries = Vec::new();
        for item in read {
            let name = item.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let path = dir.join(&name);
            let meta = self.typed(path.as_str(), item.metadata()).await;
            entries.push(self.entry(path.as_str(), name, meta).await);
        }
        Ok(entries)
    }

    async fn stat(&self, path: &FsPath) -> Result<Entry> {
        let own = self
            .session
            .symlink_metadata(path.as_str())
            .await
            .map_err(|e| map_err(e, path.as_str()))?;
        Ok(self
            .entry(path.as_str(), path.name().to_string(), own)
            .await)
    }

    async fn open_read(&self, path: &FsPath) -> Result<Reader> {
        let file = self
            .session
            .open(path.as_str())
            .await
            .map_err(|e| map_err(e, path.as_str()))?;
        Ok(Box::new(file))
    }

    async fn open_write(&self, path: &FsPath) -> Result<Writer> {
        let file = self
            .session
            .create(path.as_str())
            .await
            .map_err(|e| map_err(e, path.as_str()))?;
        Ok(Box::new(file))
    }

    async fn mkdir(&self, path: &FsPath) -> Result<()> {
        match self.session.create_dir(path.as_str()).await {
            Ok(()) => Ok(()),
            Err(e)
                if is_failure(&e) && self.session.symlink_metadata(path.as_str()).await.is_ok() =>
            {
                Err(FsError::AlreadyExists(path.to_string()))
            }
            Err(e) => Err(map_err(e, path.as_str())),
        }
    }

    async fn rename(&self, from: &FsPath, to: &FsPath) -> Result<()> {
        match self.session.rename(from.as_str(), to.as_str()).await {
            Ok(()) => Ok(()),
            // SFTP v3 servers answer "target exists" with a plain Failure.
            Err(e)
                if is_failure(&e) && self.session.symlink_metadata(to.as_str()).await.is_ok() =>
            {
                Err(FsError::AlreadyExists(to.to_string()))
            }
            Err(e) => Err(map_err(e, from.as_str())),
        }
    }

    async fn copy(&self, from: &FsPath, _to: &FsPath) -> Result<()> {
        Err(FsError::Unsupported(format!(
            "server-side copy of {from} over SFTP"
        )))
    }

    async fn remove(&self, path: &FsPath, recursive: bool) -> Result<()> {
        let own = self
            .session
            .symlink_metadata(path.as_str())
            .await
            .map_err(|e| map_err(e, path.as_str()))?;
        if kind_of(&own) != Kind::Dir {
            return self
                .session
                .remove_file(path.as_str())
                .await
                .map_err(|e| map_err(e, path.as_str()));
        }
        if recursive {
            self.empty_dir(path.as_str()).await?;
        }
        match self.session.remove_dir(path.as_str()).await {
            Ok(()) => Ok(()),
            // OpenSSH answers many errnos with Failure: check that it really is not empty.
            Err(e) if is_failure(&e) && !recursive && self.has_entries(path.as_str()).await => {
                Err(FsError::NotEmpty(path.to_string()))
            }
            Err(e) => Err(map_err(e, path.as_str())),
        }
    }

    async fn set_mode(&self, path: &FsPath, mode: u32) -> Result<()> {
        let attrs = Metadata {
            permissions: Some(mode & 0o7777),
            ..Metadata::empty()
        };
        self.session
            .set_metadata(path.as_str(), attrs)
            .await
            .map_err(|e| map_err(e, path.as_str()))
    }

    async fn set_modified(&self, path: &FsPath, unix_secs: i64) -> Result<()> {
        // SFTP v3 times are u32 and travel as a pair; use the same value for both.
        let time = u32::try_from(unix_secs)
            .map_err(|_| FsError::Unsupported(format!("time {unix_secs} for {path}")))?;
        let attrs = Metadata {
            atime: Some(time),
            mtime: Some(time),
            ..Metadata::empty()
        };
        self.session
            .set_metadata(path.as_str(), attrs)
            .await
            .map_err(|e| map_err(e, path.as_str()))
    }

    async fn home(&self) -> Result<FsPath> {
        let home = self
            .session
            .canonicalize(".")
            .await
            .map_err(|e| map_err(e, "the home folder"))?;
        FsPath::new(&home)
    }

    async fn realpath(&self, path: &FsPath) -> Result<FsPath> {
        let real = self
            .session
            .canonicalize(path.as_str())
            .await
            .map_err(|e| map_err(e, path.as_str()))?;
        FsPath::new(&real)
    }

    fn sanitize_name(&self, name: &str) -> String {
        name.replace(['/', '\0'], "_")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_type_bits_decide_the_kind() {
        let kind = |mode: u32| {
            kind_of(&Metadata {
                permissions: Some(mode),
                ..Metadata::empty()
            })
        };
        assert_eq!(kind(0o40755), Kind::Dir);
        assert_eq!(kind(0o42775), Kind::Dir, "setgid folder");
        assert_eq!(kind(0o41777), Kind::Dir, "sticky folder (/tmp)");
        assert_eq!(kind(0o100644), Kind::File);
        assert_eq!(kind(0o120777), Kind::Symlink);
        // Their type bits contain those of a folder or file, but they are neither.
        assert_eq!(kind(0o140755), Kind::Other, "socket");
        assert_eq!(kind(0o60660), Kind::Other, "block device");
        assert_eq!(kind(0o10644), Kind::Other, "fifo");
    }
}
