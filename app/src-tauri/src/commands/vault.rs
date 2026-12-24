use std::path::Path;
use std::time::Duration;

use helix_core::{Node, NodeId, NodeKind, ShellDialect};
use helix_vault::{ExposeSecret, KdfParams, SecretString, Vault};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::commands::forwards::{self, ForwardInfo};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const MIN_PASSWORD_LEN: usize = 8;

#[derive(Serialize)]
pub struct VaultChoice {
    id: String,
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultStatus {
    exists: bool,
    unlocked: bool,
    active: String,
    vaults: Vec<VaultChoice>,
    first_run: bool,
    /// The active vault's folder, for "Vault folder not found".
    dir: String,
    /// Why `vaults.json` cannot be used.
    error: Option<String>,
}

#[tauri::command(async)]
pub fn vault_status(state: State<'_, AppState>) -> VaultStatus {
    let unlocked = state.is_unlocked();
    let listed = state.vaults.read(|r| {
        let choices = r
            .vaults
            .iter()
            .map(|v| VaultChoice {
                id: v.id.clone(),
                name: v.name.clone(),
            })
            .collect::<Vec<_>>();
        (r.active().clone(), choices)
    });
    match listed {
        Ok((active, vaults)) => VaultStatus {
            exists: Vault::exists(&active.dir),
            unlocked,
            first_run: state.vaults.first_run().unwrap_or(false),
            dir: active.dir.display().to_string(),
            active: active.id,
            vaults,
            error: None,
        },
        Err(e) => VaultStatus {
            exists: false,
            unlocked,
            active: String::new(),
            vaults: Vec::new(),
            first_run: false,
            dir: String::new(),
            error: Some(e.message),
        },
    }
}

#[tauri::command]
pub async fn vault_create(
    app: AppHandle,
    state: State<'_, AppState>,
    password: String,
    name: Option<String>,
) -> ApiResult<()> {
    let password = SecretString::from(password);
    for stopped in create(&state, name, password, KdfParams::DEFAULT).await? {
        let _ = app.emit(forwards::EVENT, stopped);
    }
    Ok(())
}

/// Creates the vault, registers it only when it is complete, and switches to it.
pub(crate) async fn create(
    state: &AppState,
    name: Option<String>,
    password: SecretString,
    kdf: KdfParams,
) -> ApiResult<Vec<ForwardInfo>> {
    if password.expose_secret().chars().count() < MIN_PASSWORD_LEN {
        return Err(ApiError::new("weak_password", "Use at least 8 characters"));
    }
    let _adding = state.adding.lock().await;
    let _kdf = state.kdf_lock.lock().await;
    let (entry, first) = state.vaults.prepare(name.as_deref())?;
    let made_dir = claim(&entry.dir)
        .map_err(|e| ApiError::new("io", format!("Could not make the vault folder: {e}")))?;
    let dir = entry.dir.clone();
    let built = blocking(move || -> ApiResult<Vault> {
        let vault = Vault::create(&dir, &password, kdf)?;
        vault.save_node(&Node {
            id: NodeId::new(),
            parent: None,
            name: "Local".into(),
            tags: vec![],
            kind: NodeKind::LocalShell {
                dialect: ShellDialect::platform_default(),
            },
        })?;
        Ok(vault)
    })
    .await
    .and_then(|built| built)
    .and_then(|vault| {
        let mut entry = entry.clone();
        entry.min_epoch = vault.header_epoch().unwrap_or(1);
        state.vaults.put(entry)?;
        Ok(vault)
    });
    let vault = match built {
        Ok(vault) => vault,
        Err(e) => {
            // Only what this call made. `vault_exists`: another instance filled it first.
            if made_dir && e.code != "vault_exists" {
                let _ = std::fs::remove_dir_all(&entry.dir);
            }
            return Err(e);
        }
    };
    let stopped = if first {
        Vec::new()
    } else {
        switch_to_new(state, &entry.id).await?
    };
    state.set_unlocked(&entry.id, vault)?;
    Ok(stopped)
}

/// Makes the folder (private 0700 on Unix); `true`: it was not there, so this call
/// may remove it again. In one step, so another instance cannot make it between a check
/// and the cleanup.
fn claim(dir: &Path) -> std::io::Result<bool> {
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    let res = {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(dir)
    };
    #[cfg(not(unix))]
    let res = std::fs::create_dir(dir);
    match res {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

#[tauri::command]
pub async fn vault_unlock(state: State<'_, AppState>, password: String) -> ApiResult<()> {
    let password = SecretString::from(password);
    let _kdf = state.kdf_lock.lock().await;
    let entry = state.vaults.active()?;
    let dir = entry.dir.clone();
    let vault = blocking(move || Vault::unlock(&dir, &password)).await??;
    state
        .vaults
        .check_and_advance_epoch(&entry.id, vault.header_epoch()?)?;
    state.set_unlocked(&entry.id, vault)
}

#[tauri::command(async)]
pub fn vault_lock(state: State<'_, AppState>) {
    state.set_vault(None);
}

/// How often (50 ms apart) a switch looks whether the old vault's sync has stopped.
const SYNC_STOP_POLLS: u32 = if cfg!(test) { 4 } else { 100 };

/// Makes `id` the active vault, locked, with nothing of the previous one left. All that
/// can fail comes before anything is closed. Returns the forwards that stopped.
pub(crate) async fn switch(state: &AppState, id: &str) -> ApiResult<Vec<ForwardInfo>> {
    let _pending = state.begin_switch()?;
    state.vaults.read(|r| r.get(id).map(|_| ()))??;
    if state.vaults.active()?.id == id {
        return Ok(Vec::new());
    }
    // Cancels a running sync; its git must be gone before another vault takes its place.
    state.set_vault(None);
    for _ in 0..SYNC_STOP_POLLS {
        if !state.sync.is_running() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if state.sync.is_running() {
        // Whatever got opened during the wait: the UI shows this vault as locked.
        state.set_vault(None);
        return Err(ApiError::new(
            "sync_failed",
            "The vault sync is still stopping; try again",
        ));
    }
    state.activate_vault(id)?;
    let stopped = forwards::stop_all(&state.forwards).await;
    // Stopped and joined first, so removing the copies cannot report a save.
    drop(state.watches.clear());
    state.close_sessions();
    // The user confirmed the switch; a page reload asks nothing, so it keeps the copies.
    if let Some(temp) = state.temp.get() {
        temp.clear();
    }
    state.forget_connections();
    state.sync.forget();
    Ok(stopped)
}

/// `switch` for a vault that was just registered: a retry under the same name would be
/// refused as a duplicate, so the error points at the vault list instead.
pub(crate) async fn switch_to_new(state: &AppState, id: &str) -> ApiResult<Vec<ForwardInfo>> {
    switch(state, id).await.map_err(|mut e| {
        e.message = format!(
            "The vault was created, but could not be opened: {}. Choose it from the vault list.",
            e.message.trim_end_matches('.')
        );
        e
    })
}

#[tauri::command]
pub async fn vault_switch(app: AppHandle, state: State<'_, AppState>, id: String) -> ApiResult<()> {
    for stopped in switch(&state, &id).await? {
        let _ = app.emit(forwards::EVENT, stopped);
    }
    Ok(())
}

/// Renames the active vault.
#[tauri::command(async)]
pub fn vault_rename(state: State<'_, AppState>, name: String) -> ApiResult<()> {
    // The id first: the name was typed for this vault, not for one switched to since.
    let id = state.vaults.active()?.id;
    state.require_unlocked()?;
    state.vaults.update(|r| {
        if r.active != id {
            return Err(ApiError::new(
                "vault_switched",
                "Another vault was selected meanwhile",
            ));
        }
        let name = r.check_name(&name, Some(&r.active))?;
        r.active_mut().name = name;
        Ok(())
    })
}

/// Relative paths of vault items that could not be read (skipped by listings).
#[tauri::command(async)]
pub fn vault_problems(state: State<'_, AppState>) -> ApiResult<Vec<String>> {
    state.with_vault(|v| Ok(v.unreadable_items()?))
}

/// Rotates the vault data key (`rekey_password`) and updates the master password.
/// Runs exclusively: cancels and waits for any in-flight sync and holds the vault out of
/// `AppState` so no IPC write or vault switch can interleave with the rekey transaction.
#[tauri::command]
pub async fn vault_change_password(
    state: State<'_, AppState>,
    old_password: String,
    new_password: String,
) -> ApiResult<()> {
    let old_password = SecretString::from(old_password);
    let new_password = SecretString::from(new_password);
    if new_password.expose_secret().chars().count() < MIN_PASSWORD_LEN {
        return Err(ApiError::new("weak_password", "Use at least 8 characters"));
    }
    let _kdf = state.kdf_lock.lock().await;
    let _switching = state.begin_switch()?;
    let active = state.vaults.active()?;
    let dir = active.dir.clone();
    let min_epoch = active.min_epoch;
    let lock_gen = state.lock_generation();
    let prev_vault = state.take_vault();
    let engine = state.sync.engine();

    let result = blocking(move || -> ApiResult<(Vault, u64)> {
        let _sync_guard = engine.lock_exclusive();
        let mut vault = Vault::unlock(&dir, &old_password)?;
        let current_epoch = vault.header_epoch()?;
        if current_epoch < min_epoch {
            return Err(ApiError::new(
                "vault_rollback",
                format!(
                    "Vault header epoch {current_epoch} is older than the last trusted epoch {min_epoch} on this device"
                ),
            ));
        }
        vault.rekey_password(&new_password, KdfParams::DEFAULT)?;
        let new_epoch = vault.header_epoch()?;
        Ok((vault, new_epoch))
    })
    .await
    .and_then(|r| r);

    match result {
        Ok((rekeyed, new_epoch)) => {
            state
                .vaults
                .check_and_advance_epoch(&active.id, new_epoch)?;
            if prev_vault.is_some() && state.lock_generation() == lock_gen {
                state.set_vault(Some(rekeyed));
            }
            // The new vault.json was written outside the app's change hook: schedule sync.
            (state.sync.change_hook())();
            state.touch();
            Ok(())
        }
        Err(e) => {
            // Only restore the previous in-memory key when disk was never mutated and
            // no explicit lock happened meanwhile.
            if matches!(e.code, "wrong_password" | "vault_rollback")
                && state.lock_generation() == lock_gen
                && let Some(prev) = prev_vault
            {
                state.set_vault(Some(prev));
            }
            Err(e)
        }
    }
}

/// Argon2 with 64 MiB takes a noticeable moment; keep it off the async workers.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::new("internal", e.to_string()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn setup() -> (tempfile::TempDir, AppState, tokio::runtime::Runtime) {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let state = AppState::new(
            dir.path().join("vault"),
            dir.path().join("settings.json"),
            runtime.handle().clone(),
        );
        let vault = Vault::create(
            &dir.path().join("vault"),
            &SecretString::from("password".to_string()),
            KdfParams::INSECURE_FAST,
        )
        .unwrap();
        state.set_vault(Some(vault));
        (dir, state, runtime)
    }

    fn add(state: &AppState, name: &str) -> String {
        let (entry, _) = state.vaults.prepare(Some(name)).unwrap();
        let id = entry.id.clone();
        state.vaults.put(entry).unwrap();
        id
    }

    #[test]
    fn switching_locks_and_closes_everything_of_the_old_vault() {
        let (_dir, state, runtime) = setup();
        let work = add(&state, "Work");
        let key = helix_ssh::KeyInfo {
            algorithm: "ssh-ed25519".into(),
            fingerprint: "SHA256:x".into(),
            public_key: "ssh-ed25519 AAAA".into(),
        };
        let temp = crate::edit::TempRoot::create(_dir.path()).unwrap();
        let _ = state.temp.set(temp);
        let copies = state.temp().unwrap().create_dir().unwrap();
        let copy = helix_fs::LocalFs::native(&copies).unwrap().join("a.txt");
        std::fs::write(&copy, b"x").unwrap();
        state.watches.watch(&copy, || {}).unwrap();
        state.note_presented_key(&helix_ssh::SshError::HostKeyUnknown {
            host: "nas".into(),
            port: 22,
            key: Box::new(key),
        });
        runtime.block_on(async {
            crate::commands::files::open_session(&state, None)
                .await
                .unwrap();
            switch(&state, &work).await.unwrap();
        });
        assert_eq!(state.vaults.active().unwrap().id, work);
        assert!(!state.is_unlocked());
        assert!(state.files.clear().is_empty());
        assert!(state.watches.clear().is_empty());
        assert!(!copy.exists());
        assert!(!state.take_presented_key("nas", 22, "ssh-ed25519 AAAA"));
    }

    #[test]
    fn switching_to_the_active_or_an_unknown_vault_changes_nothing() {
        let (_dir, state, runtime) = setup();
        let active = state.vaults.active().unwrap().id;
        runtime.block_on(async {
            switch(&state, &active).await.unwrap();
            assert_eq!(switch(&state, "nope").await.unwrap_err().code, "not_found");
        });
        assert!(state.is_unlocked());
    }

    #[test]
    fn a_sync_that_will_not_stop_blocks_the_switch_and_closes_nothing() {
        let (_dir, state, runtime) = setup();
        let work = add(&state, "Work");
        let active = state.vaults.active().unwrap().id;
        state.sync.start();
        runtime.block_on(async {
            crate::commands::files::open_session(&state, None)
                .await
                .unwrap();
            assert_eq!(switch(&state, &work).await.unwrap_err().code, "sync_failed");
        });
        assert_eq!(state.vaults.active().unwrap().id, active);
        assert!(!state.is_unlocked());
        assert_eq!(state.files.clear().len(), 1);
    }

    #[test]
    fn a_failed_switch_to_a_new_vault_says_it_exists() {
        let (_dir, state, runtime) = setup();
        let work = add(&state, "Work");
        let _pending = state.begin_switch().unwrap();
        let err = runtime.block_on(switch_to_new(&state, &work)).unwrap_err();
        assert_eq!(err.code, "vault_switched");
        assert!(err.message.contains("was created"), "{}", err.message);
        assert!(err.message.contains("vault list"), "{}", err.message);
    }

    fn open_vault(dir: &tempfile::TempDir) -> Vault {
        Vault::unlock(
            &dir.path().join("vault"),
            &SecretString::from("password".to_string()),
        )
        .unwrap()
    }

    #[test]
    fn a_pending_switch_refuses_unlocks_and_other_switches() {
        let (dir, state, runtime) = setup();
        let work = add(&state, "Work");
        let active = state.vaults.active().unwrap().id;
        state.set_vault(None);
        let pending = state.begin_switch().unwrap();
        let err = state.set_unlocked(&active, open_vault(&dir)).unwrap_err();
        assert_eq!(err.code, "vault_switched");
        assert!(!state.is_unlocked());
        runtime.block_on(async {
            for id in [&work, &active] {
                let err = switch(&state, id).await.unwrap_err();
                assert_eq!(err.code, "vault_switched");
            }
        });
        drop(pending);
        state.set_unlocked(&active, open_vault(&dir)).unwrap();
    }

    #[test]
    fn a_failed_switch_ends_locked_and_can_be_unlocked_again() {
        let (dir, state, runtime) = setup();
        let work = add(&state, "Work");
        let active = state.vaults.active().unwrap().id;
        state.sync.start();
        runtime.block_on(async {
            // A vault that gets opened while the switch waits must not stay open.
            let late = async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                state.set_vault(Some(open_vault(&dir)));
            };
            let (result, ()) = tokio::join!(switch(&state, &work), late);
            assert_eq!(result.unwrap_err().code, "sync_failed");
        });
        assert!(!state.is_unlocked());
        state.set_unlocked(&active, open_vault(&dir)).unwrap();
    }

    fn new_vault<'a>(
        state: &'a AppState,
        name: &str,
    ) -> impl Future<Output = ApiResult<Vec<ForwardInfo>>> + 'a {
        let password = SecretString::from("password".to_string());
        create(state, Some(name.into()), password, KdfParams::INSECURE_FAST)
    }

    /// A first start: no vault yet.
    pub(crate) fn empty() -> (tempfile::TempDir, AppState, tokio::runtime::Runtime) {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let state = AppState::new(
            dir.path().join("vault"),
            dir.path().join("settings.json"),
            runtime.handle().clone(),
        );
        (dir, state, runtime)
    }

    #[test]
    fn a_new_vault_is_registered_active_and_unlocked() {
        let (_dir, state, runtime) = setup();
        runtime.block_on(new_vault(&state, "Work")).unwrap();
        let active = state.vaults.active().unwrap();
        assert_eq!(active.name, "Work");
        assert!(Vault::exists(&active.dir));
        assert_eq!(state.with_vault(|v| Ok(v.load_nodes()?.len())).unwrap(), 1);
    }

    #[test]
    fn a_vault_that_cannot_be_registered_leaves_no_folder() {
        let (dir, state, runtime) = setup();
        let list = dir.path().join("vaults.json");
        std::fs::remove_file(&list).unwrap();
        std::fs::create_dir(&list).unwrap();
        let err = runtime.block_on(new_vault(&state, "Work")).unwrap_err();
        assert_eq!(err.code, "vaults_corrupt");
        assert_eq!(state.vaults.read(|r| r.vaults.len()).unwrap(), 1);
        let left = std::fs::read_dir(dir.path().join("vaults")).map_or(0, |d| d.count());
        assert_eq!(left, 0);
    }

    #[test]
    fn two_creates_on_a_first_start_do_not_share_a_folder() {
        let (_dir, state, runtime) = empty();
        runtime.block_on(async {
            let (one, two) = tokio::join!(new_vault(&state, "One"), new_vault(&state, "Two"));
            one.unwrap();
            two.unwrap();
        });
        let dirs = state
            .vaults
            .read(|r| r.vaults.iter().map(|v| v.dir.clone()).collect::<Vec<_>>())
            .unwrap();
        assert_eq!(dirs.len(), 2);
        assert!(dirs.iter().all(|d| Vault::exists(d)));
        assert!(state.is_unlocked());
    }

    #[test]
    fn only_the_call_that_made_a_folder_may_remove_it() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("vaults").join("one");
        assert!(claim(&folder).unwrap());
        assert!(!claim(&folder).unwrap());
    }
}
