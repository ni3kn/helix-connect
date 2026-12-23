//! Port forwards against OpenSSH in Docker (`tests/openssh/Dockerfile`, built on first
//! use as `helix-openssh-test`). Ignored by default; with Docker running:
//! `cargo test -p helix-ssh --test forward_live -- --ignored --test-threads=1`.
//! Each test runs its own container on a free port and removes it afterwards.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use helix_ssh::forward::{
    Backoff, ConnectFailure, Connector, ForwardError, ForwardKind, ForwardOptions, ForwardSink,
    ForwardSpec, ForwardStatus, start_with,
};
use helix_ssh::{
    ConnectOptions, Credentials, KnownHosts, PublicKey, SshClient, SshError, Target, Via,
};
use secrecy::SecretString;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

const IMAGE: &str = "helix-openssh-test";
const USER: &str = "helix";
const PASSWORD: &str = "helix-ssh-pw";
const WAIT: Duration = Duration::from_secs(30);

fn image() {
    static BUILT: OnceLock<()> = OnceLock::new();
    BUILT.get_or_init(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/openssh");
        let out = Command::new("docker")
            .args(["build", "-q", "-t", IMAGE])
            .arg(&dir)
            .output()
            .expect("run docker build");
        assert!(
            out.status.success(),
            "docker build failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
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

/// One OpenSSH container on a fixed local port (kept across `docker restart`); removed
/// when dropped, also when the test fails. `docker` calls block, so the tests run on
/// the multi-thread runtime: the forward keeps serving meanwhile.
struct OpenSsh {
    name: String,
    port: u16,
}

impl Drop for OpenSsh {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.name])
            .output();
    }
}

impl OpenSsh {
    async fn start() -> OpenSsh {
        image();
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!(
            "helix-openssh-it-{}-{}-{}",
            std::process::id(),
            nanos % 1_000_000_000,
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let port = free_port().await;
        let publish = format!("127.0.0.1:{port}:22");
        docker(&["run", "-d", "--name", &name, "-p", &publish, IMAGE]);
        OpenSsh { name, port }
    }

    fn exec(&self, script: &str) -> String {
        docker(&["exec", &self.name, "sh", "-c", script])
    }
}

async fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

/// Connects with the password, trusting the container's host key on first use.
#[derive(Clone)]
struct LiveConnector {
    port: u16,
    known_hosts: Arc<Mutex<KnownHosts>>,
    _dir: Arc<tempfile::TempDir>,
}

impl LiveConnector {
    fn new(port: u16) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let known_hosts = KnownHosts::load(&dir.path().join("known_hosts")).unwrap();
        Self {
            port,
            known_hosts: Arc::new(Mutex::new(known_hosts)),
            _dir: Arc::new(dir),
        }
    }

    async fn try_connect(&self) -> helix_ssh::Result<SshClient> {
        let known_hosts = self.known_hosts.lock().unwrap().clone();
        SshClient::connect(
            &Target {
                host: "127.0.0.1".into(),
                port: self.port,
                user: USER.into(),
            },
            Via::Direct,
            &known_hosts,
            &Credentials::Password(SecretString::from(PASSWORD.to_string())),
            &ConnectOptions {
                timeout: Duration::from_secs(5),
                ..Default::default()
            },
        )
        .await
    }

    /// Waits for sshd (a fresh container needs a moment) and trusts its key.
    async fn ready(&self) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            match self.try_connect().await {
                Ok(_) => return,
                Err(SshError::HostKeyUnknown { key, .. }) => {
                    let key = PublicKey::from_openssh(&key.public_key).unwrap();
                    self.known_hosts
                        .lock()
                        .unwrap()
                        .add("127.0.0.1", self.port, &key)
                        .unwrap();
                }
                Err(e) => {
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "sshd not ready: {e}"
                    );
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    }
}

impl Connector for LiveConnector {
    type Conn = Box<SshClient>;
    type Error = String;

    async fn connect(&self) -> Result<Box<SshClient>, ConnectFailure<String>> {
        match self.try_connect().await {
            Ok(client) => Ok(Box::new(client)),
            Err(e @ (SshError::HostKeyUnknown { .. } | SshError::HostKeyChanged { .. })) => {
                Err(ConnectFailure::Fatal(e.to_string()))
            }
            Err(e) => Err(ConnectFailure::Retry(e.to_string())),
        }
    }

    async fn unlocked(&self) {}
}

#[derive(Debug, PartialEq, Eq)]
enum Heard {
    Active,
    Reconnecting(String),
    Other(String),
}

struct Sink(mpsc::UnboundedSender<Heard>);

impl ForwardSink<String> for Sink {
    fn status(&self, status: ForwardStatus<String>) {
        let _ = self.0.send(match status {
            ForwardStatus::Active => Heard::Active,
            ForwardStatus::Reconnecting { reason, .. } => Heard::Reconnecting(reason),
            other => Heard::Other(format!("{other:?}")),
        });
    }
    fn connections(&self, _open: u32, _last_error: Option<String>) {}
}

fn options() -> ForwardOptions {
    ForwardOptions {
        backoff: Backoff::new([200, 500, 1000].map(Duration::from_millis).to_vec()),
        ..Default::default()
    }
}

fn spec(kind: ForwardKind, bind_address: &str, bind_port: u16) -> ForwardSpec {
    ForwardSpec {
        kind,
        bind_address: bind_address.into(),
        bind_port,
        via: "openssh".into(),
    }
}

async fn ready() -> (OpenSsh, LiveConnector) {
    let ssh = OpenSsh::start().await;
    let connector = LiveConnector::new(ssh.port);
    connector.ready().await;
    (ssh, connector)
}

/// `GET /` over `tcp`; returns the whole answer (the server closes after it).
async fn http_get(mut tcp: TcpStream) -> String {
    tcp.write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    let mut answer = Vec::new();
    tokio::time::timeout(WAIT, tcp.read_to_end(&mut answer))
        .await
        .expect("an answer in time")
        .unwrap();
    String::from_utf8_lossy(&answer).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker"]
async fn live_local_forward_reaches_the_http_server() {
    let (_ssh, connector) = ready().await;
    let port = free_port().await;
    let (tx, _rx) = mpsc::unbounded_channel();
    let handle = start_with(
        spec(
            ForwardKind::Local {
                host: "localhost".into(),
                port: 8000,
            },
            "127.0.0.1",
            port,
        ),
        options(),
        connector,
        Sink(tx),
    )
    .await
    .unwrap();
    let answer = http_get(TcpStream::connect(("127.0.0.1", port)).await.unwrap()).await;
    assert!(answer.contains("helix-forward-ok"), "{answer}");
    handle.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker"]
async fn live_socks5h_request_resolves_on_the_server() {
    let (_ssh, connector) = ready().await;
    let proxy = free_port().await;
    let (tx, _rx) = mpsc::unbounded_channel();
    let handle = start_with(
        spec(ForwardKind::Dynamic, "127.0.0.1", proxy),
        options(),
        connector,
        Sink(tx),
    )
    .await
    .unwrap();
    // socks5h: the name goes to the proxy unresolved.
    let mut tcp = TcpStream::connect(("127.0.0.1", proxy)).await.unwrap();
    tcp.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0u8; 2];
    tcp.read_exact(&mut method).await.unwrap();
    assert_eq!(method, [5, 0]);
    let mut request = vec![5, 1, 0, 3, 9];
    request.extend_from_slice(b"localhost");
    request.extend_from_slice(&8000u16.to_be_bytes());
    tcp.write_all(&request).await.unwrap();
    let mut reply = [0u8; 10];
    tcp.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[1], 0, "SOCKS reply {reply:?}");
    let answer = http_get(tcp).await;
    assert!(answer.contains("helix-forward-ok"), "{answer}");
    handle.stop().await;
}

/// Answers every request with `from-helix`.
async fn http_here() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match tcp.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend_from_slice(&chunk[..n]),
                    }
                }
                let _ = tcp
                    .write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 10\r\n\r\nfrom-helix")
                    .await;
            });
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker"]
async fn live_remote_forward_serves_curl_in_the_container() {
    let (ssh, connector) = ready().await;
    let here = http_here().await;
    let (tx, _rx) = mpsc::unbounded_channel();
    let handle = start_with(
        spec(
            ForwardKind::Remote {
                host: "127.0.0.1".into(),
                port: here,
            },
            "localhost",
            9000,
        ),
        options(),
        connector,
        Sink(tx),
    )
    .await
    .unwrap();
    // Both loopbacks: OpenSSH listens on 127.0.0.1 and ::1 and echoes `localhost` back.
    assert_eq!(ssh.exec("curl -s http://127.0.0.1:9000/"), "from-helix");
    assert_eq!(ssh.exec("curl -s 'http://[::1]:9000/'"), "from-helix");
    handle.stop().await;
    // Cancelled on the server: nothing listens any more.
    assert_eq!(ssh.exec("netstat -tln | grep -c ':9000 ' || true"), "0");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker"]
async fn live_remote_forward_on_a_busy_port_is_refused() {
    let (_ssh, connector) = ready().await;
    let (tx, _rx) = mpsc::unbounded_channel();
    let err = start_with(
        spec(
            ForwardKind::Remote {
                host: "127.0.0.1".into(),
                port: 1,
            },
            "0.0.0.0",
            8000,
        ),
        options(),
        connector,
        Sink(tx),
    )
    .await
    .err()
    .expect("refused");
    assert!(
        matches!(&err, ForwardError::RemoteRefused { address, port } if address == "0.0.0.0" && *port == 8000),
        "{err:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker"]
async fn live_docker_restart_reconnects_with_backoff() {
    let (ssh, connector) = ready().await;
    let port = free_port().await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let handle = start_with(
        spec(
            ForwardKind::Local {
                host: "localhost".into(),
                port: 8000,
            },
            "127.0.0.1",
            port,
        ),
        options(),
        connector,
        Sink(tx),
    )
    .await
    .unwrap();
    assert_eq!(rx.recv().await, Some(Heard::Active));
    docker(&["restart", "-t", "1", &ssh.name]);
    let mut heard = vec![];
    loop {
        let next = tokio::time::timeout(WAIT, rx.recv())
            .await
            .expect("Active again within 30 s")
            .unwrap();
        if next == Heard::Active {
            break;
        }
        heard.push(next);
    }
    assert!(
        matches!(heard.first(), Some(Heard::Reconnecting(_))),
        "{heard:?}"
    );
    let answer = http_get(TcpStream::connect(("127.0.0.1", port)).await.unwrap()).await;
    assert!(answer.contains("helix-forward-ok"), "{answer}");
    handle.stop().await;
}
