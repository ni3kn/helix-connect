//! Port forwards (`helix_ssh::forward`) against the in-process server: local, dynamic
//! (SOCKS5) and remote forwards, and the supervisor's reconnects.

mod support;

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use helix_ssh::forward::{
    Backoff, ConnectFailure, Connector, ForwardError, ForwardHandle, ForwardKind, ForwardOptions,
    ForwardSink, ForwardSpec, ForwardStatus, start_with,
};
use helix_ssh::{ConnectOptions, Credentials, KnownHosts, SshClient, Target, Via};
use secrecy::SecretString;
use support::{Observed, PASSWORD, ServerOptions, TestServer, USER, wait_for};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};

const WAIT: Duration = Duration::from_secs(10);

/// What the sink heard, simplified for assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Heard {
    Active,
    Reconnecting { attempt: u32, reason: String },
    WaitingForUnlock,
    Failed(String),
    Other(String),
    Connections(u32, Option<String>),
}

struct Sink(mpsc::UnboundedSender<Heard>);

impl ForwardSink<String> for Sink {
    fn status(&self, status: ForwardStatus<String>) {
        let heard = match status {
            ForwardStatus::Active => Heard::Active,
            ForwardStatus::Reconnecting {
                attempt, reason, ..
            } => Heard::Reconnecting { attempt, reason },
            ForwardStatus::WaitingForUnlock => Heard::WaitingForUnlock,
            ForwardStatus::Failed { error } => Heard::Failed(error.to_string()),
            other => Heard::Other(format!("{other:?}")),
        };
        let _ = self.0.send(heard);
    }
    fn connections(&self, open: u32, last_error: Option<String>) {
        let _ = self.0.send(Heard::Connections(open, last_error));
    }
}

/// The next status the sink heard (connection reports are skipped).
async fn next_status(rx: &mut mpsc::UnboundedReceiver<Heard>) -> Heard {
    loop {
        let heard = tokio::time::timeout(WAIT, rx.recv())
            .await
            .expect("a status within 10 s")
            .expect("sink alive");
        if !matches!(heard, Heard::Connections(..)) {
            return heard;
        }
    }
}

/// Waits for a connection report that matches.
async fn connections_until(
    rx: &mut mpsc::UnboundedReceiver<Heard>,
    wanted: impl Fn(u32, &Option<String>) -> bool,
) -> (u32, Option<String>) {
    loop {
        let heard = tokio::time::timeout(WAIT, rx.recv())
            .await
            .expect("a report within 10 s")
            .expect("sink alive");
        if let Heard::Connections(open, error) = heard
            && wanted(open, &error)
        {
            return (open, error);
        }
    }
}

/// A scripted answer for the next `connect`.
#[derive(Debug, Clone, Copy)]
enum Script {
    Retry,
    Locked,
    Fatal,
}

/// A connection the test can count, like a pool lease. Records how many cancels the
/// server had seen when it was released.
struct Lease {
    client: SshClient,
    live: Arc<AtomicUsize>,
    observed: Arc<Mutex<Observed>>,
    cancels_at_release: Arc<Mutex<Vec<usize>>>,
}

impl std::ops::Deref for Lease {
    type Target = SshClient;
    fn deref(&self) -> &SshClient {
        &self.client
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let cancels = self.observed.lock().unwrap().cancels.len();
        self.cancels_at_release.lock().unwrap().push(cancels);
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Clone)]
struct TestConnector {
    port: u16,
    known_hosts: KnownHosts,
    observed: Arc<Mutex<Observed>>,
    script: Arc<Mutex<VecDeque<Script>>>,
    unlocked: watch::Receiver<bool>,
    connects: Arc<AtomicUsize>,
    live: Arc<AtomicUsize>,
    cancels_at_release: Arc<Mutex<Vec<usize>>>,
}

impl Connector for TestConnector {
    type Conn = Lease;
    type Error = String;

    async fn connect(&self) -> Result<Lease, ConnectFailure<String>> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        let scripted = self.script.lock().unwrap().pop_front();
        match scripted {
            Some(Script::Retry) => return Err(ConnectFailure::Retry("scripted retry".into())),
            Some(Script::Locked) => return Err(ConnectFailure::Locked),
            Some(Script::Fatal) => {
                return Err(ConnectFailure::Fatal("host key changed".into()));
            }
            None => {}
        }
        let client = SshClient::connect(
            &Target {
                host: "127.0.0.1".into(),
                port: self.port,
                user: USER.into(),
            },
            Via::Direct,
            &self.known_hosts,
            &Credentials::Password(SecretString::from(PASSWORD.to_string())),
            &ConnectOptions::default(),
        )
        .await
        .map_err(|e| ConnectFailure::Retry(e.to_string()))?;
        self.live.fetch_add(1, Ordering::SeqCst);
        Ok(Lease {
            client,
            live: self.live.clone(),
            observed: self.observed.clone(),
            cancels_at_release: self.cancels_at_release.clone(),
        })
    }

    async fn unlocked(&self) {
        let mut unlocked = self.unlocked.clone();
        let _ = unlocked.wait_for(|u| *u).await;
    }
}

/// A server, a connector for it and the sink's receiver.
struct Rig {
    server: TestServer,
    connector: TestConnector,
    unlock: watch::Sender<bool>,
    _dir: tempfile::TempDir,
}

async fn rig(options: ServerOptions) -> Rig {
    let server = support::start(50, options).await;
    let dir = tempfile::tempdir().unwrap();
    let mut known_hosts = KnownHosts::load(&dir.path().join("known_hosts")).unwrap();
    known_hosts
        .add("127.0.0.1", server.port, &server.host_key)
        .unwrap();
    let (unlock, unlocked) = watch::channel(true);
    let connector = TestConnector {
        port: server.port,
        known_hosts,
        observed: server.observed.clone(),
        script: Arc::default(),
        unlocked,
        connects: Arc::default(),
        live: Arc::default(),
        cancels_at_release: Arc::default(),
    };
    Rig {
        server,
        connector,
        unlock,
        _dir: dir,
    }
}

fn fast() -> ForwardOptions {
    ForwardOptions {
        backoff: Backoff::new(vec![Duration::from_millis(20), Duration::from_millis(40)]),
        health_check: Duration::from_millis(20),
        handshake_timeout: Duration::from_secs(2),
        cancel_timeout: Duration::from_secs(2),
        report_every: Duration::from_millis(10),
    }
}

/// A free port on 127.0.0.1 (bound and released).
async fn free_port() -> u16 {
    support::closed_port().await
}

fn spec(kind: ForwardKind, bind_address: &str, bind_port: u16) -> ForwardSpec {
    ForwardSpec {
        kind,
        bind_address: bind_address.into(),
        bind_port,
        via: "nas".into(),
    }
}

async fn started(rig: &Rig, spec: ForwardSpec) -> (ForwardHandle, mpsc::UnboundedReceiver<Heard>) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let handle = start_with(spec, fast(), rig.connector.clone(), Sink(tx))
        .await
        .unwrap_or_else(|e| panic!("start failed: {e}"));
    assert_eq!(next_status(&mut rx).await, Heard::Active);
    (handle, rx)
}

/// Sends `ping` to `addr` and expects it back.
async fn ping(addr: impl tokio::net::ToSocketAddrs) {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(b"ping").await.unwrap();
    let mut answer = [0u8; 4];
    tokio::time::timeout(WAIT, tcp.read_exact(&mut answer))
        .await
        .expect("an answer within 10 s")
        .unwrap();
    assert_eq!(&answer, b"ping");
}

/// Reads until the peer closes; true if it did within 10 s.
async fn closed_by_peer(tcp: &mut TcpStream) -> bool {
    let mut buf = [0u8; 64];
    loop {
        match tokio::time::timeout(WAIT, tcp.read(&mut buf)).await {
            Ok(Ok(0)) | Ok(Err(_)) => return true,
            Ok(Ok(_)) => continue,
            Err(_) => return false,
        }
    }
}

fn local(host: &str, port: u16) -> ForwardKind {
    ForwardKind::Local {
        host: host.into(),
        port,
    }
}

// ---- Local (-L) ----

#[tokio::test]
async fn local_forward_carries_bytes_both_ways_and_counts_connections() {
    let rig = rig(ServerOptions::default()).await;
    let echo = support::echo_server().await;
    let port = free_port().await;
    let (handle, mut rx) = started(&rig, spec(local("127.0.0.1", echo), "127.0.0.1", port)).await;
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    tcp.write_all(b"hello").await.unwrap();
    let mut answer = [0u8; 5];
    tcp.read_exact(&mut answer).await.unwrap();
    assert_eq!(&answer, b"hello");
    connections_until(&mut rx, |open, _| open == 1).await;
    drop(tcp);
    connections_until(&mut rx, |open, _| open == 0).await;
    handle.stop().await;
}

#[tokio::test]
async fn local_forward_to_a_refused_target_reports_it_and_stays_active() {
    let rig = rig(ServerOptions::default()).await;
    let closed = support::closed_port().await;
    let port = free_port().await;
    let (handle, mut rx) = started(&rig, spec(local("127.0.0.1", closed), "127.0.0.1", port)).await;
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    assert!(closed_by_peer(&mut tcp).await);
    let expected = format!("nas couldn't reach 127.0.0.1:{closed}");
    connections_until(&mut rx, |_, e| e.as_deref() == Some(&expected)).await;
    // Still active: the listener keeps accepting, and no status other than Active came.
    let mut again = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    assert!(closed_by_peer(&mut again).await);
    while let Ok(heard) = rx.try_recv() {
        assert!(matches!(heard, Heard::Connections(..)), "{heard:?}");
    }
    handle.stop().await;
}

#[tokio::test]
async fn a_port_in_use_fails_before_connecting() {
    let rig = rig(ServerOptions::default()).await;
    let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = taken.local_addr().unwrap().port();
    let (tx, _rx) = mpsc::unbounded_channel();
    let err = start_with(
        spec(local("127.0.0.1", 1), "127.0.0.1", port),
        fast(),
        rig.connector.clone(),
        Sink(tx),
    )
    .await
    .err()
    .expect("bind fails");
    match err {
        ForwardError::Bind { endpoint, reason } => {
            assert_eq!(endpoint, format!("127.0.0.1:{port}"));
            assert_eq!(reason, "address in use");
        }
        other => panic!("expected Bind, got {other:?}"),
    }
    assert_eq!(rig.connector.connects.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_failed_first_connect_is_returned_and_frees_the_port() {
    let rig = rig(ServerOptions::default()).await;
    let port = free_port().await;
    for (script, expected) in [
        (Script::Retry, "scripted retry"),
        (Script::Fatal, "host key changed"),
        (Script::Locked, "The vault is locked"),
    ] {
        rig.connector.script.lock().unwrap().push_back(script);
        let (tx, _rx) = mpsc::unbounded_channel();
        let err = start_with(
            spec(local("127.0.0.1", 1), "127.0.0.1", port),
            fast(),
            rig.connector.clone(),
            Sink(tx),
        )
        .await
        .err()
        .expect("connect fails");
        assert_eq!(err.to_string(), expected);
        // Not waited for, not retried: one connect per start.
        TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    }
    assert_eq!(rig.connector.connects.load(Ordering::SeqCst), 3);
}

// ---- Dynamic (-D, SOCKS5) ----

/// A SOCKS5 CONNECT; returns the stream after a successful reply, or the reply code.
async fn socks_connect(proxy: u16, atyp_and_address: &[u8], port: u16) -> Result<TcpStream, u8> {
    let mut tcp = TcpStream::connect(("127.0.0.1", proxy)).await.unwrap();
    tcp.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0u8; 2];
    tcp.read_exact(&mut method).await.unwrap();
    assert_eq!(method, [5, 0]);
    let mut request = vec![5, 1, 0];
    request.extend_from_slice(atyp_and_address);
    request.extend_from_slice(&port.to_be_bytes());
    tcp.write_all(&request).await.unwrap();
    let mut reply = [0u8; 10];
    tcp.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[0], 5);
    assert_eq!(&reply[2..], &[0, 1, 0, 0, 0, 0, 0, 0]);
    if reply[1] == 0 {
        Ok(tcp)
    } else {
        Err(reply[1])
    }
}

fn domain(name: &str) -> Vec<u8> {
    let mut bytes = vec![3, name.len() as u8];
    bytes.extend_from_slice(name.as_bytes());
    bytes
}

async fn echo_through(mut tcp: TcpStream) {
    tcp.write_all(b"socks").await.unwrap();
    let mut answer = [0u8; 5];
    tokio::time::timeout(WAIT, tcp.read_exact(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&answer, b"socks");
}

#[tokio::test]
async fn socks_connects_to_a_domain_and_to_ipv6() {
    let rig = rig(ServerOptions::default()).await;
    let proxy = free_port().await;
    let (handle, _rx) = started(&rig, spec(ForwardKind::Dynamic, "127.0.0.1", proxy)).await;
    // The SSH host resolves the name.
    let echo = support::echo_server().await;
    echo_through(
        socks_connect(proxy, &domain("localhost"), echo)
            .await
            .unwrap(),
    )
    .await;
    // IPv6 literal: an echo server on ::1.
    let v6 = TcpListener::bind("[::1]:0").await.unwrap();
    let v6_port = v6.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = v6.accept().await {
            tokio::spawn(async move {
                let (mut read, mut write) = socket.split();
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    let mut address = vec![4];
    address.extend_from_slice(&std::net::Ipv6Addr::LOCALHOST.octets());
    echo_through(socks_connect(proxy, &address, v6_port).await.unwrap()).await;
    // IPv4, with greeting, request and data in one write: the data reaches the target.
    let mut tcp = TcpStream::connect(("127.0.0.1", proxy)).await.unwrap();
    let mut burst = vec![5, 1, 0, 5, 1, 0, 1, 127, 0, 0, 1];
    burst.extend_from_slice(&echo.to_be_bytes());
    burst.extend_from_slice(b"early");
    tcp.write_all(&burst).await.unwrap();
    let mut answer = [0u8; 17];
    tokio::time::timeout(WAIT, tcp.read_exact(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&answer[..4], &[5, 0, 5, 0]);
    assert_eq!(&answer[12..], b"early");
    handle.stop().await;
}

#[tokio::test]
async fn socks_refuses_other_methods_commands_and_unreachable_targets() {
    let rig = rig(ServerOptions::default()).await;
    let proxy = free_port().await;
    let (handle, mut rx) = started(&rig, spec(ForwardKind::Dynamic, "127.0.0.1", proxy)).await;
    // Only username/password offered: 05 FF and closed.
    let mut tcp = TcpStream::connect(("127.0.0.1", proxy)).await.unwrap();
    tcp.write_all(&[5, 1, 2]).await.unwrap();
    let mut method = [0u8; 2];
    tcp.read_exact(&mut method).await.unwrap();
    assert_eq!(method, [5, 0xFF]);
    assert!(closed_by_peer(&mut tcp).await);
    connections_until(&mut rx, |_, e| {
        e.as_deref() == Some("SOCKS client sent an unsupported request")
    })
    .await;
    // BIND: 0x07.
    let mut tcp = TcpStream::connect(("127.0.0.1", proxy)).await.unwrap();
    tcp.write_all(&[5, 1, 0, 5, 2, 0, 1, 127, 0, 0, 1, 0, 80])
        .await
        .unwrap();
    let mut answer = [0u8; 12];
    tcp.read_exact(&mut answer).await.unwrap();
    assert_eq!(&answer[..4], &[5, 0, 5, 7]);
    // A refused target: 0x05, and the error names the SSH host.
    let closed = support::closed_port().await;
    let refused = socks_connect(proxy, &[1, 127, 0, 0, 1], closed).await;
    assert_eq!(refused.err(), Some(5));
    let expected = format!("nas couldn't reach 127.0.0.1:{closed}");
    connections_until(&mut rx, |_, e| e.as_deref() == Some(&expected)).await;
    handle.stop().await;
}

#[tokio::test]
async fn a_silent_socks_client_is_dropped_after_the_handshake_timeout() {
    let rig = rig(ServerOptions::default()).await;
    let proxy = free_port().await;
    let (tx, _rx) = mpsc::unbounded_channel();
    let options = ForwardOptions {
        handshake_timeout: Duration::from_millis(100),
        ..fast()
    };
    let handle = start_with(
        spec(ForwardKind::Dynamic, "127.0.0.1", proxy),
        options,
        rig.connector.clone(),
        Sink(tx),
    )
    .await
    .unwrap();
    let mut tcp = TcpStream::connect(("127.0.0.1", proxy)).await.unwrap();
    assert!(closed_by_peer(&mut tcp).await);
    handle.stop().await;
}

// ---- Remote (-R) ----

fn remote(port: u16) -> ForwardKind {
    ForwardKind::Remote {
        host: "127.0.0.1".into(),
        port,
    }
}

#[tokio::test]
async fn remote_forward_reaches_the_echo_server_even_with_a_normalised_address() {
    let rig = rig(ServerOptions {
        forward_reply_address: Some("127.0.0.1".into()),
        ..Default::default()
    })
    .await;
    let echo = support::echo_server().await;
    let (handle, mut rx) = started(&rig, spec(remote(echo), "localhost", 9000)).await;
    let listener = rig.server.listener(9000).await;
    let mut tcp = TcpStream::connect(listener).await.unwrap();
    tcp.write_all(b"ping").await.unwrap();
    let mut answer = [0u8; 4];
    tcp.read_exact(&mut answer).await.unwrap();
    assert_eq!(&answer, b"ping");
    connections_until(&mut rx, |open, _| open == 1).await;
    handle.stop().await;
}

#[tokio::test]
async fn remote_channel_right_after_the_answer_finds_the_route() {
    let rig = rig(ServerOptions {
        forward_open_early: true,
        ..Default::default()
    })
    .await;
    let echo = support::echo_server().await;
    let (handle, _rx) = started(&rig, spec(remote(echo), "localhost", 9000)).await;
    let observed = rig.server.observed.clone();
    let reply = wait_for(|| observed.lock().unwrap().early_reply.clone()).await;
    assert_eq!(reply, b"early");
    handle.stop().await;
}

#[tokio::test]
async fn a_refused_remote_forward_fails_the_start() {
    let rig = rig(ServerOptions::default()).await;
    rig.server.refuse_forwards.store(true, Ordering::SeqCst);
    let (tx, _rx) = mpsc::unbounded_channel();
    let err = start_with(
        spec(remote(1), "localhost", 9000),
        fast(),
        rig.connector.clone(),
        Sink(tx),
    )
    .await
    .err()
    .expect("refused");
    match err {
        ForwardError::RemoteRefused { address, port } => {
            assert_eq!((address.as_str(), port), ("localhost", 9000));
        }
        other => panic!("expected RemoteRefused, got {other:?}"),
    }
    // The lease went with the failed start.
    assert_eq!(rig.connector.live.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn stop_cancels_the_remote_forward_before_the_lease_goes() {
    let rig = rig(ServerOptions::default()).await;
    let echo = support::echo_server().await;
    let (handle, _rx) = started(&rig, spec(remote(echo), "*", 9001)).await;
    assert_eq!(rig.connector.live.load(Ordering::SeqCst), 1);
    handle.stop().await;
    assert_eq!(
        rig.server.observed.lock().unwrap().cancels,
        vec![("*".to_string(), 9001)]
    );
    // When the lease was released, the server had seen the cancel already.
    assert_eq!(*rig.connector.cancels_at_release.lock().unwrap(), vec![1]);
    assert_eq!(rig.connector.live.load(Ordering::SeqCst), 0);
}

// ---- Supervisor ----

#[tokio::test]
async fn a_lost_connection_reconnects_and_the_listener_stays_open() {
    let rig = rig(ServerOptions::default()).await;
    let echo = support::echo_server().await;
    let port = free_port().await;
    let (handle, mut rx) = started(&rig, spec(local("127.0.0.1", echo), "127.0.0.1", port)).await;
    // Failing attempts until the listener has been checked.
    let script = rig.connector.script.clone();
    script.lock().unwrap().extend([Script::Retry; 10_000]);
    rig.server.kick().await;
    let Heard::Reconnecting { attempt, reason } = next_status(&mut rx).await else {
        panic!("expected Reconnecting");
    };
    assert_eq!(attempt, 1);
    assert_eq!(reason, "The SSH connection was lost");
    // While reconnecting the port stays taken, and a connection is closed at once.
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    assert!(closed_by_peer(&mut tcp).await);
    script.lock().unwrap().clear();
    let mut attempts = vec![];
    loop {
        match next_status(&mut rx).await {
            Heard::Reconnecting { attempt, reason } => attempts.push((attempt, reason)),
            Heard::Active => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(
        attempts.iter().all(|(_, r)| r == "scripted retry"),
        "{attempts:?}"
    );
    ping(("127.0.0.1", port)).await;
    // The old lease is gone, the new one is held.
    assert_eq!(rig.connector.live.load(Ordering::SeqCst), 1);
    handle.stop().await;
}

#[tokio::test]
async fn a_locked_vault_waits_for_unlock_then_reconnects_at_once() {
    let rig = rig(ServerOptions::default()).await;
    let echo = support::echo_server().await;
    let port = free_port().await;
    let (handle, mut rx) = started(&rig, spec(local("127.0.0.1", echo), "127.0.0.1", port)).await;
    rig.unlock.send_replace(false);
    rig.connector
        .script
        .lock()
        .unwrap()
        .push_back(Script::Locked);
    rig.server.kick().await;
    assert!(matches!(
        next_status(&mut rx).await,
        Heard::Reconnecting { attempt: 1, .. }
    ));
    assert_eq!(next_status(&mut rx).await, Heard::WaitingForUnlock);
    let connects = rig.connector.connects.load(Ordering::SeqCst);
    rig.unlock.send_replace(true);
    // At once: no Reconnecting in between.
    assert_eq!(next_status(&mut rx).await, Heard::Active);
    assert_eq!(rig.connector.connects.load(Ordering::SeqCst), connects + 1);
    ping(("127.0.0.1", port)).await;
    handle.stop().await;
}

#[tokio::test]
async fn a_fatal_error_while_reconnecting_fails_the_forward() {
    let rig = rig(ServerOptions::default()).await;
    let echo = support::echo_server().await;
    let port = free_port().await;
    let (handle, mut rx) = started(&rig, spec(local("127.0.0.1", echo), "127.0.0.1", port)).await;
    rig.connector
        .script
        .lock()
        .unwrap()
        .push_back(Script::Fatal);
    rig.server.kick().await;
    assert!(matches!(
        next_status(&mut rx).await,
        Heard::Reconnecting { .. }
    ));
    assert_eq!(
        next_status(&mut rx).await,
        Heard::Failed("host key changed".into())
    );
    // Everything is released before Failed is reported.
    assert_eq!(rig.connector.live.load(Ordering::SeqCst), 0);
    TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    handle.stop().await;
}

#[tokio::test]
async fn a_remote_forward_is_asked_again_after_a_reconnect_and_a_refusal_is_retried() {
    let rig = rig(ServerOptions::default()).await;
    let echo = support::echo_server().await;
    let (handle, mut rx) = started(&rig, spec(remote(echo), "localhost", 9000)).await;
    rig.server.refuse_forwards.store(true, Ordering::SeqCst);
    let forwards_before = rig.server.observed.lock().unwrap().forwards.len();
    rig.server.kick().await;
    assert!(matches!(
        next_status(&mut rx).await,
        Heard::Reconnecting { attempt: 1, .. }
    ));
    // Connected again, but the server refuses: retried, not failed.
    let Heard::Reconnecting { attempt, reason } = next_status(&mut rx).await else {
        panic!("expected another Reconnecting");
    };
    assert_eq!(attempt, 2);
    assert_eq!(reason, "The server refused to listen on localhost:9000");
    rig.server.refuse_forwards.store(false, Ordering::SeqCst);
    loop {
        match next_status(&mut rx).await {
            Heard::Reconnecting { .. } => {}
            Heard::Active => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(rig.server.observed.lock().unwrap().forwards.len() >= forwards_before + 2);
    let listener: SocketAddr = rig.server.listener(9000).await;
    ping(listener).await;
    handle.stop().await;
}

#[tokio::test]
async fn stop_releases_the_lease_and_the_port() {
    let rig = rig(ServerOptions::default()).await;
    let echo = support::echo_server().await;
    let port = free_port().await;
    let (handle, _rx) = started(&rig, spec(local("127.0.0.1", echo), "127.0.0.1", port)).await;
    // An open connection does not keep the lease after stop.
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    tcp.write_all(b"x").await.unwrap();
    let mut one = [0u8; 1];
    tcp.read_exact(&mut one).await.unwrap();
    assert_eq!(rig.connector.live.load(Ordering::SeqCst), 1);
    handle.stop().await;
    assert_eq!(rig.connector.live.load(Ordering::SeqCst), 0);
    assert!(closed_by_peer(&mut tcp).await);
    TcpListener::bind(("127.0.0.1", port)).await.unwrap();
}

#[tokio::test]
async fn localhost_listens_on_ipv4_and_ipv6() {
    let rig = rig(ServerOptions::default()).await;
    let echo = support::echo_server().await;
    let port = free_port().await;
    let (handle, _rx) = started(&rig, spec(local("127.0.0.1", echo), "localhost", port)).await;
    ping(("127.0.0.1", port)).await;
    if TcpListener::bind("[::1]:0").await.is_ok() {
        ping(("::1", port)).await;
    }
    handle.stop().await;
}

#[tokio::test]
async fn connection_reports_are_throttled() {
    let rig = rig(ServerOptions::default()).await;
    let echo = support::echo_server().await;
    let port = free_port().await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let options = ForwardOptions {
        report_every: Duration::from_millis(250),
        ..fast()
    };
    let handle = start_with(
        spec(local("127.0.0.1", echo), "127.0.0.1", port),
        options,
        rig.connector.clone(),
        Sink(tx),
    )
    .await
    .unwrap();
    // Twenty connections opened and closed as fast as possible.
    let started = tokio::time::Instant::now();
    for _ in 0..20 {
        ping(("127.0.0.1", port)).await;
    }
    let elapsed = started.elapsed();
    // Settles at 0 open.
    connections_until(&mut rx, |open, _| open == 0).await;
    let window = started.elapsed();
    let mut reports = 1;
    while let Ok(heard) = rx.try_recv() {
        if matches!(heard, Heard::Connections(..)) {
            reports += 1;
        }
    }
    // At most one report per 250 ms (plus the first), however many connections came.
    let allowed = (window.as_millis() / 250) as usize + 2;
    assert!(
        reports <= allowed,
        "{reports} reports in {window:?} ({elapsed:?})"
    );
    handle.stop().await;
}
