#[derive(Debug, thiserror::Error)]
pub enum ShellError {
    #[error("program not found: {0}")]
    NotFound(String),
    #[error("command timed out after {0:?}")]
    Timeout(std::time::Duration),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Transport(String),
}

pub type Result<T> = std::result::Result<T, ShellError>;
