//! Remote forwards (`-R`): the route table the client handler uses for incoming
//! `forwarded-tcpip` channels, the guard that cancels a forward, and the per-connection
//! counter shared with the forward supervisor.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{ChannelOpenHandle, Handle, Msg};
use russh::{Channel, ChannelOpenFailure};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use crate::client::ClientHandler;

/// Connecting to the target on this side gives up after this.
const TARGET_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// A `cancel-tcpip-forward` sent from `Drop` waits at most this long for its answer.
const DROP_CANCEL_WAIT: Duration = Duration::from_secs(2);

/// `host:port`, with brackets around an IPv6 address.
pub(crate) fn endpoint(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Where a remote forward's connections go, as seen from this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTarget {
    pub host: String,
    pub port: u16,
}

/// The open connections of one forward and the error of the last one that failed. Shared
/// between the connection tasks and the supervisor, which reports it to the UI.
#[derive(Clone, Default)]
pub struct ForwardEvents {
    inner: Arc<EventsInner>,
}

#[derive(Default)]
struct EventsInner {
    open: AtomicU32,
    last_error: Mutex<Option<String>>,
    changed: tokio::sync::Notify,
}

impl ForwardEvents {
    pub fn new() -> Self {
        Self::default()
    }

    /// Counts a new open connection until the returned guard is dropped.
    pub fn opened(&self) -> OpenConnection {
        self.inner.open.fetch_add(1, Ordering::SeqCst);
        self.inner.changed.notify_one();
        OpenConnection {
            events: self.clone(),
        }
    }

    /// Records why a connection failed (it does not end the forward).
    pub fn error(&self, message: impl Into<String>) {
        *self
            .inner
            .last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(message.into());
        self.inner.changed.notify_one();
    }

    /// The open connections and the last error.
    pub fn snapshot(&self) -> (u32, Option<String>) {
        let last = self
            .inner
            .last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        (self.inner.open.load(Ordering::SeqCst), last)
    }

    /// Resolves after the next change (at once if one happened since the last call).
    pub async fn changed(&self) {
        self.inner.changed.notified().await;
    }
}

/// One open connection of a forward; dropping it counts the connection as closed.
pub struct OpenConnection {
    events: ForwardEvents,
}

impl Drop for OpenConnection {
    fn drop(&mut self) {
        self.events.inner.open.fetch_sub(1, Ordering::SeqCst);
        self.events.inner.changed.notify_one();
    }
}

/// A bind address as the server may report it back: `localhost`, `127.0.0.1` and `::1`
/// are the same, and so are the "all addresses" spellings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BindAddr {
    Loopback,
    Any,
    Ip(IpAddr),
    Name(String),
}

pub(crate) fn normalize_bind(address: &str) -> BindAddr {
    let address = address.trim();
    let address = address
        .strip_prefix('[')
        .and_then(|a| a.strip_suffix(']'))
        .unwrap_or(address);
    if address.is_empty() || address == "*" {
        return BindAddr::Any;
    }
    if address.eq_ignore_ascii_case("localhost") {
        return BindAddr::Loopback;
    }
    let loopback = [
        IpAddr::from([127, 0, 0, 1]),
        IpAddr::from(std::net::Ipv6Addr::LOCALHOST),
    ];
    match address.parse::<IpAddr>() {
        Ok(ip) if ip.is_unspecified() => BindAddr::Any,
        Ok(ip) if loopback.contains(&ip) => BindAddr::Loopback,
        Ok(ip) => BindAddr::Ip(ip),
        Err(_) => BindAddr::Name(address.to_ascii_lowercase()),
    }
}

/// One remote forward the server listens for.
#[derive(Clone)]
pub(crate) struct Route {
    id: u64,
    /// As requested (`tcpip-forward`).
    address: String,
    port: u16,
    target: RemoteTarget,
    events: ForwardEvents,
    /// Cancelled when the forward stops: its open connections end.
    stop: CancellationToken,
}

/// The remote forwards of one connection; the client handler routes incoming
/// `forwarded-tcpip` channels with it.
#[derive(Clone, Default)]
pub(crate) struct RouteTable {
    inner: Arc<Mutex<Routes>>,
}

#[derive(Default)]
struct Routes {
    next_id: u64,
    routes: Vec<Route>,
}

impl RouteTable {
    fn lock(&self) -> std::sync::MutexGuard<'_, Routes> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn insert(
        &self,
        address: &str,
        port: u16,
        target: RemoteTarget,
        events: ForwardEvents,
        stop: CancellationToken,
    ) -> u64 {
        let mut routes = self.lock();
        let id = routes.next_id;
        routes.next_id += 1;
        routes.routes.push(Route {
            id,
            address: address.to_string(),
            port,
            target,
            events,
            stop,
        });
        id
    }

    fn remove(&self, id: u64) {
        self.lock().routes.retain(|r| r.id != id);
    }

    /// The route for a channel the server opened for `connected_address:connected_port`.
    pub(crate) fn pick(&self, connected_address: &str, connected_port: u32) -> Option<Route> {
        pick(&self.lock().routes, connected_address, connected_port).cloned()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.lock().routes.len()
    }
}

/// The only route on the port wins, whatever address the server reports (servers may
/// normalise it). With several routes on the port, the normalised addresses must match.
fn pick<'a>(
    routes: &'a [Route],
    connected_address: &str,
    connected_port: u32,
) -> Option<&'a Route> {
    let mut on_port = routes
        .iter()
        .filter(|r| u32::from(r.port) == connected_port);
    let first = on_port.next()?;
    let mut rest = on_port.peekable();
    if rest.peek().is_none() {
        return Some(first);
    }
    let wanted = normalize_bind(connected_address);
    std::iter::once(first)
        .chain(rest)
        .find(|r| normalize_bind(&r.address) == wanted)
}

/// Handles a `forwarded-tcpip` channel for `route`: connects to the target on this side,
/// then accepts the channel and copies both ways until either side closes or the forward
/// stops. A failed connect refuses the channel and is reported as the last error.
pub(crate) async fn serve(route: Route, channel: Channel<Msg>, reply: ChannelOpenHandle) {
    let target = endpoint(&route.target.host, route.target.port);
    let connect = TcpStream::connect((route.target.host.as_str(), route.target.port));
    let tcp = tokio::select! {
        tcp = tokio::time::timeout(TARGET_CONNECT_TIMEOUT, connect) => tcp,
        () = route.stop.cancelled() => {
            reply.reject(ChannelOpenFailure::ConnectFailed).await;
            return;
        }
    };
    let mut tcp = match tcp {
        Ok(Ok(tcp)) => tcp,
        Ok(Err(e)) => {
            route
                .events
                .error(if e.kind() == std::io::ErrorKind::ConnectionRefused {
                    format!("{target} refused the connection")
                } else {
                    format!("Can't reach {target}: {e}")
                });
            reply.reject(ChannelOpenFailure::ConnectFailed).await;
            return;
        }
        Err(_) => {
            route
                .events
                .error(format!("Can't reach {target}: timed out"));
            reply.reject(ChannelOpenFailure::ConnectFailed).await;
            return;
        }
    };
    let _ = tcp.set_nodelay(true);
    reply.accept().await;
    let _open = route.events.opened();
    let mut stream = channel.into_stream();
    tokio::select! {
        _ = tokio::io::copy_bidirectional(&mut stream, &mut tcp) => {}
        () = route.stop.cancelled() => {}
    }
}

/// A remote forward the server listens for. `cancel` ends it cleanly; dropping it removes
/// the route at once and sends `cancel-tcpip-forward` in the background.
pub struct RemoteForwardGuard {
    routes: RouteTable,
    id: u64,
    handle: Arc<Handle<ClientHandler>>,
    /// As requested: OpenSSH only cancels a forward under the same spelling.
    address: String,
    port: u16,
    stop: CancellationToken,
    runtime: tokio::runtime::Handle,
    /// False once cancelled, or when the server refused (nothing to cancel).
    armed: bool,
}

impl RemoteForwardGuard {
    pub(crate) fn new(
        routes: RouteTable,
        handle: Arc<Handle<ClientHandler>>,
        address: &str,
        port: u16,
        target: RemoteTarget,
        events: ForwardEvents,
    ) -> Self {
        let stop = CancellationToken::new();
        let id = routes.insert(address, port, target, events, stop.clone());
        Self {
            routes,
            id,
            handle,
            address: address.to_string(),
            port,
            stop,
            runtime: tokio::runtime::Handle::current(),
            armed: true,
        }
    }

    /// The server refused: only the route goes, nothing is sent.
    pub(crate) fn refused(mut self) {
        self.armed = false;
    }

    /// The address and port the server listens on (as requested).
    pub fn address(&self) -> (&str, u16) {
        (&self.address, self.port)
    }

    /// Cancels the forward on the server (`cancel-tcpip-forward`) and removes the route.
    /// Open connections end. A failure (the connection is gone) is not an error.
    pub async fn cancel(mut self) {
        self.armed = false;
        self.routes.remove(self.id);
        self.stop.cancel();
        let _ = self
            .handle
            .cancel_tcpip_forward(self.address.clone(), u32::from(self.port))
            .await;
    }
}

impl Drop for RemoteForwardGuard {
    fn drop(&mut self) {
        self.routes.remove(self.id);
        self.stop.cancel();
        if !self.armed {
            return;
        }
        let (handle, address, port) = (self.handle.clone(), self.address.clone(), self.port);
        self.runtime.spawn(async move {
            let _ = tokio::time::timeout(
                DROP_CANCEL_WAIT,
                handle.cancel_tcpip_forward(address, u32::from(port)),
            )
            .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(id: u64, address: &str, port: u16) -> Route {
        Route {
            id,
            address: address.into(),
            port,
            target: RemoteTarget {
                host: "localhost".into(),
                port: 3000,
            },
            events: ForwardEvents::new(),
            stop: CancellationToken::new(),
        }
    }

    fn picked(routes: &[Route], address: &str, port: u32) -> Option<u64> {
        pick(routes, address, port).map(|r| r.id)
    }

    #[test]
    fn normalize_bind_groups_loopback_and_any() {
        for loopback in [
            "localhost",
            "LocalHost",
            "127.0.0.1",
            "::1",
            "[::1]",
            " ::1 ",
        ] {
            assert_eq!(normalize_bind(loopback), BindAddr::Loopback, "{loopback}");
        }
        for any in ["*", "", "0.0.0.0", "::", "[::]"] {
            assert_eq!(normalize_bind(any), BindAddr::Any, "{any:?}");
        }
        assert_eq!(
            normalize_bind("10.0.0.5"),
            BindAddr::Ip("10.0.0.5".parse().unwrap())
        );
        assert_eq!(
            normalize_bind("fe80:0:0::1"),
            BindAddr::Ip("fe80::1".parse().unwrap())
        );
        assert_eq!(normalize_bind("NAS.lan"), BindAddr::Name("nas.lan".into()));
    }

    #[test]
    fn the_only_route_on_the_port_wins_whatever_the_address() {
        let routes = [route(1, "localhost", 9000), route(2, "localhost", 9001)];
        // `localhost` requested, the server reports what it bound.
        assert_eq!(picked(&routes, "127.0.0.1", 9000), Some(1));
        assert_eq!(picked(&routes, "::1", 9000), Some(1));
        assert_eq!(picked(&routes, "localhost", 9001), Some(2));
        assert_eq!(picked(&routes, "10.9.9.9", 9001), Some(2));
    }

    #[test]
    fn several_routes_on_a_port_are_told_apart_by_address() {
        let routes = [route(1, "localhost", 9000), route(2, "*", 9000)];
        assert_eq!(picked(&routes, "127.0.0.1", 9000), Some(1));
        assert_eq!(picked(&routes, "::1", 9000), Some(1));
        assert_eq!(picked(&routes, "localhost", 9000), Some(1));
        assert_eq!(picked(&routes, "0.0.0.0", 9000), Some(2));
        assert_eq!(picked(&routes, "", 9000), Some(2));
        assert_eq!(picked(&routes, "*", 9000), Some(2));
        let routes = [route(1, "10.0.0.5", 9000), route(2, "10.0.0.6", 9000)];
        assert_eq!(picked(&routes, "10.0.0.6", 9000), Some(2));
    }

    #[test]
    fn no_route_no_match() {
        assert_eq!(picked(&[], "localhost", 9000), None);
        let routes = [route(1, "localhost", 9000)];
        assert_eq!(picked(&routes, "localhost", 9001), None);
        let routes = [route(1, "10.0.0.5", 9000), route(2, "10.0.0.6", 9000)];
        assert_eq!(picked(&routes, "127.0.0.1", 9000), None);
    }

    #[test]
    fn the_table_adds_picks_and_removes_routes() {
        let table = RouteTable::default();
        let target = RemoteTarget {
            host: "localhost".into(),
            port: 3000,
        };
        let a = table.insert(
            "localhost",
            9000,
            target.clone(),
            ForwardEvents::new(),
            CancellationToken::new(),
        );
        let b = table.insert(
            "*",
            9000,
            target,
            ForwardEvents::new(),
            CancellationToken::new(),
        );
        assert_ne!(a, b);
        assert_eq!(table.pick("127.0.0.1", 9000).map(|r| r.id), Some(a));
        table.remove(a);
        // Now the only one on the port.
        assert_eq!(table.pick("127.0.0.1", 9000).map(|r| r.id), Some(b));
        table.remove(b);
        assert_eq!(table.len(), 0);
    }

    #[tokio::test]
    async fn events_count_open_connections_and_keep_the_last_error() {
        let events = ForwardEvents::new();
        assert_eq!(events.snapshot(), (0, None));
        let first = events.opened();
        let second = events.opened();
        assert_eq!(events.snapshot().0, 2);
        drop(first);
        events.error("localhost:3000 refused the connection");
        assert_eq!(
            events.snapshot(),
            (1, Some("localhost:3000 refused the connection".into()))
        );
        drop(second);
        assert_eq!(events.snapshot().0, 0);
        // A change before anyone waits is not lost.
        tokio::time::timeout(Duration::from_secs(1), events.changed())
            .await
            .unwrap();
    }

    #[test]
    fn endpoints_bracket_ipv6() {
        assert_eq!(endpoint("localhost", 3000), "localhost:3000");
        assert_eq!(endpoint("::1", 3000), "[::1]:3000");
    }
}
