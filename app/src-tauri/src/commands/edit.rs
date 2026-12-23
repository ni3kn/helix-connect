use helix_fs::{FsPath, LocalFs};
use tauri::State;
use tauri::ipc::Channel;

use crate::edit;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::watch::WatchId;

/// A new, empty local folder for one opened file or one drag.
#[tauri::command]
pub fn temp_dir_create(state: State<'_, AppState>) -> ApiResult<FsPath> {
    state.require_unlocked()?;
    Ok(state.temp()?.create_dir()?)
}

/// Removes a folder from `temp_dir_create`; works while locked, so closing never leaves one.
#[tauri::command]
pub fn temp_dir_remove(state: State<'_, AppState>, path: FsPath) -> ApiResult<()> {
    Ok(state.temp()?.remove_dir(&path)?)
}

/// Opens a local file with its default program, or the "Open with" dialog for
/// `choose`, executables and files without a default program.
#[tauri::command]
pub async fn open_path(state: State<'_, AppState>, path: FsPath, choose: bool) -> ApiResult<()> {
    state.require_unlocked()?;
    let native = LocalFs::native(&path)?;
    tauri::async_runtime::spawn_blocking(move || edit::open(&native, choose))
        .await
        .map_err(|e| ApiError::new("io", e.to_string()))??;
    Ok(())
}

/// Sends `on_change` each time the local file at `path` was saved with new content.
#[tauri::command]
pub fn edit_watch(
    state: State<'_, AppState>,
    path: FsPath,
    on_change: Channel<()>,
) -> ApiResult<WatchId> {
    state.require_unlocked()?;
    let native = LocalFs::native(&path)?;
    state
        .watches
        .watch(&native, move || {
            let _ = on_change.send(());
        })
        .map_err(|e| ApiError::new("io", e.to_string()))
}

#[tauri::command]
pub fn edit_unwatch(state: State<'_, AppState>, id: WatchId) {
    if let Some(watch) = state.watches.unwatch(id) {
        std::thread::spawn(move || drop(watch));
    }
}
