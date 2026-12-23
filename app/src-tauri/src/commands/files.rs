use std::path::Path;
use std::sync::Arc;

use helix_core::NodeId;
use helix_fs::{Caps, Entry, FileSystem, FsPath, LocalFs, check_name, ops};
use serde::Serialize;
use tauri::State;

use crate::error::{ApiError, ApiResult};
use crate::files::{self, FsSession};
use crate::sessions::SessionId;
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct FsOpened {
    pub id: SessionId,
    pub caps: Caps,
    pub home: FsPath,
}

pub(crate) async fn open_session(state: &AppState, node_id: Option<NodeId>) -> ApiResult<FsOpened> {
    state.require_unlocked()?;
    let epoch = state.files.epoch();
    let (fs, identity, start) = files::open(state, node_id).await?;
    register(state, epoch, fs, identity, start).await
}

/// Adds an opened file system as a session, unless the vault locked or the page was
/// reloaded since `epoch` (opening can take seconds).
pub(crate) async fn register(
    state: &AppState,
    epoch: u64,
    fs: Arc<dyn FileSystem>,
    identity: String,
    start: Option<FsPath>,
) -> ApiResult<FsOpened> {
    let caps = fs.caps();
    let home = match start {
        Some(start) => start,
        None => fs.home().await?,
    };
    let inserted = if state.is_unlocked() {
        state
            .files
            .insert_if_current(epoch, FsSession { fs, identity })
            .ok()
    } else {
        None
    };
    match inserted {
        Some(id) => Ok(FsOpened { id, caps, home }),
        None if state.is_unlocked() => Err(ApiError::new(
            "cancelled",
            "The file browser was closed while connecting",
        )),
        None => Err(ApiError::new("vault_locked", "The vault is locked")),
    }
}

/// The file system of session `id`, counted as user activity.
pub(crate) fn get(state: &AppState, id: SessionId) -> ApiResult<Arc<dyn FileSystem>> {
    state.require_unlocked()?;
    state.touch();
    state.files.with(id, |s| Ok(s.fs.clone()))
}

/// Like `get`, with the identity of the file system (see `FsSession::identity`).
pub(crate) fn get_with_identity(
    state: &AppState,
    id: SessionId,
) -> ApiResult<(Arc<dyn FileSystem>, String)> {
    state.require_unlocked()?;
    state.touch();
    state
        .files
        .with(id, |s| Ok((s.fs.clone(), s.identity.clone())))
}

#[tauri::command]
pub async fn fs_open(state: State<'_, AppState>, node_id: Option<NodeId>) -> ApiResult<FsOpened> {
    open_session(&state, node_id).await
}

#[tauri::command]
pub fn fs_close(state: State<'_, AppState>, id: SessionId) {
    // Dropped on another thread: releasing a pool lease must not block the UI thread.
    if let Some(session) = state.files.remove(id) {
        std::thread::spawn(move || drop(session));
    }
}

#[tauri::command]
pub async fn fs_list(
    state: State<'_, AppState>,
    id: SessionId,
    dir: FsPath,
) -> ApiResult<Vec<Entry>> {
    Ok(get(&state, id)?.list(&dir).await?)
}

#[tauri::command]
pub async fn fs_stat(state: State<'_, AppState>, id: SessionId, path: FsPath) -> ApiResult<Entry> {
    stat(&state, id, &path).await
}

#[tauri::command]
pub async fn fs_realpath(
    state: State<'_, AppState>,
    id: SessionId,
    path: FsPath,
) -> ApiResult<FsPath> {
    Ok(get(&state, id)?.realpath(&path).await?)
}

pub(crate) async fn stat(state: &AppState, id: SessionId, path: &FsPath) -> ApiResult<Entry> {
    Ok(get(state, id)?.stat(path).await?)
}

#[tauri::command]
pub async fn fs_mkdir(
    state: State<'_, AppState>,
    id: SessionId,
    dir: FsPath,
    name: String,
) -> ApiResult<()> {
    mkdir(&state, id, &dir, &name).await
}

pub(crate) async fn mkdir(
    state: &AppState,
    id: SessionId,
    dir: &FsPath,
    name: &str,
) -> ApiResult<()> {
    check_name(name)?;
    Ok(get(state, id)?.mkdir(&dir.join(name)).await?)
}

#[tauri::command]
pub async fn fs_rename(
    state: State<'_, AppState>,
    id: SessionId,
    path: FsPath,
    name: String,
) -> ApiResult<()> {
    rename(&state, id, &path, &name).await
}

pub(crate) async fn rename(
    state: &AppState,
    id: SessionId,
    path: &FsPath,
    name: &str,
) -> ApiResult<()> {
    check_name(name)?;
    let parent = path
        .parent()
        .ok_or_else(|| ApiError::new("invalid", "The root folder cannot be renamed"))?;
    let fs = get(state, id)?;
    Ok(ops::rename_new(fs.as_ref(), path, &parent.join(name)).await?)
}

#[tauri::command]
pub async fn fs_remove(
    state: State<'_, AppState>,
    id: SessionId,
    paths: Vec<FsPath>,
) -> ApiResult<()> {
    let fs = get(&state, id)?;
    Ok(ops::remove_all(fs.as_ref(), &paths).await?)
}

#[tauri::command]
pub async fn fs_set_mode(
    state: State<'_, AppState>,
    id: SessionId,
    paths: Vec<FsPath>,
    mode: u32,
    recursive: bool,
) -> ApiResult<()> {
    let fs = get(&state, id)?;
    if !fs.caps().chmod {
        return Err(ApiError::new(
            "unsupported",
            "This file system has no permissions to change",
        ));
    }
    Ok(ops::set_mode_all(fs.as_ref(), &paths, mode & 0o7777, recursive).await?)
}

/// Paths dropped from the OS file manager, as paths of the local file system. Paths in a
/// Helix temporary folder are left out: that is a drag out of Helix coming back in.
#[tauri::command]
pub fn fs_from_native(state: State<'_, AppState>, paths: Vec<String>) -> ApiResult<Vec<FsPath>> {
    from_native(&state, &paths)
}

pub(crate) fn from_native(state: &AppState, paths: &[String]) -> ApiResult<Vec<FsPath>> {
    paths
        .iter()
        .map(Path::new)
        .filter(|p| !state.temp.get().is_some_and(|t| t.contains(p)))
        .map(|p| LocalFs::from_native(p).map_err(ApiError::from))
        .collect()
}

/// Native paths for local paths, e.g. to drag them out to the OS.
#[tauri::command]
pub fn fs_to_native(paths: Vec<FsPath>) -> ApiResult<Vec<String>> {
    paths
        .iter()
        .map(|p| Ok(LocalFs::native(p)?.to_string_lossy().into_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_vault::{KdfParams, SecretString, Vault};

    fn unlocked(dir: &tempfile::TempDir) -> (AppState, tokio::runtime::Runtime) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let vault_dir = dir.path().join("vault");
        let state = AppState::new(
            vault_dir.clone(),
            dir.path().join("settings.json"),
            runtime.handle().clone(),
        );
        let vault = Vault::create(
            &vault_dir,
            &SecretString::from("pw".to_string()),
            KdfParams::INSECURE_FAST,
        )
        .unwrap();
        state.set_vault(Some(vault));
        (state, runtime)
    }

    #[test]
    fn local_session_lists_creates_and_renames() {
        let dir = tempfile::tempdir().unwrap();
        let (state, runtime) = unlocked(&dir);
        let work = tempfile::tempdir().unwrap();
        std::fs::write(work.path().join("a.txt"), b"x").unwrap();
        let base = LocalFs::from_native(work.path()).unwrap();
        runtime.block_on(async {
            let opened = open_session(&state, None).await.unwrap();
            assert!(opened.caps.server_copy);
            mkdir(&state, opened.id, &base, "new").await.unwrap();
            assert_eq!(
                mkdir(&state, opened.id, &base, "new")
                    .await
                    .unwrap_err()
                    .code,
                "already_exists"
            );
            assert_eq!(
                mkdir(&state, opened.id, &base, "a/b")
                    .await
                    .unwrap_err()
                    .code,
                "invalid"
            );
            rename(&state, opened.id, &base.join("a.txt"), "b.txt")
                .await
                .unwrap();
            assert_eq!(
                rename(&state, opened.id, &base.join("b.txt"), "new")
                    .await
                    .unwrap_err()
                    .code,
                "already_exists"
            );
            let names: Vec<String> = get(&state, opened.id)
                .unwrap()
                .list(&base)
                .await
                .unwrap()
                .into_iter()
                .map(|e| e.name)
                .collect();
            assert!(names.contains(&"b.txt".to_string()) && names.contains(&"new".to_string()));
        });
    }

    #[test]
    fn local_sessions_share_one_identity() {
        let dir = tempfile::tempdir().unwrap();
        let (state, runtime) = unlocked(&dir);
        runtime.block_on(async {
            let a = open_session(&state, None).await.unwrap().id;
            let b = open_session(&state, None).await.unwrap().id;
            assert_ne!(a, b);
            let (_, ia) = get_with_identity(&state, a).unwrap();
            let (_, ib) = get_with_identity(&state, b).unwrap();
            assert_eq!(ia, "local");
            assert_eq!(ia, ib);
        });
    }

    #[test]
    fn a_locked_vault_refuses_file_commands() {
        let dir = tempfile::tempdir().unwrap();
        let (state, runtime) = unlocked(&dir);
        let id = runtime.block_on(open_session(&state, None)).unwrap().id;
        state.set_vault(None);
        assert_eq!(get(&state, id).err().unwrap().code, "vault_locked");
        assert_eq!(
            runtime
                .block_on(open_session(&state, None))
                .unwrap_err()
                .code,
            "vault_locked"
        );
    }

    #[test]
    fn native_paths_become_local_paths_except_helix_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _runtime) = unlocked(&dir);
        let base = tempfile::tempdir().unwrap();
        let temp = crate::edit::TempRoot::create(base.path()).unwrap();
        let ours = LocalFs::native(&temp.create_dir().unwrap())
            .unwrap()
            .join("a.txt");
        std::fs::write(&ours, b"x").unwrap();
        assert!(state.temp.set(temp).is_ok());
        let native = dir.path().to_string_lossy().into_owned();
        let paths = from_native(&state, &[native, ours.to_string_lossy().into_owned()]).unwrap();
        assert_eq!(paths, vec![LocalFs::from_native(dir.path()).unwrap()]);
    }

    #[test]
    fn local_paths_become_native_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = LocalFs::from_native(dir.path()).unwrap();
        let native = fs_to_native(vec![path]).unwrap();
        assert_eq!(std::path::PathBuf::from(&native[0]), dir.path());
        assert_eq!(
            fs_to_native(vec![FsPath::root()]).map_err(|e| e.code).err(),
            if cfg!(windows) { Some("invalid") } else { None }
        );
    }

    #[test]
    fn stat_describes_one_file() {
        let dir = tempfile::tempdir().unwrap();
        let (state, runtime) = unlocked(&dir);
        std::fs::write(dir.path().join("a.txt"), b"hello").unwrap();
        let path = LocalFs::from_native(&dir.path().join("a.txt")).unwrap();
        runtime.block_on(async {
            let id = open_session(&state, None).await.unwrap().id;
            let entry = stat(&state, id, &path).await.unwrap();
            assert_eq!(entry.size, Some(5));
            let missing = path.parent().unwrap().join("b.txt");
            assert_eq!(
                stat(&state, id, &missing).await.unwrap_err().code,
                "not_found"
            );
        });
    }
}
