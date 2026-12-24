//! The vaults this device knows, in `vaults.json` next to the settings. Strict, unlike
//! the settings: an unreadable file is reported and never overwritten.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use helix_vault::Vault;
use serde::{Deserialize, Serialize};

use crate::error::{ApiError, ApiResult};
use crate::state::lock;

const MAX_NAME_LEN: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultEntry {
    /// This device's id for the entry (not the `vault_id` in `vault.json`).
    pub id: String,
    pub name: String,
    pub dir: PathBuf,
    /// The sync repository (`https://`); `None`: sync is off. The token is in the vault.
    #[serde(default)]
    pub sync_url: Option<String>,
    /// Highest verified `vault.json` epoch seen on this device (anti-rollback checkpoint).
    #[serde(default)]
    pub min_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registry {
    pub active: String,
    pub vaults: Vec<VaultEntry>,
}

impl Registry {
    pub fn active(&self) -> &VaultEntry {
        self.vaults
            .iter()
            .find(|v| v.id == self.active)
            .expect("checked on load and on every update")
    }

    pub fn active_mut(&mut self) -> &mut VaultEntry {
        let active = &self.active;
        self.vaults
            .iter_mut()
            .find(|v| &v.id == active)
            .expect("checked on load and on every update")
    }

    pub fn get(&self, id: &str) -> ApiResult<&VaultEntry> {
        self.vaults
            .iter()
            .find(|v| v.id == id)
            .ok_or_else(|| ApiError::new("not_found", "This vault is not in the list"))
    }

    /// The trimmed name, if it is usable; `except`: the entry being renamed.
    pub fn check_name(&self, name: &str, except: Option<&str>) -> ApiResult<String> {
        let name = name.trim();
        let invalid = |message: &str| ApiError::new("invalid_input", message.to_string());
        if name.is_empty() || name.chars().count() > MAX_NAME_LEN {
            return Err(invalid("Use a name of 1 to 64 characters"));
        }
        let lower = name.to_lowercase();
        if self
            .vaults
            .iter()
            .any(|v| Some(v.id.as_str()) != except && v.name.to_lowercase() == lower)
        {
            return Err(invalid("There is a vault with this name already"));
        }
        Ok(name.to_string())
    }

    fn valid(&self) -> bool {
        let mut ids = HashSet::new();
        self.vaults.iter().all(|v| ids.insert(&v.id)) && ids.contains(&self.active)
    }
}

pub struct Vaults {
    path: PathBuf,
    /// New and cloned vaults get a folder in here.
    new_dirs: PathBuf,
    /// `Err`: why the file could not be used.
    registry: Mutex<Result<Registry, String>>,
}

impl Vaults {
    /// Reads the registry next to `settings_path`, or writes the first one for the vault
    /// at `default_dir`. `true`: that first one was written now.
    pub fn load(
        settings_path: &Path,
        default_dir: &Path,
        legacy_sync_url: Option<String>,
    ) -> (Self, bool) {
        let path = registry_path(settings_path);
        let new_dirs = default_dir.with_file_name("vaults");
        let mut migrated = false;
        let registry = match read_file(&path) {
            Ok(Some(registry)) => Ok(registry),
            Ok(None) => {
                let id = uuid::Uuid::new_v4().to_string();
                let first = Registry {
                    active: id.clone(),
                    vaults: vec![VaultEntry {
                        id,
                        name: "Default".into(),
                        dir: default_dir.to_path_buf(),
                        sync_url: legacy_sync_url,
                        min_epoch: 0,
                    }],
                };
                match save(&path, &first) {
                    Ok(()) => migrated = true,
                    Err(e) => eprintln!("Helix: {}", e.message),
                }
                Ok(first)
            }
            Err(why) => Err(why),
        };
        let vaults = Self {
            path,
            new_dirs,
            registry: Mutex::new(registry),
        };
        (vaults, migrated)
    }

    pub fn read<T>(&self, f: impl FnOnce(&Registry) -> T) -> ApiResult<T> {
        match &*lock(&self.registry) {
            Ok(registry) => Ok(f(registry)),
            Err(why) => Err(ApiError::new("vaults_corrupt", why.clone())),
        }
    }

    /// Applies `f` to what is on disk now (memory if the file is gone) and persists the
    /// result; memory only changes once the save succeeded.
    pub fn update<T>(&self, f: impl FnOnce(&mut Registry) -> ApiResult<T>) -> ApiResult<T> {
        let corrupt = |why: String| ApiError::new("vaults_corrupt", why);
        let mut guard = lock(&self.registry);
        // shortcut: no lock between processes, add a file lock if two instances may write at once
        let mut next = match read_file(&self.path).map_err(corrupt)? {
            Some(registry) => registry,
            None => guard.clone().map_err(corrupt)?,
        };
        // Another instance's switch must not change which vault this one has unlocked.
        if let Ok(mine) = &*guard
            && next.get(&mine.active).is_ok()
        {
            next.active = mine.active.clone();
        }
        let out = f(&mut next)?;
        if !next.valid() {
            return Err(ApiError::new(
                "invalid_input",
                "This change would break the vault list",
            ));
        }
        save(&self.path, &next)?;
        *guard = Ok(next);
        Ok(out)
    }

    pub fn active(&self) -> ApiResult<VaultEntry> {
        self.read(|r| r.active().clone())
    }

    /// No vault yet at all: one entry and no `vault.json` in it.
    pub fn first_run(&self) -> ApiResult<bool> {
        self.read(|r| r.vaults.len() == 1 && !Vault::exists(&r.active().dir))
    }

    /// Where a vault that is being created or cloned goes: the empty entry of a first
    /// start (`true`), or a new one. Nothing is registered until `put`.
    pub fn prepare(&self, name: Option<&str>) -> ApiResult<(VaultEntry, bool)> {
        let first = self.first_run()?;
        let entry = self.read(|r| -> ApiResult<VaultEntry> {
            if first {
                let mut entry = r.active().clone();
                entry.sync_url = None;
                entry.min_epoch = 0;
                if let Some(name) = name {
                    entry.name = r.check_name(name, Some(&entry.id))?;
                }
                return Ok(entry);
            }
            let name = r.check_name(name.unwrap_or_default(), None)?;
            let id = uuid::Uuid::new_v4().to_string();
            Ok(VaultEntry {
                dir: self.new_dirs.join(&id),
                id,
                name,
                sync_url: None,
                min_epoch: 0,
            })
        })??;
        Ok((entry, first))
    }

    /// Adds the entry, or replaces the one with its id.
    pub fn put(&self, mut entry: VaultEntry) -> ApiResult<()> {
        self.update(|r| {
            entry.name = r.check_name(&entry.name, Some(&entry.id))?;
            match r.vaults.iter_mut().find(|v| v.id == entry.id) {
                Some(old) => *old = entry,
                None => r.vaults.push(entry),
            }
            Ok(())
        })
    }

    /// Rejects a header epoch older than the last trusted epoch for `id`, and advances
    /// the stored checkpoint when `epoch` is newer.
    pub fn check_and_advance_epoch(&self, id: &str, epoch: u64) -> ApiResult<()> {
        let min_epoch = self.read(|r| r.get(id).map(|e| e.min_epoch))??;
        if epoch < min_epoch {
            return Err(ApiError::new(
                "vault_rollback",
                format!(
                    "Vault header epoch {epoch} is older than the last trusted epoch {min_epoch} on this device"
                ),
            ));
        }
        if epoch > min_epoch {
            self.update(|r| {
                if let Some(entry) = r.vaults.iter_mut().find(|v| v.id == id)
                    && epoch > entry.min_epoch
                {
                    entry.min_epoch = epoch;
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}

/// `settings.json` → `vaults.json`; a test instance's `<name>.settings.json` →
/// `<name>.vaults.json`.
fn registry_path(settings_path: &Path) -> PathBuf {
    let name = settings_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let prefix = name.strip_suffix("settings.json").unwrap_or_default();
    settings_path.with_file_name(format!("{prefix}vaults.json"))
}

/// `Ok(None)`: there is no file. `Err`: why the file cannot be used.
fn read_file(path: &Path) -> Result<Option<Registry>, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Registry>(&bytes)
            .ok()
            .filter(Registry::valid)
            .map(Some)
            .ok_or_else(|| format!("{} is damaged", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{} could not be read: {e}", path.display())),
    }
}

fn save(path: &Path, registry: &Registry) -> ApiResult<()> {
    let io = |e: String| ApiError::new("io", format!("Could not save the vault list: {e}"));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io(e.to_string()))?;
    }
    let json = serde_json::to_vec_pretty(registry).expect("registry serializes");
    helix_vault::atomic_write(path, &json).map_err(|e| io(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(dir: &Path, url: Option<&str>) -> (Vaults, bool) {
        Vaults::load(
            &dir.join("settings.json"),
            &dir.join("vault"),
            url.map(str::to_string),
        )
    }

    #[test]
    fn the_first_load_registers_the_existing_vault_with_its_sync_url() {
        let dir = tempfile::tempdir().unwrap();
        let (vaults, migrated) = load(dir.path(), Some("https://git.example.com/v.git"));
        assert!(migrated);
        let entry = vaults.active().unwrap();
        assert_eq!(entry.name, "Default");
        assert_eq!(entry.dir, dir.path().join("vault"));
        assert_eq!(
            entry.sync_url.as_deref(),
            Some("https://git.example.com/v.git")
        );
        let (again, migrated) = load(dir.path(), None);
        assert!(!migrated);
        assert_eq!(again.active().unwrap(), entry);
    }

    #[test]
    fn a_test_instance_keeps_its_registry_next_to_its_vault() {
        let dir = tempfile::tempdir().unwrap();
        Vaults::load(
            &dir.path().join("smoke.settings.json"),
            &dir.path().join("smoke"),
            None,
        );
        assert!(dir.path().join("smoke.vaults.json").is_file());
    }

    #[test]
    fn a_broken_file_is_reported_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vaults.json");
        for broken in ["not json", r#"{"active":"x","vaults":[]}"#] {
            std::fs::write(&path, broken).unwrap();
            let (vaults, migrated) = load(dir.path(), None);
            assert!(!migrated);
            assert_eq!(vaults.active().unwrap_err().code, "vaults_corrupt");
            assert_eq!(
                vaults.update(|_| Ok(())).unwrap_err().code,
                "vaults_corrupt"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        }
    }

    #[test]
    fn a_first_start_fills_its_own_entry_and_later_vaults_get_a_new_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (vaults, _) = load(dir.path(), None);
        let (entry, first) = vaults.prepare(None).unwrap();
        assert!(first);
        assert_eq!(entry, vaults.active().unwrap());

        std::fs::create_dir_all(dir.path().join("vault")).unwrap();
        std::fs::write(dir.path().join("vault").join("vault.json"), "{}").unwrap();
        let (entry, first) = vaults.prepare(Some("  Work  ")).unwrap();
        assert!(!first);
        assert_eq!(entry.name, "Work");
        assert_eq!(entry.dir, dir.path().join("vaults").join(&entry.id));
        assert_eq!(
            vaults.read(|r| r.vaults.len()).unwrap(),
            1,
            "not registered yet"
        );
        vaults.put(entry.clone()).unwrap();
        assert_eq!(vaults.read(|r| r.vaults.len()).unwrap(), 2);
        assert_eq!(vaults.active().unwrap().name, "Default");
        // A missing vault.json with more entries is a lost folder, not a first start.
        std::fs::remove_file(dir.path().join("vault").join("vault.json")).unwrap();
        assert!(!vaults.first_run().unwrap());
    }

    #[test]
    fn names_are_trimmed_bounded_and_unique() {
        let dir = tempfile::tempdir().unwrap();
        let (vaults, _) = load(dir.path(), None);
        let check =
            |name: &str, except: Option<&str>| vaults.read(|r| r.check_name(name, except)).unwrap();
        assert_eq!(check(" Work ", None).unwrap(), "Work");
        for bad in ["", "   ", &"x".repeat(65), "default"] {
            assert_eq!(check(bad, None).unwrap_err().code, "invalid_input", "{bad}");
        }
        let id = vaults.active().unwrap().id;
        assert_eq!(check("DEFAULT", Some(&id)).unwrap(), "DEFAULT");
    }

    #[test]
    fn a_first_start_does_not_inherit_the_old_sync_url() {
        let dir = tempfile::tempdir().unwrap();
        let (vaults, _) = load(dir.path(), Some("https://git.example.com/v.git"));
        let (entry, first) = vaults.prepare(None).unwrap();
        assert!(first);
        assert_eq!(entry.sync_url, None);
    }

    #[test]
    fn put_stores_the_trimmed_name() {
        let dir = tempfile::tempdir().unwrap();
        let (vaults, _) = load(dir.path(), None);
        let mut entry = vaults.active().unwrap();
        entry.name = "  Home  ".into();
        vaults.put(entry).unwrap();
        assert_eq!(vaults.active().unwrap().name, "Home");
    }

    fn other(id: &str) -> VaultEntry {
        VaultEntry {
            id: id.into(),
            name: id.into(),
            dir: id.into(),
            sync_url: None,
            min_epoch: 0,
        }
    }

    #[test]
    fn epoch_checkpoint_advances_and_blocks_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let (vaults, _) = load(dir.path(), None);
        let id = vaults.active().unwrap().id;
        vaults.check_and_advance_epoch(&id, 2).unwrap();
        assert_eq!(vaults.active().unwrap().min_epoch, 2);
        vaults.check_and_advance_epoch(&id, 2).unwrap();
        let err = vaults.check_and_advance_epoch(&id, 1).unwrap_err();
        assert_eq!(err.code, "vault_rollback");
    }

    #[test]
    fn an_update_keeps_what_someone_else_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let (vaults, _) = load(dir.path(), None);
        let path = dir.path().join("vaults.json");
        let mut theirs = vaults.read(Registry::clone).unwrap();
        theirs.vaults.push(other("theirs"));
        save(&path, &theirs).unwrap();
        vaults.put(other("ours")).unwrap();
        assert!(vaults.read(|r| r.get("theirs").is_ok()).unwrap());
        assert_eq!(
            load(dir.path(), None).0.read(|r| r.vaults.len()).unwrap(),
            3
        );
    }

    #[test]
    fn an_update_keeps_this_instances_active_vault() {
        let dir = tempfile::tempdir().unwrap();
        let (vaults, _) = load(dir.path(), None);
        let mine = vaults.active().unwrap();
        let mut theirs = vaults.read(Registry::clone).unwrap();
        theirs.vaults.push(other("theirs"));
        theirs.active = "theirs".into();
        save(&dir.path().join("vaults.json"), &theirs).unwrap();
        vaults.put(other("ours")).unwrap();
        assert_eq!(vaults.active().unwrap(), mine);
    }

    #[test]
    fn a_file_damaged_after_load_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let (vaults, _) = load(dir.path(), None);
        let path = dir.path().join("vaults.json");
        std::fs::write(&path, "not json").unwrap();
        let err = vaults.put(other("ours")).unwrap_err();
        assert_eq!(err.code, "vaults_corrupt");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");
    }

    #[test]
    fn a_missing_file_is_written_again_from_memory() {
        let dir = tempfile::tempdir().unwrap();
        let (vaults, _) = load(dir.path(), None);
        std::fs::remove_file(dir.path().join("vaults.json")).unwrap();
        vaults.put(other("ours")).unwrap();
        assert_eq!(
            load(dir.path(), None).0.read(|r| r.vaults.len()).unwrap(),
            2
        );
    }

    #[test]
    fn an_invalid_result_is_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let (vaults, _) = load(dir.path(), None);
        let path = dir.path().join("vaults.json");
        let file = std::fs::read(&path).unwrap();
        let before = vaults.read(Registry::clone).unwrap();
        let dangling = vaults.update(|r| {
            r.active = "nope".into();
            Ok(())
        });
        let duplicate = vaults.update(|r| {
            r.vaults.push(r.active().clone());
            Ok(())
        });
        for result in [dangling, duplicate] {
            assert_eq!(result.unwrap_err().code, "invalid_input");
        }
        assert_eq!(std::fs::read(&path).unwrap(), file);
        assert_eq!(vaults.read(Registry::clone).unwrap(), before);
    }

    // A read-only file can be read but not replaced on Windows only.
    #[cfg(windows)]
    #[test]
    fn a_failed_save_leaves_memory_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let (vaults, _) = load(dir.path(), None);
        let path = dir.path().join("vaults.json");
        let writable = std::fs::metadata(&path).unwrap().permissions();
        let mut readonly = writable.clone();
        readonly.set_readonly(true);
        std::fs::set_permissions(&path, readonly).unwrap();
        let result = vaults.put(other("ours"));
        std::fs::set_permissions(&path, writable).unwrap();
        assert_eq!(result.unwrap_err().code, "io");
        assert_eq!(vaults.read(|r| r.vaults.len()).unwrap(), 1);
    }
}
