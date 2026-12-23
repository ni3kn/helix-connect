mod support;

use std::time::Duration;

use helix_shell::{Command, CommandHost, PtyEvent, ShellError};
use helix_ssh::{
    ClientRef, ConnectOptions, Credentials, KnownHosts, SshClient, SshHost, Target, Via,
};
use secrecy::SecretString;
use support::{PASSWORD, ServerOptions, USER};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Conn(SshClient);

impl ClientRef for Conn {
    fn client(&self) -> &SshClient {
        &self.0
    }
}

async fn host() -> (SshHost<Conn>, support::TestServer, tempfile::TempDir) {
    let server = support::start(7, ServerOptions::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut kh = KnownHosts::load(&dir.path().join("known_hosts")).unwrap();
    kh.add("127.0.0.1", server.port, &server.host_key).unwrap();
    let client = SshClient::connect(
        &Target {
            host: "127.0.0.1".into(),
            port: server.port,
            user: USER.into(),
        },
        Via::Direct,
        &kh,
        &Credentials::Password(SecretString::from(PASSWORD.to_string())),
        &ConnectOptions::default(),
    )
    .await
    .unwrap();
    (SshHost::new(Conn(client)), server, dir)
}

#[tokio::test]
async fn exec_quotes_argv_and_collects_stdout() {
    let (host, server, _d) = host().await;
    let out = host
        .exec(&Command::new(["docker", "ps", "--format", "{{json .}}"]))
        .await
        .unwrap();
    let expected = "docker ps --format '{{json .}}'";
    assert_eq!(server.observed.lock().unwrap().execs, vec![expected]);
    assert_eq!(out.stdout, format!("{expected}\n").into_bytes());
    assert_eq!(out.status, Some(0));
}

#[tokio::test]
async fn exec_quotes_names_with_spaces_and_quotes() {
    let (host, server, _d) = host().await;
    host.exec(&Command::new(["docker", "exec", "-it", "we'b x", "sh"]))
        .await
        .unwrap();
    assert_eq!(
        server.observed.lock().unwrap().execs,
        vec![r"docker exec -it 'we'\''b x' sh"]
    );
}

#[tokio::test]
async fn exec_separates_stderr_and_reports_status() {
    let (host, _s, _d) = host().await;
    let out = host.exec(&Command::new(["fail"])).await.unwrap();
    assert_eq!(out.status, Some(127));
    assert_eq!(out.stderr, b"nope\n");
    assert!(out.stdout.is_empty());
}

#[tokio::test]
async fn exec_times_out() {
    let (host, _s, _d) = host().await;
    let r = tokio::time::timeout(
        Duration::from_secs(3),
        host.exec(&Command::new(["hang"]).timeout(Duration::from_millis(300))),
    )
    .await
    .expect("exec did not honour its timeout");
    assert!(matches!(r, Err(ShellError::Timeout(_))), "{r:?}");
}

#[tokio::test]
async fn open_pty_round_trip_and_exit() {
    let (host, _s, _d) = host().await;
    let mut ch = host
        .open_pty(&["interactive".to_string()], 80, 24)
        .await
        .unwrap();
    ch.writer.write(b"hi").await.unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(3), ch.reader.next())
        .await
        .unwrap();
    assert_eq!(ev, Some(PtyEvent::Data(b"hi".to_vec())));
    ch.writer.write(b"exit\r").await.unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(3), ch.reader.next())
        .await
        .unwrap();
    assert_eq!(ev, Some(PtyEvent::Exit(Some(3))));
}

async fn wait_closed(server: &support::TestServer, n: usize) -> bool {
    for _ in 0..30 {
        if server.observed.lock().unwrap().closed_channels >= n {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test]
async fn timed_out_exec_closes_its_channel() {
    let (host, server, _d) = host().await;
    let r = host
        .exec(&Command::new(["hang"]).timeout(Duration::from_millis(300)))
        .await;
    assert!(matches!(r, Err(ShellError::Timeout(_))), "{r:?}");
    assert!(wait_closed(&server, 1).await, "server never saw the close");
}

#[tokio::test]
async fn dropped_pty_closes_its_channel() {
    let (host, server, _d) = host().await;
    let ch = host
        .open_pty(&["interactive".to_string()], 80, 24)
        .await
        .unwrap();
    assert_eq!(server.observed.lock().unwrap().closed_channels, 0);
    drop(ch);
    assert!(wait_closed(&server, 1).await, "server never saw the close");
}

#[tokio::test]
async fn refused_exec_is_reported() {
    let (host, server, _d) = host().await;
    let r = host.exec(&Command::new(["refuse"])).await;
    match r {
        Err(ShellError::Transport(m)) => assert!(m.contains("refused"), "{m}"),
        other => panic!("expected Transport error, got {other:?}"),
    }
    // The half-opened channel is closed too.
    assert!(wait_closed(&server, 1).await);
}

fn max_closes(server: &support::TestServer) -> usize {
    let o = server.observed.lock().unwrap();
    o.close_counts.values().copied().max().unwrap_or(0)
}

#[tokio::test]
async fn pty_that_exited_is_not_closed_again_on_drop() {
    let (host, server, _d) = host().await;
    let mut ch = host
        .open_pty(&["interactive".to_string()], 80, 24)
        .await
        .unwrap();
    ch.writer.write(b"exit\r").await.unwrap();
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(3), ch.reader.next())
            .await
            .unwrap();
        if matches!(ev, Some(PtyEvent::Exit(_))) {
            break;
        }
    }
    let before = server.observed.lock().unwrap().closed_channels;
    let _ = ch.writer.close().await;
    drop(ch);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(server.observed.lock().unwrap().closed_channels, before);
    assert!(max_closes(&server) <= 1);
}

#[tokio::test]
async fn completed_exec_sends_no_close_of_its_own() {
    let (host, server, _d) = host().await;
    host.exec(&Command::new(["echo", "x"])).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(max_closes(&server) <= 1);
}

#[tokio::test]
async fn cancelled_exec_closes_its_channel_once() {
    let (host, server, _d) = host().await;
    let r = tokio::time::timeout(
        Duration::from_millis(200),
        host.exec(&Command::new(["hang"])),
    )
    .await;
    assert!(r.is_err());
    assert!(wait_closed(&server, 1).await, "server never saw the close");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(server.observed.lock().unwrap().closed_channels, 1);
    assert_eq!(max_closes(&server), 1);
}

#[tokio::test]
async fn spawn_streams_stdin_to_stdout_and_reports_exit() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (host, server, _d) = host().await;
        let mut p = host.spawn(&["cat".to_string()]).await.unwrap();
        let mut stdin = p.stdin.take().unwrap();
        stdin.write_all(b"hello ").await.unwrap();
        stdin.write_all(b"world").await.unwrap();
        drop(stdin);
        let mut out = Vec::new();
        p.stdout.read_to_end(&mut out).await.unwrap();
        assert_eq!(out, b"hello world");
        assert_eq!(p.done.await.unwrap().status, Some(0));
        assert_eq!(server.observed.lock().unwrap().execs, vec!["cat"]);
        // The server closed first; the client must not send a CLOSE of its own.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(server.observed.lock().unwrap().closed_channels, 0);
    })
    .await
    .expect("timed out");
}

#[tokio::test]
async fn spawn_collects_stderr_and_status() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (host, _s, _d) = host().await;
        let mut p = host.spawn(&["fail".to_string()]).await.unwrap();
        let mut out = Vec::new();
        p.stdout.read_to_end(&mut out).await.unwrap();
        assert!(out.is_empty());
        let done = p.done.await.unwrap();
        assert_eq!(done.status, Some(127));
        assert_eq!(
            done.stderr,
            b"nope
"
        );
    })
    .await
    .expect("timed out");
}

#[tokio::test]
async fn dropping_a_spawned_process_closes_its_channel_once() {
    let (host, server, _d) = host().await;
    let p = host.spawn(&["hang".to_string()]).await.unwrap();
    drop(p);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while server.observed.lock().unwrap().closed_channels == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "channel was never closed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let observed = server.observed.lock().unwrap();
    assert_eq!(observed.closed_channels, 1);
    assert!(
        observed.close_counts.values().all(|&n| n <= 1),
        "{:?}",
        observed.close_counts
    );
}

#[tokio::test]
async fn dropping_a_running_process_sends_term_before_the_close() {
    let (host, server, _d) = host().await;
    let p = host.spawn(&["hang".to_string()]).await.unwrap();
    drop(p);
    support::wait_for(|| (server.observed.lock().unwrap().closed_channels > 0).then_some(())).await;
    assert_eq!(
        server.observed.lock().unwrap().channel_requests,
        vec!["signal TERM".to_string(), "close".into()]
    );
}

#[tokio::test]
async fn a_finished_process_gets_no_signal() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (host, server, _d) = host().await;
        let mut p = host.spawn(&["fail".to_string()]).await.unwrap();
        let mut out = Vec::new();
        p.stdout.read_to_end(&mut out).await.unwrap();
        assert_eq!(p.done.await.unwrap().status, Some(127));
        drop(p.stdin);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(server.observed.lock().unwrap().channel_requests.is_empty());
    })
    .await
    .expect("timed out");
}

#[tokio::test]
async fn spawn_with_stdout_dropped_still_resolves_done() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (host, _s, _d) = host().await;
        let mut p = host.spawn(&["cat".to_string()]).await.unwrap();
        drop(p.stdout);
        let mut stdin = p.stdin.take().unwrap();
        stdin.write_all(&vec![b'x'; 200 * 1024]).await.unwrap();
        drop(stdin);
        assert_eq!(p.done.await.unwrap().status, Some(0));
    })
    .await
    .expect("timed out");
}
