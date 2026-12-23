use helix_ssh::{KnownHosts, PublicKey};
use tauri::State;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

fn io(e: std::io::Error) -> ApiError {
    ApiError::new("io", format!("Could not update known_hosts: {e}"))
}

/// Stores the key the user confirmed in the "Trust this host?" prompt.
#[tauri::command(async)]
pub fn known_host_trust(
    state: State<'_, AppState>,
    host: String,
    port: u16,
    key: String,
) -> ApiResult<()> {
    if !state.take_presented_key(&host, port, &key) {
        return Err(ApiError::new(
            "invalid_key",
            "Only a key the server presented in this session can be trusted; connect again",
        ));
    }
    let key = PublicKey::from_openssh(key.trim())
        .map_err(|e| ApiError::new("invalid_key", e.to_string()))?;
    // with_vault holds the vault lock, which also serialises known_hosts writes.
    state.with_vault(|vault| {
        let mut known = KnownHosts::parse(&vault.known_hosts()?);
        known.add(&host, port, &key).map_err(io)?;
        Ok(vault.save_known_hosts(&known.to_text().map_err(io)?)?)
    })
}

/// Removes the stored keys of a host, after the user confirmed the key really changed.
#[tauri::command(async)]
pub fn known_host_forget(state: State<'_, AppState>, host: String, port: u16) -> ApiResult<usize> {
    state.with_vault(|vault| {
        let mut known = KnownHosts::parse(&vault.known_hosts()?);
        let removed = known.forget(&host, port).map_err(io)?;
        vault.save_known_hosts(&known.to_text().map_err(io)?)?;
        Ok(removed)
    })
}
