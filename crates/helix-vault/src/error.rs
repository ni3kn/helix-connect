use crate::crypto::CryptoError;

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error("wrong master password")]
    WrongPassword,
    #[error("a vault already exists at this location")]
    AlreadyExists,
    #[error("not found: {0}")]
    NotFound(String),
    #[error("vault data is corrupt: {0}")]
    Corrupt(String),
}

pub type Result<T> = std::result::Result<T, VaultError>;
