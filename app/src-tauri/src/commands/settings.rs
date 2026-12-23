use serde::Serialize;
use tauri::State;

use crate::error::ApiResult;
use crate::settings::validate_auto_lock;
use crate::state::AppState;

#[derive(Serialize)]
pub struct AutoLockStatus {
    /// Configured delay; `None` means auto-lock is off.
    minutes: Option<u32>,
    /// Seconds until the vault locks; `None` when locked or auto-lock is off.
    remaining_secs: Option<u64>,
}

/// Polled by the UI for its countdown, so it must not count as user activity.
#[tauri::command(async)]
pub fn auto_lock_status(state: State<'_, AppState>) -> AutoLockStatus {
    let settings = state.settings();
    let remaining_secs = match settings.auto_lock_after() {
        Some(after) if state.is_unlocked() => {
            Some(after.saturating_sub(state.idle_for()).as_secs())
        }
        _ => None,
    };
    AutoLockStatus {
        minutes: settings.auto_lock_minutes,
        remaining_secs,
    }
}

#[tauri::command(async)]
pub fn user_activity(state: State<'_, AppState>) {
    state.user_activity();
}

#[tauri::command(async)]
pub fn auto_lock_set(state: State<'_, AppState>, minutes: Option<u32>) -> ApiResult<()> {
    // Changing the lock policy is only allowed by someone who has unlocked the vault.
    state.require_unlocked()?;
    validate_auto_lock(minutes)?;
    state.update_settings(|s| s.auto_lock_minutes = minutes)?;
    // Choosing a new delay restarts the countdown.
    state.touch();
    Ok(())
}
