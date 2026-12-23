//! The runner against OpenSSH and `docker exec -i` in Docker (the `helix-openssh-test`
//! image of helix-ssh, built on first use). Ignored by default; with Docker running:
//! `cargo test -p helix-scripts --test live -- --ignored --test-threads=1`.
//! Each test runs its own container and removes it afterwards.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use helix_core::ScriptDialect;
use helix_scripts::launch::{Place, launch_spec};
use helix_scripts::runner::{Launch, Launched, RunHandle, RunOptions, TargetEvent, start};
use helix_shell::{CommandHost, LocalHost, Output, ShellError};
use helix_ssh::{
    ClientRef, ConnectOptions, Credentials, KnownHosts, PublicKey, SshClient, SshError, SshHost,
    Target, Via,
};
use secrecy::SecretString;
use tokio::sync::mpsc;

const IMAGE: &str = "helix-openssh-test";
const USER: &str = "helix";
const PASSWORD: &str = "helix-ssh-pw";
const WAIT: Duration = Duration::from_secs(30);

fn image() {
    static BUILT: OnceLock<()> = OnceLock::new();
    BUILT.get_or_init(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../helix-ssh/tests/openssh");
        let out = Command::new("docker")
            .args(["build", "-q", "-t", IMAGE])
            .arg(&dir)
            .output()
            .expect("run docker build");
        assert!(out.status.success(), "docker build failed");
    });
}

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker")
        .args(args)
        .output()
        .expect("run docker");
    assert!(out.status.success(), "docker {args:?} failed");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// One OpenSSH container; removed when dropped, also when the test fails.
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
            "helix-scripts-it-{}-{}-{}",
            std::process::id(),
            nanos % 1_000_000_000,
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let port = {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            listener.local_addr().unwrap().port()
        };
        let publish = format!("127.0.0.1:{port}:22");
        docker(&["run", "-d", "--name", &name, "-p", &publish, IMAGE]);
        OpenSsh { name, port }
    }

    fn processes(&self) -> String {
        docker(&["exec", &self.name, "ps", "-o", "args"])
    }

    /// Connects as `helix`, trusting the host key; waits for sshd to come up.
    async fn connect(&self) -> SshClient {
        let dir = tempfile::tempdir().unwrap();
        let mut known_hosts = KnownHosts::load(&dir.path().join("known_hosts")).unwrap();
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let result = SshClient::connect(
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
            .await;
            match result {
                Ok(client) => return client,
                Err(SshError::HostKeyUnknown { key, .. }) => {
                    let key = PublicKey::from_openssh(&key.public_key).unwrap();
                    known_hosts.add("127.0.0.1", self.port, &key).unwrap();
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

struct Conn(SshClient);

impl ClientRef for Conn {
    fn client(&self) -> &SshClient {
        &self.0
    }
}

/// One connection for several targets, as the app shares a session per host.
struct Shared(Arc<SshClient>);

impl ClientRef for Shared {
    fn client(&self) -> &SshClient {
        &self.0
    }
}

/// A target as the app builds one: a host, an exec prefix, the dialect and the body.
struct LiveLaunch {
    host: Arc<dyn CommandHost>,
    prefix: Vec<String>,
    dialect: ScriptDialect,
    body: String,
}

impl Launch for LiveLaunch {
    type Error = String;

    async fn launch(&self) -> Result<Launched, String> {
        let spec =
            launch_spec(self.dialect, &self.body, &Place::Remote).map_err(|e| e.to_string())?;
        let argv: Vec<String> = self.prefix.iter().cloned().chain(spec.argv).collect();
        let process = self.host.spawn(&argv).await.map_err(|e| e.to_string())?;
        Ok(Launched {
            process,
            stdin: spec.stdin,
            guard: spec.temp_file,
            marker: spec.marker,
        })
    }

    fn not_started(&self, output: Output) -> String {
        format!(
            "not started ({:?}): {}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    }

    fn lost(&self, error: ShellError) -> String {
        format!("lost: {error}")
    }
}

type Event = (usize, TargetEvent<String>);

fn run(target: LiveLaunch) -> (RunHandle, mpsc::UnboundedReceiver<Event>) {
    run_all(vec![target])
}

fn run_all(targets: Vec<LiveLaunch>) -> (RunHandle, mpsc::UnboundedReceiver<Event>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = start(
        targets,
        move |target, event| {
            let _ = tx.send((target, event));
        },
        RunOptions::default(),
    );
    (handle, rx)
}

/// All output and the final event.
async fn finish(rx: &mut mpsc::UnboundedReceiver<Event>) -> (Vec<u8>, TargetEvent<String>) {
    let mut output = Vec::new();
    loop {
        let (_, event) = tokio::time::timeout(WAIT, rx.recv())
            .await
            .expect("no event within 30 s")
            .expect("sink closed");
        match event {
            TargetEvent::Output(bytes) => output.extend(bytes),
            event if event.is_final() => return (output, event),
            _ => {}
        }
    }
}

async fn ssh_target(server: &OpenSsh, dialect: ScriptDialect, body: &str) -> LiveLaunch {
    LiveLaunch {
        host: Arc::new(SshHost::new(Conn(server.connect().await))),
        prefix: vec![],
        dialect,
        body: body.into(),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn ssh_sh_streams_output_and_reports_the_exit_code() {
    let server = OpenSsh::start().await;
    let target = ssh_target(
        &server,
        ScriptDialect::Sh,
        "echo 'héllo ✓'\necho err >&2\nif true; then\n  echo block\nfi\nexit 3\n",
    )
    .await;
    let (_handle, mut rx) = run(target);
    let (output, last) = finish(&mut rx).await;
    assert_eq!(String::from_utf8_lossy(&output), "héllo ✓\nerr\nblock\n");
    assert!(
        matches!(last, TargetEvent::Exited { code: Some(3), .. }),
        "{last:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn ssh_without_pwsh_is_not_started() {
    let server = OpenSsh::start().await;
    let target = ssh_target(&server, ScriptDialect::Pwsh, "Get-Date").await;
    let (_handle, mut rx) = run(target);
    let (output, last) = finish(&mut rx).await;
    assert!(output.is_empty());
    let TargetEvent::Failed { error, .. } = last else {
        panic!("expected a failure: {last:?}")
    };
    assert!(error.starts_with("not started (Some(127))"), "{error}");
    assert!(error.contains("not found"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn ssh_cancel_stops_the_remote_process() {
    let server = OpenSsh::start().await;
    let target = ssh_target(&server, ScriptDialect::Sh, "sleep 4711\n").await;
    let (handle, mut rx) = run(target);
    let deadline = tokio::time::Instant::now() + WAIT;
    while !server.processes().contains("sleep 4711") {
        assert!(
            tokio::time::Instant::now() < deadline,
            "sleep never started"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    handle.cancel(0);
    let (_, last) = finish(&mut rx).await;
    assert!(
        matches!(last, TargetEvent::Cancelled { duration: Some(_) }),
        "{last:?}"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while server.processes().contains("sleep 4711") {
        assert!(
            tokio::time::Instant::now() < deadline,
            "sleep still runs: {}",
            server.processes()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn docker_exec_runs_sh_in_a_container() {
    let server = OpenSsh::start().await;
    let target = LiveLaunch {
        host: Arc::new(LocalHost::default()),
        prefix: ["docker", "exec", "-i", server.name.as_str()]
            .map(String::from)
            .to_vec(),
        dialect: ScriptDialect::Sh,
        body: "cat /etc/alpine-release >/dev/null && echo in-container\nexit 4\n".into(),
    };
    let (_handle, mut rx) = run(target);
    let (output, last) = finish(&mut rx).await;
    assert_eq!(String::from_utf8_lossy(&output), "in-container\n");
    assert!(
        matches!(last, TargetEvent::Exited { code: Some(4), .. }),
        "{last:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn ssh_targets_share_one_connection_and_keep_their_output_apart() {
    let server = OpenSsh::start().await;
    let client = Arc::new(server.connect().await);
    let targets = (0..3)
        .map(|i| LiveLaunch {
            host: Arc::new(SshHost::new(Shared(client.clone()))),
            prefix: vec![],
            dialect: ScriptDialect::Sh,
            body: format!("for n in 1 2 3; do echo t{i}-$n; sleep 0.2; done\nexit {i}\n"),
        })
        .collect();
    let (_handle, mut rx) = run_all(targets);
    let mut output = vec![Vec::new(); 3];
    let mut codes = vec![None; 3];
    while codes.iter().any(Option::is_none) {
        let (target, event) = tokio::time::timeout(WAIT, rx.recv())
            .await
            .expect("no event within 30 s")
            .expect("sink closed");
        match event {
            TargetEvent::Output(bytes) => output[target].extend(bytes),
            TargetEvent::Exited { code, .. } => codes[target] = Some(code),
            event if event.is_final() => panic!("target {target}: {event:?}"),
            _ => {}
        }
    }
    for (i, (output, code)) in output.iter().zip(codes).enumerate() {
        assert_eq!(
            String::from_utf8_lossy(output),
            format!("t{i}-1\nt{i}-2\nt{i}-3\n")
        );
        assert_eq!(code, Some(Some(i as u32)));
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn ssh_large_output_arrives_whole_and_in_order() {
    let server = OpenSsh::start().await;
    let target = ssh_target(&server, ScriptDialect::Sh, "seq 1 200000\n").await;
    let (_handle, mut rx) = run(target);
    let (output, last) = finish(&mut rx).await;
    let expected: String = (1..=200_000).map(|n| format!("{n}\n")).collect();
    assert!(
        output == expected.as_bytes(),
        "{} bytes, expected {}",
        output.len(),
        expected.len()
    );
    assert!(
        matches!(last, TargetEvent::Exited { code: Some(0), .. }),
        "{last:?}"
    );
}

/// F6 in the spec: cancelling stops the local `docker exec`, not the process in the
/// container. If this fails, Docker now stops it too: update the backlog.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn docker_exec_cancel_leaves_the_process_in_the_container() {
    let server = OpenSsh::start().await;
    let target = LiveLaunch {
        host: Arc::new(LocalHost::default()),
        prefix: ["docker", "exec", "-i", server.name.as_str()]
            .map(String::from)
            .to_vec(),
        dialect: ScriptDialect::Sh,
        body: "sleep 4712\n".into(),
    };
    let (handle, mut rx) = run(target);
    let deadline = tokio::time::Instant::now() + WAIT;
    while !server.processes().contains("sleep 4712") {
        assert!(
            tokio::time::Instant::now() < deadline,
            "sleep never started"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    handle.cancel(0);
    let (_, last) = finish(&mut rx).await;
    assert!(
        matches!(last, TargetEvent::Cancelled { duration: Some(_) }),
        "{last:?}"
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        server.processes().contains("sleep 4712"),
        "sleep stopped: {}",
        server.processes()
    );
}
