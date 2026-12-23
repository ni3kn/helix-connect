//! Docker hosts: detecting Docker locally, listing containers and opening a shell in
//! one. Only glue: the commands and their parsing live in `helix_env::docker`.

use std::sync::Arc;

use helix_core::{Node, NodeId, NodeKind};
use helix_env::docker::{self, Container};
use helix_fs::FsError;
use helix_shell::{CommandHost, LocalHost, Output};
use helix_shellfs::{ExecClassifier, ShellFileSystem};
use helix_ssh::{ClientRef, SshClient, SshHost};
use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, State};

use crate::commands::files::{FsOpened, register};
use crate::commands::terminal::run_channel;
use crate::error::{ApiError, ApiResult, docker_error};
use crate::sessions::SessionId;
use crate::ssh::{self, SshLease};
use crate::state::AppState;

/// Where Docker runs: this computer, or a Docker entry in the tree (under an SSH host).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostRef {
    Local,
    Node { id: NodeId },
}

#[derive(Debug, Serialize)]
pub struct LocalEnv {
    docker: bool,
    wsl: bool,
    k8s: bool,
}

/// A pool lease as the client of an `SshHost` (the orphan rule rules out implementing
/// `ClientRef` for the lease type itself).
pub(crate) struct LeaseRef(pub(crate) SshLease);

impl ClientRef for LeaseRef {
    fn client(&self) -> &SshClient {
        &self.0.client
    }
}

/// The command host for `host`, whether Docker runs with `sudo -n`, and whether the
/// host is this computer.
async fn resolve(state: &AppState, host: HostRef) -> ApiResult<(Arc<dyn CommandHost>, bool, bool)> {
    let id = match host {
        HostRef::Local => return Ok((Arc::new(LocalHost::default()), false, true)),
        HostRef::Node { id } => id,
    };
    let (sudo, parent) = state.with_vault(|vault| docker_host_place(&vault.load_nodes()?, id))?;
    let lease = ssh::acquire(state, parent).await?;
    Ok((Arc::new(SshHost::new(LeaseRef(lease))), sudo, false))
}

/// Whether the Docker entry `id` runs Docker with `sudo -n`, and the SSH host it sits
/// under.
pub(crate) fn docker_host_place(nodes: &[Node], id: NodeId) -> ApiResult<(bool, NodeId)> {
    let node = nodes.iter().find(|n| n.id == id);
    let Some(node) = node else {
        return Err(ApiError::new("not_found", "Docker entry does not exist"));
    };
    let NodeKind::DockerHost { sudo } = node.kind else {
        return Err(ApiError::new("not_found", "Docker entry does not exist"));
    };
    let parent = node
        .parent
        .and_then(|p| nodes.iter().find(|n| n.id == p))
        .filter(|p| matches!(p.kind, NodeKind::Ssh(_)))
        .map(|p| p.id)
        .ok_or_else(|| {
            ApiError::new(
                "unsupported",
                "A Docker entry must be placed under an SSH host",
            )
        })?;
    Ok((sudo, parent))
}

/// Whether the Docker client, `wsl.exe` and kubectl are on this computer.
#[tauri::command]
pub async fn env_local_detect() -> ApiResult<LocalEnv> {
    Ok(LocalEnv {
        docker: docker::detect(&LocalHost::default()).await,
        wsl: crate::commands::wsl::detect(),
        k8s: crate::commands::k8s::detect(),
    })
}

#[tauri::command]
pub async fn docker_list(state: State<'_, AppState>, host: HostRef) -> ApiResult<Vec<Container>> {
    state.require_unlocked()?;
    let (cmd_host, sudo, local) = resolve(&state, host).await?;
    docker::list(cmd_host.as_ref(), sudo)
        .await
        .map_err(|e| docker_error(e, local))
}

/// Opens a terminal with a shell (bash, else sh) in the container `name`.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn term_open_container(
    app: AppHandle,
    state: State<'_, AppState>,
    host: HostRef,
    name: String,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
    on_exit: Channel<Option<u32>>,
) -> ApiResult<SessionId> {
    state.require_unlocked()?;
    if !docker::valid_container_name(&name) {
        return Err(ApiError::new("invalid_input", "Invalid container name"));
    }
    let epoch = state.sessions.epoch();
    let (cmd_host, sudo, _local) = resolve(&state, host).await?;
    let pty = cmd_host
        .open_pty(&docker::exec_shell_argv(&name, sudo), cols, rows)
        .await
        .map_err(|e| ApiError::new("pty_failed", e.to_string()))?;
    run_channel(
        &app,
        &state,
        epoch,
        pty.writer,
        pty.reader,
        Box::new(cmd_host),
        on_data,
        on_exit,
    )
}

/// Recognises Docker's own failures around a `docker exec` for the file system.
fn container_classifier(sudo: bool, local: bool) -> ExecClassifier {
    Arc::new(move |out: &Output| {
        let e = docker::exec_failure(out, sudo)?;
        let api = docker_error(e.clone(), local);
        Some(match e {
            docker::DockerError::PermissionDenied { .. } => FsError::PermissionDenied(api.message),
            _ => FsError::Disconnected(api.message),
        })
    })
}

/// A file system error while opening a container's files, for the UI. `local`: Docker
/// runs on this computer.
fn container_open_error(e: FsError, local: bool) -> ApiError {
    match e {
        // The docker (or sudo) program itself could not be started.
        FsError::Disconnected(msg)
            if msg.ends_with("program not found: docker")
                || msg.ends_with("program not found: sudo") =>
        {
            docker_error(docker::DockerError::NotFound, local)
        }
        FsError::Unsupported(detail) => ApiError::new(
            "files_unsupported",
            format!(
                "This container has no POSIX shell or misses tools ({detail}); files can't be browsed"
            ),
        ),
        other => other.into(),
    }
}

/// Opens the files of the running container `name` as a file browser session.
#[tauri::command]
pub async fn fs_open_container(
    state: State<'_, AppState>,
    host: HostRef,
    name: String,
) -> ApiResult<FsOpened> {
    state.require_unlocked()?;
    if !docker::valid_container_name(&name) {
        return Err(ApiError::new("invalid_input", "Invalid container name"));
    }
    let epoch = state.files.epoch();
    let (cmd_host, sudo, local) = resolve(&state, host).await?;
    let identity = match host {
        HostRef::Local => format!("docker:local:{name}"),
        HostRef::Node { id } => format!("docker:{id}:{name}"),
    };
    let fs = ShellFileSystem::open(
        cmd_host,
        docker::exec_prefix(&name, sudo),
        container_classifier(sudo, local),
    )
    .await
    .map_err(|e| container_open_error(e, local))?;
    register(&state, epoch, Arc::new(fs), identity, None).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_env::docker::DockerError;

    fn check(e: DockerError, local: bool, code: &str, message: &str) {
        let err = docker_error(e, local);
        assert_eq!(err.code, code);
        assert_eq!(err.message, message);
    }

    #[test]
    fn container_gone_maps_to_its_code() {
        check(
            DockerError::ContainerGone,
            false,
            "container_gone",
            "The container stopped or no longer exists",
        );
    }

    #[test]
    fn container_classifier_maps_docker_errors_and_ignores_tool_errors() {
        let c = container_classifier(false, false);
        let out = |s: &str| Output {
            status: Some(1),
            stdout: vec![],
            stderr: s.as_bytes().to_vec(),
        };
        assert!(matches!(
            c(&out("Error response from daemon: No such container: web")),
            Some(FsError::Disconnected(_))
        ));
        assert!(matches!(
            c(&out(
                "permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock"
            )),
            Some(FsError::PermissionDenied(_))
        ));
        assert!(c(&out("cat: can't open '/x': Permission denied")).is_none());
    }

    #[test]
    fn unsupported_opens_as_files_unsupported() {
        let e = container_open_error(FsError::Unsupported("missing tools: stat".into()), true);
        assert_eq!(e.code, "files_unsupported");
        assert_eq!(
            e.message,
            "This container has no POSIX shell or misses tools (missing tools: stat); files can't be browsed"
        );
        assert_eq!(
            container_open_error(FsError::NotFound("/x".into()), true).code,
            "not_found"
        );
    }

    #[test]
    fn missing_docker_cli_opens_as_docker_not_found() {
        let missing = || FsError::Disconnected("the container: program not found: docker".into());
        let e = container_open_error(missing(), true);
        let expected = docker_error(DockerError::NotFound, true);
        assert_eq!(e.code, "docker_not_found");
        assert_eq!(e.message, expected.message);
        assert_eq!(
            container_open_error(missing(), false).message,
            docker_error(DockerError::NotFound, false).message
        );
        // Other disconnects keep their own code.
        assert_ne!(
            container_open_error(FsError::Disconnected("the container: gone".into()), true).code,
            "docker_not_found"
        );
    }

    #[test]
    fn docker_errors_map_to_codes_and_messages() {
        check(
            DockerError::NotFound,
            false,
            "docker_not_found",
            "Docker isn't installed on this host",
        );
        check(
            DockerError::DaemonDown,
            false,
            "docker_daemon_down",
            "Docker isn't running",
        );
        check(
            DockerError::PermissionDenied {
                sudo_password: false,
            },
            false,
            "docker_permission_denied",
            "Permission denied on the Docker socket — add the user to the docker group, or turn on Use sudo for passwordless sudo",
        );
        check(
            DockerError::PermissionDenied {
                sudo_password: true,
            },
            false,
            "docker_permission_denied",
            "sudo asks for a password; passwordless sudo is required",
        );
        check(
            DockerError::Timeout,
            true,
            "timeout",
            "Docker did not answer within 30 seconds",
        );
        check(
            DockerError::Other("bad things".into()),
            false,
            "docker_failed",
            "bad things",
        );
    }

    #[test]
    fn daemon_down_hints_docker_desktop_only_locally_on_windows() {
        let expected = if cfg!(windows) {
            "Docker isn't running — start Docker Desktop"
        } else {
            "Docker isn't running"
        };
        check(
            DockerError::DaemonDown,
            true,
            "docker_daemon_down",
            expected,
        );
        check(
            DockerError::DaemonDown,
            false,
            "docker_daemon_down",
            "Docker isn't running",
        );
    }

    #[test]
    fn host_ref_deserializes_from_the_frontend_shape() {
        let local: HostRef = serde_json::from_str(r#"{"type":"local"}"#).unwrap();
        assert!(matches!(local, HostRef::Local));
        let id = "6f9619ff-8b86-d011-b42d-00c04fc964ff";
        let node: HostRef =
            serde_json::from_str(&format!(r#"{{"type":"node","id":"{id}"}}"#)).unwrap();
        match node {
            HostRef::Node { id: got } => assert_eq!(got.to_string(), id),
            HostRef::Local => panic!("expected a node"),
        }
    }
}
