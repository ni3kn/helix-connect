//! Port forwards: the commands, the registry of forwards that run (or failed), and the
//! glue to the vault and the SSH pool. The forwards themselves run in
//! `helix_ssh::forward`; their status reaches the UI as `forward-status` events.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use helix_core::{
    ForwardConfig, ForwardDirection, Node, NodeId, NodeKind, NodeValidationError, endpoint,
    executing_parent,
};
use helix_ssh::SshClient;
use helix_ssh::forward::{
    self, ConnectFailure, Connector, ForwardHandle, ForwardKind, ForwardSink, ForwardSpec,
    ForwardStatus,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::commands::snippets::Runs;
use crate::error::{ApiError, ApiResult, ConnectError, forward_error};
use crate::ssh::{self, SshLease};
use crate::state::{AppState, lock};

/// The event that carries a `ForwardInfo`.
pub const EVENT: &str = "forward-status";
/// Stopping every forward when Helix exits waits at most this long in total.
pub const STOP_ALL_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardState {
    Starting,
    Active,
    Reconnecting,
    WaitingForUnlock,
    Failed,
    /// Only in events: the forward is gone from the registry.
    Stopped,
}

/// A forward as the UI sees it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForwardInfo {
    pub node_id: NodeId,
    pub status: ForwardState,
    /// Open connections.
    pub connections: u32,
    /// Why the last connection failed (the forward goes on).
    pub last_error: Option<String>,
    /// The entry's name.
    pub label: String,
    /// E.g. `127.0.0.1:8080 → db:5432 via nas`.
    pub endpoints: String,
    pub direction: ForwardDirection,
    /// Reconnecting: the wait before the next attempt.
    pub retry_in_ms: Option<u64>,
    /// Failed: why.
    pub error: Option<ApiError>,
}

/// The overview text of a forward: `127.0.0.1:8080 → db:5432 via nas`,
/// `nas:9000 ← localhost:3000` or `SOCKS 127.0.0.1:1080 via nas`.
pub fn endpoints_text(cfg: &ForwardConfig, via: &str) -> String {
    let target = match (cfg.target_host.as_deref(), cfg.target_port) {
        (Some(host), Some(port)) => endpoint(host, port),
        _ => "?".to_string(),
    };
    let bind = endpoint(&cfg.bind_address, cfg.bind_port);
    match cfg.direction {
        ForwardDirection::Local => format!("{bind} → {target} via {via}"),
        ForwardDirection::Remote => format!("{via}:{} ← {target}", cfg.bind_port),
        ForwardDirection::Dynamic => format!("SOCKS {bind} via {via}"),
    }
}

/// A forward entry and the SSH host it runs through, read from the vault.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    config: ForwardConfig,
    name: String,
    ssh_id: NodeId,
    ssh_name: String,
}

impl Target {
    fn endpoints(&self) -> String {
        endpoints_text(&self.config, &self.ssh_name)
    }

    fn spec(&self) -> ApiResult<ForwardSpec> {
        let cfg = &self.config;
        let target = || match (cfg.target_host.clone(), cfg.target_port) {
            (Some(host), Some(port)) => Ok((host, port)),
            _ => Err(ApiError::new(
                "invalid",
                NodeValidationError::MissingTarget.to_string(),
            )),
        };
        let kind = match cfg.direction {
            ForwardDirection::Local => {
                let (host, port) = target()?;
                ForwardKind::Local { host, port }
            }
            ForwardDirection::Remote => {
                let (host, port) = target()?;
                ForwardKind::Remote { host, port }
            }
            ForwardDirection::Dynamic => ForwardKind::Dynamic,
        };
        Ok(ForwardSpec {
            kind,
            bind_address: cfg.bind_address.clone(),
            bind_port: cfg.bind_port,
            via: self.ssh_name.clone(),
        })
    }
}

fn load_target(nodes: &[Node], id: NodeId) -> ApiResult<Target> {
    let node = nodes
        .iter()
        .find(|n| n.id == id)
        .ok_or_else(|| ApiError::new("not_found", "Entry does not exist"))?;
    let NodeKind::PortForward(config) = &node.kind else {
        return Err(ApiError::new(
            "unsupported",
            "This entry is not a port forward",
        ));
    };
    let parent = executing_parent(nodes, id)?.and_then(|p| nodes.iter().find(|n| n.id == p));
    let Some(ssh) = parent.filter(|p| matches!(p.kind, NodeKind::Ssh(_))) else {
        return Err(ApiError::new(
            "invalid",
            NodeValidationError::ForwardUnderNonSsh.to_string(),
        ));
    };
    Ok(Target {
        config: config.clone(),
        name: node.name.clone(),
        ssh_id: ssh.id,
        ssh_name: ssh.name.clone(),
    })
}

/// Sorts a connection failure of the SSH host: a locked vault is waited for, sign-in
/// and host key problems need the user, the rest is tried again.
pub fn classify(error: ApiError) -> ConnectFailure<ConnectError> {
    match error.code {
        "vault_locked" => ConnectFailure::Locked,
        "auth_failed"
        | "host_key_unknown"
        | "host_key_changed"
        | "passphrase_required"
        | "wrong_passphrase"
        | "invalid_key"
        | "agent_unavailable" => ConnectFailure::Fatal(ConnectError(error)),
        _ => ConnectFailure::Retry(ConnectError(error)),
    }
}

/// The status a running forward last reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveState {
    Active,
    Reconnecting { retry_in: Duration },
    WaitingForUnlock,
}

#[derive(Debug)]
struct Live {
    state: LiveState,
    connections: u32,
    last_error: Option<String>,
}

impl Default for Live {
    fn default() -> Self {
        Self {
            state: LiveState::Active,
            connections: 0,
            last_error: None,
        }
    }
}

enum Phase {
    /// `forward_start` is connecting (or a restart waits for the old forward); `cancel`
    /// stops it, `released` fires once it let go of everything (ports included).
    Starting {
        cancel: CancellationToken,
        released: CancellationToken,
    },
    Running(ForwardHandle),
    Failed(ApiError),
}

struct Entry {
    /// Numbers the starts, so a start (or its sink) only touches its own entry.
    seq: u64,
    phase: Phase,
    target: Target,
    live: Arc<Mutex<Live>>,
}

impl Entry {
    fn info(&self, id: NodeId) -> ForwardInfo {
        let live = lock(&self.live);
        let (status, retry_in_ms, error) = match &self.phase {
            Phase::Starting { .. } => (ForwardState::Starting, None, None),
            Phase::Failed(error) => (ForwardState::Failed, None, Some(error.clone())),
            Phase::Running(_) => match live.state {
                LiveState::Active => (ForwardState::Active, None, None),
                LiveState::Reconnecting { retry_in } => (
                    ForwardState::Reconnecting,
                    Some(retry_in.as_millis() as u64),
                    None,
                ),
                LiveState::WaitingForUnlock => (ForwardState::WaitingForUnlock, None, None),
            },
        };
        ForwardInfo {
            node_id: id,
            status,
            connections: if matches!(self.phase, Phase::Running(_)) {
                live.connections
            } else {
                0
            },
            last_error: live.last_error.clone(),
            label: self.target.name.clone(),
            endpoints: self.target.endpoints(),
            direction: self.target.config.direction,
            retry_in_ms,
            error,
        }
    }

    fn stopped(&self, id: NodeId) -> ForwardInfo {
        ForwardInfo {
            status: ForwardState::Stopped,
            connections: 0,
            retry_in_ms: None,
            error: None,
            ..self.info(id)
        }
    }

    /// Ends the forward: cancels a start, or stops a running one (at most ~2 s).
    async fn stop(self) {
        match self.phase {
            Phase::Starting { cancel, released } => {
                cancel.cancel();
                // Else a new start could bind while this one (or the forward it is
                // replacing) still holds the port.
                released.cancelled().await;
            }
            Phase::Running(handle) => handle.stop().await,
            Phase::Failed(_) => {}
        }
    }
}

enum Begin {
    /// Starting or running already: no second connection.
    Busy(ForwardInfo),
    Started(Started),
}

/// A start registered as Starting, for `run_start`. Dropping it marks the start as
/// released (see `Phase::Starting`): keep it until nothing of the start is left.
struct Started {
    seq: u64,
    cancel: CancellationToken,
    live: Arc<Mutex<Live>>,
    released: DropGuard,
}

/// What a save means for the forwards (see `Forwards::reconcile`).
#[derive(Debug, Default, PartialEq)]
struct Reconciled {
    /// New name or SSH host name: only the texts changed.
    relabeled: Vec<NodeId>,
    /// New config or SSH host: stop, then start again.
    restart: Vec<NodeId>,
    /// No longer a forward under an SSH host.
    stop: Vec<NodeId>,
}

/// The forwards that run, start or failed. Stopped means: no entry.
#[derive(Default)]
pub struct Forwards {
    entries: Mutex<HashMap<NodeId, Entry>>,
    seq: AtomicU64,
}

impl Forwards {
    /// Registers a start, unless one is starting or running: then its info. A failed
    /// entry is replaced.
    fn begin(&self, id: NodeId, target: Target) -> Begin {
        let mut entries = lock(&self.entries);
        if let Some(entry) = entries.get(&id)
            && !matches!(entry.phase, Phase::Failed(_))
        {
            return Begin::Busy(entry.info(id));
        }
        Begin::Started(self.insert_starting(&mut entries, id, target).1)
    }

    /// For a restart: replaces the entry, if there still is one, with a new start in one
    /// step, so a Stop from now on cancels the new start. Returns the old entry to stop.
    fn restart(&self, id: NodeId, target: Target) -> Option<(Entry, Started)> {
        let mut entries = lock(&self.entries);
        if !entries.contains_key(&id) {
            return None;
        }
        let (old, started) = self.insert_starting(&mut entries, id, target);
        Some((old.expect("checked above"), started))
    }

    /// Registers `target` as Starting with a new seq; returns the entry it replaced.
    fn insert_starting(
        &self,
        entries: &mut HashMap<NodeId, Entry>,
        id: NodeId,
        target: Target,
    ) -> (Option<Entry>, Started) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let cancel = CancellationToken::new();
        let released = CancellationToken::new();
        let live = Arc::new(Mutex::new(Live::default()));
        let old = entries.insert(
            id,
            Entry {
                seq,
                phase: Phase::Starting {
                    cancel: cancel.clone(),
                    released: released.clone(),
                },
                target,
                live: live.clone(),
            },
        );
        let released = released.drop_guard();
        (
            old,
            Started {
                seq,
                cancel,
                live,
                released,
            },
        )
    }

    /// The start `seq` succeeded. `Err(handle)`: it was stopped meanwhile; stop it.
    fn running(
        &self,
        id: NodeId,
        seq: u64,
        handle: ForwardHandle,
    ) -> Result<ForwardInfo, ForwardHandle> {
        let mut entries = lock(&self.entries);
        match entries.get_mut(&id) {
            Some(entry) if entry.seq == seq => {
                entry.phase = Phase::Running(handle);
                Ok(entry.info(id))
            }
            _ => Err(handle),
        }
    }

    /// The forward `seq` failed (to start, or later); `None` if it is gone meanwhile.
    /// A running forward's handle is returned so it can be dropped outside the lock.
    fn failed(
        &self,
        id: NodeId,
        seq: u64,
        error: ApiError,
    ) -> Option<(ForwardInfo, Option<ForwardHandle>)> {
        let mut entries = lock(&self.entries);
        let entry = entries.get_mut(&id).filter(|e| e.seq == seq)?;
        let previous = std::mem::replace(&mut entry.phase, Phase::Failed(error));
        let handle = match previous {
            Phase::Running(handle) => Some(handle),
            _ => None,
        };
        Some((entry.info(id), handle))
    }

    /// Removes the entry of start `seq`; its info as stopped, if it was there.
    fn remove_if(&self, id: NodeId, seq: u64) -> Option<ForwardInfo> {
        let mut entries = lock(&self.entries);
        if entries.get(&id).is_some_and(|e| e.seq == seq) {
            entries.remove(&id).map(|e| e.stopped(id))
        } else {
            None
        }
    }

    /// The start `seq` failed with `error`; the info to send. A host key problem leaves
    /// no entry, because the prompt decides (Cancel means stopped, Trust starts again);
    /// a vault lock leaves none either, because nothing is wrong with the forward. Any
    /// other error becomes Failed.
    fn start_failed(&self, id: NodeId, seq: u64, error: ApiError) -> Option<ForwardInfo> {
        if matches!(
            error.code,
            "host_key_unknown" | "host_key_changed" | "vault_locked"
        ) {
            self.remove_if(id, seq)
        } else {
            self.failed(id, seq, error).map(|(info, _)| info)
        }
    }

    fn take(&self, id: NodeId) -> Option<Entry> {
        lock(&self.entries).remove(&id)
    }

    /// Removes a failed entry (Dismiss); its info as stopped.
    fn dismiss(&self, id: NodeId) -> Option<ForwardInfo> {
        let mut entries = lock(&self.entries);
        if entries
            .get(&id)
            .is_some_and(|e| matches!(e.phase, Phase::Failed(_)))
        {
            entries.remove(&id).map(|e| e.stopped(id))
        } else {
            None
        }
    }

    fn take_all(&self) -> Vec<(NodeId, Entry)> {
        lock(&self.entries).drain().collect()
    }

    /// The info of the forward of start `seq` (`None`: gone or restarted).
    fn info_of(&self, id: NodeId, seq: u64) -> Option<ForwardInfo> {
        lock(&self.entries)
            .get(&id)
            .filter(|e| e.seq == seq)
            .map(|e| e.info(id))
    }

    fn info(&self, id: NodeId) -> Option<ForwardInfo> {
        lock(&self.entries).get(&id).map(|e| e.info(id))
    }

    pub fn list(&self) -> Vec<ForwardInfo> {
        let mut list: Vec<ForwardInfo> = lock(&self.entries)
            .iter()
            .map(|(id, e)| e.info(*id))
            .collect();
        list.sort_by(|a, b| a.label.cmp(&b.label).then(a.node_id.cmp(&b.node_id)));
        list
    }

    /// Compares every entry with the saved tree: texts follow renames at once, a new
    /// config or SSH host means a restart.
    fn reconcile(&self, nodes: &[Node]) -> Reconciled {
        let mut out = Reconciled::default();
        let mut entries = lock(&self.entries);
        for (id, entry) in entries.iter_mut() {
            match load_target(nodes, *id) {
                Err(_) => out.stop.push(*id),
                Ok(target)
                    if target.config != entry.target.config
                        || target.ssh_id != entry.target.ssh_id =>
                {
                    out.restart.push(*id)
                }
                Ok(target) if target != entry.target => {
                    entry.target = target;
                    out.relabeled.push(*id);
                }
                Ok(_) => {}
            }
        }
        out
    }
}

/// `id` and the forwards below it (deleting `id` takes them along).
fn forwards_under(nodes: &[Node], registered: &[NodeId], id: NodeId) -> Vec<NodeId> {
    registered
        .iter()
        .copied()
        .filter(|f| {
            let mut current = Some(*f);
            for _ in 0..=nodes.len() {
                match current {
                    Some(c) if c == id => return true,
                    Some(c) => current = nodes.iter().find(|n| n.id == c).and_then(|n| n.parent),
                    None => return false,
                }
            }
            false
        })
        .collect()
}

fn emit(app: &AppHandle, info: Option<ForwardInfo>) {
    if let Some(info) = info {
        let _ = app.emit(EVENT, info);
    }
}

fn cancelled() -> ApiError {
    ApiError::new("cancelled", "Cancelled")
}

/// A lease on the SSH host's connection, as the forward wants it.
pub struct ForwardLease(SshLease);

impl std::ops::Deref for ForwardLease {
    type Target = SshClient;
    fn deref(&self) -> &SshClient {
        &self.0.client
    }
}

/// Connects through the pool, like a terminal (jump hosts, credentials, host keys).
struct AppConnector {
    app: AppHandle,
    ssh_id: NodeId,
}

impl Connector for AppConnector {
    type Conn = ForwardLease;
    type Error = ConnectError;

    async fn connect(&self) -> Result<ForwardLease, ConnectFailure<ConnectError>> {
        let state = self.app.state::<AppState>();
        // Reconnects are not user activity: they must not hold off the auto-lock.
        ssh::acquire_quietly(&state, self.ssh_id)
            .await
            .map(ForwardLease)
            .map_err(classify)
    }

    async fn unlocked(&self) {
        let mut unlocked = self.app.state::<AppState>().unlock_watch();
        let _ = unlocked.wait_for(|u| *u).await;
    }
}

/// Keeps the registry's view of a running forward up to date and tells the UI.
struct AppSink {
    app: AppHandle,
    id: NodeId,
    seq: u64,
    live: Arc<Mutex<Live>>,
}

impl ForwardSink<ConnectError> for AppSink {
    fn status(&self, status: ForwardStatus<ConnectError>) {
        let state = self.app.state::<AppState>();
        let next = match status {
            ForwardStatus::Starting => return,
            ForwardStatus::Active => LiveState::Active,
            ForwardStatus::Reconnecting { retry_in, .. } => LiveState::Reconnecting { retry_in },
            ForwardStatus::WaitingForUnlock => LiveState::WaitingForUnlock,
            ForwardStatus::Failed { error } => {
                let via = lock(&state.forwards.entries)
                    .get(&self.id)
                    .map(|e| e.target.ssh_name.clone())
                    .unwrap_or_default();
                let failed = state
                    .forwards
                    .failed(self.id, self.seq, forward_error(error, &via));
                if let Some((info, handle)) = failed {
                    // Called from the forward's own task, which is ending: just let go.
                    drop(handle);
                    emit(&self.app, Some(info));
                }
                return;
            }
        };
        lock(&self.live).state = next;
        emit(&self.app, state.forwards.info_of(self.id, self.seq));
    }

    fn connections(&self, open: u32, last_error: Option<String>) {
        {
            let mut live = lock(&self.live);
            live.connections = open;
            live.last_error = last_error;
        }
        let state = self.app.state::<AppState>();
        emit(&self.app, state.forwards.info_of(self.id, self.seq));
    }
}

/// Starts the forward `id` (see `forward_start`).
pub(crate) async fn start_forward(app: &AppHandle, id: NodeId) -> ApiResult<ForwardInfo> {
    let state = app.state::<AppState>();
    state.require_unlocked()?;
    let target = state.with_vault(|vault| load_target(&vault.load_nodes()?, id))?;
    let spec = target.spec()?;
    let (ssh_id, ssh_name) = (target.ssh_id, target.ssh_name.clone());
    let started = match state.forwards.begin(id, target) {
        Begin::Busy(info) => return Ok(info),
        Begin::Started(started) => started,
    };
    emit(app, state.forwards.info(id));
    run_start(app, id, spec, ssh_id, ssh_name, started).await
}

/// Connects the start `started` (registered by `begin` or `restart`) and records how it
/// went.
async fn run_start(
    app: &AppHandle,
    id: NodeId,
    spec: ForwardSpec,
    ssh_id: NodeId,
    ssh_name: String,
    started: Started,
) -> ApiResult<ForwardInfo> {
    let state = app.state::<AppState>();
    // `_released` lives to the end: until then a Stop waits for this start.
    let Started {
        seq,
        cancel,
        live,
        released: _released,
    } = started;
    let connector = AppConnector {
        app: app.clone(),
        ssh_id,
    };
    let sink = AppSink {
        app: app.clone(),
        id,
        seq,
        live,
    };
    let started = tokio::select! {
        () = cancel.cancelled() => {
            // `forward_stop` removed the entry already; dropping the start frees the port.
            emit(app, state.forwards.remove_if(id, seq));
            return Err(cancelled());
        }
        started = forward::start(spec, connector, sink) => started,
    };
    match started {
        Ok(handle) => match state.forwards.running(id, seq, handle) {
            Ok(info) => {
                emit(app, Some(info.clone()));
                Ok(info)
            }
            Err(handle) => {
                handle.stop().await;
                Err(cancelled())
            }
        },
        Err(e) => {
            let error = forward_error(e, &ssh_name);
            emit(app, state.forwards.start_failed(id, seq, error.clone()));
            Err(error)
        }
    }
}

/// Stops the forward `id` if it is registered; tells the UI.
async fn stop_forward(app: &AppHandle, id: NodeId) {
    let state = app.state::<AppState>();
    if let Some(entry) = state.forwards.take(id) {
        let stopped = entry.stopped(id);
        entry.stop().await;
        emit(app, Some(stopped));
    }
}

/// Stops every forward at once (vault change, exit); returns their infos as stopped.
pub(crate) async fn stop_all(forwards: &Forwards) -> Vec<ForwardInfo> {
    let mut stops = tokio::task::JoinSet::new();
    let mut stopped = Vec::new();
    for (id, entry) in forwards.take_all() {
        stopped.push(entry.stopped(id));
        stops.spawn(entry.stop());
    }
    stops.join_all().await;
    stopped
}

/// At exit, from outside the async runtime: stops every forward and every script run
/// (SSH targets get `signal TERM`) and closes every desktop session, waiting at most
/// `STOP_ALL_WAIT` for all three together. False when some were still stopping.
pub(crate) fn stop_all_at_exit(
    forwards: &Forwards,
    runs: &Runs,
    desktops: Vec<std::sync::Arc<std::sync::Mutex<super::rdp::RdpSession>>>,
) -> bool {
    // The timer must be made inside the runtime, so inside the async block.
    tauri::async_runtime::block_on(async {
        let all = async {
            tokio::join!(
                stop_all(forwards),
                runs.stop_all(),
                super::rdp::close_all(desktops)
            )
        };
        tokio::time::timeout(STOP_ALL_WAIT, all).await.is_ok()
    })
}

/// After a save: renames update the texts, a new config or SSH host restarts the forward
/// in the background, and an entry that is no longer a forward under SSH stops.
pub(crate) fn after_save(app: &AppHandle, nodes: &[Node]) {
    let state = app.state::<AppState>();
    let reconciled = state.forwards.reconcile(nodes);
    for id in reconciled.relabeled {
        emit(app, state.forwards.info(id));
    }
    for id in reconciled.restart {
        let app = app.clone();
        // `reconcile` found the target in `nodes`; a config that cannot start just stops.
        let Some((target, spec)) = load_target(nodes, id)
            .ok()
            .and_then(|t| t.spec().ok().map(|spec| (t, spec)))
        else {
            tauri::async_runtime::spawn(async move { stop_forward(&app, id).await });
            continue;
        };
        let (ssh_id, ssh_name) = (target.ssh_id, target.ssh_name.clone());
        // In one step: a Stop from now on cancels the new start instead of missing it.
        let Some((old, started)) = state.forwards.restart(id, target) else {
            continue;
        };
        emit(&app, state.forwards.info(id));
        tauri::async_runtime::spawn(async move {
            // The old forward lets go of the port before the new one binds it.
            old.stop().await;
            let state = app.state::<AppState>();
            if started.cancel.is_cancelled() || !state.is_unlocked() {
                // Stopped or locked meanwhile: no start (a Stop has sent its event already).
                emit(&app, state.forwards.remove_if(id, started.seq));
                return;
            }
            // A failure is in the registry (Failed) and its event.
            let _ = run_start(&app, id, spec, ssh_id, ssh_name, started).await;
        });
    }
    for id in reconciled.stop {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { stop_forward(&app, id).await });
    }
}

/// Before deleting `id`: stops its forward and those of entries below it.
pub(crate) async fn before_delete(app: &AppHandle, nodes: &[Node], id: NodeId) {
    let registered: Vec<NodeId> = {
        let state = app.state::<AppState>();
        lock(&state.forwards.entries).keys().copied().collect()
    };
    for forward in forwards_under(nodes, &registered, id) {
        stop_forward(app, forward).await;
    }
}

/// Starts a forward. A second start while it starts or runs returns its info without a
/// second connection; a failed one is tried again.
#[tauri::command]
pub async fn forward_start(app: AppHandle, node_id: NodeId) -> ApiResult<ForwardInfo> {
    start_forward(&app, node_id).await
}

/// Stops a forward, also one that is still starting. Allowed while locked.
#[tauri::command]
pub async fn forward_stop(app: AppHandle, node_id: NodeId) -> ApiResult<()> {
    stop_forward(&app, node_id).await;
    Ok(())
}

/// Removes a failed forward from the registry. Allowed while locked.
#[tauri::command(async)]
pub fn forward_dismiss(app: AppHandle, state: State<'_, AppState>, node_id: NodeId) {
    emit(&app, state.forwards.dismiss(node_id));
}

/// Every registered forward (after a reload of the webview). Allowed while locked.
#[tauri::command(async)]
pub fn forward_list(state: State<'_, AppState>) -> Vec<ForwardInfo> {
    state.forwards.list()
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

    fn cfg(
        direction: ForwardDirection,
        bind: &str,
        port: u16,
        target: Option<(&str, u16)>,
    ) -> ForwardConfig {
        ForwardConfig {
            direction,
            bind_address: bind.into(),
            bind_port: port,
            target_host: target.map(|(h, _)| h.into()),
            target_port: target.map(|(_, p)| p),
        }
    }

    fn local() -> ForwardConfig {
        cfg(
            ForwardDirection::Local,
            "127.0.0.1",
            8080,
            Some(("db", 5432)),
        )
    }

    fn target_named(name: &str) -> Target {
        Target {
            config: local(),
            name: name.into(),
            ssh_id: NodeId::new(),
            ssh_name: "nas".into(),
        }
    }

    #[test]
    fn stopping_at_exit_runs_outside_the_runtime() {
        // RunEvent::Exit runs on the main thread, outside any Tokio runtime.
        assert!(stop_all_at_exit(
            &Forwards::default(),
            &Runs::default(),
            Vec::new()
        ));
    }

    #[test]
    fn errors_are_sorted_for_the_supervisor() {
        let kind = |code: &'static str| match classify(ApiError::new(code, "x")) {
            ConnectFailure::Retry(_) => "retry",
            ConnectFailure::Locked => "locked",
            ConnectFailure::Fatal(_) => "fatal",
        };
        assert_eq!(kind("vault_locked"), "locked");
        for fatal in [
            "auth_failed",
            "host_key_unknown",
            "host_key_changed",
            "passphrase_required",
            "wrong_passphrase",
            "invalid_key",
            "agent_unavailable",
        ] {
            assert_eq!(kind(fatal), "fatal", "{fatal}");
        }
        for retry in ["host_unreachable", "timeout", "ssh", "not_found", "io"] {
            assert_eq!(kind(retry), "retry", "{retry}");
        }
        // The reason text is the message, not the code.
        let ConnectFailure::Retry(e) =
            classify(ApiError::new("timeout", "Connecting to nas:22 timed out"))
        else {
            panic!("not retry");
        };
        assert_eq!(e.to_string(), "Connecting to nas:22 timed out");
    }

    #[test]
    fn endpoints_read_per_direction() {
        assert_eq!(
            endpoints_text(&local(), "nas"),
            "127.0.0.1:8080 → db:5432 via nas"
        );
        assert_eq!(
            endpoints_text(
                &cfg(
                    ForwardDirection::Remote,
                    "localhost",
                    9000,
                    Some(("localhost", 3000))
                ),
                "nas"
            ),
            "nas:9000 ← localhost:3000"
        );
        assert_eq!(
            endpoints_text(&cfg(ForwardDirection::Dynamic, "::1", 1080, None), "nas"),
            "SOCKS [::1]:1080 via nas"
        );
        assert_eq!(
            endpoints_text(
                &cfg(ForwardDirection::Local, "::1", 2222, Some(("fe80::1", 22))),
                "jump"
            ),
            "[::1]:2222 → [fe80::1]:22 via jump"
        );
    }

    #[test]
    fn a_forward_is_found_through_groups_with_its_ssh_host() {
        let host = ssh("nas");
        let group = node(Some(host.id), "db", NodeKind::Group);
        let fwd = node(
            Some(group.id),
            "L 8080 → db:5432",
            NodeKind::PortForward(local()),
        );
        let nodes = vec![host.clone(), group, fwd.clone()];
        let target = load_target(&nodes, fwd.id).unwrap();
        assert_eq!((target.ssh_id, target.ssh_name.as_str()), (host.id, "nas"));
        let spec = target.spec().unwrap();
        assert_eq!(
            spec.kind,
            ForwardKind::Local {
                host: "db".into(),
                port: 5432
            }
        );
        assert_eq!(
            (
                spec.bind_address.as_str(),
                spec.bind_port,
                spec.via.as_str()
            ),
            ("127.0.0.1", 8080, "nas")
        );
        assert_eq!(
            load_target(&nodes, host.id).unwrap_err().code,
            "unsupported"
        );
        assert_eq!(
            load_target(&nodes, NodeId::new()).unwrap_err().code,
            "not_found"
        );
        let stray = node(None, "x", NodeKind::PortForward(local()));
        assert_eq!(
            load_target(std::slice::from_ref(&stray), stray.id)
                .unwrap_err()
                .code,
            "invalid"
        );
    }

    #[test]
    fn a_second_start_gets_the_current_info_and_a_failed_one_is_replaced() {
        let forwards = Forwards::default();
        let id = NodeId::new();
        let Begin::Started(Started { seq, .. }) = forwards.begin(id, target_named("db")) else {
            panic!("first start");
        };
        let Begin::Busy(info) = forwards.begin(id, target_named("db")) else {
            panic!("second start must not connect again");
        };
        assert_eq!(info.status, ForwardState::Starting);
        assert_eq!(info.endpoints, "127.0.0.1:8080 → db:5432 via nas");
        let (failed, handle) = forwards
            .failed(
                id,
                seq,
                ApiError::new("forward_bind_failed", "Can't listen"),
            )
            .unwrap();
        assert!(handle.is_none());
        assert_eq!(failed.status, ForwardState::Failed);
        assert_eq!(failed.error.unwrap().code, "forward_bind_failed");
        let Begin::Started(Started { seq: again, .. }) = forwards.begin(id, target_named("db"))
        else {
            panic!("a failed forward starts again");
        };
        assert_ne!(again, seq);
        // The old start can no longer touch the new entry.
        assert!(forwards.remove_if(id, seq).is_none());
        assert!(forwards.failed(id, seq, ApiError::new("x", "y")).is_none());
        assert_eq!(forwards.info(id).unwrap().status, ForwardState::Starting);
        assert_eq!(forwards.list().len(), 1);
    }

    #[test]
    fn a_vault_lock_at_start_leaves_the_forward_stopped() {
        let forwards = Forwards::default();
        let id = NodeId::new();
        let Begin::Started(Started { seq, .. }) = forwards.begin(id, target_named("db")) else {
            panic!("start");
        };
        let info = forwards
            .start_failed(
                id,
                seq,
                ApiError::new("vault_locked", "The vault is locked"),
            )
            .unwrap();
        assert_eq!(info.status, ForwardState::Stopped);
        assert!(forwards.list().is_empty(), "no failed entry");
    }

    #[test]
    fn a_host_key_problem_at_start_leaves_the_forward_stopped() {
        let forwards = Forwards::default();
        let id = NodeId::new();
        for code in ["host_key_unknown", "host_key_changed"] {
            let Begin::Started(Started { seq, .. }) = forwards.begin(id, target_named("db")) else {
                panic!("start");
            };
            let info = forwards
                .start_failed(id, seq, ApiError::new(code, "Unknown host key"))
                .unwrap();
            assert_eq!(info.status, ForwardState::Stopped, "{code}");
            assert!(forwards.list().is_empty(), "{code}: no failed entry");
        }
        // Any other error is a failed entry the overview shows.
        let Begin::Started(Started { seq, .. }) = forwards.begin(id, target_named("db")) else {
            panic!("start");
        };
        let info = forwards
            .start_failed(id, seq, ApiError::new("auth_failed", "Sign-in failed"))
            .unwrap();
        assert_eq!(info.status, ForwardState::Failed);
        assert_eq!(
            forwards.list()[0].error.as_ref().unwrap().code,
            "auth_failed"
        );
    }

    #[test]
    fn stop_while_starting_cancels_and_removes() {
        let forwards = Forwards::default();
        let id = NodeId::new();
        let Begin::Started(Started { seq, cancel, .. }) = forwards.begin(id, target_named("db"))
        else {
            panic!("start");
        };
        let entry = forwards.take(id).unwrap();
        let stopped = entry.stopped(id);
        assert_eq!(stopped.status, ForwardState::Stopped);
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(entry.stop());
        assert!(cancel.is_cancelled());
        // The start notices and finds nothing to remove.
        assert!(forwards.remove_if(id, seq).is_none());
        assert!(forwards.list().is_empty());
    }

    #[test]
    fn a_stop_during_a_restart_cancels_the_new_start() {
        let forwards = Forwards::default();
        let id = NodeId::new();
        // A Stop before the restart leaves nothing to restart.
        assert!(forwards.restart(id, target_named("db")).is_none());
        let Begin::Started(Started { seq: old_seq, .. }) = forwards.begin(id, target_named("db"))
        else {
            panic!("start");
        };
        let (old, new) = forwards.restart(id, target_named("db2")).unwrap();
        assert_eq!(old.seq, old_seq);
        assert_ne!(new.seq, old_seq);
        let info = forwards.info(id).unwrap();
        assert_eq!(
            (info.status, info.label.as_str()),
            (ForwardState::Starting, "db2")
        );
        // The old start can no longer touch the new entry.
        assert!(forwards.remove_if(id, old_seq).is_none());
        // Stop while the old forward is still stopping: it finds the new start, cancels it
        // and waits until the restart let go (of the old forward's port, too).
        let taken = forwards.take(id).unwrap();
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async move {
                let mut stop = Box::pin(taken.stop());
                let early = tokio::time::timeout(Duration::from_millis(100), &mut stop).await;
                assert!(early.is_err(), "the stop waits for the restart");
                assert!(new.cancel.is_cancelled());
                drop(new);
                tokio::time::timeout(Duration::from_secs(5), stop)
                    .await
                    .expect("stopped once the restart let go");
            });
        assert!(forwards.list().is_empty());
    }

    #[test]
    fn dismiss_only_removes_failed_forwards() {
        let forwards = Forwards::default();
        let (a, b) = (NodeId::new(), NodeId::new());
        let Begin::Started(Started { seq, .. }) = forwards.begin(a, target_named("a")) else {
            panic!("start");
        };
        forwards.begin(b, target_named("b"));
        assert!(forwards.dismiss(b).is_none());
        forwards
            .failed(a, seq, ApiError::new("auth_failed", "no"))
            .unwrap();
        let gone = forwards.dismiss(a).unwrap();
        assert_eq!(
            (gone.status, gone.label.as_str()),
            (ForwardState::Stopped, "a")
        );
        assert_eq!(forwards.list().len(), 1);
    }

    #[test]
    fn a_save_relabels_restarts_or_stops() {
        let host = ssh("nas");
        let other = ssh("vps");
        let fwd = node(Some(host.id), "db tunnel", NodeKind::PortForward(local()));
        let forwards = Forwards::default();
        let nodes = vec![host.clone(), other.clone(), fwd.clone()];
        forwards.begin(fwd.id, load_target(&nodes, fwd.id).unwrap());
        // Nothing changed.
        assert_eq!(forwards.reconcile(&nodes), Reconciled::default());
        // Renamed forward and renamed SSH host: only the texts.
        let renamed = Node {
            name: "postgres".into(),
            ..fwd.clone()
        };
        let host_renamed = Node {
            name: "nas2".into(),
            ..host.clone()
        };
        let nodes = vec![host_renamed, other.clone(), renamed];
        assert_eq!(
            forwards.reconcile(&nodes),
            Reconciled {
                relabeled: vec![fwd.id],
                ..Default::default()
            }
        );
        let info = forwards.info(fwd.id).unwrap();
        assert_eq!(info.label, "postgres");
        assert_eq!(info.endpoints, "127.0.0.1:8080 → db:5432 via nas2");
        // Another port: restart.
        let mut moved_port = local();
        moved_port.bind_port = 8081;
        let changed = Node {
            kind: NodeKind::PortForward(moved_port),
            ..fwd.clone()
        };
        assert_eq!(
            forwards.reconcile(&[host.clone(), other.clone(), changed]),
            Reconciled {
                restart: vec![fwd.id],
                ..Default::default()
            }
        );
        // Dragged under another SSH host: restart.
        let dragged = Node {
            parent: Some(other.id),
            ..fwd.clone()
        };
        assert_eq!(
            forwards.reconcile(&[host.clone(), other.clone(), dragged]),
            Reconciled {
                restart: vec![fwd.id],
                ..Default::default()
            }
        );
        // Turned into a group: stop.
        let group = Node {
            kind: NodeKind::Group,
            ..fwd.clone()
        };
        assert_eq!(
            forwards.reconcile(&[host, other, group]),
            Reconciled {
                stop: vec![fwd.id],
                ..Default::default()
            }
        );
    }

    #[test]
    fn deleting_an_ancestor_takes_its_forwards_along() {
        let host = ssh("nas");
        let group = node(Some(host.id), "g", NodeKind::Group);
        let inner = node(Some(group.id), "a", NodeKind::PortForward(local()));
        let direct = node(Some(host.id), "b", NodeKind::PortForward(local()));
        let other = ssh("vps");
        let elsewhere = node(Some(other.id), "c", NodeKind::PortForward(local()));
        let nodes = vec![
            host.clone(),
            group.clone(),
            inner.clone(),
            direct.clone(),
            other,
            elsewhere.clone(),
        ];
        let registered = vec![inner.id, direct.id, elsewhere.id];
        let mut under_host = forwards_under(&nodes, &registered, host.id);
        under_host.sort();
        let mut expected = vec![inner.id, direct.id];
        expected.sort();
        assert_eq!(under_host, expected);
        assert_eq!(
            forwards_under(&nodes, &registered, group.id),
            vec![inner.id]
        );
        assert_eq!(
            forwards_under(&nodes, &registered, direct.id),
            vec![direct.id]
        );
    }

    #[test]
    fn info_serializes_in_camel_case() {
        let forwards = Forwards::default();
        let id = NodeId::new();
        forwards.begin(id, target_named("db"));
        let json = serde_json::to_value(forwards.info(id).unwrap()).unwrap();
        assert_eq!(json["nodeId"], serde_json::json!(id));
        assert_eq!(json["status"], "starting");
        assert_eq!(json["connections"], 0);
        assert_eq!(json["lastError"], serde_json::Value::Null);
        assert_eq!(json["label"], "db");
        assert_eq!(json["endpoints"], "127.0.0.1:8080 → db:5432 via nas");
        assert_eq!(json["direction"], "local");
        assert_eq!(json["retryInMs"], serde_json::Value::Null);
        assert_eq!(json["error"], serde_json::Value::Null);
        let stopped = serde_json::to_value(forwards.take(id).unwrap().stopped(id)).unwrap();
        assert_eq!(stopped["status"], "stopped");
    }
}
