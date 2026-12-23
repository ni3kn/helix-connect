//! Port forwards: local (`-L`), remote (`-R`) and dynamic (`-D`, SOCKS5). `start` listens
//! (or asks the server to), connects through a `Connector` and then hands the forward to
//! a supervisor task that reconnects with backoff when the SSH connection is lost. The
//! listener stays open meanwhile; connections that arrive without SSH are closed.

pub mod socks;

use std::fmt;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::ops::Deref;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use crate::remote::endpoint;
use crate::{ForwardEvents, RemoteForwardGuard, RemoteTarget, SshClient, SshError};

/// The SSH side of a forward, implemented by the app.
pub trait Connector: Send + Sync + 'static {
    /// A lease on the SSH host's connection; dropping it releases the connection.
    type Conn: Deref<Target = SshClient> + Send + Sync + 'static;
    /// Why connecting failed; its text is the `reason` of `Reconnecting`.
    type Error: fmt::Display + Send + Sync + 'static;
    /// A lease on the SSH host's connection (connects if needed).
    fn connect(
        &self,
    ) -> impl Future<Output = Result<Self::Conn, ConnectFailure<Self::Error>>> + Send;
    /// Resolves once the vault is unlocked (at once if it is).
    fn unlocked(&self) -> impl Future<Output = ()> + Send;
}

#[derive(Debug)]
pub enum ConnectFailure<E> {
    /// Unreachable, timeout, disconnected: try again with backoff.
    Retry(E),
    /// The vault is locked: wait for `unlocked`, then try again at once.
    Locked,
    /// Sign-in or host key problem: stop; the user must act.
    Fatal(E),
}

/// Where a forward reports to (the app: events for the UI).
pub trait ForwardSink<E>: Send + Sync + 'static {
    fn status(&self, status: ForwardStatus<E>);
    /// Open connections and the last connection's error; at most 4 times a second, and
    /// only when something changed.
    fn connections(&self, open: u32, last_error: Option<String>);
}

#[derive(Debug)]
pub enum ForwardStatus<E> {
    /// Set by the caller while `start` runs; the supervisor never sends it.
    Starting,
    Active,
    Reconnecting {
        attempt: u32,
        retry_in: Duration,
        reason: String,
    },
    WaitingForUnlock,
    /// The forward stopped by itself; it releases everything before this is sent.
    Failed {
        error: ForwardError<E>,
    },
}

#[derive(Debug)]
pub enum ForwardError<E> {
    /// Listening on this computer failed (Local, Dynamic).
    Bind { endpoint: String, reason: String },
    /// The SSH host refused to listen (Remote, first start).
    RemoteRefused { address: String, port: u16 },
    /// The vault is locked (first start only; the supervisor waits instead).
    Locked,
    /// Connecting failed: on the first start any failure, later a `Fatal` one.
    Connect(E),
    /// The connection failed while asking for the remote forward (first start).
    Ssh(SshError),
}

impl<E: fmt::Display> fmt::Display for ForwardError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bind { endpoint, reason } => write!(f, "Can't listen on {endpoint}: {reason}"),
            Self::RemoteRefused { address, port } => write!(
                f,
                "The SSH host refused to listen on {}",
                endpoint(address, *port)
            ),
            Self::Locked => f.write_str("The vault is locked"),
            Self::Connect(e) => e.fmt(f),
            Self::Ssh(e) => e.fmt(f),
        }
    }
}

/// What a forward does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForwardKind {
    /// Listen here; the SSH host connects to `host:port`.
    Local { host: String, port: u16 },
    /// The SSH host listens; this computer connects to `host:port`.
    Remote { host: String, port: u16 },
    /// A SOCKS5 proxy here; the SSH host connects to each requested target.
    Dynamic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardSpec {
    pub kind: ForwardKind,
    /// An IP address or `localhost` (here), or also `*` (Remote, on the SSH host).
    pub bind_address: String,
    pub bind_port: u16,
    /// The SSH host's name, for messages: "nas couldn't reach db:5432".
    pub via: String,
}

/// Waits between reconnect attempts: 1, 2, 4, 8, 16, 30, 30, … s by default. The last
/// step repeats; `reset` starts over after a successful connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backoff {
    steps: Vec<Duration>,
    next: usize,
}

impl Backoff {
    /// `steps` must not be empty.
    pub fn new(steps: Vec<Duration>) -> Self {
        assert!(!steps.is_empty(), "a backoff needs at least one step");
        Self { steps, next: 0 }
    }

    pub fn next_delay(&mut self) -> Duration {
        let delay = self.steps[self.next.min(self.steps.len() - 1)];
        self.next = self.next.saturating_add(1);
        delay
    }

    pub fn reset(&mut self) {
        self.next = 0;
    }
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new([1, 2, 4, 8, 16, 30].map(Duration::from_secs).to_vec())
    }
}

/// Timings of a forward; tests shorten them.
#[derive(Debug, Clone)]
pub struct ForwardOptions {
    pub backoff: Backoff,
    /// How often the SSH connection is checked (keepalive notices a dead one in 30 s).
    pub health_check: Duration,
    /// A SOCKS client must finish its handshake within this.
    pub handshake_timeout: Duration,
    /// Stopping waits at most this long for `cancel-tcpip-forward`.
    pub cancel_timeout: Duration,
    /// The sink hears about connections at most this often.
    pub report_every: Duration,
}

impl Default for ForwardOptions {
    fn default() -> Self {
        Self {
            backoff: Backoff::default(),
            health_check: Duration::from_secs(1),
            handshake_timeout: Duration::from_secs(10),
            cancel_timeout: Duration::from_secs(2),
            report_every: Duration::from_millis(250),
        }
    }
}

/// A running forward. `stop` ends it cleanly; dropping it ends it in the background.
pub struct ForwardHandle {
    cancel: CancellationToken,
    task: Option<JoinHandle<()>>,
}

impl ForwardHandle {
    /// Closes the listener and open connections, cancels a remote forward on the server
    /// (at most `cancel_timeout`), then releases the connection.
    pub async fn stop(mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for ForwardHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// `start_with` with the default timings.
pub async fn start<C, S>(
    spec: ForwardSpec,
    connector: C,
    sink: S,
) -> Result<ForwardHandle, ForwardError<C::Error>>
where
    C: Connector,
    S: ForwardSink<C::Error>,
{
    start_with(spec, ForwardOptions::default(), connector, sink).await
}

/// Starts a forward: listens (Local, Dynamic), connects, asks for the remote forward
/// (Remote), then runs the supervisor and reports `Active`. Every failure on the way is
/// returned (nothing is retried, and a locked vault is not waited for); dropping the
/// future stops the start and frees the port.
pub async fn start_with<C, S>(
    spec: ForwardSpec,
    options: ForwardOptions,
    connector: C,
    sink: S,
) -> Result<ForwardHandle, ForwardError<C::Error>>
where
    C: Connector,
    S: ForwardSink<C::Error>,
{
    let listeners = match spec.kind {
        ForwardKind::Remote { .. } => Vec::new(),
        ForwardKind::Local { .. } | ForwardKind::Dynamic => {
            bind(&spec.bind_address, spec.bind_port).await?
        }
    };
    let conn = match connector.connect().await {
        Ok(conn) => Arc::new(conn),
        Err(ConnectFailure::Retry(e) | ConnectFailure::Fatal(e)) => {
            return Err(ForwardError::Connect(e));
        }
        Err(ConnectFailure::Locked) => return Err(ForwardError::Locked),
    };
    let events = ForwardEvents::new();
    let guard = match remote_forward(&conn, &spec, &events).await {
        Some(Ok(guard)) => Some(guard),
        Some(Err(SshError::RemoteForwardRefused { address, port })) => {
            return Err(ForwardError::RemoteRefused { address, port });
        }
        Some(Err(e)) => return Err(ForwardError::Ssh(e)),
        None => None,
    };
    let cancel = CancellationToken::new();
    let sink = Arc::new(sink);
    sink.status(ForwardStatus::Active);
    let supervisor = Supervisor {
        spec: Arc::new(spec),
        options,
        connector,
        sink,
        events,
        cancel: cancel.clone(),
        current: watch::Sender::new(None),
    };
    let task = tokio::spawn(supervisor.run(conn, guard, listeners));
    Ok(ForwardHandle {
        cancel,
        task: Some(task),
    })
}

/// Asks for the remote forward of a Remote spec; `None` for other kinds.
async fn remote_forward(
    client: &SshClient,
    spec: &ForwardSpec,
    events: &ForwardEvents,
) -> Option<crate::Result<RemoteForwardGuard>> {
    let ForwardKind::Remote { host, port } = &spec.kind else {
        return None;
    };
    let target = RemoteTarget {
        host: host.clone(),
        port: *port,
    };
    Some(
        client
            .remote_forward(&spec.bind_address, spec.bind_port, target, events.clone())
            .await,
    )
}

/// Listens on `address:port`. `localhost` listens on 127.0.0.1 and ::1, like OpenSSH;
/// without IPv6 only on 127.0.0.1.
async fn bind<E>(address: &str, port: u16) -> Result<Vec<TcpListener>, ForwardError<E>> {
    let failed = |e: std::io::Error| ForwardError::Bind {
        endpoint: endpoint(address, port),
        reason: bind_reason(&e),
    };
    if address == "localhost" {
        let v4 = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
            .await
            .map_err(failed)?;
        let mut listeners = vec![v4];
        match TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, port))).await {
            Ok(v6) => listeners.push(v6),
            Err(e) if no_ipv6(&e) => {}
            Err(e) => return Err(failed(e)),
        }
        return Ok(listeners);
    }
    let listener = match address.parse::<IpAddr>() {
        Ok(ip) => TcpListener::bind(SocketAddr::new(ip, port)).await,
        Err(_) => TcpListener::bind((address, port)).await,
    };
    Ok(vec![listener.map_err(failed)?])
}

fn no_ipv6(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{AddrNotAvailable, Unsupported};
    // EAFNOSUPPORT (97) on Linux, WSAEAFNOSUPPORT (10047) on Windows.
    matches!(e.kind(), AddrNotAvailable | Unsupported)
        || matches!(e.raw_os_error(), Some(97 | 10047))
}

/// A short reason for a failed bind: "address in use", "permission denied", ….
fn bind_reason(e: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::AddrInUse => "address in use".into(),
        ErrorKind::PermissionDenied => "permission denied".into(),
        ErrorKind::AddrNotAvailable => "address not available".into(),
        _ => e.to_string(),
    }
}

/// A connection error that means the SSH connection itself is gone.
fn connection_lost(e: &SshError) -> bool {
    matches!(
        e,
        SshError::Protocol(russh::Error::Disconnect | russh::Error::SendError | russh::Error::HUP)
    )
}

/// The SSH connection in use and its number (bumped on every reconnect).
struct Current<T> {
    generation: u64,
    conn: Arc<T>,
}

impl<T> Clone for Current<T> {
    fn clone(&self) -> Self {
        Self {
            generation: self.generation,
            conn: self.conn.clone(),
        }
    }
}

enum Outcome<E> {
    Stopped,
    Failed(ForwardError<E>),
}

struct Supervisor<C: Connector, S> {
    spec: Arc<ForwardSpec>,
    options: ForwardOptions,
    connector: C,
    sink: Arc<S>,
    events: ForwardEvents,
    cancel: CancellationToken,
    /// Read by the accept loop for every new connection; `None` while reconnecting.
    current: watch::Sender<Option<Current<C::Conn>>>,
}

impl<C, S> Supervisor<C, S>
where
    C: Connector,
    S: ForwardSink<C::Error>,
{
    async fn run(
        self,
        conn: Arc<C::Conn>,
        mut guard: Option<RemoteForwardGuard>,
        listeners: Vec<TcpListener>,
    ) {
        let (lost_tx, mut lost_rx) = mpsc::unbounded_channel();
        let mut generation = 0;
        self.current.send_replace(Some(Current {
            generation,
            conn: conn.clone(),
        }));
        let accept = (!listeners.is_empty()).then(|| {
            tokio::spawn(accept_loop(
                listeners,
                self.current.subscribe(),
                self.cancel.clone(),
                Arc::new(ConnContext {
                    spec: self.spec.clone(),
                    events: self.events.clone(),
                    handshake_timeout: self.options.handshake_timeout,
                    lost: lost_tx.clone(),
                }),
            ))
        });
        let reporter = tokio::spawn(report(
            self.events.clone(),
            self.sink.clone(),
            self.options.report_every,
        ));
        let mut conn = Some(conn);
        let mut backoff = self.options.backoff.clone();
        let outcome = 'connected: loop {
            let reason = {
                let client = conn.as_ref().expect("connected here");
                match self.watch(client, generation, &mut lost_rx).await {
                    Some(reason) => reason,
                    None => break Outcome::Stopped,
                }
            };
            // Lost: the remote forward went with the connection, so it is only dropped.
            drop(guard.take());
            self.current.send_replace(None);
            conn = None;
            let (mut attempt, mut reason, mut wait) = (0, reason, true);
            loop {
                if wait {
                    attempt += 1;
                    let retry_in = backoff.next_delay();
                    self.sink.status(ForwardStatus::Reconnecting {
                        attempt,
                        retry_in,
                        reason: reason.clone(),
                    });
                    tokio::select! {
                        () = self.cancel.cancelled() => break 'connected Outcome::Stopped,
                        () = tokio::time::sleep(retry_in) => {}
                    }
                }
                wait = true;
                let connected = tokio::select! {
                    () = self.cancel.cancelled() => break 'connected Outcome::Stopped,
                    connected = self.connector.connect() => connected,
                };
                let client = match connected {
                    Ok(client) => Arc::new(client),
                    Err(ConnectFailure::Retry(e)) => {
                        reason = e.to_string();
                        continue;
                    }
                    Err(ConnectFailure::Locked) => {
                        self.sink.status(ForwardStatus::WaitingForUnlock);
                        tokio::select! {
                            () = self.cancel.cancelled() => break 'connected Outcome::Stopped,
                            () = self.connector.unlocked() => {}
                        }
                        wait = false;
                        continue;
                    }
                    Err(ConnectFailure::Fatal(e)) => {
                        break 'connected Outcome::Failed(ForwardError::Connect(e));
                    }
                };
                // The old sshd session may still hold the port for a moment: a refusal
                // now is retried, not fatal.
                let asked = tokio::select! {
                    () = self.cancel.cancelled() => break 'connected Outcome::Stopped,
                    asked = remote_forward(&client, &self.spec, &self.events) => asked,
                };
                match asked {
                    Some(Ok(new_guard)) => guard = Some(new_guard),
                    Some(Err(e)) => {
                        reason = e.to_string();
                        continue;
                    }
                    None => {}
                }
                backoff.reset();
                generation += 1;
                self.current.send_replace(Some(Current {
                    generation,
                    conn: client.clone(),
                }));
                conn = Some(client);
                self.sink.status(ForwardStatus::Active);
                continue 'connected;
            }
        };
        // Stop in order: listener and open connections, the remote forward, the lease.
        self.cancel.cancel();
        if let Some(accept) = accept {
            let _ = accept.await;
        }
        if let Some(guard) = guard.take() {
            let _ = tokio::time::timeout(self.options.cancel_timeout, guard.cancel()).await;
        }
        self.current.send_replace(None);
        drop(conn);
        reporter.abort();
        if let Outcome::Failed(error) = outcome {
            self.sink.status(ForwardStatus::Failed { error });
        }
    }

    /// Waits until the connection is lost (`Some(reason)`) or the forward stops (`None`).
    async fn watch(
        &self,
        client: &SshClient,
        generation: u64,
        lost: &mut mpsc::UnboundedReceiver<u64>,
    ) -> Option<String> {
        let mut tick = tokio::time::interval(self.options.health_check);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = self.cancel.cancelled() => return None,
                _ = tick.tick() => {
                    if client.is_closed() {
                        return Some(LOST.to_string());
                    }
                }
                Some(reported) = lost.recv() => {
                    if reported == generation {
                        return Some(LOST.to_string());
                    }
                }
            }
        }
    }
}

const LOST: &str = "The SSH connection was lost";

/// Sends the connection count and last error when they change, at most every `every`.
async fn report<E, S: ForwardSink<E>>(events: ForwardEvents, sink: Arc<S>, every: Duration) {
    let mut last = (0, None);
    loop {
        events.changed().await;
        let now = events.snapshot();
        if now != last {
            sink.connections(now.0, now.1.clone());
            last = now;
        }
        tokio::time::sleep(every).await;
    }
}

/// What a connection task needs to know.
struct ConnContext {
    spec: Arc<ForwardSpec>,
    events: ForwardEvents,
    handshake_timeout: Duration,
    /// Reports the generation of a connection that turned out to be gone.
    lost: mpsc::UnboundedSender<u64>,
}

async fn accept_loop<T>(
    listeners: Vec<TcpListener>,
    current: watch::Receiver<Option<Current<T>>>,
    cancel: CancellationToken,
    context: Arc<ConnContext>,
) where
    T: Deref<Target = SshClient> + Send + Sync + 'static,
{
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            accepted = accept_any(&listeners) => {
                let Ok(tcp) = accepted else {
                    // E.g. out of file handles: do not spin.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                // Without an SSH connection it closes at once; clients try again.
                let Some(current) = current.borrow().clone() else {
                    continue;
                };
                connections.spawn(serve(context.clone(), current, tcp));
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
    drop(listeners);
    connections.shutdown().await;
}

/// The next connection on any of the listeners.
async fn accept_any(listeners: &[TcpListener]) -> std::io::Result<TcpStream> {
    std::future::poll_fn(|cx| {
        for listener in listeners {
            if let Poll::Ready(accepted) = listener.poll_accept(cx) {
                return Poll::Ready(accepted.map(|(tcp, _)| tcp));
            }
        }
        Poll::Pending
    })
    .await
}

async fn serve<T>(context: Arc<ConnContext>, current: Current<T>, mut tcp: TcpStream)
where
    T: Deref<Target = SshClient> + Send + Sync + 'static,
{
    let _ = tcp.set_nodelay(true);
    let via = &context.spec.via;
    let (host, port, leftover) = match &context.spec.kind {
        ForwardKind::Local { host, port } => (host.clone(), *port, Vec::new()),
        ForwardKind::Dynamic => {
            let handshake = tokio::time::timeout(context.handshake_timeout, handshake(&mut tcp));
            match handshake.await {
                Ok(Ok((connect, leftover))) => (connect.address.host(), connect.port, leftover),
                Ok(Err(Handshake::Unsupported)) => {
                    context.events.error(UNSUPPORTED);
                    return;
                }
                Ok(Err(Handshake::Closed)) | Err(_) => return,
            }
        }
        ForwardKind::Remote { .. } => return,
    };
    let dynamic = context.spec.kind == ForwardKind::Dynamic;
    match current.conn.open_tunnel(&host, port).await {
        Ok(mut channel) => {
            if dynamic {
                if tcp
                    .write_all(&socks::reply(socks::SUCCEEDED))
                    .await
                    .is_err()
                {
                    return;
                }
                if !leftover.is_empty() && channel.write_all(&leftover).await.is_err() {
                    return;
                }
            }
            let _open = context.events.opened();
            let _ = tokio::io::copy_bidirectional(&mut channel, &mut tcp).await;
        }
        Err(e) => {
            if dynamic {
                let _ = tcp.write_all(&socks::reply(socks::failure_code(&e))).await;
            }
            if connection_lost(&e) {
                let _ = context.lost.send(current.generation);
            } else {
                context
                    .events
                    .error(format!("{via} couldn't reach {}", endpoint(&host, port)));
            }
        }
    }
}

const UNSUPPORTED: &str = "SOCKS client sent an unsupported request";

enum Handshake {
    /// The client went away (or sent nothing useful in time).
    Closed,
    /// Answered (`05 FF`, `0x07`, `0x08`, …) and closed.
    Unsupported,
}

/// The SOCKS5 greeting and request. Returns the request and any bytes the client sent
/// after it (they belong to the tunnel).
async fn handshake(tcp: &mut TcpStream) -> Result<(socks::Connect, Vec<u8>), Handshake> {
    let mut buf = Vec::new();
    let greeting = loop {
        match socks::parse_greeting(&buf) {
            Ok(Some((greeting, used))) => {
                buf.drain(..used);
                break greeting;
            }
            Ok(None) => read_more(tcp, &mut buf).await?,
            Err(_) => return Err(Handshake::Unsupported),
        }
    };
    tcp.write_all(&socks::method_reply(greeting))
        .await
        .map_err(|_| Handshake::Closed)?;
    if !greeting.no_auth {
        return Err(Handshake::Unsupported);
    }
    loop {
        match socks::parse_request(&buf) {
            Ok(Some((connect, used))) => {
                buf.drain(..used);
                return Ok((connect, buf));
            }
            Ok(None) => read_more(tcp, &mut buf).await?,
            Err(e) => {
                if let Some(code) = e.reply_code() {
                    let _ = tcp.write_all(&socks::reply(code)).await;
                }
                return Err(Handshake::Unsupported);
            }
        }
    }
}

async fn read_more(tcp: &mut TcpStream, buf: &mut Vec<u8>) -> Result<(), Handshake> {
    let mut chunk = [0u8; 512];
    match tcp.read(&mut chunk).await {
        Ok(0) | Err(_) => Err(Handshake::Closed),
        Ok(n) => {
            buf.extend_from_slice(&chunk[..n]);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_to_thirty_seconds_and_resets() {
        let mut backoff = Backoff::default();
        let secs: Vec<u64> = (0..8).map(|_| backoff.next_delay().as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 30, 30, 30]);
        backoff.reset();
        assert_eq!(backoff.next_delay(), Duration::from_secs(1));
        let mut short = Backoff::new(vec![Duration::from_millis(5)]);
        assert_eq!(short.next_delay(), Duration::from_millis(5));
        assert_eq!(short.next_delay(), Duration::from_millis(5));
    }

    #[test]
    fn bind_failures_read_well() {
        use std::io::{Error, ErrorKind};
        assert_eq!(
            bind_reason(&Error::from(ErrorKind::AddrInUse)),
            "address in use"
        );
        assert_eq!(
            bind_reason(&Error::from(ErrorKind::PermissionDenied)),
            "permission denied"
        );
        let err: ForwardError<String> = ForwardError::Bind {
            endpoint: endpoint("127.0.0.1", 8080),
            reason: "address in use".into(),
        };
        assert_eq!(
            err.to_string(),
            "Can't listen on 127.0.0.1:8080: address in use"
        );
        let err: ForwardError<String> = ForwardError::RemoteRefused {
            address: "::1".into(),
            port: 9000,
        };
        assert_eq!(
            err.to_string(),
            "The SSH host refused to listen on [::1]:9000"
        );
    }

    #[test]
    fn only_a_dead_session_counts_as_lost() {
        assert!(connection_lost(&SshError::Protocol(
            russh::Error::Disconnect
        )));
        assert!(connection_lost(&SshError::Protocol(
            russh::Error::SendError
        )));
        assert!(!connection_lost(&SshError::Protocol(
            russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::ConnectFailed)
        )));
    }

    #[tokio::test]
    async fn localhost_listens_on_both_loopbacks() {
        let listeners = bind::<String>("localhost", 0).await.unwrap();
        assert!(!listeners.is_empty());
        assert!(listeners[0].local_addr().unwrap().ip().is_loopback());
        // A taken port is reported with the endpoint.
        let taken = listeners[0].local_addr().unwrap().port();
        match bind::<String>("127.0.0.1", taken).await {
            Err(ForwardError::Bind { endpoint, reason }) => {
                assert_eq!(endpoint, format!("127.0.0.1:{taken}"));
                assert_eq!(reason, "address in use");
            }
            _ => panic!("expected a bind error"),
        }
    }

    #[test]
    fn only_a_missing_ipv6_stack_is_skipped() {
        use std::io::{Error, ErrorKind};
        assert!(no_ipv6(&Error::from(ErrorKind::AddrNotAvailable)));
        assert!(no_ipv6(&Error::from(ErrorKind::Unsupported)));
        assert!(no_ipv6(&Error::from_raw_os_error(97)));
        assert!(no_ipv6(&Error::from_raw_os_error(10047)));
        assert!(!no_ipv6(&Error::from(ErrorKind::AddrInUse)));
        assert!(!no_ipv6(&Error::from(ErrorKind::PermissionDenied)));
    }

    #[tokio::test]
    async fn localhost_fails_when_the_ipv6_loopback_port_is_taken() {
        // Find a port that is taken on ::1 and free on 127.0.0.1.
        let mut found = None;
        for _ in 0..10 {
            let Ok(v6) = std::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0)) else {
                // No IPv6 on this machine: there is no ::1 port to take.
                return;
            };
            let port = v6.local_addr().unwrap().port();
            if std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
                found = Some((v6, port));
                break;
            }
        }
        let (_v6, port) = found.expect("a port that is free on 127.0.0.1");
        match bind::<String>("localhost", port).await {
            Err(ForwardError::Bind { endpoint, reason }) => {
                assert_eq!(endpoint, format!("localhost:{port}"));
                assert_eq!(reason, "address in use");
            }
            _ => panic!("expected a bind error"),
        }
        // The 127.0.0.1 listener did not stay behind.
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .expect("127.0.0.1 is free again after the failed bind");
    }
}
