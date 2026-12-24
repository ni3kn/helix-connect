use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use helix_ssh::SshError;
use helix_vault::Vault;

use crate::commands::forwards::Forwards;
use crate::commands::rdp::RdpRegistry;
use crate::commands::snippets::Runs;
use crate::commands::sync::SyncService;
use crate::edit::TempRoot;
use crate::error::{ApiError, ApiResult};
use crate::files::FsSession;
use crate::sessions::Sessions;
use crate::settings::Settings;
use crate::ssh::{IDLE_CLOSE, SshPool};
use crate::terminal_session::TermSession;
use crate::transfers::Transfers;
use crate::vaults::Vaults;
use crate::watch::Watches;

pub struct AppState {
    /// The vaults of this device; one is active.
    pub vaults: Vaults,
    /// Whether a switch is pending. Held while the active vault changes, and while an
    /// unlock checks it.
    switching: Mutex<bool>,
    /// Held while a vault is created or cloned: on a first start both use the same
    /// folder, and one's cleanup must not delete the other's vault.
    pub adding: tokio::sync::Mutex<()>,
    /// Serializes Argon2id key derivations (unlock/create/change_password) so concurrent
    /// IPC calls cannot exhaust memory.
    pub kdf_lock: tokio::sync::Mutex<()>,
    settings_path: PathBuf,
    settings: Mutex<Settings>,
    vault: Mutex<Option<Vault>>,
    last_activity: Mutex<Instant>,
    pub sessions: Sessions<TermSession>,
    /// Remote desktop tabs, opens in progress and the certificates shown.
    pub rdp: RdpRegistry,
    /// Open file systems of file tabs.
    pub files: Sessions<FsSession>,
    pub transfers: Transfers,
    /// Temporary folders for opened files and drags; set at startup, missing only if
    /// the temp folder was unusable.
    pub temp: OnceLock<TempRoot>,
    /// Opened files whose saves are uploaded.
    pub watches: Watches,
    /// SSH connections shared by tabs (and by hosts that jump through them).
    pub ssh: SshPool,
    /// Port forwards that run, start or failed.
    pub forwards: Forwards,
    /// Script runs of the open runner tabs.
    pub runs: Runs,
    /// Vault sync: its scheduler's inbox and the last result.
    pub sync: SyncService,
    /// Whether the vault is unlocked; a reconnecting forward waits on it.
    unlocked: tokio::sync::watch::Sender<bool>,
    /// Monotonic counter incremented on explicit locks so a concurrent rekey never
    /// overrides a lock requested while it was running.
    lock_gen: AtomicU64,
    /// Host keys servers presented and the user was asked about, as (host, port, key
    /// line), each with how many prompts showed it. Only these can be trusted, so the
    /// webview cannot trust arbitrary keys.
    presented_keys: Mutex<HashMap<(String, u16, String), u32>>,
}

impl AppState {
    /// `runtime` runs the SSH pool's idle timers.
    pub fn new(
        vault_dir: PathBuf,
        settings_path: PathBuf,
        runtime: tokio::runtime::Handle,
    ) -> Self {
        let mut settings = Settings::load(&settings_path);
        let (vaults, migrated) =
            Vaults::load(&settings_path, &vault_dir, settings.sync_url.clone());
        // Only once the vault list holds it.
        if migrated
            && settings.sync_url.take().is_some()
            && let Err(e) = settings.save(&settings_path)
        {
            eprintln!("Helix: {}", e.message);
        }
        Self {
            vaults,
            switching: Mutex::new(false),
            adding: tokio::sync::Mutex::new(()),
            kdf_lock: tokio::sync::Mutex::new(()),
            settings: Mutex::new(settings),
            settings_path,
            vault: Mutex::new(None),
            last_activity: Mutex::new(Instant::now()),
            sessions: Sessions::default(),
            rdp: RdpRegistry::default(),
            files: Sessions::default(),
            transfers: Transfers::default(),
            temp: OnceLock::new(),
            watches: Watches::default(),
            ssh: SshPool::new(IDLE_CLOSE, runtime),
            forwards: Forwards::default(),
            runs: Runs::default(),
            sync: SyncService::default(),
            unlocked: tokio::sync::watch::Sender::new(false),
            lock_gen: AtomicU64::new(0),
            presented_keys: Mutex::new(HashMap::new()),
        }
    }

    /// Remembers the key from an unknown/changed host key error, for `take_presented_key`.
    pub fn note_presented_key(&self, error: &SshError) {
        if let SshError::HostKeyUnknown { host, port, key }
        | SshError::HostKeyChanged {
            host, port, key, ..
        } = error
        {
            *lock(&self.presented_keys)
                .entry((host.clone(), *port, key.public_key.clone()))
                .or_default() += 1;
        }
    }

    /// True (and forgotten once) if the server at `host:port` presented exactly this key:
    /// one Trust per prompt that showed it.
    pub fn take_presented_key(&self, host: &str, port: u16, key: &str) -> bool {
        let mut keys = lock(&self.presented_keys);
        let presented = (host.to_string(), port, key.trim().to_string());
        let Some(count) = keys.get_mut(&presented) else {
            return false;
        };
        *count -= 1;
        if *count == 0 {
            keys.remove(&presented);
        }
        true
    }

    pub fn settings(&self) -> Settings {
        lock(&self.settings).clone()
    }

    /// Applies `f` and persists the result; memory is only updated once the save succeeded.
    pub fn update_settings(&self, f: impl FnOnce(&mut Settings)) -> ApiResult<()> {
        let mut guard = lock(&self.settings);
        let mut next = guard.clone();
        f(&mut next);
        next.save(&self.settings_path)?;
        *guard = next;
        Ok(())
    }

    pub fn vault_dir(&self) -> ApiResult<PathBuf> {
        Ok(self.vaults.active()?.dir)
    }

    pub fn sync_url(&self) -> Option<String> {
        self.vaults.active().ok()?.sync_url
    }

    pub fn set_sync_url(&self, url: Option<String>) -> ApiResult<()> {
        self.vaults.update(|r| {
            r.active_mut().sync_url = url;
            Ok(())
        })
    }

    /// Until the guard drops, unlocks and other switches are refused.
    pub fn begin_switch(&self) -> ApiResult<PendingSwitch<'_>> {
        let mut pending = lock(&self.switching);
        if *pending {
            return Err(ApiError::new(
                "vault_switched",
                "A vault switch is already in progress",
            ));
        }
        *pending = true;
        Ok(PendingSwitch(self))
    }

    /// `set_vault` for a vault that was opened in the background: dropped when another
    /// vault became active meanwhile, or is about to.
    pub fn set_unlocked(&self, id: &str, vault: Vault) -> ApiResult<()> {
        let pending = lock(&self.switching);
        if *pending || self.vaults.active()?.id != id {
            return Err(ApiError::new(
                "vault_switched",
                "Another vault was selected meanwhile",
            ));
        }
        self.set_vault(Some(vault));
        Ok(())
    }

    /// Makes `id` the active vault, locked.
    pub fn activate_vault(&self, id: &str) -> ApiResult<()> {
        let _switching = lock(&self.switching);
        self.vaults.update(|r| {
            r.get(id)?;
            r.active = id.to_string();
            Ok(())
        })?;
        // An unlock of the previous vault may have landed since it was locked.
        self.set_vault(None);
        Ok(())
    }

    /// Closes every session, transfer, watch and script run: a reloaded page, or a
    /// vault switch.
    pub fn close_sessions(&self) {
        let orphans = self.sessions.clear();
        let files = self.files.clear();
        let watches = self.watches.clear();
        let desktops = self.rdp.clear();
        self.transfers.cancel_all();
        // Dropping the runs cancels them.
        drop(self.runs.clear());
        if !orphans.is_empty() || !files.is_empty() || !watches.is_empty() || !desktops.is_empty() {
            std::thread::spawn(move || drop((orphans, files, watches, desktops)));
        }
    }

    /// Pooled SSH connections and shown host keys belong to the vault that made them.
    pub fn forget_connections(&self) {
        self.ssh.clear();
        lock(&self.presented_keys).clear();
    }

    /// Runs `f` against the unlocked vault and counts as user activity.
    pub fn with_vault<T>(&self, f: impl FnOnce(&Vault) -> ApiResult<T>) -> ApiResult<T> {
        self.touch();
        self.with_vault_quietly(f)
    }

    /// `with_vault` for work in the background (a forward reconnecting): not user
    /// activity, so it does not hold off the auto-lock.
    pub fn with_vault_quietly<T>(&self, f: impl FnOnce(&Vault) -> ApiResult<T>) -> ApiResult<T> {
        match lock(&self.vault).as_ref() {
            Some(vault) => f(vault),
            None => Err(ApiError::new("vault_locked", "The vault is locked")),
        }
    }

    /// Fails with `vault_locked` while locked; used to freeze terminals behind the lock.
    pub fn require_unlocked(&self) -> ApiResult<()> {
        if self.is_unlocked() {
            Ok(())
        } else {
            Err(ApiError::new("vault_locked", "The vault is locked"))
        }
    }

    /// Current lock generation; incremented every time `set_vault(None)` locks the vault.
    pub fn lock_generation(&self) -> u64 {
        self.lock_gen.load(Ordering::SeqCst)
    }

    /// Temporarily takes the unlocked vault out of `AppState` and cancels any running
    /// sync, so an exclusive operation (like rekey) cannot race with IPC writes or sync.
    pub fn take_vault(&self) -> Option<Vault> {
        self.touch();
        self.sync.vault_changed(false);
        self.unlocked.send_replace(false);
        lock(&self.vault).take()
    }

    pub fn set_vault(&self, mut vault: Option<Vault>) {
        self.touch();
        let unlocked = vault.is_some();
        if let Some(vault) = &mut vault {
            vault.set_change_hook(self.sync.change_hook());
        } else {
            self.lock_gen.fetch_add(1, Ordering::SeqCst);
            // Before taking the vault lock: a running fetch or push is killed, a merge
            // in progress is waited for.
            self.sync.vault_changed(false);
        }
        *lock(&self.vault) = vault;
        if !unlocked {
            // Kept for retries, they hold the values that a lock must wipe.
            self.runs.forget_scripts();
        }
        self.unlocked.send_replace(unlocked);
        if unlocked {
            self.sync.vault_changed(true);
        }
    }

    /// Follows lock and unlock (`true`: unlocked).
    pub fn unlock_watch(&self) -> tokio::sync::watch::Receiver<bool> {
        self.unlocked.subscribe()
    }

    pub fn is_unlocked(&self) -> bool {
        lock(&self.vault).is_some()
    }

    pub fn touch(&self) {
        *lock(&self.last_activity) = Instant::now();
    }

    /// Keys, pointer and wheel in the window. Not while locked: nothing to postpone.
    pub fn user_activity(&self) {
        if self.is_unlocked() {
            self.touch();
        }
    }

    pub fn idle_for(&self) -> Duration {
        lock(&self.last_activity).elapsed()
    }

    pub fn temp(&self) -> ApiResult<&TempRoot> {
        self.temp
            .get()
            .ok_or_else(|| ApiError::new("io", "No temporary folder is available"))
    }
}

pub struct PendingSwitch<'a>(&'a AppState);

impl Drop for PendingSwitch<'_> {
    fn drop(&mut self) {
        *lock(&self.0.switching) = false;
    }
}

/// A poisoned lock only means another command panicked; the data is still usable.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_vault::{KdfParams, SecretString};

    fn state_in(dir: &tempfile::TempDir) -> (AppState, tokio::runtime::Runtime) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let state = AppState::new(
            dir.path().to_path_buf(),
            dir.path().join("settings.json"),
            runtime.handle().clone(),
        );
        (state, runtime)
    }

    #[test]
    fn locked_vault_reports_vault_locked() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _runtime) = state_in(&dir);
        let err = state.with_vault(|_| Ok(())).unwrap_err();
        assert_eq!(err.code, "vault_locked");
        assert!(!state.is_unlocked());
        assert_eq!(state.require_unlocked().unwrap_err().code, "vault_locked");
    }

    #[test]
    fn unlocked_vault_is_usable_and_touch_resets_idle() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _runtime) = state_in(&dir);
        let vault = Vault::create(
            dir.path(),
            &SecretString::from("pw".to_string()),
            KdfParams::INSECURE_FAST,
        )
        .unwrap();
        let watch = state.unlock_watch();
        assert!(!*watch.borrow());
        state.set_vault(Some(vault));
        assert!(*watch.borrow());
        assert!(state.is_unlocked());
        assert!(state.require_unlocked().is_ok());
        assert!(state.with_vault(|v| Ok(v.load_nodes()?.len())).unwrap() == 0);
        assert!(state.idle_for() < Duration::from_secs(1));
        state.set_vault(None);
        assert!(!*watch.borrow());
    }

    #[test]
    fn user_activity_counts_only_while_unlocked() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _runtime) = state_in(&dir);
        let pause = Duration::from_millis(50);
        std::thread::sleep(pause);
        state.user_activity();
        assert!(state.idle_for() >= pause);

        let vault = Vault::create(
            dir.path(),
            &SecretString::from("pw".to_string()),
            KdfParams::INSECURE_FAST,
        )
        .unwrap();
        state.set_vault(Some(vault));
        std::thread::sleep(pause);
        state.user_activity();
        assert!(state.idle_for() < pause);
    }

    /// A reload (F5, a crashed renderer) asks nothing, and a copy may hold the only
    /// version of an unsent save.
    #[test]
    fn closing_sessions_keeps_the_copies_of_opened_files() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _runtime) = state_in(&dir);
        let _ = state.temp.set(TempRoot::create(dir.path()).unwrap());
        let copies =
            helix_fs::LocalFs::native(&state.temp().unwrap().create_dir().unwrap()).unwrap();
        state.close_sessions();
        assert!(copies.is_dir());
    }

    #[test]
    fn only_presented_host_keys_can_be_taken_once() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _runtime) = state_in(&dir);
        let key = helix_ssh::KeyInfo {
            algorithm: "ssh-ed25519".into(),
            fingerprint: "SHA256:x".into(),
            public_key: "ssh-ed25519 AAAA".into(),
        };
        assert!(!state.take_presented_key("nas", 22, "ssh-ed25519 AAAA"));
        state.note_presented_key(&SshError::HostKeyUnknown {
            host: "nas".into(),
            port: 22,
            key: Box::new(key),
        });
        assert!(!state.take_presented_key("nas", 2222, "ssh-ed25519 AAAA"));
        assert!(state.take_presented_key("nas", 22, "ssh-ed25519 AAAA "));
        assert!(!state.take_presented_key("nas", 22, "ssh-ed25519 AAAA"));
    }

    #[test]
    fn a_key_presented_twice_can_be_taken_twice() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _runtime) = state_in(&dir);
        let presented = || SshError::HostKeyUnknown {
            host: "nas".into(),
            port: 22,
            key: Box::new(helix_ssh::KeyInfo {
                algorithm: "ssh-ed25519".into(),
                fingerprint: "SHA256:x".into(),
                public_key: "ssh-ed25519 AAAA".into(),
            }),
        };
        // Two tabs connect to the same new host: two prompts, each answered with Trust.
        state.note_presented_key(&presented());
        state.note_presented_key(&presented());
        assert!(state.take_presented_key("nas", 22, "ssh-ed25519 AAAA"));
        assert!(state.take_presented_key("nas", 22, "ssh-ed25519 AAAA"));
        assert!(!state.take_presented_key("nas", 22, "ssh-ed25519 AAAA"));
    }

    #[test]
    fn the_sync_url_moves_from_the_settings_to_the_vault() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        std::fs::write(
            &settings,
            br#"{"sync_url":"https://git.example.com/v.git"}"#,
        )
        .unwrap();
        let (state, _runtime) = state_in(&dir);
        assert_eq!(
            state.sync_url().as_deref(),
            Some("https://git.example.com/v.git")
        );
        assert_eq!(Settings::load(&settings).sync_url, None);
        state.set_sync_url(None).unwrap();
        assert_eq!(state.sync_url(), None);
    }

    #[test]
    fn an_unlock_for_a_vault_that_is_no_longer_active_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _runtime) = state_in(&dir);
        let old = state.vaults.active().unwrap().id;
        let mut other = state.vaults.active().unwrap();
        other.id = "other".into();
        other.name = "Other".into();
        other.dir = dir.path().join("other");
        state.vaults.put(other).unwrap();
        let vault = Vault::create(
            &dir.path().join("first"),
            &SecretString::from("pw".to_string()),
            KdfParams::INSECURE_FAST,
        )
        .unwrap();
        state.activate_vault("other").unwrap();
        let err = state.set_unlocked(&old, vault).unwrap_err();
        assert_eq!(err.code, "vault_switched");
        assert!(!state.is_unlocked());
    }

    #[test]
    fn update_settings_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let (state, _runtime) = state_in(&dir);
        assert_eq!(state.settings().auto_lock_minutes, Some(15));
        state
            .update_settings(|s| s.auto_lock_minutes = None)
            .unwrap();
        assert_eq!(state.settings().auto_lock_minutes, None);
        assert_eq!(Settings::load(&path).auto_lock_minutes, None);
    }
}
