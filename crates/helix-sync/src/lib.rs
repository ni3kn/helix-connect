//! Vault sync through the `git` CLI: the runner (`git`), the three-way merge of vault
//! files (`merge`) and the sync cycle (`engine`).

pub mod engine;
pub mod git;
pub mod merge;

pub use engine::{Cloned, Engine, Phase, Remote, SyncError, SyncReport, VaultAccess};
pub use git::{Git, GitError, GitOutput};
