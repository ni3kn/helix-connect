use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Public GitHub Releases URL for manual downloads (e.g. Linux `.deb`).
pub const RELEASES_URL: &str = "https://github.com/ni3kn/helix-connect/releases/latest";

/// Holds the update returned by the latest `update_check` so `update_install` can
/// download and apply it without an extra network round-trip.
#[derive(Default)]
pub struct UpdateState {
    pending: tokio::sync::Mutex<Option<Update>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub current_version: String,
    pub body: Option<String>,
    pub date: Option<String>,
    /// True on Windows (`.msi`) and Linux AppImage; false on Linux `.deb` where the
    /// user updates through the Releases page instead.
    pub can_install: bool,
    pub releases_url: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub finished: bool,
}

/// Whether this installation format supports in-place self-updates.
pub fn can_self_update() -> bool {
    can_self_update_for(
        cfg!(target_os = "windows"),
        cfg!(target_os = "linux"),
        std::env::var_os("APPIMAGE").is_some(),
    )
}

fn can_self_update_for(is_windows: bool, is_linux: bool, has_appimage_env: bool) -> bool {
    if is_windows {
        true
    } else if is_linux {
        has_appimage_env
    } else {
        false
    }
}

fn info_from(update: &Update) -> UpdateInfo {
    UpdateInfo {
        version: update.version.clone(),
        current_version: update.current_version.clone(),
        body: update.body.clone(),
        date: update.date.map(|d| d.to_string()),
        can_install: can_self_update(),
        releases_url: RELEASES_URL.to_string(),
    }
}

#[tauri::command]
pub async fn update_check(
    app: AppHandle,
    state: State<'_, UpdateState>,
) -> ApiResult<Option<UpdateInfo>> {
    let updater = app
        .updater()
        .map_err(|e| ApiError::new("updater", e.to_string()))?;
    let found = updater
        .check()
        .await
        .map_err(|e| ApiError::new("updater", e.to_string()))?;
    let info = found.as_ref().map(info_from);
    *state.pending.lock().await = found;
    Ok(info)
}

#[tauri::command]
pub async fn update_install(
    app: AppHandle,
    state: State<'_, UpdateState>,
    on_progress: Channel<UpdateProgress>,
) -> ApiResult<()> {
    if !can_self_update() {
        return Err(ApiError::new(
            "unsupported",
            "Automatic updates are not supported for this package format. Download the new version from GitHub Releases.",
        ));
    }

    let update = {
        let mut guard = state.pending.lock().await;
        guard.take()
    };
    let update = match update {
        Some(u) => u,
        None => {
            let updater = app
                .updater()
                .map_err(|e| ApiError::new("updater", e.to_string()))?;
            updater
                .check()
                .await
                .map_err(|e| ApiError::new("updater", e.to_string()))?
                .ok_or_else(|| ApiError::new("not_found", "No update available."))?
        }
    };

    let downloaded = Arc::new(AtomicU64::new(0));
    let progress_chunk = on_progress.clone();
    let progress_done = on_progress;
    let dl_chunk = Arc::clone(&downloaded);
    let dl_done = Arc::clone(&downloaded);
    let app_for_cleanup = app.clone();

    update
        .download_and_install(
            move |chunk_len, total| {
                let total_dl =
                    dl_chunk.fetch_add(chunk_len as u64, Ordering::Relaxed) + chunk_len as u64;
                let _ = progress_chunk.send(UpdateProgress {
                    downloaded: total_dl,
                    total,
                    finished: false,
                });
            },
            move || {
                let _ = progress_done.send(UpdateProgress {
                    downloaded: dl_done.load(Ordering::Relaxed),
                    total: None,
                    finished: true,
                });
                // Tear down active sessions/forwards cleanly before the installer takes over.
                app_for_cleanup.state::<AppState>().close_sessions();
            },
        )
        .await
        .map_err(|e| ApiError::new("updater", e.to_string()))?;

    app.restart();
}

#[tauri::command]
pub fn update_open_releases() -> ApiResult<()> {
    tauri_plugin_opener::open_url(RELEASES_URL, None::<&str>)
        .map_err(|e| ApiError::new("io", e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_update_supported_on_windows_and_linux_appimage_only() {
        assert!(can_self_update_for(true, false, false));
        assert!(can_self_update_for(false, true, true));
        assert!(!can_self_update_for(false, true, false));
        assert!(!can_self_update_for(false, false, false));
    }
}
