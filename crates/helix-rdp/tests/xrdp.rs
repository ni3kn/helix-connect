//! helix-rdp against xrdp in Docker (`tests/xrdp/Dockerfile`, built on first use). Ignored
//! by default; with Docker running: `cargo test -p helix-rdp --test xrdp -- --ignored`.
//! Each test runs its own container on a free port and removes it afterwards.
//!
//! xrdp only speaks TLS, and over TLS it checks the password itself: a wrong password
//! shows xrdp's own login screen instead of an error, so that case is not tested here.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use helix_rdp::cert::{CertStore, cert_key};
use helix_rdp::{
    CertCheck, ClipboardError, Connected, DesktopSize, LocalClipboard, LockKeys, RdpError,
    RdpParams, RdpSink, Security, connect,
};
use helix_ssh::{ConnectOptions, Credentials, KnownHosts, SshClient, Target, Via};
use russh::keys::PrivateKey;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::server::{self, Auth, Msg, Session};
use russh::{Channel, MethodKind, MethodSet};
use secrecy::SecretString;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

const IMAGE: &str = "helix-xrdp-test";
const USER: &str = "helix";
const PASSWORD: &str = "helix-rdp-pw";
const WAIT: Duration = Duration::from_secs(30);

/// Builds the image once per test binary.
fn image() {
    static BUILT: OnceLock<()> = OnceLock::new();
    BUILT.get_or_init(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/xrdp");
        let status = Command::new("docker")
            .args(["build", "-t", IMAGE])
            .arg(&dir)
            .status()
            .expect("run docker build");
        assert!(status.success(), "docker build failed");
    });
}

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker")
        .args(args)
        .output()
        .expect("run docker");
    assert!(
        out.status.success(),
        "docker {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// One xrdp container; removed when dropped, also when the test fails.
struct Xrdp {
    name: String,
    port: u16,
}

impl Drop for Xrdp {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.name])
            .output();
    }
}

impl Xrdp {
    fn start() -> Xrdp {
        image();
        // The counter keeps names apart when the clock is coarse (Windows).
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!(
            "helix-xrdp-it-{}-{}-{}",
            std::process::id(),
            nanos % 1_000_000_000,
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        docker(&["run", "-d", "--name", &name, "-p", "127.0.0.1::3389", IMAGE]);
        let mapped = docker(&["port", &name, "3389/tcp"]);
        let port = mapped
            .lines()
            .find_map(|l| l.strip_prefix("127.0.0.1:"))
            .and_then(|p| p.parse().ok())
            .unwrap_or_else(|| panic!("unexpected docker port output: {mapped}"));
        Xrdp { name, port }
    }

    /// A new container on the same port: the entrypoint makes a new certificate.
    fn recreate(&mut self) {
        docker(&["rm", "-f", &self.name]);
        let publish = format!("127.0.0.1:{}:3389", self.port);
        docker(&["run", "-d", "--name", &self.name, "-p", &publish, IMAGE]);
    }

    /// Runs `script` as the session user, with the session's DISPLAY and XAUTHORITY.
    fn in_session(&self, script: &str) -> String {
        let script = format!(
            "pid=$(pgrep -u helix -x xterm | head -n1); \
             export $(tr '\\0' '\\n' < /proc/$pid/environ | grep -E '^(DISPLAY|XAUTHORITY)='); \
             {script}"
        );
        docker(&["exec", "-u", USER, &self.name, "sh", "-c", &script])
    }

    fn key(&self) -> String {
        cert_key("127.0.0.1", self.port, None)
    }
}

fn params(size: DesktopSize) -> RdpParams {
    RdpParams {
        server_name: "127.0.0.1".to_string(),
        user: USER.to_string(),
        domain: None,
        password: Some(SecretString::from(PASSWORD.to_string())),
        size,
        scale: 100,
        keyboard_layout: 0x0409,
    }
}

const SIZE: DesktopSize = DesktopSize {
    width: 1280,
    height: 720,
};

struct TrustAll;

impl CertCheck for TrustAll {
    fn check(&self, _: &[u8]) -> Result<(), RdpError> {
        Ok(())
    }
}

struct Store {
    store: Mutex<CertStore>,
    key: String,
}

impl CertCheck for Store {
    fn check(&self, cert_der: &[u8]) -> Result<(), RdpError> {
        self.store.lock().unwrap().check(&self.key, cert_der)
    }
}

/// Connects once xrdp listens; a fresh container needs a moment. Errors the user acts
/// on (a certificate error) come back at once.
async fn connect_when_ready(port: u16, check: Arc<dyn CertCheck>) -> Result<Connected, RdpError> {
    let start = Instant::now();
    loop {
        let attempt = match TcpStream::connect(("127.0.0.1", port)).await {
            Ok(tcp) => connect(tcp, params(SIZE), check.clone(), CancellationToken::new()).await,
            Err(e) => Err(RdpError::protocol(e)),
        };
        match attempt {
            Ok(c) => return Ok(c),
            Err(e @ (RdpError::CertUnknown(_) | RdpError::CertChanged(_))) => return Err(e),
            Err(e) if start.elapsed() > WAIT => panic!("xrdp did not come up: {e:?}"),
            Err(_) => sleep(Duration::from_millis(500)).await,
        }
    }
}

#[derive(Debug)]
enum Out {
    Msg(Vec<u8>),
    Closed(Option<RdpError>),
}

struct Sink(UnboundedSender<Out>);

impl RdpSink for Sink {
    fn send(&self, msg: Vec<u8>) {
        let _ = self.0.send(Out::Msg(msg));
    }

    fn closed(&self, why: Option<RdpError>) {
        let _ = self.0.send(Out::Closed(why));
    }
}

/// A local clipboard with fixed text that records what the server copied.
#[derive(Clone, Default)]
struct FakeClipboard {
    local: Option<String>,
    received: Arc<Mutex<Vec<String>>>,
}

impl LocalClipboard for FakeClipboard {
    fn get_text(&mut self) -> Result<Option<String>, ClipboardError> {
        Ok(self.local.clone())
    }

    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        self.received.lock().unwrap().push(text.to_string());
        Ok(())
    }
}

/// Pastes the rectangles of a type-1 message into `screen` (RGBA, `width` pixels a row).
fn paint(screen: &mut [u8], width: usize, msg: &[u8]) {
    let n = u16::from_le_bytes([msg[1], msg[2]]);
    let mut at = 3;
    for _ in 0..n {
        let v = |i: usize| usize::from(u16::from_le_bytes([msg[at + i], msg[at + i + 1]]));
        let (x, y, w, h) = (v(0), v(2), v(4), v(6));
        at += 8;
        for row in y..y + h {
            let start = (row * width + x) * 4;
            screen[start..start + w * 4].copy_from_slice(&msg[at..at + w * 4]);
            at += w * 4;
        }
    }
}

/// Acks frames until one makes the screen show something that isn't black.
async fn first_picture(out: &mut UnboundedReceiver<Out>, handle: &helix_rdp::RdpHandle) {
    let mut screen = vec![0u8; usize::from(SIZE.width) * usize::from(SIZE.height) * 4];
    timeout(WAIT, async {
        loop {
            match out.recv().await.expect("session output") {
                Out::Msg(msg) if msg[0] == 1 => {
                    paint(&mut screen, usize::from(SIZE.width), &msg);
                    handle.ack();
                    if screen.chunks(4).any(|px| px[..3] != [0, 0, 0]) {
                        return;
                    }
                }
                Out::Msg(_) => {}
                Out::Closed(why) => panic!("closed early: {why:?}"),
            }
        }
    })
    .await
    .expect("a first picture");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a running Docker daemon"]
async fn tls_connects_and_draws_a_first_picture() {
    let xrdp = Xrdp::start();
    let connected = connect_when_ready(xrdp.port, Arc::new(TrustAll))
        .await
        .expect("connected");
    assert_eq!(connected.security(), Security::Tls);
    assert_eq!(connected.size(), SIZE);
    let (tx, mut out) = unbounded_channel();
    let handle = connected.run(Sink(tx), Box::new(FakeClipboard::default()), false);
    first_picture(&mut out, &handle).await;
    handle.close();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a running Docker daemon"]
async fn a_resize_reactivates_the_desktop_at_the_new_size() {
    let xrdp = Xrdp::start();
    let connected = connect_when_ready(xrdp.port, Arc::new(TrustAll))
        .await
        .expect("connected");
    let (tx, mut out) = unbounded_channel();
    let handle = connected.run(Sink(tx), Box::new(FakeClipboard::default()), true);
    first_picture(&mut out, &handle).await;

    let wanted = DesktopSize {
        width: 1600,
        height: 900,
    };
    handle.resize(wanted, 100);
    timeout(WAIT, async {
        loop {
            match out.recv().await.expect("session output") {
                Out::Msg(msg) if msg[0] == 2 => {
                    let size = DesktopSize {
                        width: u16::from_le_bytes([msg[1], msg[2]]),
                        height: u16::from_le_bytes([msg[3], msg[4]]),
                    };
                    if size == wanted {
                        return;
                    }
                }
                Out::Msg(msg) if msg[0] == 1 => handle.ack(),
                Out::Msg(_) => {}
                Out::Closed(why) => panic!("closed early: {why:?}"),
            }
        }
    })
    .await
    .expect("the new desktop size");
    handle.close();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a running Docker daemon"]
async fn the_clipboard_goes_both_ways() {
    let xrdp = Xrdp::start();
    let connected = connect_when_ready(xrdp.port, Arc::new(TrustAll))
        .await
        .expect("connected");
    let clipboard = FakeClipboard {
        local: Some("helix-from-client".to_string()),
        received: Arc::default(),
    };
    let received = clipboard.received.clone();
    let (tx, mut out) = unbounded_channel();
    let handle = connected.run(Sink(tx), Box::new(clipboard), false);
    first_picture(&mut out, &handle).await;
    // Keep acking in the background, so the session keeps flowing.
    let acker = handle.clone();
    let drain = tokio::spawn(async move {
        while let Some(o) = out.recv().await {
            if let Out::Msg(msg) = o
                && msg[0] == 1
            {
                acker.ack();
            }
        }
    });

    // Local to server: the focus announces the local text; xclip pastes it in the session.
    handle.focus(LockKeys::default());
    let start = Instant::now();
    loop {
        let pasted = xrdp.in_session("timeout 5 xclip -o -selection clipboard || true");
        if pasted == "helix-from-client" {
            break;
        }
        assert!(start.elapsed() < WAIT, "the server pasted {pasted:?}");
        sleep(Duration::from_millis(500)).await;
    }

    // Server to local: xclip copies in the session; the session puts it on our clipboard.
    xrdp.in_session("printf helix-from-server | xclip -selection clipboard");
    let start = Instant::now();
    while !received
        .lock()
        .unwrap()
        .contains(&"helix-from-server".to_string())
    {
        assert!(start.elapsed() < WAIT, "nothing arrived from the server");
        sleep(Duration::from_millis(200)).await;
    }
    handle.close();
    drain.abort();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a running Docker daemon"]
async fn signing_out_ends_the_session() {
    let xrdp = Xrdp::start();
    let connected = connect_when_ready(xrdp.port, Arc::new(TrustAll))
        .await
        .expect("connected");
    let (tx, mut out) = unbounded_channel();
    let handle = connected.run(Sink(tx), Box::new(FakeClipboard::default()), false);
    first_picture(&mut out, &handle).await;

    docker(&["exec", &xrdp.name, "pkill", "-x", "xterm"]);
    let closed = timeout(WAIT, async {
        loop {
            match out.recv().await.expect("session output") {
                Out::Closed(why) => return why,
                Out::Msg(msg) if msg[0] == 1 => handle.ack(),
                Out::Msg(_) => {}
            }
        }
    })
    .await
    .expect("closed");
    assert_eq!(closed, Some(RdpError::Ended("signed out".to_string())));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a running Docker daemon"]
async fn a_recreated_container_has_a_changed_certificate() {
    let mut xrdp = Xrdp::start();
    let check = Arc::new(Store {
        store: Mutex::new(CertStore::default()),
        key: xrdp.key(),
    });

    let unknown = connect_when_ready(xrdp.port, check.clone())
        .await
        .err()
        .expect("an unknown certificate");
    let RdpError::CertUnknown(first) = unknown else {
        panic!("expected CertUnknown, got {unknown:?}");
    };
    check
        .store
        .lock()
        .unwrap()
        .set(&xrdp.key(), &first.sha256)
        .unwrap();
    connect_when_ready(xrdp.port, check.clone())
        .await
        .expect("trusted");

    xrdp.recreate();
    let changed = connect_when_ready(xrdp.port, check.clone())
        .await
        .err()
        .expect("a changed certificate");
    let RdpError::CertChanged(second) = changed else {
        panic!("expected CertChanged, got {changed:?}");
    };
    assert_eq!(second.stored_sha256.as_deref(), Some(first.sha256.as_str()));
    assert_ne!(second.sha256, first.sha256);
}

/// A minimal SSH server: password `USER`/`PASSWORD`, and `direct-tcpip` to anywhere.
struct Forwarder;

impl server::Handler for Forwarder {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if user == USER && password == PASSWORD {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        match TcpStream::connect((host.to_string(), port as u16)).await {
            Ok(mut tcp) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut stream, &mut tcp).await;
                });
            }
            Err(_) => reply.reject(russh::ChannelOpenFailure::ConnectFailed).await,
        }
        Ok(())
    }
}

/// Starts the SSH server on a free port; returns the port and its host key.
async fn ssh_server() -> (u16, russh::keys::PublicKey) {
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]));
    let host_key = key.public_key().clone();
    let config = Arc::new(server::Config {
        keys: vec![key],
        auth_rejection_time: Duration::from_millis(1),
        auth_rejection_time_initial: Some(Duration::from_millis(1)),
        methods: MethodSet::from(&[MethodKind::Password][..]),
        ..Default::default()
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let config = config.clone();
            tokio::spawn(async move {
                if let Ok(session) = server::run_stream(config, socket, Forwarder).await {
                    let _ = session.await;
                }
            });
        }
    });
    (port, host_key)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a running Docker daemon"]
async fn a_session_through_an_ssh_tunnel() {
    let xrdp = Xrdp::start();
    // Wait until xrdp is up, over TCP.
    drop(
        connect_when_ready(xrdp.port, Arc::new(TrustAll))
            .await
            .expect("xrdp is up"),
    );

    let (ssh_port, host_key) = ssh_server().await;
    let dir = tempfile::tempdir().unwrap();
    let mut known_hosts = KnownHosts::load(&dir.path().join("known_hosts")).unwrap();
    known_hosts.add("127.0.0.1", ssh_port, &host_key).unwrap();
    let ssh = SshClient::connect(
        &Target {
            host: "127.0.0.1".into(),
            port: ssh_port,
            user: USER.into(),
        },
        Via::Direct,
        &known_hosts,
        &Credentials::Password(SecretString::from(PASSWORD.to_string())),
        &ConnectOptions::default(),
    )
    .await
    .expect("ssh");
    let tunnel = ssh
        .open_tunnel("127.0.0.1", xrdp.port)
        .await
        .expect("tunnel");

    // The certificate key names the tunnel.
    let key = cert_key("127.0.0.1", xrdp.port, Some(("127.0.0.1", ssh_port)));
    let check = Arc::new(Store {
        store: Mutex::new(CertStore::default()),
        key: key.clone(),
    });
    let unknown = connect(
        tunnel,
        params(SIZE),
        check.clone(),
        CancellationToken::new(),
    )
    .await
    .err()
    .expect("an unknown certificate");
    let RdpError::CertUnknown(details) = unknown else {
        panic!("expected CertUnknown, got {unknown:?}");
    };
    assert_eq!(details.key, key);
    check
        .store
        .lock()
        .unwrap()
        .set(&key, &details.sha256)
        .unwrap();

    let tunnel = ssh
        .open_tunnel("127.0.0.1", xrdp.port)
        .await
        .expect("tunnel");
    let connected = connect(tunnel, params(SIZE), check, CancellationToken::new())
        .await
        .expect("connected through the tunnel");
    let (tx, mut out) = unbounded_channel();
    let handle = connected.run(Sink(tx), Box::new(FakeClipboard::default()), false);
    first_picture(&mut out, &handle).await;
    handle.close();
}
