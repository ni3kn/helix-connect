//! Kubernetes through the kubectl CLI: argv building, parsing of `kubectl … -o json`
//! (contexts, namespaces, pods), status rules and error classification. Runs on any
//! `CommandHost`, so the same code works on this computer and over SSH.

use std::collections::HashMap;

use helix_shell::{Command, CommandHost, Output, ShellError};
use serde::{Deserialize, Serialize};

use crate::docker::BASH_OR_SH;

pub const KUBECTL: &str = "kubectl";

/// List calls give up on an unresponsive API server after this. Discovery tries five
/// times, so an unreachable cluster fails after about 25 s: before the 30 s timeout of
/// the command itself.
pub const REQUEST_TIMEOUT: &str = "--request-timeout=5s";

pub const DEFAULT_CONTAINER_ANNOTATION: &str = "kubectl.kubernetes.io/default-container";

/// kubectl's last stderr line after the command in the container failed: never an
/// error of kubectl itself.
const EXIT_LINE: &str = "command terminated with exit code ";

/// Phrases of kubectl when a container can't be entered (not running, gone, unknown).
const CONTAINER_GONE: [&str; 5] = [
    "container not found",
    "is not valid for pod",
    "cannot exec into a container in a completed pod",
    "is not running",
    "does not have a host assigned",
];

/// How kubectl runs: `[sudo -n] kubectl [--context=C] <args…>`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Kubectl {
    /// `None`: the kubeconfig's current-context.
    pub context: Option<String>,
    /// Run as `sudo -n kubectl` (only under an SSH host).
    pub sudo: bool,
}

impl Kubectl {
    /// `[sudo -n] kubectl [--context=C] <args…>`. The context is one argument, so a
    /// name starting with `-` is never read as an option.
    pub fn argv(&self, args: &[&str]) -> Vec<String> {
        let mut argv: Vec<String> = Vec::new();
        if self.sudo {
            argv.push("sudo".into());
            argv.push("-n".into());
        }
        argv.push(KUBECTL.into());
        if let Some(context) = &self.context {
            argv.push(format!("--context={context}"));
        }
        argv.extend(args.iter().map(|a| a.to_string()));
        argv
    }

    /// A terminal in `container`: bash when the image has it, else sh.
    pub fn exec_shell(&self, namespace: &str, pod: &str, container: &str) -> Vec<String> {
        self.argv(&[
            "-n", namespace, "exec", "-it", pod, "-c", container, "--", "sh", "-c", BASH_OR_SH,
        ])
    }

    /// The exec prefix for `ShellFileSystem`: stdin open, no tty, the image's user.
    pub fn exec_prefix(&self, namespace: &str, pod: &str, container: &str) -> Vec<String> {
        self.argv(&["-n", namespace, "exec", "-i", pod, "-c", container, "--"])
    }
}

/// A context in the kubeconfig.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Context {
    pub name: String,
    /// The context's namespace; `None`: kubectl uses "default".
    pub namespace: Option<String>,
    /// The kubeconfig's current-context.
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Namespaces {
    /// `None`: no permission to list namespaces (Forbidden).
    pub listed: Option<Vec<String>>,
    /// The context's namespace from the kubeconfig, or "default".
    pub context_namespace: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pod {
    pub name: String,
    /// A simplified STATUS column of kubectl (see `pod_status`).
    pub status: String,
    /// Ready containers, and all containers of `spec.containers`.
    pub ready: (u32, u32),
    /// `spec.containers` (no init containers), the default container first.
    pub containers: Vec<PodContainer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PodContainer {
    pub name: String,
    pub running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum K8sError {
    #[error("kubectl isn't installed")]
    NotFound,
    #[error("sudo asks for a password")]
    SudoPassword,
    #[error("can't read the kubeconfig")]
    KubeconfigUnreadable,
    #[error("no such context in the kubeconfig")]
    ContextNotFound,
    #[error("can't reach the cluster")]
    Unreachable,
    #[error("not logged in to the cluster")]
    Unauthorized,
    #[error("no permission: {0}")]
    Forbidden(String),
    #[error("the pod no longer exists")]
    PodNotFound,
    #[error("the container isn't running")]
    ContainerNotRunning,
    #[error("kubectl did not answer within 30 seconds")]
    Timeout,
    /// `kubectl exec` found no `sh` in the container (distroless, pause).
    #[error("no POSIX shell (sh)")]
    NoShell,
    #[error("{0}")]
    Other(String),
}

/// A namespace, pod or container name as Kubernetes allows them (lowercase DNS names).
/// Also keeps a name from being read as an option.
pub fn valid_name(name: &str) -> bool {
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    name.len() <= 253
        && name.chars().next().is_some_and(alnum)
        && name.chars().next_back().is_some_and(alnum)
        && name.chars().all(|c| alnum(c) || matches!(c, '-' | '.'))
}

pub fn contexts_argv(k: &Kubectl) -> Vec<String> {
    k.argv(&["config", "view", "-o", "json"])
}

pub fn minify_argv(k: &Kubectl) -> Vec<String> {
    k.argv(&["config", "view", "--minify", "-o", "json"])
}

pub fn namespaces_argv(k: &Kubectl) -> Vec<String> {
    k.argv(&["get", "ns", "-o", "json", REQUEST_TIMEOUT])
}

pub fn pods_argv(k: &Kubectl, namespace: &str) -> Vec<String> {
    k.argv(&[
        "get",
        "pods",
        "-n",
        namespace,
        "-o",
        "json",
        REQUEST_TIMEOUT,
    ])
}

pub fn pod_argv(k: &Kubectl, namespace: &str, pod: &str) -> Vec<String> {
    k.argv(&[
        "get",
        "pod",
        pod,
        "-n",
        namespace,
        "-o",
        "json",
        REQUEST_TIMEOUT,
    ])
}

#[derive(Deserialize)]
struct ConfigView {
    #[serde(default)]
    contexts: Option<Vec<NamedContext>>,
    #[serde(rename = "current-context", default)]
    current_context: Option<String>,
}

#[derive(Deserialize)]
struct NamedContext {
    name: String,
    #[serde(default)]
    context: Option<ContextBody>,
}

#[derive(Deserialize)]
struct ContextBody {
    #[serde(default)]
    namespace: Option<String>,
}

#[derive(Deserialize)]
struct NamespaceList {
    #[serde(default)]
    items: Option<Vec<NamedObject>>,
}

#[derive(Deserialize)]
struct NamedObject {
    metadata: ObjectName,
}

#[derive(Deserialize)]
struct ObjectName {
    name: String,
}

#[derive(Deserialize)]
struct PodList {
    #[serde(default)]
    items: Option<Vec<PodJson>>,
}

#[derive(Deserialize)]
struct PodJson {
    metadata: PodMeta,
    #[serde(default)]
    spec: Option<PodSpec>,
    #[serde(default)]
    status: Option<PodStatus>,
}

#[derive(Deserialize)]
struct PodMeta {
    name: String,
    #[serde(rename = "deletionTimestamp", default)]
    deletion_timestamp: Option<String>,
    #[serde(default)]
    annotations: Option<HashMap<String, String>>,
}

#[derive(Deserialize)]
struct PodSpec {
    #[serde(default)]
    containers: Option<Vec<SpecContainer>>,
}

#[derive(Deserialize)]
struct SpecContainer {
    name: String,
}

#[derive(Deserialize)]
struct PodStatus {
    #[serde(default)]
    phase: Option<String>,
    #[serde(rename = "containerStatuses", default)]
    container_statuses: Option<Vec<ContainerStatus>>,
}

#[derive(Deserialize)]
struct ContainerStatus {
    name: String,
    #[serde(default)]
    ready: bool,
    #[serde(default)]
    state: Option<ContainerState>,
}

#[derive(Deserialize)]
struct ContainerState {
    #[serde(default)]
    running: Option<serde_json::Value>,
    #[serde(default)]
    waiting: Option<StateReason>,
    #[serde(default)]
    terminated: Option<StateReason>,
}

#[derive(Deserialize)]
struct StateReason {
    #[serde(default)]
    reason: Option<String>,
}

fn unreadable(e: serde_json::Error) -> K8sError {
    K8sError::Other(format!("unreadable kubectl output: {e}"))
}

/// kubectl writes "" for an unset current-context or namespace.
fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.is_empty())
}

/// The contexts in `kubectl config view -o json`, sorted by name.
pub fn parse_contexts(stdout: &[u8]) -> Result<Vec<Context>, K8sError> {
    let view: ConfigView = serde_json::from_slice(stdout).map_err(unreadable)?;
    let current = non_empty(view.current_context);
    let mut out: Vec<Context> = view
        .contexts
        .unwrap_or_default()
        .into_iter()
        .map(|c| Context {
            current: current.as_deref() == Some(c.name.as_str()),
            namespace: non_empty(c.context.and_then(|b| b.namespace)),
            name: c.name,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// The namespace of the one context in `kubectl config view --minify -o json`, or
/// "default". `ContextNotFound` when the output holds no context.
pub fn parse_context_namespace(stdout: &[u8]) -> Result<String, K8sError> {
    let view: ConfigView = serde_json::from_slice(stdout).map_err(unreadable)?;
    let context = view
        .contexts
        .unwrap_or_default()
        .into_iter()
        .next()
        .ok_or(K8sError::ContextNotFound)?;
    Ok(non_empty(context.context.and_then(|b| b.namespace)).unwrap_or_else(|| "default".into()))
}

/// The names in `kubectl get ns -o json`, sorted.
pub fn parse_namespaces(stdout: &[u8]) -> Result<Vec<String>, K8sError> {
    let list: NamespaceList = serde_json::from_slice(stdout).map_err(unreadable)?;
    let mut names: Vec<String> = list
        .items
        .unwrap_or_default()
        .into_iter()
        .map(|n| n.metadata.name)
        .collect();
    names.sort();
    Ok(names)
}

/// The pods in `kubectl get pods -o json`, sorted by name.
pub fn parse_pods(stdout: &[u8]) -> Result<Vec<Pod>, K8sError> {
    let list: PodList = serde_json::from_slice(stdout).map_err(unreadable)?;
    let mut pods: Vec<Pod> = list
        .items
        .unwrap_or_default()
        .into_iter()
        .map(pod_from)
        .collect();
    pods.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(pods)
}

/// The pod in `kubectl get pod NAME -o json`.
pub fn parse_pod(stdout: &[u8]) -> Result<Pod, K8sError> {
    serde_json::from_slice::<PodJson>(stdout)
        .map(pod_from)
        .map_err(unreadable)
}

fn status_of<'a>(statuses: &'a [ContainerStatus], name: &str) -> Option<&'a ContainerStatus> {
    statuses.iter().find(|s| s.name == name)
}

/// A container runs when `state.running` exists; without a status it does not.
fn is_running(status: &ContainerStatus) -> bool {
    status
        .state
        .as_ref()
        .is_some_and(|state| state.running.is_some())
}

fn pod_from(json: PodJson) -> Pod {
    let PodJson {
        metadata,
        spec,
        status,
    } = json;
    let (phase, statuses) = match status {
        Some(s) => (s.phase, s.container_statuses.unwrap_or_default()),
        None => (None, Vec::new()),
    };
    let names: Vec<String> = spec
        .and_then(|s| s.containers)
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.name)
        .collect();
    let mut containers: Vec<PodContainer> = names
        .iter()
        .map(|name| PodContainer {
            name: name.clone(),
            running: status_of(&statuses, name).is_some_and(is_running),
        })
        .collect();
    let default = metadata
        .annotations
        .as_ref()
        .and_then(|a| a.get(DEFAULT_CONTAINER_ANNOTATION));
    if let Some(i) = default.and_then(|d| containers.iter().position(|c| &c.name == d)) {
        let first = containers.remove(i);
        containers.insert(0, first);
    }
    let ready = names
        .iter()
        .filter(|name| status_of(&statuses, name).is_some_and(|s| s.ready))
        .count() as u32;
    Pod {
        status: pod_status(
            metadata.deletion_timestamp.is_some(),
            phase.as_deref(),
            &statuses,
        ),
        name: metadata.name,
        ready: (ready, names.len() as u32),
        containers,
    }
}

/// kubectl's STATUS column, simplified; the first rule that applies wins.
fn pod_status(deleting: bool, phase: Option<&str>, statuses: &[ContainerStatus]) -> String {
    if deleting {
        return "Terminating".into();
    }
    let reason = |pick: fn(&ContainerState) -> Option<&StateReason>| {
        statuses.iter().find_map(|s| {
            pick(s.state.as_ref()?)?
                .reason
                .clone()
                .filter(|r| !r.is_empty())
        })
    };
    if let Some(waiting) = reason(|st| st.waiting.as_ref()) {
        return waiting;
    }
    // A finished sidecar next to a running container does not make the pod "Completed".
    if !statuses.iter().any(is_running)
        && let Some(terminated) = reason(|st| st.terminated.as_ref())
    {
        return terminated;
    }
    phase.unwrap_or("Unknown").to_string()
}

/// Trimmed, non-empty lines, without kubectl's "command terminated with exit code N"
/// (that only reports the command in the container).
fn lines(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with(EXIT_LINE))
        .collect()
}

/// A klog line (`E1207 22:18:11.358422   37440 memcache.go:265] …`): kubectl's log
/// noise before its real message.
fn is_klog(line: &str) -> bool {
    let b = line.as_bytes();
    b.len() > 5
        && matches!(b[0], b'I' | b'W' | b'E' | b'F')
        && b[1..5].iter().all(u8::is_ascii_digit)
        && b[5] == b' '
}

/// kubectl's own error on this (trimmed) stderr line, if it is one. A line only counts
/// when it starts with kubectl's (or sudo's, or the shell's) wording, so output of a
/// program in the container never does.
fn kubectl_line(line: &str) -> Option<K8sError> {
    if let Some(rest) = line.strip_prefix("Error from server (Forbidden): ") {
        return Some(K8sError::Forbidden(rest.chars().take(200).collect()));
    }
    if line.starts_with("Error from server (NotFound): pods \"") {
        return Some(K8sError::PodNotFound);
    }
    if line.starts_with("sudo: a password is required")
        || line.starts_with("sudo: a terminal is required")
    {
        return Some(K8sError::SudoPassword);
    }
    if line.ends_with("kubectl: command not found")
        || line.ends_with("kubectl: not found")
        || line.starts_with("env: can't execute 'kubectl'")
    {
        return Some(K8sError::NotFound);
    }
    if line.starts_with("error: error loading config file")
        && line.to_lowercase().contains("permission denied")
    {
        return Some(K8sError::KubeconfigUnreadable);
    }
    let config = line
        .strip_prefix("Error in configuration:")
        .map(str::trim_start)
        .unwrap_or(line);
    let config = config.strip_prefix("* ").unwrap_or(config);
    if config.starts_with("context was not found for specified context")
        || line.starts_with("error: cannot locate context")
        || line.starts_with("error: current-context must exist")
        || line.starts_with("error: no context exists with the name")
        || (line.starts_with("error: context \"") && line.ends_with("does not exist"))
    {
        return Some(K8sError::ContextNotFound);
    }
    if line.starts_with("Unable to connect to the server")
        || (line.starts_with("The connection to the server ") && line.contains("was refused"))
    {
        return Some(K8sError::Unreachable);
    }
    if line.starts_with("error: You must be logged in to the server") {
        return Some(K8sError::Unauthorized);
    }
    if (line.starts_with("error: ") || line.starts_with("Error from server"))
        && CONTAINER_GONE.iter().any(|p| line.contains(p))
    {
        return Some(K8sError::ContainerNotRunning);
    }
    None
}

/// The error behind a failed kubectl call, from its stderr (line by line).
pub fn classify(stderr: &str) -> K8sError {
    let lines = lines(stderr);
    if let Some(e) = lines.iter().copied().find_map(kubectl_line) {
        return e;
    }
    let first = lines
        .iter()
        .copied()
        .find(|l| !is_klog(l))
        .or(lines.first().copied());
    K8sError::Other(
        first
            .map(|l| l.chars().take(200).collect())
            .unwrap_or_else(|| "kubectl failed without a message".to_string()),
    )
}

/// kubectl's own failure around a `kubectl exec` (no shell, pod or container gone,
/// …), or `None` when the command in the container failed by itself.
pub fn exec_failure(out: &Output) -> Option<K8sError> {
    if matches!(out.status, None | Some(0)) {
        return None;
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    // containerd reports a missing program on stderr with exit 1 (measured); other
    // runtimes may put it on the container's stdout and exit 126.
    let stdout = if out.status == Some(126) {
        String::from_utf8_lossy(&out.stdout)
    } else {
        Default::default()
    };
    let no_shell = lines(&stderr).into_iter().chain(lines(&stdout)).any(|l| {
        l.contains("OCI runtime exec failed") && l.contains("executable file not found in $PATH")
    });
    if no_shell {
        return Some(K8sError::NoShell);
    }
    lines(&stderr).into_iter().find_map(kubectl_line)
}

/// Runs kubectl; a failure becomes its `K8sError`.
async fn run(host: &dyn CommandHost, argv: Vec<String>) -> Result<Output, K8sError> {
    match host.exec(&Command::new(argv)).await {
        Ok(out) if out.success() => Ok(out),
        // A remote shell (or `env`) that can't find kubectl.
        Ok(out) if out.status == Some(127) => Err(K8sError::NotFound),
        Ok(out) => Err(classify(&String::from_utf8_lossy(&out.stderr))),
        Err(ShellError::NotFound(_)) => Err(K8sError::NotFound),
        Err(ShellError::Timeout(_)) => Err(K8sError::Timeout),
        Err(e) => Err(K8sError::Other(e.to_string())),
    }
}

/// The contexts in the kubeconfig where kubectl runs.
pub async fn contexts(host: &dyn CommandHost, k: &Kubectl) -> Result<Vec<Context>, K8sError> {
    parse_contexts(&run(host, contexts_argv(k)).await?.stdout)
}

/// The context's namespace (which also checks that the context exists) and the
/// namespaces, or `listed: None` when listing them is forbidden.
pub async fn namespaces(host: &dyn CommandHost, k: &Kubectl) -> Result<Namespaces, K8sError> {
    let context_namespace = parse_context_namespace(&run(host, minify_argv(k)).await?.stdout)?;
    let listed = match run(host, namespaces_argv(k)).await {
        Ok(out) => Some(parse_namespaces(&out.stdout)?),
        Err(K8sError::Forbidden(_)) => None,
        Err(e) => return Err(e),
    };
    Ok(Namespaces {
        listed,
        context_namespace,
    })
}

pub async fn pods(
    host: &dyn CommandHost,
    k: &Kubectl,
    namespace: &str,
) -> Result<Vec<Pod>, K8sError> {
    parse_pods(&run(host, pods_argv(k, namespace)).await?.stdout)
}

/// Before a terminal or files open: the pod exists, and `container` is in
/// `spec.containers` and runs.
pub async fn pod_check(
    host: &dyn CommandHost,
    k: &Kubectl,
    namespace: &str,
    pod: &str,
    container: &str,
) -> Result<(), K8sError> {
    let pod = parse_pod(&run(host, pod_argv(k, namespace, pod)).await?.stdout)?;
    if pod
        .containers
        .iter()
        .any(|c| c.name == container && c.running)
    {
        Ok(())
    } else {
        Err(K8sError::ContainerNotRunning)
    }
}

#[cfg(test)]
mod tests;
