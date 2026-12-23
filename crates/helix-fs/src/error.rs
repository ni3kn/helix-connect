use std::io;

use crate::path::FsPath;

/// File system errors. Every variant carries a human-readable subject (usually the path).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FsError {
    #[error("Not found: {0}")]
    NotFound(String),
    #[error("Permission denied: {0}")]
    PermissionDenied(String),
    #[error("Already exists: {0}")]
    AlreadyExists(String),
    #[error("Folder is not empty: {0}")]
    NotEmpty(String),
    #[error("Not supported: {0}")]
    Unsupported(String),
    #[error("Disconnected: {0}")]
    Disconnected(String),
    #[error("{0} changed during the transfer")]
    FileChanged(String),
    #[error("Invalid path or name: {0}")]
    InvalidPath(String),
    #[error("{0}")]
    Io(String),
}

impl FsError {
    /// Stable code for the frontend.
    pub fn code(&self) -> &'static str {
        match self {
            FsError::NotFound(_) => "not_found",
            FsError::PermissionDenied(_) => "permission_denied",
            FsError::AlreadyExists(_) => "already_exists",
            FsError::NotEmpty(_) => "not_empty",
            FsError::Unsupported(_) => "unsupported",
            FsError::Disconnected(_) => "disconnected",
            FsError::FileChanged(_) => "file_changed",
            FsError::InvalidPath(_) => "invalid",
            FsError::Io(_) => "io",
        }
    }

    /// Maps an I/O error that happened on `path`.
    pub fn from_io(error: io::Error, path: &FsPath) -> Self {
        let path = path.to_string();
        match error.kind() {
            io::ErrorKind::NotFound => FsError::NotFound(path),
            io::ErrorKind::PermissionDenied => FsError::PermissionDenied(path),
            io::ErrorKind::AlreadyExists => FsError::AlreadyExists(path),
            io::ErrorKind::DirectoryNotEmpty => FsError::NotEmpty(path),
            // A remote stream whose connection is gone (e.g. helix-shellfs).
            io::ErrorKind::ConnectionAborted => FsError::Disconnected(path),
            _ if is_cross_device(&error) => {
                FsError::Io(format!("Cannot move {path} across drives; copy instead"))
            }
            _ => FsError::Io(format!("{path}: {error}")),
        }
    }
}

/// A rename across devices (EXDEV, or ERROR_NOT_SAME_DEVICE on Windows).
fn is_cross_device(error: &io::Error) -> bool {
    #[cfg(windows)]
    const RAW: i32 = 17;
    #[cfg(not(windows))]
    const RAW: i32 = 18;
    error.kind() == io::ErrorKind::CrossesDevices || error.raw_os_error() == Some(RAW)
}

pub type Result<T> = std::result::Result<T, FsError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_aborted_connection_is_disconnected() {
        let path = FsPath::new("/a").unwrap();
        let error = FsError::from_io(io::Error::from(io::ErrorKind::ConnectionAborted), &path);
        assert_eq!(error, FsError::Disconnected("/a".into()));
    }

    #[test]
    fn a_move_across_devices_gets_a_clear_message() {
        let path = FsPath::new("/a").unwrap();
        let expected = "Cannot move /a across drives; copy instead";
        let error = FsError::from_io(io::Error::from(io::ErrorKind::CrossesDevices), &path);
        assert_eq!(error.to_string(), expected);
        #[cfg(windows)]
        let raw = 17; // ERROR_NOT_SAME_DEVICE
        #[cfg(not(windows))]
        let raw = 18; // EXDEV
        let error = FsError::from_io(io::Error::from_raw_os_error(raw), &path);
        assert_eq!(error.to_string(), expected);
    }
}
