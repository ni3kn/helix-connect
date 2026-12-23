//! Remote forwards (`SshClient::remote_forward`) against the in-process server.

mod support;

use std::time::Duration;

use helix_ssh::{
    ConnectOptions, Credentials, ForwardEvents, KnownHosts, RemoteTarget, SshClient, SshError,
    Target, Via,
};
use secrecy::SecretString;
use support::{PASSWORD, ServerOptions, TestServer, USER, wait_for};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

async fn connected(options: ServerOptions) -> (TestServer, SshClient, tempfile::TempDir) {
    let server = support::start(40, options).await;
    let dir = tempfile::tempdir().unwrap();
    let mut known_hosts = KnownHosts::load(&dir.path().join("known_hosts")).unwrap();
    known_hosts
        .add("127.0.0.1", server.port, &server.host_key)
        .unwrap();
    let client = SshClient::connect(
        &Target {
            host: "127.0.0.1".into(),
            port: server.port,
            user: USER.into(),
        },
        Via::Direct,
        &known_hosts,
        &Credentials::Password(SecretString::from(PASSWORD.to_string())),
        &ConnectOptions::default(),
    )
    .await
    .unwrap();
    (server, client, dir)
}

fn local(port: u16) -> RemoteTarget {
    RemoteTarget {
        host: "127.0.0.1".into(),
        port,
    }
}

/// Sends `ping` through the server's listener for `port` and returns the answer.
async fn ping(server: &TestServer, port: u32) -> Vec<u8> {
    let mut tcp = TcpStream::connect(server.listener(port).await)
        .await
        .unwrap();
    tcp.write_all(b"ping").await.unwrap();
    let mut answer = vec![0u8; 4];
    tokio::time::timeout(Duration::from_secs(10), tcp.read_exact(&mut answer))
        .await
        .unwrap()
        .unwrap();
    answer
}

#[tokio::test]
async fn a_connection_on_the_server_reaches_the_target_here() {
    let (server, client, _dir) = connected(ServerOptions::default()).await;
    let echo = support::echo_server().await;
    let events = ForwardEvents::new();
    let guard = client
        .remote_forward("localhost", 9000, local(echo), events.clone())
        .await
        .unwrap();
    assert_eq!(guard.address(), ("localhost", 9000));
    assert_eq!(ping(&server, 9000).await, b"ping");
    assert_eq!(
        server.observed.lock().unwrap().forwards,
        vec![("localhost".to_string(), 9000)]
    );
}

#[tokio::test]
async fn a_normalised_connected_address_still_finds_the_route() {
    let (server, client, _dir) = connected(ServerOptions {
        forward_reply_address: Some("127.0.0.1".into()),
        ..Default::default()
    })
    .await;
    let echo = support::echo_server().await;
    let _guard = client
        .remote_forward("localhost", 9000, local(echo), ForwardEvents::new())
        .await
        .unwrap();
    assert_eq!(ping(&server, 9000).await, b"ping");
}

#[tokio::test]
async fn a_channel_right_after_the_answer_finds_the_route() {
    let (server, client, _dir) = connected(ServerOptions {
        forward_open_early: true,
        ..Default::default()
    })
    .await;
    let echo = support::echo_server().await;
    let _guard = client
        .remote_forward("localhost", 9000, local(echo), ForwardEvents::new())
        .await
        .unwrap();
    let observed = server.observed.clone();
    let reply = wait_for(|| observed.lock().unwrap().early_reply.clone()).await;
    assert_eq!(reply, b"early");
    assert_eq!(server.observed.lock().unwrap().forwards_refused, 0);
}

#[tokio::test]
async fn a_refused_forward_is_an_error_and_cancels_nothing() {
    let (server, client, _dir) = connected(ServerOptions::default()).await;
    server
        .refuse_forwards
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let err = client
        .remote_forward("localhost", 9000, local(1), ForwardEvents::new())
        .await
        .err()
        .expect("refused");
    match &err {
        SshError::RemoteForwardRefused { address, port } => {
            assert_eq!((address.as_str(), *port), ("localhost", 9000));
        }
        other => panic!("expected RemoteForwardRefused, got {other:?}"),
    }
    assert_eq!(
        err.to_string(),
        "The server refused to listen on localhost:9000"
    );
    // The connection is still usable, and no cancel went out.
    let echo = support::echo_server().await;
    let tunnel = client.open_tunnel("127.0.0.1", echo).await;
    assert!(tunnel.is_ok());
    assert!(server.observed.lock().unwrap().cancels.is_empty());
}

#[tokio::test]
async fn open_tunnel_gives_up_when_the_server_never_answers() {
    let (_server, client, _dir) = connected(ServerOptions {
        direct_tcpip_hang: true,
        ..Default::default()
    })
    .await;
    // Pause only now: connecting needs real time. Idle, the paused clock jumps ahead.
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let err = client
        .open_tunnel("127.0.0.1", 1)
        .await
        .err()
        .expect("times out");
    assert!(matches!(err, SshError::Timeout { .. }), "{err:?}");
    assert!(started.elapsed() >= ConnectOptions::default().timeout);
}

#[tokio::test]
async fn cancel_tells_the_server_with_the_requested_address() {
    let (server, client, _dir) = connected(ServerOptions {
        forward_reply_address: Some("::1".into()),
        ..Default::default()
    })
    .await;
    let echo = support::echo_server().await;
    let guard = client
        .remote_forward("localhost", 9000, local(echo), ForwardEvents::new())
        .await
        .unwrap();
    guard.cancel().await;
    let observed = server.observed.lock().unwrap();
    assert_eq!(observed.cancels, vec![("localhost".to_string(), 9000)]);
    assert!(observed.listeners.is_empty());
}

#[tokio::test]
async fn dropping_the_guard_cancels_in_the_background() {
    let (server, client, _dir) = connected(ServerOptions::default()).await;
    let echo = support::echo_server().await;
    let guard = client
        .remote_forward("*", 9001, local(echo), ForwardEvents::new())
        .await
        .unwrap();
    drop(guard);
    let observed = server.observed.clone();
    let cancels = wait_for(|| {
        let cancels = observed.lock().unwrap().cancels.clone();
        (!cancels.is_empty()).then_some(cancels)
    })
    .await;
    assert_eq!(cancels, vec![("*".to_string(), 9001)]);
}

#[tokio::test]
async fn a_target_that_refuses_is_reported_and_counted() {
    let (server, client, _dir) = connected(ServerOptions::default()).await;
    let closed = support::closed_port().await;
    let events = ForwardEvents::new();
    let _guard = client
        .remote_forward("localhost", 9000, local(closed), events.clone())
        .await
        .unwrap();
    let mut tcp = TcpStream::connect(server.listener(9000).await)
        .await
        .unwrap();
    // The server closes the connection once the client refuses the channel.
    let mut buf = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(10), tcp.read(&mut buf)).await;
    assert!(matches!(read, Ok(Ok(0)) | Ok(Err(_))));
    let (open, last_error) = events.snapshot();
    assert_eq!(open, 0);
    assert_eq!(
        last_error,
        Some(format!("127.0.0.1:{closed} refused the connection"))
    );
    assert_eq!(server.observed.lock().unwrap().forwards_refused, 1);

    // A working target counts its connection while it is open.
    let echo = support::echo_server().await;
    let counted = ForwardEvents::new();
    let _second = client
        .remote_forward("localhost", 9002, local(echo), counted.clone())
        .await
        .unwrap();
    let mut tcp = TcpStream::connect(server.listener(9002).await)
        .await
        .unwrap();
    tcp.write_all(b"ping").await.unwrap();
    let mut answer = [0u8; 4];
    tcp.read_exact(&mut answer).await.unwrap();
    assert_eq!(counted.snapshot().0, 1);
    drop(tcp);
    wait_for(|| (counted.snapshot().0 == 0).then_some(())).await;
}

#[tokio::test]
async fn a_channel_no_route_matches_is_refused() {
    // Two forwards on one port, and the server reports an address matching neither.
    let (server, client, _dir) = connected(ServerOptions {
        forward_reply_address: Some("127.0.0.1".into()),
        ..Default::default()
    })
    .await;
    let echo = support::echo_server().await;
    let _a = client
        .remote_forward("10.0.0.5", 9000, local(echo), ForwardEvents::new())
        .await
        .unwrap();
    let _b = client
        .remote_forward("10.0.0.6", 9000, local(echo), ForwardEvents::new())
        .await
        .unwrap();
    let mut tcp = TcpStream::connect(server.listener(9000).await)
        .await
        .unwrap();
    let mut buf = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(10), tcp.read(&mut buf)).await;
    assert!(matches!(read, Ok(Ok(0)) | Ok(Err(_))));
    assert_eq!(server.observed.lock().unwrap().forwards_refused, 1);
}
