use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{ApiError, ApiResult};

/// Longest auto-lock delay the UI may set (one day).
pub const MAX_AUTO_LOCK_MINUTES: u32 = 24 * 60;

/// Per-device app settings, stored next to the app config (not in the vault, so they never sync).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Lock after this many idle minutes; `None` disables auto-lock.
    pub auto_lock_minutes: Option<u32>,
    /// Legacy: moved to vaults.json on first load; only read for that migration.
    pub sync_url: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_lock_minutes: Some(15),
            sync_url: None,
        }
    }
}

impl Settings {
    /// Reads settings, falling back to defaults when the file is missing or unreadable.
    pub fn load(path: &Path) -> Self {
        let settings: Self = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        // A hand-edited file must not produce an out-of-range delay.
        match settings.auto_lock_minutes {
            Some(m) if validate_auto_lock(Some(m)).is_err() => Self::default(),
            _ => settings,
        }
    }

    pub fn save(&self, path: &Path) -> ApiResult<()> {
        let io = |e: std::io::Error| ApiError::new("io", format!("Could not save settings: {e}"));
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let json = serde_json::to_vec_pretty(self).expect("settings serialize");
        let tmp: PathBuf = path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(io)?;
        std::fs::rename(&tmp, path).map_err(io)
    }

    pub fn auto_lock_after(&self) -> Option<Duration> {
        self.auto_lock_minutes
            .map(|m| Duration::from_secs(u64::from(m) * 60))
    }
}

/// Where a test instance with its own vault (`HELIX_VAULT_DIR`) keeps its settings: next
/// to that vault, as `<name>.settings.json`, so it never shares the real settings. Its
/// vault list, with the sync URLs, is `<name>.vaults.json` beside it (see `vaults`).
pub fn settings_next_to(vault_dir: &Path) -> PathBuf {
    let name = vault_dir
        .file_name()
        .map_or_else(|| "vault".into(), |n| n.to_string_lossy().into_owned());
    vault_dir.with_file_name(format!("{name}.settings.json"))
}

pub fn validate_auto_lock(minutes: Option<u32>) -> ApiResult<()> {
    match minutes {
        Some(m) if m == 0 || m > MAX_AUTO_LOCK_MINUTES => Err(ApiError::new(
            "invalid",
            format!("Auto-lock must be between 1 and {MAX_AUTO_LOCK_MINUTES} minutes, or off"),
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_vault_has_its_own_settings_next_to_it() {
        let vault = Path::new("C:/tmp/smoke/vault");
        assert_eq!(
            settings_next_to(vault),
            Path::new("C:/tmp/smoke/vault.settings.json")
        );
    }

    #[test]
    fn defaults_to_fifteen_minutes_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(&dir.path().join("settings.json"));
        assert_eq!(settings.auto_lock_minutes, Some(15));
        assert_eq!(settings.auto_lock_after(), Some(Duration::from_secs(900)));
    }

    #[test]
    fn round_trips_including_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("settings.json");
        let off = Settings {
            auto_lock_minutes: None,
            sync_url: Some("https://git.example.com/vault.git".into()),
        };
        off.save(&path).unwrap();
        assert_eq!(Settings::load(&path), off);
        assert_eq!(off.auto_lock_after(), None);
    }

    #[test]
    fn out_of_range_or_corrupt_file_falls_back_to_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, br#"{"auto_lock_minutes":0}"#).unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        // A file from before sync has no sync_url: sync is off.
        std::fs::write(&path, br#"{"auto_lock_minutes":5}"#).unwrap();
        assert_eq!(Settings::load(&path).sync_url, None);
        assert_eq!(Settings::load(&path).auto_lock_minutes, Some(5));
    }

    #[test]
    fn validates_range() {
        assert!(validate_auto_lock(None).is_ok());
        assert!(validate_auto_lock(Some(1)).is_ok());
        assert!(validate_auto_lock(Some(MAX_AUTO_LOCK_MINUTES)).is_ok());
        assert_eq!(validate_auto_lock(Some(0)).unwrap_err().code, "invalid");
        assert_eq!(
            validate_auto_lock(Some(MAX_AUTO_LOCK_MINUTES + 1))
                .unwrap_err()
                .code,
            "invalid"
        );
    }
}
