//! Kubernetes through kubectl, on this computer or on an SSH host: contexts,
//! namespaces and pods, and a terminal or the files of a container. Only glue: argv,
//! parsing and error classification live in `helix_env::k8s`.

use std::ffi::OsString;
use std::sync::Arc;

use helix_core::{Node, NodeId, NodeKind, executing_parent};
use helix_env::k8s::{self, Context, K8sError, Kubectl, Namespaces, Pod};
use helix_fs::FsError;
use helix_shell::{CommandHost, LocalHost, Output};
use helix_shellfs::{ExecClassifier, ShellFileSystem};
use helix_ssh::SshHost;
use serde::Deserialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, State};

use crate::commands::docker::LeaseRef;
use crate::commands::files::{FsOpened, register};
use crate::commands::terminal::run_channel;
use crate::error::{ApiError, ApiResult, K8sLabels, k8s_error};
use crate::sessions::SessionId;
use crate::ssh;
use crate::state::AppState;

/// Where kubectl runs and with which context: this computer (a live context), or a
/// saved Kubernetes entry (on this computer or under an SSH host).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum K8sScope {
    Local {
        /// `None`: the kubeconfig's current-context.
        #[serde(default)]
        context: Option<String>,
    },
    Node {
        id: NodeId,
    },
}

/// A container to open.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct K8sTarget {
    pub scope: K8sScope,
    pub namespace: String,
    pub pod: String,
    pub container: String,
}

/// How kubectl runs for a scope.
struct Resolved {
    host: Arc<dyn CommandHost>,
    kubectl: Kubectl,
    /// The SSH host's name; `None`: this computer.
    host_name: Option<String>,
}

impl Resolved {
    fn labels(&self) -> K8sLabels {
        K8sLabels {
            context: self.kubectl.context.clone(),
            host: self.host_name.clone(),
            ..K8sLabels::default()
        }
    }

    fn target_labels(&self, target: &K8sTarget) -> K8sLabels {
        K8sLabels {
            namespace: target.namespace.clone(),
            pod: target.pod.clone(),
            container: target.container.clone(),
            ..self.labels()
        }
    }
}

/// Whether `kubectl` (Windows: `kubectl.exe`) is a file in a folder of `path`.
fn kubectl_on_path(path: Option<OsString>) -> bool {
    let program = if cfg!(windows) {
        "kubectl.exe"
    } else {
        "kubectl"
    };
    path.is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// Whether kubectl is on this computer. Runs nothing.
pub(crate) fn detect() -> bool {
    kubectl_on_path(std::env::var_os("PATH"))
}

/// A blank context counts as the current-context.
pub(crate) fn clean_context(context: Option<&str>) -> Option<String> {
    context
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(String::from)
}

/// The kubectl settings of the Kubernetes entry `id`, and the SSH host it runs on (id
/// and name); `None`: this computer.
pub(crate) fn entry_place(
    nodes: &[Node],
    id: NodeId,
) -> ApiResult<(Kubectl, Option<(NodeId, String)>)> {
    let missing = || ApiError::new("not_found", "Kubernetes entry does not exist");
    let node = nodes.iter().find(|n| n.id == id).ok_or_else(missing)?;
    let NodeKind::K8sContext { context, sudo, .. } = &node.kind else {
        return Err(missing());
    };
    let ssh = match executing_parent(nodes, id)? {
        None => None,
        Some(parent) => {
            let parent = nodes.iter().find(|n| n.id == parent).ok_or_else(missing)?;
            if !matches!(parent.kind, NodeKind::Ssh(_)) {
                return Err(ApiError::new(
                    "unsupported",
                    "A Kubernetes entry must be placed on this computer or under an SSH host",
                ));
            }
            Some((parent.id, parent.name.clone()))
        }
    };
    let kubectl = Kubectl {
        context: clean_context(context.as_deref()),
        sudo: *sudo && ssh.is_some(),
    };
    Ok((kubectl, ssh))
}

/// The name of the SSH host `id`.
fn ssh_host_name(nodes: &[Node], id: NodeId) -> ApiResult<String> {
    nodes
        .iter()
        .find(|n| n.id == id && matches!(n.kind, NodeKind::Ssh(_)))
        .map(|n| n.name.clone())
        .ok_or_else(|| ApiError::new("not_found", "SSH host does not exist"))
}

/// Runs kubectl on this computer (`ssh: None`, never with sudo) or on the SSH host.
async fn on_host(
    state: &AppState,
    kubectl: Kubectl,
    ssh: Option<(NodeId, String)>,
) -> ApiResult<Resolved> {
    let Some((id, name)) = ssh else {
        return Ok(Resolved {
            host: Arc::new(LocalHost::default()),
            kubectl: Kubectl {
                sudo: false,
                ..kubectl
            },
            host_name: None,
        });
    };
    let lease = ssh::acquire(state, id).await?;
    Ok(Resolved {
        host: Arc::new(SshHost::new(LeaseRef(lease))),
        kubectl,
        host_name: Some(name),
    })
}

async fn resolve(state: &AppState, scope: &K8sScope) -> ApiResult<Resolved> {
    match scope {
        K8sScope::Local { context } => {
            let kubectl = Kubectl {
                context: clean_context(context.as_deref()),
                sudo: false,
            };
            on_host(state, kubectl, None).await
        }
        K8sScope::Node { id } => {
            let (kubectl, ssh) =
                state.with_vault(|vault| entry_place(&vault.load_nodes()?, *id))?;
            on_host(state, kubectl, ssh).await
        }
    }
}

pub(crate) fn check_target(target: &K8sTarget) -> ApiResult<()> {
    let names = [&target.namespace, &target.pod, &target.container];
    if names.iter().all(|n| k8s::valid_name(n)) {
        Ok(())
    } else {
        Err(ApiError::new(
            "invalid_input",
            "Invalid namespace, pod or container name",
        ))
    }
}

/// Recognises kubectl's own failures around a `kubectl exec` for the file system.
fn classifier(labels: K8sLabels) -> ExecClassifier {
    Arc::new(move |out: &Output| {
        let e = k8s::exec_failure(out)?;
        let message = k8s_error(e.clone(), &labels).message;
        Some(match e {
            K8sError::NoShell => FsError::Unsupported("no POSIX shell (sh)".into()),
            K8sError::PodNotFound | K8sError::ContainerNotRunning => FsError::Disconnected(message),
            _ => FsError::Io(message),
        })
    })
}

/// A file system error while opening a container's files, for the UI.
fn open_error(e: FsError, labels: &K8sLabels) -> ApiError {
    match e {
        FsError::Disconnected(msg) if msg.ends_with("program not found: kubectl") => {
            k8s_error(K8sError::NotFound, labels)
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

/// The identity of a file session: one per scope, container and context.
fn identity(target: &K8sTarget, kubectl: &Kubectl) -> String {
    let scope = match &target.scope {
        K8sScope::Local { .. } => "local".to_string(),
        K8sScope::Node { id } => id.to_string(),
    };
    format!(
        "k8s:{scope}:{}/{}/{}@{}",
        target.namespace,
        target.pod,
        target.container,
        kubectl.context.as_deref().unwrap_or("")
    )
}

/// The contexts in the kubeconfig on this computer (`ssh: None`) or on an SSH host
/// (for the editor).
#[tauri::command]
pub async fn k8s_contexts(
    state: State<'_, AppState>,
    ssh: Option<NodeId>,
    sudo: bool,
) -> ApiResult<Vec<Context>> {
    state.require_unlocked()?;
    let place = match ssh {
        None => None,
        Some(id) => Some((
            id,
            state.with_vault(|vault| ssh_host_name(&vault.load_nodes()?, id))?,
        )),
    };
    let r = on_host(
        &state,
        Kubectl {
            context: None,
            sudo,
        },
        place,
    )
    .await?;
    k8s::contexts(r.host.as_ref(), &r.kubectl)
        .await
        .map_err(|e| k8s_error(e, &r.labels()))
}

/// The namespaces of a context, or `listed: null` without permission to list them.
#[tauri::command]
pub async fn k8s_namespaces(state: State<'_, AppState>, scope: K8sScope) -> ApiResult<Namespaces> {
    state.require_unlocked()?;
    let r = resolve(&state, &scope).await?;
    k8s::namespaces(r.host.as_ref(), &r.kubectl)
        .await
        .map_err(|e| k8s_error(e, &r.labels()))
}

#[tauri::command]
pub async fn k8s_pods(
    state: State<'_, AppState>,
    scope: K8sScope,
    namespace: String,
) -> ApiResult<Vec<Pod>> {
    state.require_unlocked()?;
    if !k8s::valid_name(&namespace) {
        return Err(ApiError::new("invalid_input", "Invalid namespace name"));
    }
    let r = resolve(&state, &scope).await?;
    let labels = K8sLabels {
        namespace: namespace.clone(),
        ..r.labels()
    };
    k8s::pods(r.host.as_ref(), &r.kubectl, &namespace)
        .await
        .map_err(|e| k8s_error(e, &labels))
}

/// Opens a terminal (bash, else sh) in a running container.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn term_open_k8s(
    app: AppHandle,
    state: State<'_, AppState>,
    target: K8sTarget,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
    on_exit: Channel<Option<u32>>,
) -> ApiResult<SessionId> {
    state.require_unlocked()?;
    check_target(&target)?;
    let epoch = state.sessions.epoch();
    let r = resolve(&state, &target.scope).await?;
    let labels = r.target_labels(&target);
    k8s::pod_check(
        r.host.as_ref(),
        &r.kubectl,
        &target.namespace,
        &target.pod,
        &target.container,
    )
    .await
    .map_err(|e| k8s_error(e, &labels))?;
    let argv = r
        .kubectl
        .exec_shell(&target.namespace, &target.pod, &target.container);
    let pty = r
        .host
        .open_pty(&argv, cols, rows)
        .await
        .map_err(|e| ApiError::new("pty_failed", e.to_string()))?;
    run_channel(
        &app,
        &state,
        epoch,
        pty.writer,
        pty.reader,
        Box::new(r.host),
        on_data,
        on_exit,
    )
}

/// Opens the files of a running container as a file browser session.
#[tauri::command]
pub async fn fs_open_k8s(state: State<'_, AppState>, target: K8sTarget) -> ApiResult<FsOpened> {
    state.require_unlocked()?;
    check_target(&target)?;
    let epoch = state.files.epoch();
    let r = resolve(&state, &target.scope).await?;
    let labels = r.target_labels(&target);
    k8s::pod_check(
        r.host.as_ref(),
        &r.kubectl,
        &target.namespace,
        &target.pod,
        &target.container,
    )
    .await
    .map_err(|e| k8s_error(e, &labels))?;
    let identity = identity(&target, &r.kubectl);
    let prefix = r
        .kubectl
        .exec_prefix(&target.namespace, &target.pod, &target.container);
    let fs = ShellFileSystem::open(r.host, prefix, classifier(labels.clone()))
        .await
        .map_err(|e| open_error(e, &labels))?;
    register(&state, epoch, Arc::new(fs), identity, None).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_core::{AuthMethod, SshConfig};

    fn node(parent: Option<NodeId>, name: &str, kind: NodeKind) -> Node {
        Node {
            id: NodeId::new(),
            parent,
            name: name.into(),
            tags: vec![],
            kind,
        }
    }

    fn ssh_node(name: &str) -> Node {
        node(
            None,
            name,
            NodeKind::Ssh(SshConfig {
                host: name.into(),
                port: 22,
                user: "root".into(),
                auth: AuthMethod::Agent,
            }),
        )
    }

    fn k8s_kind(context: Option<&str>, sudo: bool) -> NodeKind {
        NodeKind::K8sContext {
            context: context.map(Into::into),
            namespace: None,
            sudo,
        }
    }

    fn labels(context: Option<&str>, host: Option<&str>) -> K8sLabels {
        K8sLabels {
            context: context.map(Into::into),
            host: host.map(Into::into),
            namespace: "shop".into(),
            pod: "web-7d9f".into(),
            container: "nginx".into(),
        }
    }

    fn check(e: K8sError, labels: &K8sLabels, code: &str, message: &str) {
        let err = k8s_error(e, labels);
        assert_eq!(err.code, code);
        assert_eq!(err.message, message);
    }

    fn target(namespace: &str, pod: &str, container: &str) -> K8sTarget {
        K8sTarget {
            scope: K8sScope::Local { context: None },
            namespace: namespace.into(),
            pod: pod.into(),
            container: container.into(),
        }
    }

    #[test]
    fn k8s_errors_map_to_codes_and_messages() {
        let local = labels(Some("kind-helix"), None);
        let remote = labels(Some("default"), Some("nas"));
        let current = labels(None, None);
        check(
            K8sError::NotFound,
            &local,
            "k8s_not_found",
            "kubectl isn't installed on this computer",
        );
        check(
            K8sError::NotFound,
            &remote,
            "k8s_not_found",
            "kubectl isn't installed on nas",
        );
        check(
            K8sError::SudoPassword,
            &remote,
            "k8s_sudo_password",
            "sudo asks for a password; passwordless sudo is required",
        );
        check(
            K8sError::KubeconfigUnreadable,
            &remote,
            "k8s_kubeconfig_unreadable",
            "Can't read the kubeconfig — turn on Use sudo (k3s keeps it root-only)",
        );
        check(
            K8sError::KubeconfigUnreadable,
            &local,
            "k8s_kubeconfig_unreadable",
            "Can't read the kubeconfig",
        );
        check(
            K8sError::ContextNotFound,
            &local,
            "k8s_context_not_found",
            "There is no context 'kind-helix' in the kubeconfig",
        );
        check(
            K8sError::ContextNotFound,
            &current,
            "k8s_context_not_found",
            "The kubeconfig has no current context",
        );
        check(
            K8sError::Unreachable,
            &local,
            "k8s_unreachable",
            "Can't reach the cluster for 'kind-helix'",
        );
        check(
            K8sError::Unreachable,
            &current,
            "k8s_unreachable",
            "Can't reach the cluster for the current context",
        );
        check(
            K8sError::Unauthorized,
            &local,
            "k8s_unauthorized",
            "Not logged in to 'kind-helix' (credentials expired?)",
        );
        check(
            K8sError::Unauthorized,
            &current,
            "k8s_unauthorized",
            "Not logged in to the current context (credentials expired?)",
        );
        check(
            K8sError::Forbidden("pods is forbidden".into()),
            &local,
            "k8s_forbidden",
            "No permission: pods is forbidden",
        );
        check(
            K8sError::PodNotFound,
            &local,
            "k8s_pod_not_found",
            "Pod 'web-7d9f' no longer exists in shop",
        );
        check(
            K8sError::ContainerNotRunning,
            &local,
            "k8s_container_not_running",
            "Container 'nginx' in 'web-7d9f' isn't running",
        );
        check(
            K8sError::Timeout,
            &local,
            "timeout",
            "kubectl did not answer within 30 seconds",
        );
        check(
            K8sError::NoShell,
            &local,
            "files_unsupported",
            "This container has no POSIX shell or misses tools (no POSIX shell (sh)); files can't be browsed",
        );
        check(
            K8sError::Other("error: something new".into()),
            &local,
            "k8s_failed",
            "error: something new",
        );
    }

    #[test]
    fn scope_and_target_deserialize_from_the_frontend_shape() {
        let local: K8sScope = serde_json::from_str(r#"{"type":"local","context":null}"#).unwrap();
        assert_eq!(local, K8sScope::Local { context: None });
        let bare: K8sScope = serde_json::from_str(r#"{"type":"local"}"#).unwrap();
        assert_eq!(bare, K8sScope::Local { context: None });
        let eks: K8sScope = serde_json::from_str(
            r#"{"type":"local","context":"arn:aws:eks:eu-west-1:123456789012:cluster/prod"}"#,
        )
        .unwrap();
        assert_eq!(
            eks,
            K8sScope::Local {
                context: Some("arn:aws:eks:eu-west-1:123456789012:cluster/prod".into())
            }
        );
        let id = "6f9619ff-8b86-d011-b42d-00c04fc964ff";
        let t: K8sTarget = serde_json::from_str(&format!(
            r#"{{"scope":{{"type":"node","id":"{id}"}},"namespace":"shop","pod":"web-7d9f","container":"nginx"}}"#
        ))
        .unwrap();
        match &t.scope {
            K8sScope::Node { id: got } => assert_eq!(got.to_string(), id),
            K8sScope::Local { .. } => panic!("expected a node"),
        }
        assert_eq!(
            (t.namespace.as_str(), t.pod.as_str(), t.container.as_str()),
            ("shop", "web-7d9f", "nginx")
        );
    }

    #[test]
    fn entry_place_runs_here_or_on_the_ssh_host() {
        // At the top level: this computer, never with sudo; a blank context is current.
        let here = node(None, "kind", k8s_kind(Some(" "), true));
        let (kubectl, ssh) = entry_place(std::slice::from_ref(&here), here.id).unwrap();
        assert_eq!(kubectl, Kubectl::default());
        assert!(ssh.is_none());

        // Under an SSH host, through a group.
        let host = ssh_node("nas");
        let group = node(Some(host.id), "cluster", NodeKind::Group);
        let entry = node(Some(group.id), "k3s", k8s_kind(Some("default"), true));
        let nodes = vec![host.clone(), group, entry.clone()];
        let (kubectl, ssh) = entry_place(&nodes, entry.id).unwrap();
        assert_eq!(
            kubectl,
            Kubectl {
                context: Some("default".into()),
                sudo: true
            }
        );
        assert_eq!(ssh, Some((host.id, "nas".to_string())));
        assert_eq!(ssh_host_name(&nodes, host.id).unwrap(), "nas");
        assert_eq!(
            ssh_host_name(&nodes, entry.id).unwrap_err().code,
            "not_found"
        );
    }

    #[test]
    fn entry_place_refuses_unknown_and_misplaced_entries() {
        assert_eq!(
            entry_place(&[], NodeId::new()).unwrap_err().code,
            "not_found"
        );
        let group = node(None, "g", NodeKind::Group);
        assert_eq!(
            entry_place(std::slice::from_ref(&group), group.id)
                .unwrap_err()
                .code,
            "not_found"
        );
        let host = ssh_node("nas");
        let docker = node(
            Some(host.id),
            "docker",
            NodeKind::DockerHost { sudo: false },
        );
        let entry = node(Some(docker.id), "k", k8s_kind(None, false));
        let err = entry_place(&[host, docker, entry.clone()], entry.id).unwrap_err();
        assert_eq!(err.code, "unsupported");
    }

    #[test]
    fn entry_place_never_falls_back_to_this_computer_for_a_broken_tree() {
        let place = |nodes: &[Node], id| entry_place(nodes, id).map(|(_, ssh)| ssh);
        // Its SSH host was deleted (or does not open) on this device.
        let orphan = node(Some(NodeId::new()), "k", k8s_kind(None, false));
        assert_eq!(
            place(std::slice::from_ref(&orphan), orphan.id)
                .unwrap_err()
                .code,
            "not_found"
        );
        // Two groups that a sync made each other's parent.
        let mut a = node(None, "a", NodeKind::Group);
        let b = node(Some(a.id), "b", NodeKind::Group);
        a.parent = Some(b.id);
        let looped = node(Some(b.id), "k", k8s_kind(None, false));
        assert_eq!(
            place(&[a, b, looped.clone()], looped.id).unwrap_err().code,
            "invalid"
        );
    }

    #[test]
    fn names_are_checked_before_kubectl_runs() {
        assert!(check_target(&target("shop", "web-7d9f", "nginx")).is_ok());
        for bad in [
            target("-n", "web", "nginx"),
            target("shop", "--all", "nginx"),
            target("shop", "web", "Nginx"),
            target("shop", "web", ""),
        ] {
            let err = check_target(&bad).unwrap_err();
            assert_eq!(err.code, "invalid_input");
            assert_eq!(err.message, "Invalid namespace, pod or container name");
        }
    }

    #[test]
    fn classifier_maps_kubectl_failures_and_leaves_command_errors() {
        let c = classifier(labels(Some("kind-helix"), None));
        let out = |status: i32, stderr: &str| Output {
            status: Some(status),
            stdout: vec![],
            stderr: stderr.as_bytes().to_vec(),
        };
        assert_eq!(
            c(&out(
                1,
                "error: Internal error occurred: failed to exec in container: OCI runtime exec failed: exec failed: unable to start container process: exec: \"sh\": executable file not found in $PATH"
            )),
            Some(FsError::Unsupported("no POSIX shell (sh)".into()))
        );
        assert_eq!(
            c(&out(
                1,
                "Error from server (NotFound): pods \"web-7d9f\" not found"
            )),
            Some(FsError::Disconnected(
                "Pod 'web-7d9f' no longer exists in shop".into()
            ))
        );
        assert_eq!(
            c(&out(
                1,
                "error: unable to upgrade connection: container not found (\"nginx\")"
            )),
            Some(FsError::Disconnected(
                "Container 'nginx' in 'web-7d9f' isn't running".into()
            ))
        );
        assert_eq!(
            c(&out(
                1,
                "error: You must be logged in to the server (Unauthorized)"
            )),
            Some(FsError::Io(
                "Not logged in to 'kind-helix' (credentials expired?)".into()
            ))
        );
        assert_eq!(
            c(&out(
                1,
                "cat: can't open '/x': Permission denied\ncommand terminated with exit code 1"
            )),
            None
        );
    }

    #[test]
    fn open_errors_for_the_ui() {
        let l = labels(Some("kind-helix"), None);
        let e = open_error(FsError::Unsupported("missing tools: stat".into()), &l);
        assert_eq!(e.code, "files_unsupported");
        assert_eq!(
            e.message,
            "This container has no POSIX shell or misses tools (missing tools: stat); files can't be browsed"
        );
        let missing = open_error(
            FsError::Disconnected("the container: program not found: kubectl".into()),
            &l,
        );
        assert_eq!(missing.code, "k8s_not_found");
        assert_eq!(
            open_error(FsError::NotFound("/x".into()), &l).code,
            "not_found"
        );
    }

    #[test]
    fn identity_names_scope_container_and_context() {
        let local = target("shop", "web-7d9f", "nginx");
        assert_eq!(
            identity(
                &local,
                &Kubectl {
                    context: Some("kind-helix".into()),
                    sudo: false
                }
            ),
            "k8s:local:shop/web-7d9f/nginx@kind-helix"
        );
        let id = NodeId::new();
        let saved = K8sTarget {
            scope: K8sScope::Node { id },
            ..local
        };
        assert_eq!(
            identity(&saved, &Kubectl::default()),
            format!("k8s:{id}:shop/web-7d9f/nginx@")
        );
    }

    #[test]
    fn kubectl_is_found_as_a_file_on_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        let name = if cfg!(windows) {
            "kubectl.exe"
        } else {
            "kubectl"
        };
        std::fs::write(dir.path().join(name), b"").unwrap();
        let path = std::env::join_paths([empty.path(), dir.path()]).unwrap();
        assert!(kubectl_on_path(Some(path)));
        let only_empty = std::env::join_paths([empty.path()]).unwrap();
        assert!(!kubectl_on_path(Some(only_empty)));
        assert!(!kubectl_on_path(None));
        // A folder with the name is not the program.
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join(name)).unwrap();
        let with_folder = std::env::join_paths([folder.path()]).unwrap();
        assert!(!kubectl_on_path(Some(with_folder)));
    }
}
