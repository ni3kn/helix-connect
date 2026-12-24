//! Vault sync: the commands of the sync dialog and the clone dialog, the scheduler that
//! syncs in the background (after unlock, 10 s after a change, every 5 minutes and on
//! "Sync now"), and the status it keeps. The sync itself lives in helix-sync.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use helix_sync::{Engine, Git, Remote, SyncError, SyncReport, VaultAccess};
use helix_vault::{ChangeHook, ConflictCopy, ExposeSecret, SYNC_TOKEN_FILE, SecretString, Vault};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::commands::forwards::{self, ForwardInfo};
use crate::error::{ApiError, ApiResult, sync_error};
use crate::state::{AppState, lock};

/// A local change is synced this long after the last one.
pub const DEBOUNCE: Duration = Duration::from_secs(10);
/// A sync runs this long after the previous one ended.
pub const INTERVAL: Duration = Duration::from_secs(5 * 60);
/// Sent after every successful sync, with the `SyncReport`.
pub const SYNCED_EVENT: &str = "vault-synced";
/// Sent whenever `sync_status` would answer differently.
pub const STATUS_EVENT: &str = "sync-status";

const URL_HINT: &str = "Use an https:// URL without a user name or token in it.";

/// Checks a repository URL: `https://`, a host, no user info. Returns it trimmed.
pub fn validate_url(url: &str) -> ApiResult<String> {
    let url = url.trim();
    let invalid = |message: &str| ApiError::new("invalid_input", message.to_string());
    let Some(rest) = url
        .get(..8)
        .filter(|scheme| scheme.eq_ignore_ascii_case("https://"))
        .map(|_| &url[8..])
    else {
        return Err(invalid(URL_HINT));
    };
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid(URL_HINT));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err(invalid("Put the token in the token field, not in the URL"));
    }
    if authority.is_empty() || authority.starts_with(':') {
        return Err(invalid(URL_HINT));
    }
    Ok(format!("https://{rest}"))
}

fn token_from(token: String) -> ApiResult<SecretString> {
    let token = SecretString::from(token);
    if token.expose_secret().trim().is_empty() {
        return Err(ApiError::new("invalid_input", "Enter an access token"));
    }
    Ok(token)
}

/// When syncs run. Pure: the driver feeds it events and the time.
#[derive(Debug, Default)]
pub struct Schedule {
    /// Sync is on and the vault unlocked.
    active: bool,
    running: bool,
    /// A sync was asked for now (unlock, Sync now).
    due: bool,
    /// A trigger came while a sync ran: exactly one more follows.
    queued: bool,
    debounce_at: Option<Instant>,
    interval_at: Option<Instant>,
}

impl Schedule {
    /// Sync is on and the vault unlocked: sync now.
    pub fn activate(&mut self) {
        self.active = true;
        self.request();
    }

    /// Sync is on and the vault unlocked, but a sync just ran (Turn on sync): the next
    /// one after the interval.
    pub fn activate_after(&mut self, now: Instant) {
        self.active = true;
        self.interval_at = Some(now + INTERVAL);
    }

    /// Locked or sync turned off: no more syncs, every timer cleared.
    pub fn deactivate(&mut self) {
        *self = Self {
            running: self.running,
            ..Self::default()
        };
    }

    /// A local change: sync `DEBOUNCE` after the last one.
    pub fn changed(&mut self, now: Instant) {
        if self.active {
            self.debounce_at = Some(now + DEBOUNCE);
        }
    }

    /// Sync as soon as possible ("Sync now", unlock).
    pub fn request(&mut self) {
        if !self.active {
            return;
        }
        if self.running {
            self.queued = true;
        } else {
            self.due = true;
        }
    }

    /// The running sync ended (with or without success).
    pub fn finished(&mut self, now: Instant) {
        self.running = false;
        if self.active {
            self.interval_at = Some(now + INTERVAL);
            if std::mem::take(&mut self.queued) {
                self.due = true;
            }
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    #[cfg(test)]
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// When `poll` should be called next; `None`: only on the next event.
    pub fn next_wakeup(&self, now: Instant) -> Option<Instant> {
        if !self.active || self.running {
            return None;
        }
        if self.due {
            return Some(now);
        }
        [self.debounce_at, self.interval_at]
            .into_iter()
            .flatten()
            .min()
    }

    /// True when a sync must start now; it then counts as running.
    pub fn poll(&mut self, now: Instant) -> bool {
        if !self.active || self.running {
            return false;
        }
        let expired = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        if self.due || expired(self.debounce_at) || expired(self.interval_at) {
            self.running = true;
            self.due = false;
            self.debounce_at = None;
            self.interval_at = None;
            return true;
        }
        false
    }
}

/// What the status bar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncState {
    /// Sync is off.
    Off,
    /// On, but no sync ran yet.
    Idle,
    Syncing,
    Ok,
    Offline,
    Failed,
    /// The vault is locked.
    Paused,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncStatus {
    pub enabled: bool,
    pub url: Option<String>,
    pub state: SyncState,
    /// Unix seconds of the last successful sync.
    pub last_ok_at: Option<i64>,
    pub last_error: Option<ApiError>,
    pub last_report: Option<SyncReport>,
    /// Conflict copies in the vault (0 while locked).
    pub conflicts: usize,
}

/// The outcome of the last sync, kept for `sync_status`.
#[derive(Debug, Default)]
struct Last {
    ok_at: Option<i64>,
    error: Option<ApiError>,
    report: Option<SyncReport>,
}

/// The state of a status: off, paused, syncing, or what the last sync gave.
pub fn status_state(
    enabled: bool,
    unlocked: bool,
    running: bool,
    error: Option<&ApiError>,
    ok: bool,
) -> SyncState {
    match (enabled, unlocked, running, error) {
        (false, ..) => SyncState::Off,
        (_, false, ..) => SyncState::Paused,
        (_, _, true, _) => SyncState::Syncing,
        (_, _, _, Some(e)) if e.code == "sync_offline" => SyncState::Offline,
        (_, _, _, Some(_)) => SyncState::Failed,
        _ if ok => SyncState::Ok,
        _ => SyncState::Idle,
    }
}

type Waiter = oneshot::Sender<ApiResult<SyncReport>>;

/// What the scheduler reacts to.
enum Msg {
    Unlocked,
    Locked,
    /// Sync was turned on by `sync_enable`, which synced already.
    Enabled,
    Disabled,
    Changed,
    Now(Waiter),
    Finished(ApiResult<SyncReport>),
}

/// The sync part of `AppState`.
pub struct SyncService {
    tx: mpsc::UnboundedSender<Msg>,
    rx: Mutex<Option<mpsc::UnboundedReceiver<Msg>>>,
    engine: OnceLock<Arc<Engine>>,
    last: Mutex<Last>,
    /// A sync (or enable) runs; for the status and the quit dialog.
    running: AtomicBool,
    /// Cancels the running sync's git (the vault is being locked).
    cancel: Mutex<Option<CancellationToken>>,
}

impl Default for SyncService {
    fn default() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            tx,
            rx: Mutex::new(Some(rx)),
            engine: OnceLock::new(),
            last: Mutex::new(Last::default()),
            running: AtomicBool::new(false),
            cancel: Mutex::new(None),
        }
    }
}

impl SyncService {
    /// The hook the vault calls after each write: schedules a sync.
    pub fn change_hook(&self) -> ChangeHook {
        let tx = self.tx.clone();
        Arc::new(move || {
            let _ = tx.send(Msg::Changed);
        })
    }

    /// The vault was unlocked or locked. Locking kills a running fetch or push.
    pub fn vault_changed(&self, unlocked: bool) {
        if !unlocked && let Some(cancel) = lock(&self.cancel).as_ref() {
            cancel.cancel();
        }
        let _ = self
            .tx
            .send(if unlocked { Msg::Unlocked } else { Msg::Locked });
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// git with helix-app itself as askpass.
    pub(crate) fn engine(&self) -> Arc<Engine> {
        self.engine
            .get_or_init(|| {
                let mut git = Git::new();
                if let Ok(exe) = std::env::current_exe() {
                    git = git.askpass(exe);
                }
                Arc::new(Engine::new(git))
            })
            .clone()
    }

    /// Marks a sync as running with a fresh cancel token.
    pub(crate) fn start(&self) -> CancellationToken {
        let cancel = CancellationToken::new();
        *lock(&self.cancel) = Some(cancel.clone());
        self.running.store(true, Ordering::SeqCst);
        cancel
    }

    fn end(&self, result: &ApiResult<SyncReport>) {
        *lock(&self.cancel) = None;
        self.running.store(false, Ordering::SeqCst);
        let mut last = lock(&self.last);
        match result {
            Ok(report) => {
                last.ok_at = Some(now_unix());
                last.error = None;
                last.report = Some(report.clone());
            }
            // Stopped by a lock: not a failure.
            Err(e) if matches!(e.code, "cancelled" | "vault_locked") => {}
            Err(e) => last.error = Some(e.clone()),
        }
    }

    pub(crate) fn forget(&self) {
        *lock(&self.last) = Last::default();
    }
}

/// The vault as the engine sees it: the app's vault lock, quietly (sync is not user
/// activity for the auto-lock).
struct AppAccess<'a>(&'a AppState);

impl VaultAccess for AppAccess<'_> {
    fn with_vault<T>(
        &self,
        f: impl FnOnce(&Vault) -> helix_sync::engine::Result<T>,
    ) -> helix_sync::engine::Result<T> {
        let mut out = None;
        match self.0.with_vault_quietly(|vault| {
            out = Some(f(vault));
            Ok(())
        }) {
            Ok(()) => out.expect("ran"),
            Err(_) => Err(SyncError::Locked),
        }
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn status(state: &AppState) -> SyncStatus {
    let url = state.sync_url();
    let enabled = url.is_some();
    let unlocked = state.is_unlocked();
    let running = state.sync.is_running();
    let conflicts = if enabled {
        state
            .with_vault_quietly(|v| Ok(v.conflict_copies()?.len()))
            .unwrap_or(0)
    } else {
        0
    };
    let last = lock(&state.sync.last);
    SyncStatus {
        enabled,
        url,
        state: status_state(
            enabled,
            unlocked,
            running,
            last.error.as_ref(),
            last.ok_at.is_some(),
        ),
        last_ok_at: last.ok_at,
        last_error: last.error.clone(),
        last_report: last.report.clone(),
        conflicts,
    }
}

fn emit_status(app: &AppHandle) {
    let _ = app.emit(STATUS_EVENT, status(&app.state::<AppState>()));
}

/// One background sync with the stored URL and token.
fn run_sync(app: &AppHandle, cancel: &CancellationToken) -> ApiResult<SyncReport> {
    let state = app.state::<AppState>();
    let url = state
        .sync_url()
        .ok_or_else(|| ApiError::new("sync_failed", "Sync is off"))?;
    let token = state.with_vault_quietly(|v| Ok(v.sync_token()?))?;
    let remote = Remote { url, token };
    let report = state
        .sync
        .engine()
        .sync(&AppAccess(&state), &remote, cancel)
        .map_err(sync_error)?;
    if let (Ok(active), Ok(epoch)) = (
        state.vaults.active(),
        state.with_vault_quietly(|v| Ok(v.header_epoch()?)),
    ) {
        let _ = state.vaults.check_and_advance_epoch(&active.id, epoch);
    }
    Ok(report)
}

/// Runs one background sync and reports its end to the scheduler, also when it panics:
/// otherwise the status would show "Syncing…" for good and no sync would start again.
fn work(tx: &mpsc::UnboundedSender<Msg>, sync: impl FnOnce() -> ApiResult<SyncReport>) {
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(sync)).unwrap_or_else(|_| {
            Err(ApiError::new(
                "sync_failed",
                "The sync stopped on an internal error",
            ))
        });
    let _ = tx.send(Msg::Finished(result));
}

/// Runs the scheduler until the app exits. Call once, from `setup`.
pub fn spawn_scheduler(app: AppHandle) {
    let Some(mut rx) = lock(&app.state::<AppState>().sync.rx).take() else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        let mut schedule = Schedule::default();
        // Waiting for the next sync to start, and for the running one to end.
        let mut waiting: Vec<Waiter> = Vec::new();
        let mut current: Vec<Waiter> = Vec::new();
        loop {
            let wakeup = schedule
                .next_wakeup(Instant::now())
                .map(tokio::time::Instant::from_std);
            let msg = match wakeup {
                Some(at) => tokio::select! {
                    msg = rx.recv() => msg,
                    () = tokio::time::sleep_until(at) => None,
                },
                None => rx.recv().await,
            };
            let state = app.state::<AppState>();
            let enabled = || state.sync_url().is_some();
            let now = Instant::now();
            match msg {
                Some(Msg::Unlocked) if enabled() => schedule.activate(),
                Some(Msg::Unlocked) => {}
                Some(Msg::Enabled) => schedule.activate_after(now),
                Some(Msg::Locked | Msg::Disabled) => {
                    schedule.deactivate();
                    for waiter in waiting.drain(..) {
                        let _ = waiter.send(Err(ApiError::new(
                            "vault_locked",
                            "Sync stopped: the vault was locked or sync turned off",
                        )));
                    }
                }
                Some(Msg::Changed) => schedule.changed(now),
                Some(Msg::Now(waiter)) => {
                    if schedule.is_active() {
                        schedule.request();
                        waiting.push(waiter);
                    } else {
                        let _ = waiter.send(Err(ApiError::new(
                            "sync_failed",
                            "Sync is off or the vault is locked",
                        )));
                    }
                }
                Some(Msg::Finished(result)) => {
                    schedule.finished(now);
                    state.sync.end(&result);
                    if let Ok(report) = &result {
                        let _ = app.emit(SYNCED_EVENT, report);
                    }
                    for waiter in current.drain(..) {
                        let _ = waiter.send(result.clone());
                    }
                }
                None if wakeup.is_some() => {}
                None => break,
            }
            if schedule.poll(Instant::now()) {
                current = std::mem::take(&mut waiting);
                let cancel = state.sync.start();
                let app = app.clone();
                let tx = state.sync.tx.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    work(&tx, || run_sync(&app, &cancel));
                });
            }
            emit_status(&app);
        }
    });
}

#[tauri::command(async)]
pub fn sync_status(state: State<'_, AppState>) -> SyncStatus {
    status(&state)
}

/// Turn on sync: the vault becomes a repository, is pushed to an empty remote or
/// synced with the same vault there; then URL and token are stored.
#[tauri::command]
pub async fn sync_enable(
    app: AppHandle,
    state: State<'_, AppState>,
    url: String,
    token: String,
) -> ApiResult<SyncReport> {
    let url = validate_url(&url)?;
    let token = token_from(token)?;
    state.require_unlocked()?;
    if state.sync_url().is_some() {
        return Err(ApiError::new(
            "invalid_input",
            "Sync is on already; turn it off first",
        ));
    }
    if state.sync.is_running() {
        return Err(ApiError::new("sync_failed", "A sync is running; try again"));
    }
    let cancel = state.sync.start();
    emit_status(&app);
    let remote = Remote {
        url: url.clone(),
        token: Some(token.clone()),
    };
    let worker = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = worker.state::<AppState>();
        state
            .sync
            .engine()
            .enable(&AppAccess(&state), &remote, &cancel)
            .map_err(sync_error)
    })
    .await
    .map_err(|e| ApiError::new("internal", e.to_string()))
    .and_then(|r| r);
    let result = result.and_then(|report| {
        state.with_vault_quietly(|v| Ok(v.save_sync_token(&token)?))?;
        state.set_sync_url(Some(url))?;
        Ok(report)
    });
    state.sync.forget();
    state.sync.end(&result);
    if let Ok(report) = &result {
        let _ = state.sync.tx.send(Msg::Enabled);
        let _ = app.emit(SYNCED_EVENT, report);
    }
    emit_status(&app);
    result
}

/// Turn off sync: forgets the URL and the token; `.git` stays, so turning it on again
/// keeps the history.
#[tauri::command(async)]
pub fn sync_disable(app: AppHandle, state: State<'_, AppState>) -> ApiResult<()> {
    if let Some(cancel) = lock(&state.sync.cancel).as_ref() {
        cancel.cancel();
    }
    state.set_sync_url(None)?;
    // No key needed to remove it, so this works while locked too.
    match std::fs::remove_file(state.vault_dir()?.join(SYNC_TOKEN_FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(ApiError::new(
                "io",
                format!("Could not remove the token: {e}"),
            ));
        }
        _ => {}
    }
    state.sync.forget();
    let _ = state.sync.tx.send(Msg::Disabled);
    emit_status(&app);
    Ok(())
}

/// "Sync now": waits for the sync (one that runs already is followed by another).
#[tauri::command]
pub async fn sync_now(state: State<'_, AppState>) -> ApiResult<SyncReport> {
    if state.sync_url().is_none() {
        return Err(ApiError::new("sync_failed", "Sync is off"));
    }
    state.require_unlocked()?;
    let (tx, rx) = oneshot::channel();
    state
        .sync
        .tx
        .send(Msg::Now(tx))
        .map_err(|_| ApiError::new("internal", "The sync scheduler stopped"))?;
    rx.await
        .map_err(|_| ApiError::new("internal", "The sync scheduler stopped"))?
}

/// "Change token".
#[tauri::command(async)]
pub fn sync_set_token(state: State<'_, AppState>, token: String) -> ApiResult<()> {
    let token = token_from(token)?;
    state.with_vault(|v| Ok(v.save_sync_token(&token)?))
}

#[derive(Debug, Serialize)]
pub struct Cloned {
    /// Where a folder without a vault went (`vault.bak-<ts>`) on a first start.
    backup: Option<String>,
}

/// Clone vault from Git: clone and check it next to its folder, register it, then switch
/// to it. The current vault is untouched until then. Its first sync follows the unlock.
#[tauri::command]
pub async fn vault_clone(
    app: AppHandle,
    state: State<'_, AppState>,
    url: String,
    token: String,
    password: String,
    name: Option<String>,
) -> ApiResult<Cloned> {
    let remote = Remote {
        url: validate_url(&url)?,
        token: Some(token_from(token)?),
    };
    let engine = state.sync.engine();
    let password = SecretString::from(password);
    let (stopped, backup) = clone_as_vault(&state, engine, name, remote, password).await?;
    for stopped in stopped {
        let _ = app.emit(forwards::EVENT, stopped);
    }
    emit_status(&app);
    Ok(Cloned {
        backup: backup.map(|b| b.display().to_string()),
    })
}

async fn clone_as_vault(
    state: &AppState,
    engine: Arc<Engine>,
    name: Option<String>,
    remote: Remote,
    password: SecretString,
) -> ApiResult<(Vec<ForwardInfo>, Option<PathBuf>)> {
    let _adding = state.adding.lock().await;
    let _kdf = state.kdf_lock.lock().await;
    let (mut entry, _first) = state.vaults.prepare(name.as_deref())?;
    entry.sync_url = Some(remote.url.clone());
    let token = remote.token.clone();
    let dir = entry.dir.clone();
    let (vault, backup) = tauri::async_runtime::spawn_blocking(move || {
        engine
            .clone_vault(&dir, &remote, &password, &CancellationToken::new())?
            .install(&dir)
    })
    .await
    .map_err(|e| ApiError::new("internal", e.to_string()))?
    .map_err(sync_error)?;
    // `install` moved anything that was there aside, so the folder is this call's own.
    entry.min_epoch = vault.header_epoch().unwrap_or(0);
    let registered = token
        .map_or(Ok(()), |t| {
            vault.save_sync_token(&t).map_err(ApiError::from)
        })
        .and_then(|()| state.vaults.put(entry.clone()));
    if let Err(e) = registered {
        drop(vault);
        return Err(undo_clone(&entry.dir, backup, e));
    }
    let stopped = crate::commands::vault::switch_to_new(state, &entry.id).await?;
    state.set_unlocked(&entry.id, vault)?;
    Ok((stopped, backup))
}

/// Removes a clone that could not be registered and puts the folder it replaced back;
/// if that fails, the error says where that folder is.
fn undo_clone(dir: &Path, backup: Option<PathBuf>, mut error: ApiError) -> ApiError {
    let removed = std::fs::remove_dir_all(dir);
    if let Some(backup) = backup
        && (removed.is_err() || std::fs::rename(&backup, dir).is_err())
    {
        error.message = format!(
            "{} (the previous folder is at {})",
            error.message,
            backup.display()
        );
    }
    error
}

/// The conflict copies, for the list in the sync dialog.
#[tauri::command(async)]
pub fn sync_conflicts(state: State<'_, AppState>) -> ApiResult<Vec<ConflictCopy>> {
    conflicts(&state)
}

/// Reading the list is not user activity: the frontend reloads it after a background
/// sync, which must not hold off the auto-lock.
fn conflicts(state: &AppState) -> ApiResult<Vec<ConflictCopy>> {
    state.with_vault_quietly(|v| Ok(v.conflict_copies()?))
}

/// "Keep current" (`keep: "current"`) or "Use this version" (`keep: "copy"`).
#[tauri::command(async)]
pub fn sync_resolve(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    keep: String,
) -> ApiResult<()> {
    let use_copy = match keep.as_str() {
        "current" => false,
        "copy" => true,
        _ => {
            return Err(ApiError::new(
                "invalid_input",
                "keep must be \"current\" or \"copy\"",
            ));
        }
    };
    state.with_vault(|v| Ok(v.resolve_conflict(&path, use_copy)?))?;
    emit_status(&app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_must_be_https_without_user_info() {
        assert_eq!(
            validate_url(" https://gitlab.com/me/vault.git ").unwrap(),
            "https://gitlab.com/me/vault.git"
        );
        assert_eq!(
            validate_url("HTTPS://git.example.com:8443/v").unwrap(),
            "https://git.example.com:8443/v"
        );
        for bad in [
            "http://gitlab.com/v.git",
            "git@gitlab.com:me/v.git",
            "ssh://gitlab.com/v",
            "file:///c/v",
            "https://",
            "https:///path",
            "https://:443/v",
            "https://host/with space",
            "",
        ] {
            let err = validate_url(bad).unwrap_err();
            assert_eq!(err.code, "invalid_input", "{bad}");
            assert_eq!(err.message, URL_HINT, "{bad}");
        }
        for with_token in [
            "https://oauth2:glpat@gitlab.com/v",
            "https://glpat@gitlab.com/v",
        ] {
            let err = validate_url(with_token).unwrap_err();
            assert_eq!(err.code, "invalid_input");
            assert_eq!(
                err.message,
                "Put the token in the token field, not in the URL"
            );
            assert!(!err.message.contains("glpat"));
        }
        // An @ after the host is part of the path, not user info.
        assert!(validate_url("https://host/a@b").is_ok());
    }

    #[test]
    fn tokens_must_not_be_empty() {
        assert_eq!(token_from("  ".into()).unwrap_err().code, "invalid_input");
        assert_eq!(token_from("t".into()).unwrap().expose_secret(), "t");
    }

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn unlock_syncs_at_once_then_every_five_minutes() {
        let t = Instant::now();
        let mut s = Schedule::default();
        assert!(!s.poll(t));
        assert_eq!(s.next_wakeup(t), None);
        s.activate();
        assert_eq!(s.next_wakeup(t), Some(t));
        assert!(s.poll(t));
        assert!(s.is_running());
        assert!(!s.poll(t), "one sync at a time");
        s.finished(at(t, 3));
        assert_eq!(s.next_wakeup(at(t, 3)), Some(at(t, 303)));
        assert!(!s.poll(at(t, 302)));
        assert!(s.poll(at(t, 303)));
    }

    #[test]
    fn changes_are_debounced() {
        let t = Instant::now();
        let mut s = Schedule::default();
        s.activate_after(t);
        s.changed(at(t, 1));
        s.changed(at(t, 8));
        assert_eq!(s.next_wakeup(at(t, 8)), Some(at(t, 18)));
        assert!(!s.poll(at(t, 17)));
        assert!(s.poll(at(t, 18)));
        // A change during the sync gives one more sync after it.
        s.changed(at(t, 19));
        s.finished(at(t, 40));
        assert!(s.poll(at(t, 40)));
        s.finished(at(t, 41));
        assert!(!s.poll(at(t, 41)));
        assert_eq!(s.next_wakeup(at(t, 41)), Some(at(t, 341)));
    }

    #[test]
    fn triggers_during_a_sync_are_coalesced_into_one() {
        let t = Instant::now();
        let mut s = Schedule::default();
        s.activate();
        assert!(s.poll(t));
        s.request();
        s.request();
        s.request();
        s.finished(at(t, 5));
        assert!(s.poll(at(t, 5)));
        s.finished(at(t, 6));
        assert!(!s.poll(at(t, 6)));
    }

    #[test]
    fn locking_clears_every_timer_and_off_ignores_triggers() {
        let t = Instant::now();
        let mut s = Schedule::default();
        s.changed(t);
        s.request();
        assert!(!s.poll(at(t, 100)), "inactive");
        s.activate();
        assert!(s.poll(t));
        s.changed(at(t, 1));
        s.request();
        s.deactivate();
        assert!(
            s.is_running(),
            "the running sync is stopped by its cancel token"
        );
        s.finished(at(t, 2));
        assert_eq!(s.next_wakeup(at(t, 2)), None);
        assert!(!s.poll(at(t, 1000)));
        // An unlock starts over.
        s.activate();
        assert!(s.poll(at(t, 1000)));
    }

    #[test]
    fn a_failed_sync_waits_for_the_next_trigger() {
        let t = Instant::now();
        let mut s = Schedule::default();
        s.activate();
        assert!(s.poll(t));
        s.finished(at(t, 1)); // failed: same as success, no backoff
        assert_eq!(s.next_wakeup(at(t, 1)), Some(at(t, 301)));
    }

    #[test]
    fn status_states() {
        let offline = ApiError::new("sync_offline", "x");
        let failed = ApiError::new("sync_failed", "x");
        assert_eq!(status_state(false, true, true, None, true), SyncState::Off);
        assert_eq!(
            status_state(true, false, false, None, true),
            SyncState::Paused
        );
        assert_eq!(
            status_state(true, true, true, Some(&failed), true),
            SyncState::Syncing
        );
        assert_eq!(
            status_state(true, true, false, Some(&offline), true),
            SyncState::Offline
        );
        assert_eq!(
            status_state(true, true, false, Some(&failed), true),
            SyncState::Failed
        );
        assert_eq!(status_state(true, true, false, None, true), SyncState::Ok);
        assert_eq!(
            status_state(true, true, false, None, false),
            SyncState::Idle
        );
    }

    #[test]
    fn the_vault_reports_unlock_changes_and_lock_to_the_scheduler() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let state = AppState::new(
            dir.path().join("vault"),
            dir.path().join("settings.json"),
            runtime.handle().clone(),
        );
        let vault = Vault::create(
            &dir.path().join("vault"),
            &SecretString::from("pw".to_string()),
            helix_vault::KdfParams::INSECURE_FAST,
        )
        .unwrap();
        state.set_vault(Some(vault));
        let next = || lock(&state.sync.rx).as_mut().unwrap().try_recv().ok();
        assert!(matches!(next(), Some(Msg::Unlocked)));
        assert!(next().is_none());
        state
            .with_vault(|v| {
                v.save_known_hosts("x\n")?;
                Ok(v.save_sync_token(&SecretString::from("t".to_string()))?)
            })
            .unwrap();
        assert!(matches!(next(), Some(Msg::Changed)));
        assert!(next().is_none(), "the token is no change");
        let cancel = state.sync.start();
        state.set_vault(None);
        assert!(cancel.is_cancelled());
        assert!(matches!(next(), Some(Msg::Locked)));
    }

    #[test]
    fn the_lists_a_sync_reloads_are_no_user_activity() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let state = AppState::new(
            dir.path().join("vault"),
            dir.path().join("settings.json"),
            runtime.handle().clone(),
        );
        let vault = Vault::create(
            &dir.path().join("vault"),
            &SecretString::from("pw".to_string()),
            helix_vault::KdfParams::INSECURE_FAST,
        )
        .unwrap();
        state.set_vault(Some(vault));
        std::thread::sleep(Duration::from_millis(300));
        // What the frontend reads after every `vault-synced` event.
        crate::commands::nodes::list(&state).unwrap();
        crate::commands::snippets::list(&state).unwrap();
        conflicts(&state).unwrap();
        assert!(
            state.idle_for() >= Duration::from_millis(300),
            "a reload after a sync must not hold off the auto-lock"
        );
    }

    #[test]
    fn a_panicking_sync_still_ends() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let worker = std::thread::spawn(move || {
            work(&tx, || panic!("a bug in the sync"));
        });
        let _ = worker.join();
        let Ok(Msg::Finished(Err(e))) = rx.try_recv() else {
            panic!("the scheduler was not told the sync ended");
        };
        assert_eq!(e.code, "sync_failed");
    }

    #[test]
    fn the_service_tracks_its_last_result() {
        let service = SyncService::default();
        assert!(!service.is_running());
        let cancel = service.start();
        assert!(service.is_running());
        service.vault_changed(false);
        assert!(cancel.is_cancelled(), "a lock cancels the running sync");
        service.end(&Err(ApiError::new("cancelled", "Cancelled")));
        assert!(!service.is_running());
        assert!(
            lock(&service.last).error.is_none(),
            "a cancel is no failure"
        );
        service.start();
        service.end(&Err(ApiError::new("sync_offline", "Could not reach")));
        assert_eq!(
            lock(&service.last).error.as_ref().unwrap().code,
            "sync_offline"
        );
        service.start();
        service.end(&Ok(SyncReport::default()));
        let last = lock(&service.last);
        assert!(last.error.is_none() && last.ok_at.is_some() && last.report.is_some());
    }

    /// A bare repository holding a vault with the password "master".
    fn remote_vault(dir: &std::path::Path) -> (Arc<Engine>, impl Fn() -> Remote) {
        let global = dir.join("global-config");
        std::fs::write(&global, "").unwrap();
        let git = Git::new()
            .allow_file_protocol()
            .env("GIT_CONFIG_GLOBAL", global.display().to_string());
        let bare = dir.join("remote.git");
        std::fs::create_dir(&bare).unwrap();
        git.run(&bare, &["init", "-q", "--bare"]).unwrap();
        let url = format!("file://{}", bare.display().to_string().replace('\\', "/"));
        let remote = move || Remote {
            url: url.clone(),
            token: None,
        };
        let engine = Arc::new(Engine::new(git));
        let source = Mutex::new(Some(
            Vault::create(
                &dir.join("source"),
                &SecretString::from("master".to_string()),
                helix_vault::KdfParams::INSECURE_FAST,
            )
            .unwrap(),
        ));
        engine
            .enable(&source, &remote(), &CancellationToken::new())
            .unwrap();
        (engine, remote)
    }

    #[test]
    fn cloning_twice_gives_two_vaults_and_a_wrong_password_none() {
        let (dir, state, runtime) = crate::commands::vault::tests::setup();
        let (engine, remote) = remote_vault(dir.path());
        let clone = |name: &str, password: &str| {
            runtime.block_on(clone_as_vault(
                &state,
                engine.clone(),
                Some(name.into()),
                remote(),
                SecretString::from(password.to_string()),
            ))
        };
        assert!(clone("Wrong", "nope").is_err());
        assert_eq!(state.vaults.read(|r| r.vaults.len()).unwrap(), 1);
        assert_eq!(
            std::fs::read_dir(dir.path().join("vaults")).map_or(0, |d| d.count()),
            0
        );

        clone("One", "master").unwrap();
        let one = state.vaults.active().unwrap();
        clone("Two", "master").unwrap();
        let two = state.vaults.active().unwrap();
        assert_ne!(one.dir, two.dir);
        assert_eq!(two.sync_url.as_deref(), Some(remote().url.as_str()));
        assert!(state.is_unlocked());
    }

    #[test]
    fn a_clone_that_cannot_be_registered_puts_the_old_folder_back() {
        let (dir, state, runtime) = crate::commands::vault::tests::empty();
        let (engine, remote) = remote_vault(dir.path());
        let old = dir.path().join("vault");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("keep.txt"), "mine").unwrap();
        let list = dir.path().join("vaults.json");
        std::fs::remove_file(&list).unwrap();
        std::fs::create_dir(&list).unwrap();
        let result = runtime.block_on(clone_as_vault(
            &state,
            engine,
            None,
            remote(),
            SecretString::from("master".to_string()),
        ));
        assert_eq!(result.unwrap_err().code, "vaults_corrupt");
        assert_eq!(
            std::fs::read_to_string(old.join("keep.txt")).unwrap(),
            "mine"
        );
        assert!(!Vault::exists(&old));
        let backups = std::fs::read_dir(dir.path())
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with("vault.")
            })
            .count();
        assert_eq!(backups, 0);
    }

    #[test]
    fn undoing_a_clone_restores_the_folder_it_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (clone, backup) = (dir.path().join("vault"), dir.path().join("vault.bak-1"));
        std::fs::create_dir(&clone).unwrap();
        std::fs::create_dir(&backup).unwrap();
        std::fs::write(backup.join("keep.txt"), "mine").unwrap();
        let err = undo_clone(&clone, Some(backup), ApiError::new("io", "No luck"));
        assert_eq!(err.message, "No luck");
        assert!(clone.join("keep.txt").is_file());
    }

    // An open handle without delete sharing blocks removal on Windows only.
    #[cfg(windows)]
    #[test]
    fn a_clone_that_cannot_be_removed_says_where_the_old_folder_is() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (clone, backup) = (dir.path().join("vault"), dir.path().join("vault.bak-1"));
        std::fs::create_dir(&clone).unwrap();
        std::fs::create_dir(&backup).unwrap();
        let _held = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(clone.join("held"))
            .unwrap();
        let err = undo_clone(&clone, Some(backup.clone()), ApiError::new("io", "No luck"));
        assert_eq!(err.code, "io");
        assert!(
            err.message.contains(&backup.display().to_string()),
            "{}",
            err.message
        );
        assert!(backup.is_dir());
    }
}
