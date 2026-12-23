use std::sync::Arc;

use helix_core::{NodeId, NodeKind};
use helix_fs::{FileSystem, FsPath, LocalFs};
use helix_sftp::SftpFs;

use crate::error::{ApiError, ApiResult};
use crate::ssh;
use crate::state::AppState;

/// One open file system of a file tab. For SFTP it holds the pool lease (inside
/// `SftpFs`), so the SSH connection stays open while the tab or a transfer uses it.
pub struct FsSession {
    pub fs: Arc<dyn FileSystem>,
    /// Which file system this is: sessions with the same identity share one file
    /// system (the local disk, or one SSH host) even when they are separate sessions.
    pub identity: String,
}

/// Opens the local disk (`None`) or SFTP on an SSH host, over the pooled connection
/// (same route, jump hosts and host key check as a terminal). Returns the file system
/// and its identity.
pub async fn open(
    state: &AppState,
    node_id: Option<NodeId>,
) -> ApiResult<(Arc<dyn FileSystem>, String, Option<FsPath>)> {
    let Some(id) = node_id else {
        return Ok((Arc::new(LocalFs), "local".to_string(), None));
    };
    let kind = state.with_vault(|vault| {
        vault
            .load_nodes()?
            .into_iter()
            .find(|n| n.id == id)
            .map(|n| n.kind)
            .ok_or_else(|| ApiError::new("not_found", "Host does not exist"))
    })?;
    match kind {
        NodeKind::Ssh(_) => {
            let lease = ssh::acquire(state, id).await?;
            let stream = lease.client.open_subsystem("sftp").await?;
            let fs: Arc<dyn FileSystem> = Arc::new(SftpFs::connect(stream, lease).await?);
            Ok((fs, format!("ssh:{id}"), None))
        }
        NodeKind::Wsl {
            distro,
            user,
            start_dir,
        } => {
            crate::commands::wsl::open_fs(&crate::commands::wsl::WslTarget::saved(
                distro, user, start_dir,
            ))
            .await
        }
        _ => Err(ApiError::new(
            "unsupported",
            "Only SSH hosts and WSL distributions have a file browser in this version",
        )),
    }
}
