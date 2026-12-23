//! Snippets in the vault, and running one on many targets (spec §5). Only glue: the
//! templates, the launching per dialect and the runner live in `helix_scripts`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use helix_core::{
    Node, NodeId, NodeKind, ScriptDialect, Snippet, SnippetId, executing_parent, normalize_snippet,
    validate_snippet,
};
use helix_env::docker;
use helix_env::k8s::{self, K8sError, Kubectl};
use helix_env::wsl::{self, WslError};
use helix_scripts::launch::{
    LaunchError, LaunchSpec, LocalShells, Place, TargetKind, compatible, launch_spec,
};
use helix_scripts::runner::{Launch, Launched, RunHandle, RunOptions, TargetEvent, start};
use helix_scripts::template;
use helix_shell::{CommandHost, LocalHost, Output, ShellError};
use helix_ssh::{ClientRef, SshClient, SshHost};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};
use tokio::sync::Notify;

use crate::commands::docker::{HostRef, docker_host_place};
use crate::commands::k8s::{K8sScope, K8sTarget, check_target, clean_context, entry_place};
use crate::error::{ApiError, ApiResult, K8sLabels, docker_error, k8s_error, wsl_error};
use crate::ssh::{self, SshLease};
use crate::state::{AppState, lock};

/// A script run in a runner tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunId(pub u64);

/// One target as the run dialog sends it.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunTarget {
    /// A saved local shell, SSH host, WSL or Docker container entry.
    Node { id: NodeId },
    /// A live container row. For a Docker entry its own `sudo` setting counts.
    Container {
        host: HostRef,
        name: String,
        #[serde(default)]
        sudo: bool,
    },
    /// A live pod row, in its default container.
    Pod {
        scope: K8sScope,
        namespace: String,
        pod: String,
        container: String,
    },
}

/// Where a target's process runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPlan {
    Local,
    /// Through the pooled connection to this SSH host.
    Ssh {
        id: NodeId,
    },
}

/// Whose failures a `docker`, `kubectl` or `wsl.exe` prefix can add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Plain,
    Docker {
        sudo: bool,
        local: bool,
    },
    K8s(K8sLabels),
    Wsl {
        distro: String,
        user: Option<String>,
    },
}

/// A target resolved from the vault: where it runs, its exec prefix, and how to name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub host: HostPlan,
    pub prefix: Vec<String>,
    pub kind: TargetKind,
    /// The entry, container or pod in messages.
    pub label: String,
    pub failure: Failure,
}

/// Where the target runs, read from the saved entries (no connection is made yet).
pub fn plan_target(nodes: &[Node], target: &RunTarget) -> ApiResult<Plan> {
    match target {
        RunTarget::Node { id } => plan_node(nodes, *id),
        RunTarget::Container { host, name, sudo } => {
            let (host, sudo) = match host {
                HostRef::Local => (HostPlan::Local, *sudo),
                HostRef::Node { id } => {
                    let (sudo, ssh) = docker_host_place(nodes, *id)?;
                    (HostPlan::Ssh { id: ssh }, sudo)
                }
            };
            container_plan(host, name, sudo, name)
        }
        RunTarget::Pod {
            scope,
            namespace,
            pod,
            container,
        } => {
            check_target(&K8sTarget {
                scope: scope.clone(),
                namespace: namespace.clone(),
                pod: pod.clone(),
                container: container.clone(),
            })?;
            let (kubectl, host, host_name) = match scope {
                K8sScope::Local { context } => (
                    Kubectl {
                        context: clean_context(context.as_deref()),
                        sudo: false,
                    },
                    HostPlan::Local,
                    None,
                ),
                K8sScope::Node { id } => match entry_place(nodes, *id)? {
                    (kubectl, Some((ssh, name))) => {
                        (kubectl, HostPlan::Ssh { id: ssh }, Some(name))
                    }
                    (kubectl, None) => (kubectl, HostPlan::Local, None),
                },
            };
            Ok(Plan {
                host,
                prefix: kubectl.exec_prefix(namespace, pod, container),
                kind: TargetKind::Pod,
                label: pod.clone(),
                failure: Failure::K8s(K8sLabels {
                    context: kubectl.context.clone(),
                    host: host_name,
                    namespace: namespace.clone(),
                    pod: pod.clone(),
                    container: container.clone(),
                }),
            })
        }
    }
}

fn plan_node(nodes: &[Node], id: NodeId) -> ApiResult<Plan> {
    let node = nodes
        .iter()
        .find(|n| n.id == id)
        .ok_or_else(|| ApiError::new("not_found", "The entry no longer exists"))?;
    let plain = |host, kind| Plan {
        host,
        prefix: vec![],
        kind,
        label: node.name.clone(),
        failure: Failure::Plain,
    };
    match &node.kind {
        NodeKind::LocalShell { .. } => Ok(plain(HostPlan::Local, TargetKind::Local)),
        NodeKind::Ssh(_) => Ok(plain(HostPlan::Ssh { id }, TargetKind::Ssh)),
        NodeKind::Wsl { distro, user, .. } => {
            let user = user.as_deref().map(str::trim).filter(|u| !u.is_empty());
            if !wsl::valid_distro_name(distro) || user.is_some_and(|u| !wsl::valid_user_name(u)) {
                return Err(ApiError::new(
                    "invalid_input",
                    "Invalid distribution or user name",
                ));
            }
            Ok(Plan {
                prefix: wsl::exec_prefix(distro, user),
                failure: Failure::Wsl {
                    distro: distro.clone(),
                    user: user.map(String::from),
                },
                ..plain(HostPlan::Local, TargetKind::Wsl)
            })
        }
        NodeKind::DockerContainer { id: name } => {
            let (host, sudo) = match executing_parent(nodes, id)? {
                None => (HostPlan::Local, false),
                Some(parent) => {
                    let (sudo, ssh) = docker_host_place(nodes, parent)?;
                    (HostPlan::Ssh { id: ssh }, sudo)
                }
            };
            container_plan(host, name, sudo, &node.name)
        }
        _ => Err(ApiError::new(
            "script_unsupported",
            format!("{} can't run scripts", node.name),
        )),
    }
}

fn container_plan(host: HostPlan, name: &str, sudo: bool, label: &str) -> ApiResult<Plan> {
    if !docker::valid_container_name(name) {
        return Err(ApiError::new("invalid_input", "Invalid container name"));
    }
    Ok(Plan {
        host,
        prefix: docker::exec_prefix(name, sudo),
        kind: TargetKind::Container,
        label: label.to_string(),
        failure: Failure::Docker {
            sudo,
            local: host == HostPlan::Local,
        },
    })
}

fn dialect_name(dialect: ScriptDialect) -> &'static str {
    match dialect {
        ScriptDialect::Sh => "sh",
        ScriptDialect::Pwsh => "PowerShell",
        ScriptDialect::Cmd => "cmd",
    }
}

/// The whole argv (prefix first) and the rest of the launch: stdin, temp file. The
/// body only ever goes to stdin or the temp file.
pub fn launch_argv(
    plan: &Plan,
    dialect: ScriptDialect,
    body: &str,
    local: &LocalShells,
) -> ApiResult<(Vec<String>, LaunchSpec)> {
    let unsupported = || {
        ApiError::new(
            "script_unsupported",
            format!("{} doesn't run on {}", dialect_name(dialect), plan.label),
        )
    };
    compatible(plan.kind, dialect, local.platform).map_err(|_| unsupported())?;
    // Only a local shell entry uses this computer's shells; WSL and containers here
    // run behind a prefix, like a remote host.
    let place = if plan.kind == TargetKind::Local {
        Place::Local(local.clone())
    } else {
        Place::Remote
    };
    let spec = launch_spec(dialect, body, &place).map_err(|e| match e {
        LaunchError::Unsupported(_) => unsupported(),
        LaunchError::TempFile(e) => ApiError::new(
            "script_start_failed",
            format!("Couldn't start the script on {}: {e}", plan.label),
        ),
    })?;
    let argv = plan
        .prefix
        .iter()
        .cloned()
        .chain(spec.argv.clone())
        .collect();
    Ok((argv, spec))
}

fn interpreter_missing(plan: &Plan, dialect: ScriptDialect) -> ApiError {
    let message = match (dialect, plan.kind) {
        (ScriptDialect::Pwsh, _) => format!("pwsh is not installed on {}", plan.label),
        (ScriptDialect::Sh, TargetKind::Container | TargetKind::Pod | TargetKind::Wsl) => {
            format!("sh is not available in {}", plan.label)
        }
        (ScriptDialect::Sh, _) => format!("sh is not available on {}", plan.label),
        (ScriptDialect::Cmd, _) => format!("cmd is not available on {}", plan.label),
    };
    ApiError::new("script_interpreter_missing", message)
}

/// Why the interpreter never started (no start marker; F7): Docker's or kubectl's own
/// failure first, then a missing interpreter (exit 127 or 9009, "not found", "not
/// recognized"), else the first line of what came.
pub fn not_started_error(plan: &Plan, dialect: ScriptDialect, out: &Output) -> ApiError {
    match &plan.failure {
        Failure::Docker { sudo, local } => {
            if let Some(e) = docker::exec_failure(out, *sudo) {
                return docker_error(e, *local);
            }
        }
        Failure::K8s(labels) => match k8s::exec_failure(out) {
            Some(K8sError::NoShell) => return interpreter_missing(plan, dialect),
            Some(e) => return k8s_error(e, labels),
            None => {}
        },
        Failure::Wsl { distro, user } => {
            if let Some(e) = wsl::exec_failure(out) {
                return wsl_error(e, distro, user.as_deref());
            }
        }
        Failure::Plain => {}
    }
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    let lower = text.to_lowercase();
    if matches!(out.status, Some(127 | 9009))
        || lower.contains("not found")
        || lower.contains("not recognized")
    {
        return interpreter_missing(plan, dialect);
    }
    let reason = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(200).collect())
        .unwrap_or_else(|| match out.status {
            Some(code) => format!("it ended with exit code {code}"),
            None => "it ended without output".to_string(),
        });
    ApiError::new(
        "script_start_failed",
        format!("Couldn't start the script on {}: {reason}", plan.label),
    )
}

/// The process could not be started at all.
pub fn spawn_error(plan: &Plan, dialect: ScriptDialect, e: ShellError) -> ApiError {
    match (e, &plan.failure) {
        (ShellError::NotFound(_), Failure::Docker { local, .. }) => {
            docker_error(docker::DockerError::NotFound, *local)
        }
        (ShellError::NotFound(_), Failure::K8s(labels)) => k8s_error(K8sError::NotFound, labels),
        (ShellError::NotFound(_), Failure::Wsl { distro, user }) => {
            wsl_error(WslError::NotInstalled, distro, user.as_deref())
        }
        (ShellError::NotFound(_), Failure::Plain) => interpreter_missing(plan, dialect),
        (e, _) => ApiError::new(
            "script_start_failed",
            format!("Couldn't start the script on {}: {e}", plan.label),
        ),
    }
}

/// The process was lost while it ran (the connection dropped).
pub fn lost_error(plan: &Plan, e: ShellError) -> ApiError {
    ApiError::new("io", format!("Lost the script on {}: {e}", plan.label))
}

/// A snippet as it is stored: tidied and valid.
pub fn prepare_snippet(snippet: Snippet) -> ApiResult<Snippet> {
    let snippet = normalize_snippet(snippet);
    validate_snippet(&snippet).map_err(|e| ApiError::new("snippet_invalid", e.to_string()))?;
    Ok(snippet)
}

pub fn render_snippet(body: &str, values: &HashMap<String, String>) -> ApiResult<String> {
    template::render(body, values).map_err(|e| ApiError::new("script_missing_value", e.to_string()))
}

/// Counts SSH processes until they have let go of their connection: after a cancel,
/// `SshHost` still sends `signal TERM` (F4); exit waits for that.
#[derive(Default)]
pub struct Tracker {
    live: AtomicUsize,
    idle: Notify,
}

pub struct Tracked(Arc<Tracker>);

impl Tracker {
    pub fn track(self: &Arc<Self>) -> Tracked {
        self.live.fetch_add(1, Ordering::SeqCst);
        Tracked(self.clone())
    }

    /// Resolves once nothing is tracked.
    pub async fn idle(&self) {
        loop {
            let notified = self.idle.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.live.load(Ordering::SeqCst) == 0 {
                return;
            }
            notified.await;
        }
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        if self.0.live.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.idle.notify_waiters();
        }
    }
}

/// The pool lease of a running SSH target. `SshHost` keeps it in its reader task, so the
/// connection stays while the process runs, and `Tracked` drops once it is done.
struct RunLease {
    lease: SshLease,
    _tracked: Tracked,
}

impl ClientRef for RunLease {
    fn client(&self) -> &SshClient {
        &self.lease.client
    }
}

/// One target of a run in the app.
pub struct AppLaunch {
    app: AppHandle,
    plan: ApiResult<Plan>,
    dialect: ScriptDialect,
    /// The rendered script, kept for this target's retries.
    script: Arc<RunScript>,
    target: usize,
    local: Arc<LocalShells>,
    ssh_live: Arc<Tracker>,
}

impl AppLaunch {
    fn plan(&self) -> &Plan {
        self.plan
            .as_ref()
            .expect("a failed plan never gets past launch")
    }
}

impl Launch for AppLaunch {
    type Error = ApiError;

    async fn launch(&self) -> Result<Launched, ApiError> {
        let plan = self.plan.as_ref().map_err(Clone::clone)?;
        let body = self.script.body(self.target).ok_or_else(script_forgotten)?;
        let (argv, spec) = launch_argv(plan, self.dialect, &body, &self.local)?;
        let process = match plan.host {
            HostPlan::Local if spec.raw_args => LocalHost::default().spawn_raw(&argv).await,
            HostPlan::Local => LocalHost::default().spawn(&argv).await,
            HostPlan::Ssh { id } => {
                // Quietly: a queued target starting is not user activity. Locked, this
                // fails with vault_locked instead of waiting for the unlock.
                let state = self.app.state::<AppState>();
                let lease = ssh::acquire_quietly(&state, id).await?;
                let host = SshHost::new(RunLease {
                    lease,
                    _tracked: self.ssh_live.track(),
                });
                host.spawn(&argv).await
            }
        }
        .map_err(|e| spawn_error(plan, self.dialect, e))?;
        Ok(Launched {
            process,
            stdin: spec.stdin,
            guard: spec.temp_file,
            marker: spec.marker,
        })
    }

    fn not_started(&self, output: Output) -> ApiError {
        not_started_error(self.plan(), self.dialect, &output)
    }

    fn lost(&self, error: ShellError) -> ApiError {
        lost_error(self.plan(), error)
    }
}

/// A run event for the frontend: `{ target, event: { type, ... } }`, output in base64.
#[derive(Debug, Clone, Serialize)]
pub struct RunEventMessage {
    target: usize,
    event: EventBody,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum EventBody {
    Queued,
    Running,
    Output { data: String },
    Exited { code: Option<u32>, duration_ms: u64 },
    Failed { error: ApiError, duration_ms: u64 },
    Cancelled { duration_ms: Option<u64> },
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl RunEventMessage {
    pub fn new(target: usize, event: TargetEvent<ApiError>) -> Self {
        let event = match event {
            TargetEvent::Queued => EventBody::Queued,
            TargetEvent::Running => EventBody::Running,
            TargetEvent::Output(bytes) => EventBody::Output {
                data: B64.encode(bytes),
            },
            TargetEvent::Exited { code, duration } => EventBody::Exited {
                code,
                duration_ms: millis(duration),
            },
            TargetEvent::Failed { error, duration } => EventBody::Failed {
                error,
                duration_ms: millis(duration),
            },
            TargetEvent::Cancelled { duration } => EventBody::Cancelled {
                duration_ms: duration.map(millis),
            },
        };
        Self { target, event }
    }
}

/// Why a target can't be retried: its script went with a lock.
fn script_forgotten() -> ApiError {
    ApiError::new(
        "invalid_input",
        "The values were cleared when the vault locked. Use Run again.",
    )
}

/// The rendered script of a run, kept per target for retries. It may hold secrets and
/// is never logged. A lock takes it from every target that is done, and from a queued
/// or running target once that attempt ends; a retry then needs Run again (new values).
pub struct RunScript {
    kept: Mutex<Kept>,
}

struct Kept {
    bodies: Vec<Option<Arc<str>>>,
    /// Targets queued or running, as the run's events tell.
    busy: Vec<bool>,
    /// The vault locked since the run started.
    forget: bool,
}

impl RunScript {
    pub fn new(body: Arc<str>, targets: usize) -> Arc<Self> {
        Arc::new(Self {
            kept: Mutex::new(Kept {
                bodies: vec![Some(body); targets],
                busy: vec![false; targets],
                forget: false,
            }),
        })
    }

    /// The script for `target`; `None` once a lock took it.
    pub fn body(&self, target: usize) -> Option<Arc<str>> {
        lock(&self.kept).bodies.get(target).cloned().flatten()
    }

    /// True when a lock took the script of `target` (false for an unknown target).
    pub fn forgotten(&self, target: usize) -> bool {
        matches!(lock(&self.kept).bodies.get(target), Some(None))
    }

    /// Follows the run's events (called from its sink).
    pub fn note<E>(&self, target: usize, event: &TargetEvent<E>) {
        let mut kept = lock(&self.kept);
        let Kept {
            bodies,
            busy,
            forget,
        } = &mut *kept;
        let (Some(body), Some(busy)) = (bodies.get_mut(target), busy.get_mut(target)) else {
            return;
        };
        if matches!(event, TargetEvent::Queued) {
            *busy = true;
        } else if event.is_final() {
            *busy = false;
            if *forget {
                *body = None;
            }
        }
    }

    /// The vault locked.
    pub fn forget(&self) {
        let mut kept = lock(&self.kept);
        let Kept {
            bodies,
            busy,
            forget,
        } = &mut *kept;
        *forget = true;
        for (body, busy) in bodies.iter_mut().zip(busy.iter()) {
            if !busy {
                *body = None;
            }
        }
    }
}

/// A run in the registry: its handle, and its script for retries.
struct RunEntry {
    handle: RunHandle,
    script: Arc<RunScript>,
}

/// The runs of the open runner tabs. A run stays until its tab closes, so Run again
/// and Trust host key… can retry its targets.
#[derive(Default)]
pub struct Runs {
    runs: Mutex<HashMap<RunId, RunEntry>>,
    next: AtomicU64,
    /// SSH processes still letting go of their connection.
    pub ssh_live: Arc<Tracker>,
}

/// How often `stop_all` looks whether every run has ended.
const STOP_POLL: Duration = Duration::from_millis(10);

impl Runs {
    pub fn insert(&self, handle: RunHandle, script: Arc<RunScript>) -> RunId {
        let id = RunId(self.next.fetch_add(1, Ordering::Relaxed));
        lock(&self.runs).insert(id, RunEntry { handle, script });
        id
    }

    /// One target, or all of them (`None`).
    pub fn cancel(&self, id: RunId, target: Option<usize>) {
        if let Some(run) = lock(&self.runs).get(&id) {
            match target {
                Some(target) => run.handle.cancel(target),
                None => run.handle.cancel_all(),
            }
        }
    }

    /// Fails when a lock took the target's script. The registry lock is held while the
    /// target queues, so a lock can't take the script in between.
    pub fn retry(&self, id: RunId, target: usize) -> ApiResult<()> {
        if let Some(run) = lock(&self.runs).get(&id) {
            if run.script.forgotten(target) {
                return Err(script_forgotten());
            }
            run.handle.retry(target);
        }
        Ok(())
    }

    /// The vault locked: the scripts (with their values) of finished targets go now,
    /// those of queued and running targets once they end.
    pub fn forget_scripts(&self) {
        for run in lock(&self.runs).values() {
            run.script.forget();
        }
    }

    /// Removes the run; dropping its handle cancels what still runs. False if unknown.
    pub fn close(&self, id: RunId) -> bool {
        let run = lock(&self.runs).remove(&id);
        run.is_some()
    }

    /// Runs with a target queued or running (for the quit dialog).
    pub fn count(&self) -> usize {
        lock(&self.runs)
            .values()
            .filter(|run| run.handle.active() > 0)
            .count()
    }

    pub fn cancel_all(&self) {
        for run in lock(&self.runs).values() {
            run.handle.cancel_all();
        }
    }

    /// Takes every run (the webview reloaded: their channels are gone). Dropping them
    /// cancels them.
    pub fn clear(&self) -> Vec<RunHandle> {
        lock(&self.runs)
            .drain()
            .map(|(_, run)| run.handle)
            .collect()
    }

    /// Cancels everything and waits until every target has ended and every SSH process
    /// has sent its `signal TERM`. Bound it with a timeout.
    pub async fn stop_all(&self) {
        self.cancel_all();
        while self.count() > 0 {
            tokio::time::sleep(STOP_POLL).await;
        }
        self.ssh_live.idle().await;
    }
}

#[tauri::command(async)]
pub fn snippet_list(state: State<'_, AppState>) -> ApiResult<Vec<Snippet>> {
    list(&state)
}

/// Reading the snippets is not user activity: the frontend reloads them after a
/// background sync, which must not hold off the auto-lock.
pub(crate) fn list(state: &AppState) -> ApiResult<Vec<Snippet>> {
    let mut snippets = state.with_vault_quietly(|vault| Ok(vault.load_snippets()?))?;
    snippets.sort_by_key(|s| s.name.to_lowercase());
    Ok(snippets)
}

#[tauri::command(async)]
pub fn snippet_save(state: State<'_, AppState>, snippet: Snippet) -> ApiResult<Snippet> {
    let snippet = prepare_snippet(snippet)?;
    state.with_vault(|vault| Ok(vault.save_snippet(&snippet)?))?;
    Ok(snippet)
}

#[tauri::command(async)]
pub fn snippet_delete(state: State<'_, AppState>, id: SnippetId) -> ApiResult<()> {
    state.with_vault(|vault| Ok(vault.delete_snippet(id)?))
}

/// Renders the snippet and starts it on every target; events go to `channel`. A target
/// that can't be resolved fails on its own, in the runner tab.
#[tauri::command]
pub async fn run_start(
    app: AppHandle,
    state: State<'_, AppState>,
    snippet_id: SnippetId,
    values: HashMap<String, String>,
    targets: Vec<RunTarget>,
    channel: Channel<RunEventMessage>,
) -> ApiResult<RunId> {
    if targets.is_empty() {
        return Err(ApiError::new("invalid_input", "Choose at least one target"));
    }
    let (snippet, nodes) = state.with_vault(|vault| {
        let snippet = vault
            .load_snippets()?
            .into_iter()
            .find(|s| s.id == snippet_id)
            .ok_or_else(|| ApiError::new("snippet_not_found", "The snippet no longer exists"))?;
        Ok((snippet, vault.load_nodes()?))
    })?;
    let script = RunScript::new(
        render_snippet(&snippet.body, &values)?.into(),
        targets.len(),
    );
    let local = Arc::new(LocalShells::detect());
    let launches = targets
        .iter()
        .enumerate()
        .map(|(i, target)| AppLaunch {
            app: app.clone(),
            plan: plan_target(&nodes, target),
            dialect: snippet.dialect,
            script: script.clone(),
            target: i,
            local: local.clone(),
            ssh_live: state.runs.ssh_live.clone(),
        })
        .collect();
    let events = script.clone();
    let handle = start(
        launches,
        move |target, event| {
            events.note(target, &event);
            // A closed webview drops its channel; the run is cancelled on reload.
            let _ = channel.send(RunEventMessage::new(target, event));
        },
        RunOptions::default(),
    );
    let id = state.runs.insert(handle, script);
    // A lock while this run started missed it.
    if !state.is_unlocked() {
        state.runs.forget_scripts();
    }
    Ok(id)
}

#[tauri::command(async)]
pub fn run_cancel(state: State<'_, AppState>, run_id: RunId, target: Option<usize>) {
    state.runs.cancel(run_id, target);
}

/// Fails when a lock took the target's script: Run again asks for the values.
#[tauri::command(async)]
pub fn run_retry(state: State<'_, AppState>, run_id: RunId, target: usize) -> ApiResult<()> {
    state.runs.retry(run_id, target)
}

/// The runner tab closed: stops what still runs.
#[tauri::command(async)]
pub fn run_close(state: State<'_, AppState>, run_id: RunId) {
    state.runs.close(run_id);
}

/// Runs that still have a target queued or running.
#[tauri::command(async)]
pub fn run_count(state: State<'_, AppState>) -> usize {
    state.runs.count()
}

/// At startup: `.cmd` files a crashed Helix left in the temp folder may hold secrets.
pub(crate) fn sweep_temp_scripts() {
    std::thread::spawn(|| {
        helix_scripts::launch::sweep_temp_scripts(&std::env::temp_dir());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_core::{AuthMethod, SshConfig};
    use helix_scripts::launch::{Platform, SH_WRAPPER};

    fn node(parent: Option<NodeId>, name: &str, kind: NodeKind) -> Node {
        Node {
            id: NodeId::new(),
            parent,
            name: name.into(),
            tags: vec![],
            kind,
        }
    }

    fn ssh(name: &str) -> Node {
        node(
            None,
            name,
            NodeKind::Ssh(SshConfig {
                host: "10.0.0.2".into(),
                port: 22,
                user: "root".into(),
                auth: AuthMethod::Agent,
            }),
        )
    }

    fn windows() -> LocalShells {
        LocalShells {
            platform: Platform::Windows,
            pwsh: "powershell.exe".into(),
            temp_dir: std::env::temp_dir(),
        }
    }

    fn unix() -> LocalShells {
        LocalShells {
            platform: Platform::Unix,
            pwsh: "pwsh".into(),
            temp_dir: std::env::temp_dir(),
        }
    }

    fn strings(argv: &[&str]) -> Vec<String> {
        argv.iter().map(|s| s.to_string()).collect()
    }

    fn output(status: Option<i32>, stdout: &str, stderr: &str) -> Output {
        Output {
            status,
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[test]
    fn targets_deserialize_from_the_frontend_shape() {
        let id = "6f9619ff-8b86-d011-b42d-00c04fc964ff";
        let targets: Vec<RunTarget> = serde_json::from_str(&format!(
            r#"[
                {{"type":"node","id":"{id}"}},
                {{"type":"container","host":{{"type":"local"}},"name":"web","sudo":false}},
                {{"type":"pod","scope":{{"type":"local","context":"kind"}},"namespace":"shop","pod":"api-7f9","container":"app"}}
            ]"#
        ))
        .unwrap();
        assert!(matches!(&targets[0], RunTarget::Node { id: got } if got.to_string() == id));
        assert!(matches!(
            &targets[1],
            RunTarget::Container { host: HostRef::Local, name, sudo: false } if name == "web"
        ));
        assert!(matches!(&targets[2], RunTarget::Pod { pod, .. } if pod == "api-7f9"));
    }

    #[test]
    fn saved_entries_plan_where_and_how_they_run() {
        let local = node(
            None,
            "Local",
            NodeKind::LocalShell {
                dialect: helix_core::ShellDialect::Pwsh,
            },
        );
        let host = ssh("nas");
        let wsl = node(
            None,
            "Ubuntu",
            NodeKind::Wsl {
                distro: "Ubuntu".into(),
                user: Some("alice".into()),
                start_dir: None,
            },
        );
        let nodes = vec![local.clone(), host.clone(), wsl.clone()];
        let plan = |n: &Node| plan_target(&nodes, &RunTarget::Node { id: n.id }).unwrap();

        let p = plan(&local);
        assert_eq!(
            (p.host, p.kind, p.prefix.len(), p.label.as_str()),
            (HostPlan::Local, TargetKind::Local, 0, "Local")
        );
        let p = plan(&host);
        assert_eq!(
            (p.host, p.kind, p.label.as_str()),
            (HostPlan::Ssh { id: host.id }, TargetKind::Ssh, "nas")
        );
        let p = plan(&wsl);
        assert_eq!((p.host, p.kind), (HostPlan::Local, TargetKind::Wsl));
        assert_eq!(
            p.prefix,
            helix_env::wsl::exec_prefix("Ubuntu", Some("alice"))
        );
        assert_eq!(
            p.failure,
            Failure::Wsl {
                distro: "Ubuntu".into(),
                user: Some("alice".into())
            }
        );
    }

    #[test]
    fn saved_containers_run_through_their_docker_entry() {
        let host = ssh("nas");
        let docker = node(Some(host.id), "docker", NodeKind::DockerHost { sudo: true });
        let group = node(Some(docker.id), "apps", NodeKind::Group);
        let remote = node(
            Some(group.id),
            "web",
            NodeKind::DockerContainer { id: "web-1".into() },
        );
        let here = node(None, "db", NodeKind::DockerContainer { id: "db".into() });
        let nodes = vec![host.clone(), docker, group, remote.clone(), here.clone()];

        let p = plan_target(&nodes, &RunTarget::Node { id: remote.id }).unwrap();
        assert_eq!(p.host, HostPlan::Ssh { id: host.id });
        assert_eq!(p.kind, TargetKind::Container);
        assert_eq!(p.prefix, helix_env::docker::exec_prefix("web-1", true));
        assert_eq!(
            p.failure,
            Failure::Docker {
                sudo: true,
                local: false
            }
        );
        assert_eq!(p.label, "web");

        let p = plan_target(&nodes, &RunTarget::Node { id: here.id }).unwrap();
        assert_eq!(p.host, HostPlan::Local);
        assert_eq!(p.prefix, helix_env::docker::exec_prefix("db", false));
        assert_eq!(
            p.failure,
            Failure::Docker {
                sudo: false,
                local: true
            }
        );
    }

    #[test]
    fn a_container_with_a_missing_or_looping_parent_never_runs_here() {
        let container = |parent| {
            node(
                parent,
                "web",
                NodeKind::DockerContainer { id: "web".into() },
            )
        };
        // Its Docker entry was deleted (or does not open) on this device.
        let orphan = container(Some(NodeId::new()));
        let run = |nodes: &[Node], id| plan_target(nodes, &RunTarget::Node { id }).map(|p| p.host);
        assert_eq!(
            run(std::slice::from_ref(&orphan), orphan.id)
                .unwrap_err()
                .code,
            "not_found"
        );
        // Two groups that a sync made each other's parent.
        let mut a = node(None, "a", NodeKind::Group);
        let b = node(Some(a.id), "b", NodeKind::Group);
        a.parent = Some(b.id);
        let looped = container(Some(b.id));
        assert_eq!(
            run(&[a, b, looped.clone()], looped.id).unwrap_err().code,
            "invalid"
        );
    }

    #[test]
    fn live_containers_and_pods_plan_like_their_terminals() {
        let host = ssh("nas");
        let docker = node(
            Some(host.id),
            "docker",
            NodeKind::DockerHost { sudo: false },
        );
        let k3s = node(
            Some(host.id),
            "k3s",
            NodeKind::K8sContext {
                context: Some("default".into()),
                namespace: None,
                sudo: true,
            },
        );
        let nodes = vec![host.clone(), docker.clone(), k3s.clone()];

        let live = |host: HostRef, sudo: bool| RunTarget::Container {
            host,
            name: "web".into(),
            sudo,
        };
        let p = plan_target(&nodes, &live(HostRef::Node { id: docker.id }, true)).unwrap();
        assert_eq!(p.host, HostPlan::Ssh { id: host.id });
        // The Docker entry's own setting counts, not the one sent along.
        assert_eq!(p.prefix, helix_env::docker::exec_prefix("web", false));
        let p = plan_target(&nodes, &live(HostRef::Local, true)).unwrap();
        assert_eq!(p.host, HostPlan::Local);
        assert_eq!(p.prefix, helix_env::docker::exec_prefix("web", true));

        let pod = |scope: K8sScope| RunTarget::Pod {
            scope,
            namespace: "shop".into(),
            pod: "api-7f9".into(),
            container: "app".into(),
        };
        let p = plan_target(&nodes, &pod(K8sScope::Node { id: k3s.id })).unwrap();
        assert_eq!(p.host, HostPlan::Ssh { id: host.id });
        assert_eq!(p.kind, TargetKind::Pod);
        assert_eq!(
            p.prefix,
            Kubectl {
                context: Some("default".into()),
                sudo: true
            }
            .exec_prefix("shop", "api-7f9", "app")
        );
        assert_eq!(p.label, "api-7f9");
        let p = plan_target(
            &nodes,
            &pod(K8sScope::Local {
                context: Some(" ".into()),
            }),
        )
        .unwrap();
        assert_eq!(p.host, HostPlan::Local);
        assert_eq!(
            p.prefix,
            Kubectl::default().exec_prefix("shop", "api-7f9", "app")
        );
    }

    #[test]
    fn bad_targets_fail_with_a_reason() {
        let group = node(None, "prod", NodeKind::Group);
        let nodes = vec![group.clone()];
        let code = |t: RunTarget| plan_target(&nodes, &t).unwrap_err().code;
        assert_eq!(code(RunTarget::Node { id: NodeId::new() }), "not_found");
        assert_eq!(code(RunTarget::Node { id: group.id }), "script_unsupported");
        assert_eq!(
            code(RunTarget::Container {
                host: HostRef::Local,
                name: "--rm".into(),
                sudo: false
            }),
            "invalid_input"
        );
        assert_eq!(
            code(RunTarget::Pod {
                scope: K8sScope::Local { context: None },
                namespace: "-n".into(),
                pod: "x".into(),
                container: "y".into()
            }),
            "invalid_input"
        );
        assert_eq!(
            code(RunTarget::Container {
                host: HostRef::Node { id: group.id },
                name: "web".into(),
                sudo: false
            }),
            "not_found"
        );
    }

    fn plan(kind: TargetKind, prefix: &[&str]) -> Plan {
        Plan {
            host: HostPlan::Local,
            prefix: strings(prefix),
            kind,
            label: "web".into(),
            failure: Failure::Plain,
        }
    }

    #[test]
    fn launch_argv_puts_the_prefix_first_and_never_the_body() {
        let p = plan(TargetKind::Container, &["docker", "exec", "-i", "web"]);
        let (argv, spec) = launch_argv(&p, ScriptDialect::Sh, "echo secret", &windows()).unwrap();
        assert_eq!(
            argv,
            strings(&["docker", "exec", "-i", "web", "sh", "-c", SH_WRAPPER])
        );
        assert_eq!(spec.stdin.as_deref(), Some(&b"echo secret"[..]));
        assert!(spec.marker);
        assert!(!argv.iter().any(|a| a.contains("secret")));

        // A local shell entry uses this computer's PowerShell.
        let (argv, _) = launch_argv(
            &plan(TargetKind::Local, &[]),
            ScriptDialect::Pwsh,
            "Get-Date",
            &windows(),
        )
        .unwrap();
        assert_eq!(argv[0], "powershell.exe");
        // Over SSH it is always pwsh.
        let (argv, _) = launch_argv(
            &plan(TargetKind::Ssh, &[]),
            ScriptDialect::Pwsh,
            "Get-Date",
            &windows(),
        )
        .unwrap();
        assert_eq!(argv[0], "pwsh");
    }

    #[test]
    fn launch_argv_refuses_what_does_not_fit() {
        let err = launch_argv(
            &plan(TargetKind::Container, &["docker"]),
            ScriptDialect::Pwsh,
            "Get-Date",
            &windows(),
        )
        .unwrap_err();
        assert_eq!(err.code, "script_unsupported");
        assert_eq!(err.message, "PowerShell doesn't run on web");
        let err = launch_argv(
            &plan(TargetKind::Local, &[]),
            ScriptDialect::Cmd,
            "dir",
            &unix(),
        )
        .unwrap_err();
        assert_eq!(err.code, "script_unsupported");
        assert_eq!(err.message, "cmd doesn't run on web");
        let err = launch_argv(
            &plan(TargetKind::Local, &[]),
            ScriptDialect::Sh,
            "ls",
            &windows(),
        )
        .unwrap_err();
        assert_eq!(err.message, "sh doesn't run on web");
    }

    #[cfg(windows)]
    #[test]
    fn local_cmd_writes_a_temp_file_that_goes_with_the_spec() {
        let dir = tempfile::tempdir().unwrap();
        let local = LocalShells {
            temp_dir: dir.path().to_path_buf(),
            ..windows()
        };
        let (argv, spec) = launch_argv(
            &plan(TargetKind::Local, &[]),
            ScriptDialect::Cmd,
            "dir",
            &local,
        )
        .unwrap();
        assert_eq!(argv[0], "cmd.exe");
        assert!(spec.raw_args);
        let path = spec.temp_file.as_ref().unwrap().path().to_path_buf();
        assert!(path.starts_with(dir.path()));
        drop(spec);
        assert!(!path.exists());
    }

    #[test]
    fn not_started_reports_docker_and_kubectl_failures_first() {
        let docker = Plan {
            failure: Failure::Docker {
                sudo: false,
                local: false,
            },
            ..plan(TargetKind::Container, &[])
        };
        let gone = output(
            Some(1),
            "",
            "Error response from daemon: container abc is not running",
        );
        assert_eq!(
            not_started_error(&docker, ScriptDialect::Sh, &gone).code,
            "container_gone"
        );

        let pod = Plan {
            label: "api-7f9".into(),
            failure: Failure::K8s(K8sLabels {
                namespace: "shop".into(),
                pod: "api-7f9".into(),
                container: "app".into(),
                ..K8sLabels::default()
            }),
            ..plan(TargetKind::Pod, &[])
        };
        let no_sh = output(
            Some(1),
            "",
            "error: Internal error occurred: Internal error occurred: error executing command in container: failed to exec in container: failed to start exec \"x\": OCI runtime exec failed: exec failed: unable to start container process: exec: \"sh\": executable file not found in $PATH: unknown",
        );
        let err = not_started_error(&pod, ScriptDialect::Sh, &no_sh);
        assert_eq!(err.code, "script_interpreter_missing");
        assert_eq!(err.message, "sh is not available in api-7f9");
        let gone = output(
            Some(1),
            "",
            "Error from server (NotFound): pods \"api-7f9\" not found",
        );
        assert_eq!(
            not_started_error(&pod, ScriptDialect::Sh, &gone).code,
            "k8s_pod_not_found"
        );
    }

    #[test]
    fn not_started_without_a_known_cause_is_a_missing_interpreter_or_a_start_failure() {
        let ssh = Plan {
            label: "nas".into(),
            ..plan(TargetKind::Ssh, &[])
        };
        let err = not_started_error(
            &ssh,
            ScriptDialect::Pwsh,
            &output(Some(127), "", "sh: 1: pwsh: not found\n"),
        );
        assert_eq!(err.code, "script_interpreter_missing");
        assert_eq!(err.message, "pwsh is not installed on nas");

        // Docker 29 puts a missing sh on stdout with exit 127.
        let docker = Plan {
            failure: Failure::Docker {
                sudo: false,
                local: true,
            },
            ..plan(TargetKind::Container, &[])
        };
        let err = not_started_error(
            &docker,
            ScriptDialect::Sh,
            &output(
                Some(127),
                "OCI runtime exec failed: exec failed: unable to start container process: exec: \"sh\": executable file not found in $PATH: unknown\r\n",
                "",
            ),
        );
        assert_eq!(err.code, "script_interpreter_missing");
        assert_eq!(err.message, "sh is not available in web");

        // Windows: 9009, or "is not recognized".
        let local = plan(TargetKind::Local, &[]);
        assert_eq!(
            not_started_error(&local, ScriptDialect::Pwsh, &output(Some(9009), "", "")).code,
            "script_interpreter_missing"
        );

        let err = not_started_error(
            &ssh,
            ScriptDialect::Sh,
            &output(
                Some(1),
                "\n  This account is currently not available.\nbye\n",
                "",
            ),
        );
        assert_eq!(err.code, "script_start_failed");
        assert_eq!(
            err.message,
            "Couldn't start the script on nas: This account is currently not available."
        );
        let err = not_started_error(&ssh, ScriptDialect::Sh, &output(Some(255), "", ""));
        assert_eq!(
            err.message,
            "Couldn't start the script on nas: it ended with exit code 255"
        );
    }

    #[test]
    fn spawn_errors_name_the_missing_program() {
        let docker = Plan {
            failure: Failure::Docker {
                sudo: false,
                local: true,
            },
            ..plan(TargetKind::Container, &[])
        };
        let missing = || ShellError::NotFound("docker".into());
        assert_eq!(
            spawn_error(&docker, ScriptDialect::Sh, missing()).code,
            "docker_not_found"
        );
        let wsl = Plan {
            failure: Failure::Wsl {
                distro: "Ubuntu".into(),
                user: None,
            },
            ..plan(TargetKind::Wsl, &[])
        };
        assert_eq!(
            spawn_error(&wsl, ScriptDialect::Sh, missing()).code,
            "wsl_not_installed"
        );
        let local = plan(TargetKind::Local, &[]);
        let err = spawn_error(
            &local,
            ScriptDialect::Pwsh,
            ShellError::NotFound("pwsh".into()),
        );
        assert_eq!(err.code, "script_interpreter_missing");
        let err = spawn_error(
            &local,
            ScriptDialect::Sh,
            ShellError::Transport("exec request refused".into()),
        );
        assert_eq!(err.code, "script_start_failed");
        assert_eq!(
            err.message,
            "Couldn't start the script on web: exec request refused"
        );
        let err = lost_error(
            &local,
            ShellError::Transport("the channel closed early".into()),
        );
        assert_eq!(err.code, "io");
        assert_eq!(
            err.message,
            "Lost the script on web: the channel closed early"
        );
    }

    #[test]
    fn snippets_are_normalized_and_validated_before_saving() {
        let snippet = Snippet {
            id: SnippetId::new(),
            name: "  Disk usage ".into(),
            body: "df -h\r\ndu -sh *\r\n".into(),
            dialect: ScriptDialect::Sh,
        };
        let saved = prepare_snippet(snippet.clone()).unwrap();
        assert_eq!(saved.name, "Disk usage");
        assert_eq!(saved.body, "df -h\ndu -sh *\n");
        let err = prepare_snippet(Snippet {
            name: " ".into(),
            ..snippet.clone()
        })
        .unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            ("snippet_invalid", "Name is required")
        );
        let err = prepare_snippet(Snippet {
            body: "\r\n  ".into(),
            ..snippet
        })
        .unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            ("snippet_invalid", "The script is empty")
        );
    }

    #[test]
    fn a_missing_value_names_the_variable() {
        let err = render_snippet("ping {{host}}", &HashMap::new()).unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            ("script_missing_value", "Enter a value for host")
        );
        let values = HashMap::from([("host".to_string(), "nas".to_string())]);
        assert_eq!(
            render_snippet("ping {{host}}", &values).unwrap(),
            "ping nas"
        );
    }

    #[test]
    fn events_serialize_for_the_frontend() {
        let json =
            |target, event| serde_json::to_value(RunEventMessage::new(target, event)).unwrap();
        assert_eq!(
            json(0, TargetEvent::Queued),
            serde_json::json!({ "target": 0, "event": { "type": "queued" } })
        );
        assert_eq!(
            json(1, TargetEvent::Output(b"hi\n".to_vec())),
            serde_json::json!({ "target": 1, "event": { "type": "output", "data": "aGkK" } })
        );
        assert_eq!(
            json(
                2,
                TargetEvent::Exited {
                    code: Some(3),
                    duration: Duration::from_millis(1500)
                }
            ),
            serde_json::json!({ "target": 2, "event": { "type": "exited", "code": 3, "durationMs": 1500 } })
        );
        assert_eq!(
            json(2, TargetEvent::Cancelled { duration: None }),
            serde_json::json!({ "target": 2, "event": { "type": "cancelled", "durationMs": null } })
        );
        // A failure carries the whole error: the host key prompt needs its details.
        let key = helix_ssh::KeyInfo {
            algorithm: "ssh-ed25519".into(),
            fingerprint: "SHA256:abc".into(),
            public_key: "ssh-ed25519 AAAA".into(),
        };
        let error = ApiError::from(helix_ssh::SshError::HostKeyUnknown {
            host: "nas".into(),
            port: 22,
            key: Box::new(key),
        });
        let value = json(
            3,
            TargetEvent::Failed {
                error,
                duration: Duration::from_millis(20),
            },
        );
        assert_eq!(value["event"]["type"], "failed");
        assert_eq!(value["event"]["durationMs"], 20);
        assert_eq!(value["event"]["error"]["code"], "host_key_unknown");
        assert_eq!(value["event"]["error"]["details"]["host"], "nas");
        assert_eq!(
            value["event"]["error"]["details"]["key"]["fingerprint"],
            "SHA256:abc"
        );
    }

    /// A target that runs until it is cancelled (or exits at once).
    struct Idle {
        exit: bool,
    }

    impl Launch for Idle {
        type Error = ApiError;

        async fn launch(&self) -> Result<Launched, ApiError> {
            let (writer, reader) = tokio::io::duplex(16);
            // Held open by `done` until cancelled; dropped at once for a quick exit.
            let hold = (!self.exit).then_some(writer);
            Ok(Launched {
                process: helix_shell::Process {
                    stdin: None,
                    stdout: Box::new(reader),
                    done: Box::pin(async move {
                        if let Some(_hold) = hold {
                            std::future::pending::<()>().await;
                        }
                        Ok(Output::default())
                    }),
                },
                stdin: None,
                guard: None,
                marker: false,
            })
        }

        fn not_started(&self, _: Output) -> ApiError {
            ApiError::new("script_start_failed", "not started")
        }

        fn lost(&self, e: ShellError) -> ApiError {
            ApiError::new("io", e.to_string())
        }
    }

    /// Registers a run of `Idle` targets whose script follows its events, as in `run_start`.
    fn insert_idle(runs: &Runs, targets: &[bool]) -> (RunId, Arc<RunScript>) {
        let script = RunScript::new("echo {{secret}}".into(), targets.len());
        let events = script.clone();
        let targets = targets.iter().map(|&exit| Idle { exit }).collect();
        let handle = helix_scripts::runner::start(
            targets,
            move |target, event: TargetEvent<ApiError>| events.note(target, &event),
            RunOptions::default(),
        );
        (runs.insert(handle, script.clone()), script)
    }

    fn active(runs: &Runs, id: RunId) -> usize {
        lock(&runs.runs)
            .get(&id)
            .map_or(0, |run| run.handle.active())
    }

    async fn wait(check: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !check() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("condition not met within 10 s");
    }

    #[tokio::test]
    async fn the_registry_counts_running_runs_and_closes_them() {
        let runs = Runs::default();
        let (running, _) = insert_idle(&runs, &[false, true]);
        let (finished, _) = insert_idle(&runs, &[true]);
        assert_ne!(running, finished);
        wait(|| runs.count() == 1).await;
        runs.cancel(running, Some(0));
        wait(|| runs.count() == 0).await;
        // Retry brings a finished target back.
        runs.retry(running, 0).unwrap();
        assert_eq!(runs.count(), 1);
        assert!(runs.close(running));
        assert!(!runs.close(running));
        assert_eq!(runs.count(), 0);
        // Unknown runs are ignored.
        runs.cancel(RunId(999), None);
        runs.retry(RunId(999), 0).unwrap();
    }

    #[tokio::test]
    async fn a_lock_takes_the_scripts_of_targets_that_are_done() {
        let runs = Runs::default();
        let (id, script) = insert_idle(&runs, &[false, true]);
        wait(|| active(&runs, id) == 1).await;
        runs.forget_scripts();
        // The running target keeps its script until it ends; the finished one lost it.
        assert!(script.body(0).is_some());
        assert!(script.body(1).is_none());
        let err = runs.retry(id, 1).unwrap_err();
        assert_eq!(err.code, "invalid_input");
        assert_eq!(
            err.message,
            "The values were cleared when the vault locked. Use Run again."
        );
        assert_eq!(active(&runs, id), 1);
        runs.cancel(id, Some(0));
        wait(|| script.body(0).is_none()).await;
        assert_eq!(runs.retry(id, 0).unwrap_err().code, "invalid_input");
        assert_eq!(active(&runs, id), 0);
        // A target the run doesn't have is ignored, as before.
        runs.retry(id, 7).unwrap();
        // A run that starts after the lock keeps its script.
        let (later, script) = insert_idle(&runs, &[true]);
        wait(|| active(&runs, later) == 0).await;
        assert!(script.body(0).is_some());
        runs.retry(later, 0).unwrap();
    }

    #[tokio::test]
    async fn locking_the_vault_takes_the_scripts() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::new(
            dir.path().to_path_buf(),
            dir.path().join("settings.json"),
            tokio::runtime::Handle::current(),
        );
        let (id, script) = insert_idle(&state.runs, &[true]);
        wait(|| active(&state.runs, id) == 0).await;
        assert!(script.body(0).is_some());
        state.set_vault(None);
        assert!(script.body(0).is_none());
    }

    #[tokio::test]
    async fn stop_all_cancels_every_run_and_waits_for_them() {
        let runs = Runs::default();
        insert_idle(&runs, &[false, false]);
        insert_idle(&runs, &[false]);
        wait(|| runs.count() == 2).await;
        tokio::time::timeout(Duration::from_secs(10), runs.stop_all())
            .await
            .expect("stop_all hangs");
        assert_eq!(runs.count(), 0);
        // The runs stay for their tabs (output, Run again) until closed.
        assert_eq!(runs.clear().len(), 2);
    }

    #[tokio::test]
    async fn stop_all_waits_for_ssh_processes_to_let_go() {
        let runs = Arc::new(Runs::default());
        // An SSH process of a run that already ended, still sending its `signal TERM`.
        let tracked = runs.ssh_live.track();
        let stop = tokio::spawn({
            let runs = runs.clone();
            async move { runs.stop_all().await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !stop.is_finished(),
            "exit must wait for SSH targets to stop"
        );
        drop(tracked);
        tokio::time::timeout(Duration::from_secs(10), stop)
            .await
            .expect("idle never came")
            .unwrap();
    }
}
