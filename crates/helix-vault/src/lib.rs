//! Encrypted local storage for nodes, snippets and secrets.

pub mod crypto;
mod error;
mod store;

pub use crypto::KdfParams;
pub use error::{Result, VaultError};
pub use secrecy::{ExposeSecret, SecretString};
pub use store::{
    ChangeHook, ConflictCopy, FOLDER_MARKER, HEADER_FILE, HeaderUpdate, ItemKind, KNOWN_HOSTS_FILE,
    RDP_CERTS_FILE, SYNC_TOKEN_FILE, SecretKind, SecretMeta, Vault, VaultPath, atomic_write,
    default_vault_dir, read_bounded_header,
};
