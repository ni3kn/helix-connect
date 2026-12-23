//! helix-rdp against a real RDP server: ironrdp-server from `tests/rdp-test-server`
//! (built on first use, which takes a minute), on TLS or NLA, over TCP on 127.0.0.1.
//! Run with `cargo test -p helix-rdp --test server -- --ignored`.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use helix_rdp::cert::{CertStore, cert_key};
use helix_rdp::{
    CertCheck, ClipboardError, DesktopSize, InputEvent, LocalClipboard, LockKeys, RdpError,
    RdpParams, RdpSink, Security, connect,
};
use secrecy::SecretString;
use tokio::net::TcpStream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

const USER: &str = "helix";
const PASSWORD: &str = "helix-test-pw";
const WAIT: Duration = Duration::from_secs(20);

/// Builds the test server once per test binary.
fn server_exe() -> &'static Path {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    EXE.get_or_init(|| {
        let manifest =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/rdp-test-server/Cargo.toml");
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("rdp-test-server");
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let status = Command::new(cargo)
            .args(["build", "--locked", "--manifest-path"])
            .arg(&manifest)
            .env("CARGO_TARGET_DIR", &target)
            .status()
            .expect("run cargo");
        assert!(status.success(), "building rdp-test-server failed");
        target
            .join("debug")
            .join(format!("rdp-test-server{}", std::env::consts::EXE_SUFFIX))
    })
}

struct Server {
    child: Child,
    port: u16,
    lines: UnboundedReceiver<String>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    /// `security`: "tls" or "hybrid" (NLA).
    async fn start(security: &str) -> Server {
        let exe = server_exe();
        let mut child = Command::new(exe)
            .args([security, USER, PASSWORD])
            .stdout(Stdio::piped())
            .spawn()
            .expect("start rdp-test-server");
        let stdout = child.stdout.take().expect("piped");
        let (tx, mut lines) = unbounded_channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let first = timeout(WAIT, lines.recv())
            .await
            .expect("LISTENING")
            .expect("a line");
        let port = first
            .strip_prefix("LISTENING ")
            .and_then(|p| p.parse().ok())
            .unwrap_or_else(|| panic!("unexpected first line: {first}"));
        Server { child, port, lines }
    }

    async fn tcp(&self) -> TcpStream {
        TcpStream::connect(("127.0.0.1", self.port))
            .await
            .expect("connect")
    }

    fn key(&self) -> String {
        cert_key("127.0.0.1", self.port, None)
    }

    /// The lines up to and including the first that contains `needle`.
    async fn lines_until(&mut self, needle: &str) -> Vec<String> {
        timeout(WAIT, async {
            let mut seen = Vec::new();
            loop {
                let line = self.lines.recv().await.expect("server output");
                let done = line.contains(needle);
                seen.push(line);
                if done {
                    return seen;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no line with {needle:?}"))
    }

    async fn wait_for(&mut self, needle: &str) {
        self.lines_until(needle).await;
    }
}

fn params(password: Option<&str>) -> RdpParams {
    RdpParams {
        server_name: "127.0.0.1".to_string(),
        user: USER.to_string(),
        domain: None,
        password: password.map(|p| SecretString::from(p.to_string())),
        size: DesktopSize {
            width: 1024,
            height: 768,
        },
        scale: 100,
        keyboard_layout: 0x0409,
    }
}

/// The certificate check of Helix: a `CertStore` under one key.
struct Store {
    store: Mutex<CertStore>,
    key: String,
}

impl CertCheck for Store {
    fn check(&self, cert_der: &[u8]) -> Result<(), RdpError> {
        self.store.lock().unwrap().check(&self.key, cert_der)
    }
}

struct TrustAll;

impl CertCheck for TrustAll {
    fn check(&self, _: &[u8]) -> Result<(), RdpError> {
        Ok(())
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

struct NoClipboard;

impl LocalClipboard for NoClipboard {
    fn get_text(&mut self) -> Result<Option<String>, ClipboardError> {
        Ok(None)
    }

    fn set_text(&mut self, _: &str) -> Result<(), ClipboardError> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "builds and starts tests/rdp-test-server"]
async fn tls_asks_for_the_certificate_then_the_password_then_connects() {
    let server = Server::start("tls").await;
    let check = Arc::new(Store {
        store: Mutex::new(CertStore::default()),
        key: server.key(),
    });

    let unknown = connect(
        server.tcp().await,
        params(Some(PASSWORD)),
        check.clone(),
        CancellationToken::new(),
    )
    .await
    .err()
    .expect("an unknown certificate");
    let RdpError::CertUnknown(details) = unknown else {
        panic!("expected CertUnknown, got {unknown:?}");
    };
    assert_eq!(details.key, server.key());
    assert!(details.self_signed);
    assert_eq!(details.stored_sha256, None);
    check
        .store
        .lock()
        .unwrap()
        .set(&server.key(), &details.sha256)
        .unwrap();

    let no_password = connect(
        server.tcp().await,
        params(None),
        check.clone(),
        CancellationToken::new(),
    )
    .await
    .err()
    .expect("no password");
    assert_eq!(no_password, RdpError::PasswordRequired);

    let connected = connect(
        server.tcp().await,
        params(Some(PASSWORD)),
        check.clone(),
        CancellationToken::new(),
    )
    .await
    .expect("connected");
    assert_eq!(connected.security(), Security::Tls);
    assert_eq!(
        connected.size(),
        DesktopSize {
            width: 1024,
            height: 768
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "builds and starts tests/rdp-test-server"]
async fn nla_rejects_a_wrong_password_and_accepts_the_right_one() {
    let server = Server::start("hybrid").await;
    let wrong = connect(
        server.tcp().await,
        params(Some("wrong")),
        Arc::new(TrustAll),
        CancellationToken::new(),
    )
    .await
    .err()
    .expect("a wrong password");
    assert_eq!(wrong, RdpError::AuthFailed);

    let connected = connect(
        server.tcp().await,
        params(Some(PASSWORD)),
        Arc::new(TrustAll),
        CancellationToken::new(),
    )
    .await
    .expect("connected");
    assert_eq!(connected.security(), Security::Nla);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "builds and starts tests/rdp-test-server"]
async fn a_rejected_certificate_stops_before_the_sign_in() {
    let mut server = Server::start("hybrid").await;
    let check = Arc::new(Store {
        store: Mutex::new(CertStore::default()),
        key: server.key(),
    });
    let rejected = connect(
        server.tcp().await,
        params(Some(PASSWORD)),
        check,
        CancellationToken::new(),
    )
    .await
    .err()
    .expect("rejected");
    assert!(matches!(rejected, RdpError::CertUnknown(_)), "{rejected:?}");
    let seen = server.lines_until("CLOSED").await;
    assert!(
        seen.iter().all(|line| !line.starts_with("AUTH")),
        "the server saw a sign-in: {seen:?}"
    );

    // The control: past a trusted certificate the server does see the sign-in.
    connect(
        server.tcp().await,
        params(Some(PASSWORD)),
        Arc::new(TrustAll),
        CancellationToken::new(),
    )
    .await
    .expect("connected");
    server.wait_for("AUTH helix").await;
}

struct BrokenClipboard;

impl LocalClipboard for BrokenClipboard {
    fn get_text(&mut self) -> Result<Option<String>, ClipboardError> {
        Err(ClipboardError("no display".to_string()))
    }

    fn set_text(&mut self, _: &str) -> Result<(), ClipboardError> {
        Err(ClipboardError("no display".to_string()))
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "builds and starts tests/rdp-test-server"]
async fn a_broken_clipboard_is_reported_once_and_the_session_goes_on() {
    let mut server = Server::start("tls").await;
    let connected = connect(
        server.tcp().await,
        params(Some(PASSWORD)),
        Arc::new(TrustAll),
        CancellationToken::new(),
    )
    .await
    .expect("connected");
    let (tx, mut out) = unbounded_channel();
    let handle = connected.run(Sink(tx), Box::new(BrokenClipboard), false);
    handle.focus(LockKeys {
        caps: true,
        num: false,
        scroll: false,
    });
    server.wait_for("Synchronize").await;
    handle.blur();
    handle.focus(LockKeys::default());
    handle.input(vec![InputEvent::Key {
        code: 30,
        extended: false,
        down: true,
    }]);
    server
        .wait_for("Pressed { code: 30, extended: false }")
        .await;
    handle.close();

    let mut unavailable = 0;
    timeout(WAIT, async {
        loop {
            match out.recv().await.expect("session output") {
                Out::Msg(msg) if msg == [6] => unavailable += 1,
                Out::Msg(msg) if msg[0] == 1 => handle.ack(),
                Out::Msg(_) => {}
                Out::Closed(why) => return assert_eq!(why, None),
            }
        }
    })
    .await
    .expect("closed");
    assert_eq!(unavailable, 1);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "builds and starts tests/rdp-test-server"]
async fn a_server_that_goes_away_ends_the_session() {
    let server = Server::start("tls").await;
    let connected = connect(
        server.tcp().await,
        params(Some(PASSWORD)),
        Arc::new(TrustAll),
        CancellationToken::new(),
    )
    .await
    .expect("connected");
    let (tx, mut out) = unbounded_channel();
    let _handle = connected.run(Sink(tx), Box::new(NoClipboard), false);
    drop(server);
    let closed = timeout(WAIT, async {
        loop {
            if let Out::Closed(why) = out.recv().await.expect("session output") {
                return why;
            }
        }
    })
    .await
    .expect("closed");
    assert_eq!(closed, Some(RdpError::Ended("connection lost".to_string())));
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

#[tokio::test(flavor = "multi_thread")]
#[ignore = "builds and starts tests/rdp-test-server"]
async fn a_session_draws_the_screen_sends_input_and_closes() {
    let mut server = Server::start("tls").await;
    let connected = connect(
        server.tcp().await,
        params(Some(PASSWORD)),
        Arc::new(TrustAll),
        CancellationToken::new(),
    )
    .await
    .expect("connected");
    let (tx, mut out) = unbounded_channel();
    let handle = connected.run(Sink(tx), Box::new(NoClipboard), false);

    // Frames until the red square (10,10)-(74,74) shows; every frame is acked.
    let mut screen = vec![0u8; 1024 * 768 * 4];
    timeout(WAIT, async {
        loop {
            match out.recv().await.expect("session output") {
                Out::Msg(msg) if msg[0] == 1 => {
                    paint(&mut screen, 1024, &msg);
                    handle.ack();
                    // Red after the bitmap codec: 254 or 255.
                    let px = (20 * 1024 + 20) * 4;
                    if let [r, 0, 0, 255] = screen[px..px + 4]
                        && r >= 250
                    {
                        return;
                    }
                }
                Out::Msg(_) => {}
                Out::Closed(why) => panic!("closed early: {why:?}"),
            }
        }
    })
    .await
    .expect("the red square");

    handle.input(vec![
        InputEvent::Key {
            code: 30,
            extended: false,
            down: true,
        },
        InputEvent::Key {
            code: 30,
            extended: false,
            down: false,
        },
    ]);
    server
        .wait_for("Pressed { code: 30, extended: false }")
        .await;
    server
        .wait_for("Released { code: 30, extended: false }")
        .await;
    handle.input(vec![InputEvent::Move { x: 100, y: 50 }]);
    server.wait_for("Move { x: 100, y: 50 }").await;

    handle.close();
    let closed = timeout(WAIT, async {
        loop {
            if let Out::Closed(why) = out.recv().await.expect("session output") {
                return why;
            }
        }
    })
    .await
    .expect("closed");
    assert_eq!(closed, None);
    server.wait_for("CLOSED").await;
}
