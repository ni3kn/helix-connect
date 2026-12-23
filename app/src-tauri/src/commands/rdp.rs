//! Remote desktop tabs: the transport (TCP or an SSH tunnel), the certificate check on
//! the vault's `rdp_certs`, and the session registry. The protocol itself lives in
//! helix-rdp.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use helix_core::{
    Node, NodeId, NodeKind, NodeValidationError, RdpConfig, SecretRef, executing_parent,
};
use helix_rdp::cert::{CertStore, cert_key, host_port};
use helix_rdp::{
    ArboardClipboard, CertCheck, DesktopSize, InputEvent, LockKeys, RdpError, RdpHandle, RdpParams,
    RdpSink, Security, clamp_scale, clamp_size,
};
use helix_vault::{SecretString, Vault};
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Manager, State};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use crate::error::{ApiError, ApiResult, rdp_error};
use crate::sessions::{SessionId, Sessions};
use crate::ssh::{self, SshLease};
use crate::state::{AppState, lock};

/// TCP connect and opening the tunnel each give up after this.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Asked for when the webview reports no usable size.
const FALLBACK_SIZE: DesktopSize = DesktopSize {
    width: 1024,
    height: 768,
};

/// US English, when the keyboard layout is unknown.
const DEFAULT_KLID: u32 = 0x0409;

/// One remote desktop tab.
pub struct RdpSession {
    /// Set right after registration; dropping it ends the session.
    handle: Option<RdpHandle>,
    /// Keeps the SSH connection of a tunnel open.
    _lease: Option<SshLease>,
}

/// An open in progress. `tombstone`: a cancel that arrived before the open started.
struct Opening {
    seq: u64,
    cancel: CancellationToken,
    tombstone: bool,
}

/// The RDP part of `AppState`.
#[derive(Default)]
pub struct RdpRegistry {
    pub sessions: Sessions<RdpSession>,
    /// Opens in progress by the webview's `open_id`, for `rdp_cancel`.
    opening: Mutex<HashMap<String, Opening>>,
    /// Numbers the opens, so one open only removes its own entry.
    open_seq: AtomicU64,
    /// Certificates the user was asked about, as (key, SHA-256 with colons). Only these
    /// can be trusted, so the webview cannot trust arbitrary certificates.
    presented: Mutex<HashSet<(String, String)>>,
}

impl RdpRegistry {
    /// Cancels every open and removes every session (a page reload).
    pub fn clear(&self) -> Vec<Arc<Mutex<RdpSession>>> {
        for (_, opening) in lock(&self.opening).drain() {
            opening.cancel.cancel();
        }
        lock(&self.presented).clear();
        self.sessions.clear()
    }

    /// Registers an open by its `open_id`. A cancel that came first (a tombstone) is reused,
    /// so the open sees it cancelled from the start. Returns the open's number and token.
    fn begin_open(&self, open_id: &str) -> (u64, CancellationToken) {
        let mut opening = lock(&self.opening);
        if let Some(entry) = opening.get(open_id).filter(|e| e.tombstone) {
            return (entry.seq, entry.cancel.clone());
        }
        let seq = self.open_seq.fetch_add(1, Ordering::Relaxed);
        let cancel = CancellationToken::new();
        opening.insert(
            open_id.to_string(),
            Opening {
                seq,
                cancel: cancel.clone(),
                tombstone: false,
            },
        );
        (seq, cancel)
    }

    /// Forgets the open, unless a newer open took the `open_id` over.
    fn finish_open(&self, open_id: &str, seq: u64) {
        let mut opening = lock(&self.opening);
        if opening.get(open_id).is_some_and(|e| e.seq == seq) {
            opening.remove(open_id);
        }
    }

    /// Cancels the open; for one that has not started yet, leaves a cancelled token behind.
    fn cancel_open(&self, open_id: &str) {
        let mut opening = lock(&self.opening);
        match opening.get(open_id) {
            Some(entry) => entry.cancel.cancel(),
            None => {
                let cancel = CancellationToken::new();
                cancel.cancel();
                let seq = self.open_seq.fetch_add(1, Ordering::Relaxed);
                opening.insert(
                    open_id.to_string(),
                    Opening {
                        seq,
                        cancel,
                        tombstone: true,
                    },
                );
            }
        }
    }

    fn note_presented(&self, key: &str, sha256: &str) {
        lock(&self.presented).insert((key.to_string(), sha256.to_string()));
    }

    /// True (and forgotten) if the server under `key` presented this certificate.
    fn take_presented(&self, key: &str, sha256: &str) -> bool {
        lock(&self.presented).remove(&(key.to_string(), sha256.to_string()))
    }
}

/// At exit: asks every desktop session to close and waits until each one has said goodbye
/// to its server (or given up; the session itself bounds that at about a second).
/// Dropping a `RdpSession` alone would only queue the goodbye, and the process may end
/// before the session task sends it.
pub(crate) async fn close_all(sessions: Vec<Arc<Mutex<RdpSession>>>) {
    let handles: Vec<RdpHandle> = sessions
        .iter()
        .filter_map(|session| lock(session).handle.clone())
        .collect();
    drop(sessions);
    for handle in &handles {
        handle.close();
    }
    let mut waits = tokio::task::JoinSet::new();
    for handle in handles {
        waits.spawn(async move { handle.closed().await });
    }
    waits.join_all().await;
}

/// What `rdp_open` gives the tab.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RdpOpened {
    pub session_id: SessionId,
    pub security: Security,
    /// The size the server chose.
    pub size: DesktopSize,
    /// False for a fixed size: the tab only scales.
    pub resizable: bool,
    /// Why the typed password could not be saved, when `savePassword` was asked.
    pub password_save_error: Option<String>,
}

/// A remote desktop entry, read from the vault up front.
struct Target {
    id: NodeId,
    cfg: RdpConfig,
    /// The SSH host to tunnel through: its node, host and port.
    via: Option<(NodeId, String, u16)>,
    stored_password: Option<SecretString>,
    /// The trusted certificates when the open started.
    certs: CertStore,
}

impl Target {
    fn cert_key(&self) -> String {
        rdp_cert_key(&self.cfg, self.via.as_ref())
    }
}

fn rdp_cert_key(cfg: &RdpConfig, via: Option<&(NodeId, String, u16)>) -> String {
    cert_key(
        &cfg.host,
        cfg.port,
        via.map(|(_, host, port)| (host.as_str(), *port)),
    )
}

/// The entry `id` and the SSH host it connects through (`None`: directly).
fn load_target(vault: &Vault, id: NodeId) -> ApiResult<Target> {
    let nodes = vault.load_nodes()?;
    let (cfg, via) = entry(&nodes, id)?;
    // A password that is gone from the vault is asked for again.
    let stored_password = cfg
        .password
        .and_then(|secret| vault.get_secret(secret).ok());
    Ok(Target {
        id,
        cfg,
        via,
        stored_password,
        certs: cert_store(vault)?,
    })
}

fn cert_store(vault: &Vault) -> ApiResult<CertStore> {
    CertStore::from_json(&vault.rdp_certs()?)
        .map_err(|e| ApiError::new("vault_corrupt", format!("Could not read rdp_certs: {e}")))
}

#[allow(clippy::type_complexity)]
fn entry(nodes: &[Node], id: NodeId) -> ApiResult<(RdpConfig, Option<(NodeId, String, u16)>)> {
    let node = nodes
        .iter()
        .find(|n| n.id == id)
        .ok_or_else(|| ApiError::new("not_found", "Entry does not exist"))?;
    let NodeKind::Rdp(cfg) = &node.kind else {
        return Err(ApiError::new(
            "unsupported",
            "This entry is not a remote desktop",
        ));
    };
    let parent = executing_parent(nodes, id)?.and_then(|p| nodes.iter().find(|n| n.id == p));
    let via = match parent.map(|p| (p.id, &p.kind)) {
        None => None,
        Some((ssh_id, NodeKind::Ssh(ssh))) => Some((ssh_id, ssh.host.clone(), ssh.port)),
        Some(_) => {
            return Err(ApiError::new(
                "invalid",
                NodeValidationError::RdpUnderNonSsh.to_string(),
            ));
        }
    };
    Ok((cfg.clone(), via))
}

/// Checks the server's certificate against the certificates trusted when the open
/// started (a trust in the prompt is followed by a new open).
struct RdpCerts {
    app: AppHandle,
    store: CertStore,
    key: String,
}

impl CertCheck for RdpCerts {
    fn check(&self, cert_der: &[u8]) -> Result<(), RdpError> {
        let checked = self.store.check(&self.key, cert_der);
        if let Err(RdpError::CertUnknown(details) | RdpError::CertChanged(details)) = &checked {
            self.app
                .state::<AppState>()
                .rdp
                .note_presented(&details.key, &details.sha256);
        }
        checked
    }
}

/// Sends the session's messages to the tab.
struct Sink {
    app: AppHandle,
    id: SessionId,
    on_data: Channel<InvokeResponseBody>,
    on_ended: Channel<Option<ApiError>>,
}

impl RdpSink for Sink {
    fn send(&self, msg: Vec<u8>) {
        let _ = self.on_data.send(InvokeResponseBody::Raw(msg));
    }

    fn closed(&self, why: Option<RdpError>) {
        // Still registered: the session ended by itself. A close from the tab (or a
        // reload) removed it already, and then nobody listens.
        let registered = self
            .app
            .state::<AppState>()
            .rdp
            .sessions
            .remove(self.id)
            .is_some();
        if registered {
            let _ = self.on_ended.send(why.map(rdp_error));
        }
    }
}

fn cancelled() -> ApiError {
    ApiError::new("cancelled", "Cancelled")
}

fn unreachable(cfg: &RdpConfig, reason: &str) -> ApiError {
    ApiError::new(
        "rdp_unreachable",
        format!("Can't reach {} ({reason})", host_port(&cfg.host, cfg.port)),
    )
}

/// The KLID the server expects for a keyboard layout: the layout id Windows reports as eight
/// hex digits, e.g. "00020409" for US International.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_klid(name: &str) -> Option<u32> {
    if name.len() != 8 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(name, 16).ok()
}

/// The keyboard layout to announce (KLID), so the server maps scancodes like this computer.
/// Read on the main thread: a worker thread reports its own default layout, not the one
/// of the window. Falls back to US English.
#[cfg(windows)]
async fn keyboard_layout(app: &AppHandle) -> u32 {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutNameW;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let queued = app.run_on_main_thread(move || {
        let mut name = [0u16; 9];
        // SAFETY: `name` is the KL_NAMELENGTH buffer the call fills.
        let klid = unsafe { GetKeyboardLayoutNameW(&mut name) }
            .ok()
            .and_then(|()| parse_klid(&String::from_utf16_lossy(&name[..8])));
        let _ = tx.send(klid);
    });
    match queued {
        Ok(()) => rx.await.ok().flatten().unwrap_or(DEFAULT_KLID),
        Err(_) => DEFAULT_KLID,
    }
}

#[cfg(not(windows))]
async fn keyboard_layout(_app: &AppHandle) -> u32 {
    DEFAULT_KLID
}

/// Connects a remote desktop entry. `size` is the tab's size in device pixels and `scale`
/// its DPI scale in percent; a fixed size from the entry wins. `password`: typed in the
/// prompt (else the stored one, else `rdp_password_required` after the certificate
/// check). `save_password`: store a typed password once the sign-in worked.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn rdp_open(
    app: AppHandle,
    state: State<'_, AppState>,
    node_id: NodeId,
    open_id: String,
    size: DesktopSize,
    scale: u32,
    password: Option<String>,
    save_password: bool,
    on_data: Channel<InvokeResponseBody>,
    on_ended: Channel<Option<ApiError>>,
) -> ApiResult<RdpOpened> {
    state.require_unlocked()?;
    let epoch = state.rdp.sessions.epoch();
    let target = state.with_vault(|vault| load_target(vault, node_id))?;
    let (seq, cancel) = state.rdp.begin_open(&open_id);
    let klid = keyboard_layout(&app).await;
    let opened = open(
        &app,
        &state,
        epoch,
        target,
        size,
        scale,
        password.filter(|p| !p.is_empty()).map(SecretString::from),
        save_password,
        on_data,
        on_ended,
        cancel,
        klid,
    )
    .await;
    state.rdp.finish_open(&open_id, seq);
    opened
}

#[allow(clippy::too_many_arguments)]
async fn open(
    app: &AppHandle,
    state: &AppState,
    epoch: u64,
    target: Target,
    size: DesktopSize,
    scale: u32,
    typed: Option<SecretString>,
    save_password: bool,
    on_data: Channel<InvokeResponseBody>,
    on_ended: Channel<Option<ApiError>>,
    cancel: CancellationToken,
    klid: u32,
) -> ApiResult<RdpOpened> {
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let cfg = &target.cfg;
    let (stream, lease): (Box<dyn helix_rdp::Stream>, Option<SshLease>) = match &target.via {
        None => {
            let tcp = tokio::select! {
                tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((cfg.host.as_str(), cfg.port))) => tcp,
                () = cancel.cancelled() => return Err(cancelled()),
            };
            let tcp = match tcp {
                Err(_) => return Err(unreachable(cfg, "timed out")),
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                    return Err(unreachable(cfg, "connection refused"));
                }
                Ok(Err(e)) => return Err(unreachable(cfg, &e.to_string())),
                Ok(Ok(tcp)) => tcp,
            };
            let _ = tcp.set_nodelay(true);
            (Box::new(tcp), None)
        }
        Some((ssh_id, ssh_host, _)) => {
            // Unknown or changed host keys come back as host_key_*, like for terminals.
            let lease = tokio::select! {
                lease = ssh::acquire(state, *ssh_id) => lease?,
                () = cancel.cancelled() => return Err(cancelled()),
            };
            let tunnel = tokio::select! {
                tunnel = tokio::time::timeout(CONNECT_TIMEOUT, lease.client.open_tunnel(&cfg.host, cfg.port)) => tunnel,
                () = cancel.cancelled() => return Err(cancelled()),
            };
            let tunnel = match tunnel {
                Err(_) => {
                    return Err(ApiError::new(
                        "rdp_unreachable",
                        format!(
                            "Can't reach {} through {ssh_host} (timed out)",
                            host_port(&cfg.host, cfg.port)
                        ),
                    ));
                }
                Ok(Err(helix_ssh::SshError::Protocol(e)))
                    if format!("{e:?}").starts_with("ChannelOpenFailure") =>
                {
                    return Err(ApiError::new(
                        "rdp_tunnel_refused",
                        format!(
                            "{ssh_host} refused to forward to {}",
                            host_port(&cfg.host, cfg.port)
                        ),
                    ));
                }
                Ok(Err(e)) => return Err(e.into()),
                Ok(Ok(tunnel)) => tunnel,
            };
            (Box::new(tunnel), Some(lease))
        }
    };

    let fixed = cfg.width.zip(cfg.height);
    let wanted = match fixed {
        Some((w, h)) => clamp_size(w.into(), h.into()),
        None => clamp_size(size.width.into(), size.height.into()),
    }
    .unwrap_or(FALLBACK_SIZE);
    let check = Arc::new(RdpCerts {
        app: app.clone(),
        store: target.certs.clone(),
        key: target.cert_key(),
    });
    let params = RdpParams {
        server_name: cfg.host.clone(),
        user: cfg.user.clone(),
        domain: cfg.domain.clone(),
        password: typed.clone().or(target.stored_password.clone()),
        size: wanted,
        scale: clamp_scale(scale),
        keyboard_layout: klid,
    };
    // Spawned: the connect future owns everything, so it is `'static + Send`.
    let connected =
        tauri::async_runtime::spawn(helix_rdp::connect(stream, params, check, cancel.clone()))
            .await
            .map_err(|e| ApiError::new("rdp_protocol", format!("RDP error: {e}")))?
            .map_err(rdp_error)?;

    // A cancel may have come while the connection finished: nothing is saved or kept.
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    // With NLA the server checked the password before this point; with TLS it checks it
    // after connecting, so then the typed password is saved as it was typed.
    let password_save_error = match &typed {
        Some(password) if save_password => remember_password(state, target.id, password)
            .err()
            .map(|e| e.message),
        _ => None,
    };

    let security = connected.security();
    let size = connected.size();
    let session = RdpSession {
        handle: None,
        _lease: lease,
    };
    // Connecting took a while: the vault may have locked, or the page reloaded.
    let inserted = if state.is_unlocked() {
        state.rdp.sessions.insert_if_current(epoch, session).ok()
    } else {
        None
    };
    if cancel.is_cancelled() {
        if let Some(id) = inserted {
            state.rdp.sessions.remove(id);
        }
        return Err(cancelled());
    }
    let Some(id) = inserted else {
        return Err(if state.is_unlocked() {
            ApiError::new("cancelled", "The tab was closed while connecting")
        } else {
            ApiError::new("vault_locked", "The vault is locked")
        });
    };
    let sink = Sink {
        app: app.clone(),
        id,
        on_data,
        on_ended,
    };
    let handle = connected.run(sink, Box::new(ArboardClipboard::new()), fixed.is_none());
    // Gone already (closed meanwhile): dropping the handle ends the session.
    let _ = state.rdp.sessions.with(id, |s| {
        s.handle = Some(handle);
        Ok(())
    });
    Ok(RdpOpened {
        session_id: id,
        security,
        size,
        resizable: fixed.is_none(),
        password_save_error,
    })
}

/// Stores `password` for the entry, under its password reference (a new one if it has
/// none yet).
fn remember_password(state: &AppState, id: NodeId, password: &SecretString) -> ApiResult<()> {
    state.with_vault(|vault| {
        let mut node = vault
            .load_nodes()?
            .into_iter()
            .find(|n| n.id == id)
            .ok_or_else(|| ApiError::new("not_found", "Entry does not exist"))?;
        if let NodeKind::Rdp(cfg) = &mut node.kind {
            cfg.password.get_or_insert_with(SecretRef::new);
        }
        crate::commands::nodes::save(vault, node, Some(password)).map(|_| ())
    })
}

/// Stops an `rdp_open` that is still connecting.
#[tauri::command]
pub fn rdp_cancel(state: State<'_, AppState>, open_id: String) {
    state.rdp.cancel_open(&open_id);
}

fn with_handle(state: &AppState, id: SessionId, f: impl FnOnce(&RdpHandle)) -> ApiResult<()> {
    state.rdp.sessions.with(id, |s| {
        if let Some(handle) = &s.handle {
            f(handle);
        }
        Ok(())
    })
}

// Sync on purpose, like `term_input`: sync commands run in invocation order, so keys never
// overtake each other. The body only queues.
#[tauri::command]
pub fn rdp_input(
    state: State<'_, AppState>,
    session_id: SessionId,
    events: Vec<InputEvent>,
) -> ApiResult<()> {
    // Sessions keep running while locked, but nobody may type into them.
    state.require_unlocked()?;
    state.touch();
    with_handle(&state, session_id, |h| h.input(events))
}

/// The tab drew the last frame. Allowed while locked: it only lets the next frame come.
#[tauri::command]
pub fn rdp_ack(state: State<'_, AppState>, session_id: SessionId) -> ApiResult<()> {
    with_handle(&state, session_id, RdpHandle::ack)
}

/// The tab's new size in device pixels; a 0×0 size (a hidden tab) is ignored.
#[tauri::command(async)]
pub fn rdp_resize(
    state: State<'_, AppState>,
    session_id: SessionId,
    size: DesktopSize,
    scale: u32,
) -> ApiResult<()> {
    let Some(size) = clamp_size(size.width.into(), size.height.into()) else {
        return Ok(());
    };
    with_handle(&state, session_id, |h| h.resize(size, clamp_scale(scale)))
}

/// The canvas got the focus: the lock keys, and the local clipboard is offered.
#[tauri::command]
pub fn rdp_focus(
    state: State<'_, AppState>,
    session_id: SessionId,
    locks: LockKeys,
) -> ApiResult<()> {
    state.require_unlocked()?;
    with_handle(&state, session_id, |h| h.focus(locks))
}

/// The canvas lost the focus: every key and button goes up.
#[tauri::command]
pub fn rdp_blur(state: State<'_, AppState>, session_id: SessionId) -> ApiResult<()> {
    with_handle(&state, session_id, RdpHandle::blur)
}

#[tauri::command(async)]
pub fn rdp_close(state: State<'_, AppState>, session_id: SessionId) {
    // Dropping the handle makes the session say goodbye to the server and stop.
    state.rdp.sessions.remove(session_id);
}

/// Stores the certificate the user confirmed in the prompt. `replace`: the stored one
/// changed and the user chose to replace it; otherwise nothing may be stored yet.
#[tauri::command(async)]
pub fn rdp_cert_trust(
    state: State<'_, AppState>,
    node_id: NodeId,
    fingerprint: String,
    replace: bool,
) -> ApiResult<()> {
    trust_certificate(&state, node_id, &fingerprint, replace)
}

fn trust_certificate(
    state: &AppState,
    node_id: NodeId,
    fingerprint: &str,
    replace: bool,
) -> ApiResult<()> {
    let io = |e: std::io::Error| ApiError::new("io", format!("Could not update rdp_certs: {e}"));
    // with_vault holds the vault lock, which also serialises rdp_certs writes.
    state.with_vault(|vault| {
        let (cfg, via) = entry(&vault.load_nodes()?, node_id)?;
        let key = rdp_cert_key(&cfg, via.as_ref());
        let mut store = cert_store(vault)?;
        // Checked before the presented certificate is taken, so a rejected trust keeps it.
        if !replace && let Some(stored) = store.get(&key) {
            // Another tab trusted the same certificate meanwhile: nothing left to do.
            let same = fingerprint
                .chars()
                .filter(|c| *c != ':')
                .collect::<String>()
                .eq_ignore_ascii_case(stored);
            if same {
                state.rdp.take_presented(&key, fingerprint);
                return Ok(());
            }
            return Err(ApiError::new(
                "invalid",
                "A certificate is stored for this server already",
            ));
        }
        if !state.rdp.take_presented(&key, fingerprint) {
            return Err(ApiError::new(
                "invalid_key",
                "Only a certificate the server presented in this session can be trusted; connect again",
            ));
        }
        store.set(&key, fingerprint).map_err(io)?;
        Ok(vault.save_rdp_certs(&store.to_json())?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rdp_node(parent: Option<NodeId>) -> Node {
        Node {
            id: NodeId::new(),
            parent,
            name: "win11".into(),
            tags: vec![],
            kind: NodeKind::Rdp(RdpConfig {
                host: "win11".into(),
                port: 3389,
                user: "jan".into(),
                password: None,
                domain: None,
                width: None,
                height: None,
            }),
        }
    }

    fn ssh_node() -> Node {
        Node {
            id: NodeId::new(),
            parent: None,
            name: "bastion".into(),
            tags: vec![],
            kind: NodeKind::Ssh(helix_core::SshConfig {
                host: "fe80::1".into(),
                port: 22,
                user: "root".into(),
                auth: helix_core::AuthMethod::Agent,
            }),
        }
    }

    #[test]
    fn the_certificate_key_names_the_tunnel() {
        let direct = rdp_node(None);
        let (cfg, via) = entry(std::slice::from_ref(&direct), direct.id).unwrap();
        assert_eq!(rdp_cert_key(&cfg, via.as_ref()), "win11:3389");

        let ssh = ssh_node();
        let group = Node {
            id: NodeId::new(),
            parent: Some(ssh.id),
            name: "lab".into(),
            tags: vec![],
            kind: NodeKind::Group,
        };
        let tunneled = rdp_node(Some(group.id));
        let nodes = vec![ssh.clone(), group, tunneled.clone()];
        let (cfg, via) = entry(&nodes, tunneled.id).unwrap();
        assert_eq!(via.as_ref().map(|v| v.0), Some(ssh.id));
        assert_eq!(
            rdp_cert_key(&cfg, via.as_ref()),
            "win11:3389 via [fe80::1]:22"
        );
    }

    #[test]
    fn only_remote_desktops_can_be_opened() {
        let ssh = ssh_node();
        assert_eq!(
            entry(std::slice::from_ref(&ssh), ssh.id).unwrap_err().code,
            "unsupported"
        );
        assert_eq!(entry(&[], NodeId::new()).unwrap_err().code, "not_found");
    }

    #[test]
    fn a_desktop_under_a_missing_host_never_connects_directly() {
        let orphan = rdp_node(Some(NodeId::new()));
        let via = entry(std::slice::from_ref(&orphan), orphan.id).map(|(_, via)| via);
        assert_eq!(via.unwrap_err().code, "not_found");
    }

    #[test]
    fn only_presented_certificates_can_be_taken_once() {
        let registry = RdpRegistry::default();
        assert!(!registry.take_presented("win11:3389", "AB"));
        registry.note_presented("win11:3389", "AB");
        assert!(!registry.take_presented("win11:3390", "AB"));
        assert!(registry.take_presented("win11:3389", "AB"));
        assert!(!registry.take_presented("win11:3389", "AB"));
    }

    #[test]
    fn clear_cancels_opens_and_forgets_certificates() {
        let registry = RdpRegistry::default();
        let (_, cancel) = registry.begin_open("a");
        registry.note_presented("win11:3389", "AB");
        assert!(registry.clear().is_empty());
        assert!(cancel.is_cancelled());
        assert!(!registry.take_presented("win11:3389", "AB"));
    }

    #[test]
    fn a_cancel_before_the_open_is_not_lost() {
        let registry = RdpRegistry::default();
        registry.cancel_open("a");
        let (seq, cancel) = registry.begin_open("a");
        assert!(cancel.is_cancelled());
        registry.finish_open("a", seq);
        // Gone again: a later open under the same id starts fresh.
        assert!(!registry.begin_open("a").1.is_cancelled());
    }

    #[test]
    fn a_cancel_during_the_open_reaches_its_token() {
        let registry = RdpRegistry::default();
        let (_, cancel) = registry.begin_open("a");
        registry.cancel_open("a");
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn an_open_only_removes_its_own_entry() {
        let registry = RdpRegistry::default();
        let (first, _) = registry.begin_open("a");
        let (second, token) = registry.begin_open("a");
        registry.finish_open("a", first);
        registry.cancel_open("a");
        assert!(token.is_cancelled());
        registry.finish_open("a", second);
        assert!(lock(&registry.opening).is_empty());
    }

    #[test]
    fn keyboard_layout_names_are_parsed() {
        assert_eq!(parse_klid("00020409"), Some(0x0002_0409));
        assert_eq!(parse_klid("00000413"), Some(0x0413));
        assert_eq!(parse_klid("garbage!"), None);
        assert_eq!(parse_klid("413"), None);
        assert_eq!(parse_klid(""), None);
    }

    fn unlocked_state(dir: &tempfile::TempDir) -> (AppState, tokio::runtime::Runtime, NodeId) {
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
            helix_vault::KdfParams::INSECURE_FAST,
        )
        .unwrap();
        let node = rdp_node(None);
        vault.save_node(&node).unwrap();
        state.set_vault(Some(vault));
        (state, runtime, node.id)
    }

    const FINGERPRINT: &str = "AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89";

    fn stored(state: &AppState) -> Option<String> {
        state
            .with_vault(|v| {
                let store = CertStore::from_json(&v.rdp_certs().unwrap()).unwrap();
                Ok(store.get("win11:3389").map(str::to_string))
            })
            .unwrap()
    }

    #[test]
    fn trust_rejects_a_certificate_never_presented() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _runtime, id) = unlocked_state(&dir);
        let err = trust_certificate(&state, id, FINGERPRINT, false).unwrap_err();
        assert_eq!(err.code, "invalid_key");
        assert_eq!(stored(&state), None);
    }

    #[test]
    fn trust_stores_the_fingerprint_lower_case_without_colons() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _runtime, id) = unlocked_state(&dir);
        state.rdp.note_presented("win11:3389", FINGERPRINT);
        trust_certificate(&state, id, FINGERPRINT, false).unwrap();
        assert_eq!(
            stored(&state).as_deref(),
            Some("abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789")
        );
    }

    #[test]
    fn trusting_the_stored_certificate_again_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _runtime, id) = unlocked_state(&dir);
        state.rdp.note_presented("win11:3389", FINGERPRINT);
        trust_certificate(&state, id, FINGERPRINT, false).unwrap();
        // A second tab (or a prompt that stayed open) presents the same certificate.
        state.rdp.note_presented("win11:3389", FINGERPRINT);
        trust_certificate(&state, id, FINGERPRINT, false).unwrap();
        assert!(!state.rdp.take_presented("win11:3389", FINGERPRINT));
        assert!(stored(&state).unwrap().starts_with("abcdef"));
    }

    #[test]
    fn a_rejected_trust_keeps_the_presented_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _runtime, id) = unlocked_state(&dir);
        state.rdp.note_presented("win11:3389", FINGERPRINT);
        trust_certificate(&state, id, FINGERPRINT, false).unwrap();
        let other = FINGERPRINT.replace("AB", "11");
        state.rdp.note_presented("win11:3389", &other);
        let err = trust_certificate(&state, id, &other, false).unwrap_err();
        assert_eq!(err.code, "invalid");
        // Still offered: replacing now works.
        trust_certificate(&state, id, &other, true).unwrap();
        assert!(stored(&state).unwrap().starts_with("11cdef"));
    }
}
