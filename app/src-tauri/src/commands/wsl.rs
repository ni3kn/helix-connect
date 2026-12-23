//! WSL distributions on this computer: listing them, and opening a terminal or the
//! files of one. Only glue: the commands, parsing and error classification live in
//! `helix_env::wsl`.

use std::sync::Arc;

use helix_env::wsl::{self, Distro, WslError};
use helix_fs::{FileSystem, FsError, FsPath};
use helix_shell::{CommandHost, LocalHost, Output};
use helix_shellfs::{ExecClassifier, ShellFileSystem};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, State};

use crate::commands::files::{FsOpened, register};
use crate::commands::terminal::run_channel;
use crate::error::{ApiError, ApiResult, wsl_error};
use crate::sessions::SessionId;
use crate::state::AppState;

/// A distribution to open, with the settings of a saved WSL entry (none for a live row).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WslTarget {
    pub distro: String,
    pub user: Option<String>,
    pub start_dir: Option<String>,
}

impl WslTarget {
    pub fn live(distro: String) -> Self {
        Self {
            distro,
            user: None,
            start_dir: None,
        }
    }

    /// From a saved entry; blank settings count as unset.
    pub fn saved(distro: String, user: Option<String>, start_dir: Option<String>) -> Self {
        let clean = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        Self {
            distro: distro.trim().to_string(),
            user: clean(user),
            start_dir: clean(start_dir),
        }
    }
}

/// `wsl.exe` prints UTF-8 instead of UTF-16 with this set (Store versions; the inbox
/// version ignores it, and `decode_output` handles both).
fn host() -> LocalHost {
    LocalHost::with_env([("WSL_UTF8", "1")])
}

/// Whether `wsl.exe` is on this computer (always false off Windows).
pub(crate) fn detect() -> bool {
    #[cfg(windows)]
    {
        let in_system = std::env::var_os("SystemRoot").is_some_and(|root| {
            std::path::Path::new(&root)
                .join("System32")
                .join("wsl.exe")
                .is_file()
        });
        in_system
            || std::env::var_os("PATH").is_some_and(|path| {
                std::env::split_paths(&path).any(|dir| dir.join("wsl.exe").is_file())
            })
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn require_windows() -> ApiResult<()> {
    if cfg!(windows) {
        Ok(())
    } else {
        Err(ApiError::new(
            "wsl_unavailable",
            "WSL is only available on Windows",
        ))
    }
}

fn check_names(target: &WslTarget) -> ApiResult<()> {
    if !wsl::valid_distro_name(&target.distro) {
        return Err(ApiError::new("invalid_input", "Invalid distribution name"));
    }
    if target
        .user
        .as_deref()
        .is_some_and(|u| !wsl::valid_user_name(u))
    {
        return Err(ApiError::new("invalid_input", "Invalid user name"));
    }
    Ok(())
}

/// The distribution as `wsl -l` names it, and the folder to start in.
struct Prepared {
    distro: String,
    /// Absolute; `None`: home.
    start: Option<String>,
}

/// Checks the distribution exists (without starting it) and, when the target has a user
/// or a start folder, resolves the folder (this starts the distribution and catches an
/// unknown user). So a missing distribution or user is an error, never a terminal that
/// closes at once.
async fn prepare(target: &WslTarget) -> ApiResult<Prepared> {
    require_windows()?;
    check_names(target)?;
    let user = target.user.as_deref();
    let host = host();
    let distro = wsl::list(&host)
        .await
        .map_err(|e| wsl_error(e, &target.distro, user))?
        .into_iter()
        .find(|d| d.name.eq_ignore_ascii_case(&target.distro))
        .map(|d| d.name)
        .ok_or_else(|| wsl_error(WslError::DistroNotFound, &target.distro, user))?;
    let start = if user.is_some() || target.start_dir.is_some() {
        let dir = target.start_dir.as_deref().unwrap_or("~");
        wsl::resolve_start_dir(&host, &distro, user, dir)
            .await
            .map_err(|e| wsl_error(e, &distro, user))?
    } else {
        None
    };
    Ok(Prepared { distro, start })
}

/// Recognises WSL's own failures around a command for the file system.
fn classifier(distro: String, user: Option<String>) -> ExecClassifier {
    Arc::new(move |out: &Output| {
        let e = wsl::exec_failure(out)?;
        Some(FsError::Disconnected(
            wsl_error(e, &distro, user.as_deref()).message,
        ))
    })
}

/// A file system error while opening a distribution's files, for the UI.
fn open_error(e: FsError) -> ApiError {
    match e {
        FsError::Disconnected(msg) if msg.ends_with("program not found: wsl.exe") => {
            wsl_error(WslError::NotInstalled, "", None)
        }
        FsError::Unsupported(detail) => ApiError::new(
            "files_unsupported",
            format!(
                "This distribution has no POSIX shell or misses tools ({detail}); files can't be browsed"
            ),
        ),
        other => other.into(),
    }
}

/// A terminal with the login shell of the target distribution.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn open_terminal(
    app: &AppHandle,
    state: &AppState,
    epoch: u64,
    target: WslTarget,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
    on_exit: Channel<Option<u32>>,
) -> ApiResult<SessionId> {
    let prepared = prepare(&target).await?;
    let host = host();
    let argv = wsl::terminal_argv(
        &prepared.distro,
        target.user.as_deref(),
        prepared.start.as_deref(),
    );
    let pty = host
        .open_pty(&argv, cols, rows)
        .await
        .map_err(|e| ApiError::new("pty_failed", e.to_string()))?;
    run_channel(
        app,
        state,
        epoch,
        pty.writer,
        pty.reader,
        Box::new(host),
        on_data,
        on_exit,
    )
}

/// The files of the target distribution, its identity, and the folder to start in.
pub(crate) async fn open_fs(
    target: &WslTarget,
) -> ApiResult<(Arc<dyn FileSystem>, String, Option<FsPath>)> {
    let prepared = prepare(target).await?;
    let user = target.user.as_deref();
    let fs = ShellFileSystem::open(
        Arc::new(host()) as Arc<dyn CommandHost>,
        wsl::exec_prefix(&prepared.distro, user),
        classifier(prepared.distro.clone(), target.user.clone()),
    )
    .await
    .map_err(open_error)?;
    let identity = format!("wsl:{}:{}", prepared.distro, user.unwrap_or("default"));
    let start = prepared.start.as_deref().map(FsPath::new).transpose()?;
    Ok((Arc::new(fs), identity, start))
}

/// Whether WSL exists here is part of `env_local_detect`.
#[tauri::command]
pub async fn wsl_list(state: State<'_, AppState>) -> ApiResult<Vec<Distro>> {
    state.require_unlocked()?;
    require_windows()?;
    wsl::list(&host()).await.map_err(|e| wsl_error(e, "", None))
}

/// Opens a terminal in the live distribution `distro`.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn term_open_wsl(
    app: AppHandle,
    state: State<'_, AppState>,
    distro: String,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
    on_exit: Channel<Option<u32>>,
) -> ApiResult<SessionId> {
    state.require_unlocked()?;
    let epoch = state.sessions.epoch();
    open_terminal(
        &app,
        &state,
        epoch,
        WslTarget::live(distro),
        cols,
        rows,
        on_data,
        on_exit,
    )
    .await
}

/// Opens the files of the live distribution `distro` as a file browser session.
#[tauri::command]
pub async fn fs_open_wsl(state: State<'_, AppState>, distro: String) -> ApiResult<FsOpened> {
    state.require_unlocked()?;
    let epoch = state.files.epoch();
    let (fs, identity, start) = open_fs(&WslTarget::live(distro)).await?;
    register(&state, epoch, fs, identity, start).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_errors_map_to_codes_and_messages() {
        let check = |e: WslError, user: Option<&str>, code: &str, message: &str| {
            let err = wsl_error(e, "Ubuntu", user);
            assert_eq!(err.code, code);
            assert_eq!(err.message, message);
        };
        check(
            WslError::NotInstalled,
            None,
            "wsl_not_installed",
            "WSL isn't installed on this computer",
        );
        check(
            WslError::DistroNotFound,
            None,
            "wsl_distro_not_found",
            "There is no WSL distribution 'Ubuntu' on this computer",
        );
        check(
            WslError::UserNotFound,
            Some("dev"),
            "wsl_user_not_found",
            "User 'dev' doesn't exist in Ubuntu",
        );
        check(
            WslError::UserNotFound,
            None,
            "wsl_user_not_found",
            "The default user doesn't exist in Ubuntu",
        );
        check(
            WslError::Timeout,
            None,
            "timeout",
            "WSL did not answer within 30 seconds",
        );
        check(WslError::Wsl("Kapot.".into()), None, "wsl_error", "Kapot.");
    }

    #[test]
    fn classifier_maps_wsl_errors_and_ignores_tool_errors() {
        let c = classifier("Ubuntu".into(), None);
        let gone = Output {
            status: Some(-1),
            stdout: "There is no distribution with the supplied name.\r\n"
                .encode_utf16()
                .flat_map(|u| u.to_le_bytes())
                .collect(),
            stderr: vec![],
        };
        assert_eq!(
            c(&gone),
            Some(FsError::Disconnected(
                "There is no WSL distribution 'Ubuntu' on this computer".into()
            ))
        );
        let tool = Output {
            status: Some(1),
            stdout: vec![],
            stderr: b"cat: /x: Permission denied\n".to_vec(),
        };
        assert_eq!(c(&tool), None);
    }

    #[test]
    fn open_errors() {
        let e = open_error(FsError::Unsupported("missing tools: stat".into()));
        assert_eq!(e.code, "files_unsupported");
        assert_eq!(
            e.message,
            "This distribution has no POSIX shell or misses tools (missing tools: stat); files can't be browsed"
        );
        let missing = open_error(FsError::Disconnected(
            "the shell: program not found: wsl.exe".into(),
        ));
        assert_eq!(missing.code, "wsl_not_installed");
        assert_eq!(open_error(FsError::NotFound("/x".into())).code, "not_found");
    }

    #[test]
    fn saved_targets_drop_blank_settings() {
        let t = WslTarget::saved("Ubuntu".into(), Some("  ".into()), Some("".into()));
        assert_eq!(t.user, None);
        assert_eq!(t.start_dir, None);
        let t = WslTarget::saved("Ubuntu".into(), Some(" dev ".into()), Some(" ~/x ".into()));
        assert_eq!(t.user.as_deref(), Some("dev"));
        assert_eq!(t.start_dir.as_deref(), Some("~/x"));
    }

    #[test]
    fn invalid_names_are_rejected_before_running_anything() {
        assert_eq!(
            check_names(&WslTarget::live("-x".into())).unwrap_err().code,
            "invalid_input"
        );
        let t = WslTarget::saved("Ubuntu".into(), Some("-root".into()), None);
        assert_eq!(check_names(&t).unwrap_err().code, "invalid_input");
        assert!(check_names(&WslTarget::live("Ubuntu".into())).is_ok());
    }

    #[cfg(not(windows))]
    #[test]
    fn wsl_is_unavailable_off_windows() {
        assert!(!detect());
        assert_eq!(require_windows().unwrap_err().code, "wsl_unavailable");
    }
}
