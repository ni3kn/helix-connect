mod support;

use std::sync::Arc;
use std::time::Duration;

use helix_ssh::{
    ConnectOptions, Credentials, KnownHosts, ShellEvent, SshClient, SshError, Target, Via, keys,
};
use secrecy::{ExposeSecret, SecretString};
use support::{PASSWORD, ServerOptions, USER};

fn target(port: u16) -> Target {
    Target {
        host: "127.0.0.1".into(),
        port,
        user: USER.into(),
    }
}

fn password(p: &str) -> Credentials {
    Credentials::Password(SecretString::from(p.to_string()))
}

/// known_hosts that already trusts the given servers.
fn trusting(dir: &tempfile::TempDir, servers: &[&support::TestServer]) -> KnownHosts {
    let path = dir.path().join("known_hosts");
    let mut kh = KnownHosts::load(&path).unwrap();
    for s in servers {
        kh.add("127.0.0.1", s.port, &s.host_key).unwrap();
    }
    kh
}

async fn connect(
    server: &support::TestServer,
    kh: &KnownHosts,
    creds: &Credentials,
) -> helix_ssh::Result<SshClient> {
    SshClient::connect(
        &target(server.port),
        Via::Direct,
        kh,
        creds,
        &ConnectOptions::default(),
    )
    .await
}

#[tokio::test]
async fn unknown_host_key_is_reported_with_its_fingerprint() {
    let server = support::start(1, ServerOptions::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let kh = KnownHosts::load(&dir.path().join("known_hosts")).unwrap();
    match connect(&server, &kh, &password(PASSWORD)).await {
        Err(SshError::HostKeyUnknown { port, key, .. }) => {
            assert_eq!(port, server.port);
            assert_eq!(*key, keys::describe(&server.host_key));
        }
        other => panic!("expected HostKeyUnknown, got {:?}", other.err()),
    }
}

#[tokio::test]
async fn changed_host_key_is_blocked() {
    let server = support::start(2, ServerOptions::default()).await;
    let impostor = support::start(3, ServerOptions::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut kh = KnownHosts::load(&dir.path().join("known_hosts")).unwrap();
    // Stored key belongs to `server`, but the impostor answers on its port.
    kh.add("127.0.0.1", impostor.port, &server.host_key)
        .unwrap();
    match connect(&impostor, &kh, &password(PASSWORD)).await {
        Err(SshError::HostKeyChanged { key, known, .. }) => {
            assert_eq!(*key, keys::describe(&impostor.host_key));
            assert_eq!(known, vec![keys::describe(&server.host_key)]);
        }
        other => panic!("expected HostKeyChanged, got {:?}", other.err()),
    }
}

#[tokio::test]
async fn password_auth_succeeds_and_wrong_password_fails() {
    let server = support::start(4, ServerOptions::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let kh = trusting(&dir, &[&server]);
    assert!(connect(&server, &kh, &password(PASSWORD)).await.is_ok());
    assert!(matches!(
        connect(&server, &kh, &password("wrong")).await,
        Err(SshError::AuthFailed { .. })
    ));
}

#[tokio::test]
async fn password_falls_back_to_keyboard_interactive() {
    let server = support::start(
        5,
        ServerOptions {
            keyboard_interactive_only: true,
            ..Default::default()
        },
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let kh = trusting(&dir, &[&server]);
    assert!(connect(&server, &kh, &password(PASSWORD)).await.is_ok());
    assert!(matches!(
        connect(&server, &kh, &password("wrong")).await,
        Err(SshError::AuthFailed { .. })
    ));
}

#[tokio::test]
async fn keyboard_interactive_handles_an_extra_empty_round() {
    let server = support::start(
        10,
        ServerOptions {
            keyboard_interactive_only: true,
            keyboard_interactive_extra_round: true,
            ..Default::default()
        },
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let kh = trusting(&dir, &[&server]);
    assert!(connect(&server, &kh, &password(PASSWORD)).await.is_ok());
}

#[tokio::test]
async fn password_is_never_given_to_a_verification_code_prompt() {
    let server = support::start(
        11,
        ServerOptions {
            keyboard_interactive_only: true,
            keyboard_interactive_otp: true,
            ..Default::default()
        },
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let kh = trusting(&dir, &[&server]);
    assert!(matches!(
        connect(&server, &kh, &password(PASSWORD)).await,
        Err(SshError::AuthFailed { .. })
    ));
    assert!(
        server
            .observed
            .lock()
            .unwrap()
            .keyboard_interactive_answers
            .is_empty()
    );
}

#[tokio::test]
async fn key_auth_with_an_imported_key() {
    let (private, _) = keys::import(
        include_str!("fixtures/ed25519_passphrase"),
        Some("correct horse"),
    )
    .unwrap();
    let key = keys::decode(private.expose_secret(), None).unwrap();
    let server = support::start(
        6,
        ServerOptions {
            authorized_key: Some(key.public_key().clone()),
            ..Default::default()
        },
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let kh = trusting(&dir, &[&server]);
    assert!(
        connect(&server, &kh, &Credentials::Key(Arc::new(key)))
            .await
            .is_ok()
    );

    let (other, _) = keys::generate_ed25519("other");
    let other = keys::decode(other.expose_secret(), None).unwrap();
    assert!(matches!(
        connect(&server, &kh, &Credentials::Key(Arc::new(other))).await,
        Err(SshError::AuthFailed { .. })
    ));
}

#[tokio::test]
async fn unreachable_port_is_reported() {
    // Bind and drop to get a port nothing listens on.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let dir = tempfile::tempdir().unwrap();
    let kh = KnownHosts::load(&dir.path().join("known_hosts")).unwrap();
    let result = SshClient::connect(
        &target(port),
        Via::Direct,
        &kh,
        &password(PASSWORD),
        &ConnectOptions {
            timeout: Duration::from_secs(5),
            keepalive: None,
        },
    )
    .await;
    assert!(matches!(result, Err(SshError::Unreachable { .. })));
}

#[tokio::test]
async fn shell_echoes_resizes_and_reports_exit_status() {
    let server = support::start(7, ServerOptions::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let kh = trusting(&dir, &[&server]);
    let client = connect(&server, &kh, &password(PASSWORD)).await.unwrap();
    let (writer, mut reader) = client.open_shell(80, 24).await.unwrap();

    assert_eq!(
        reader.next().await,
        Some(ShellEvent::Data(b"welcome\r\n".to_vec()))
    );
    writer.write(b"hi").await.unwrap();
    assert_eq!(reader.next().await, Some(ShellEvent::Data(b"hi".to_vec())));
    writer.resize(120, 40).await.unwrap();
    writer.write(b"exit\r").await.unwrap();
    assert_eq!(reader.next().await, Some(ShellEvent::Exit(Some(3))));
    assert_eq!(reader.next().await, None);
    assert_eq!(
        server.observed.lock().unwrap().window_changes,
        vec![(120, 40)]
    );
}

#[tokio::test]
async fn connects_through_a_jump_host() {
    let jump = support::start(8, ServerOptions::default()).await;
    let inner = support::start(9, ServerOptions::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let kh = trusting(&dir, &[&jump, &inner]);
    let jump_client = connect(&jump, &kh, &password(PASSWORD)).await.unwrap();
    let inner_client = SshClient::connect(
        &target(inner.port),
        Via::Jump(&jump_client),
        &kh,
        &password(PASSWORD),
        &ConnectOptions::default(),
    )
    .await
    .unwrap();
    let (_writer, mut reader) = inner_client.open_shell(80, 24).await.unwrap();
    assert_eq!(
        reader.next().await,
        Some(ShellEvent::Data(b"welcome\r\n".to_vec()))
    );
    // The inner server saw exactly one connection, coming through the jump host.
    assert_eq!(inner.observed.lock().unwrap().connections, 1);
}

#[tokio::test]
async fn subsystem_carries_data_and_unknown_ones_are_refused() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = support::start(10, ServerOptions::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let kh = trusting(&dir, &[&server]);
    let client = connect(&server, &kh, &password(PASSWORD)).await.unwrap();
    let mut stream = client.open_subsystem("echo").await.unwrap();
    stream.write_all(b"ping").await.unwrap();
    let mut buf = [0u8; 4];
    stream.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"ping");
    let err = client
        .open_subsystem("sftp")
        .await
        .err()
        .expect("sftp is refused");
    assert!(matches!(err, SshError::SubsystemUnavailable(name) if name == "sftp"));
}

#[tokio::test]
async fn subsystem_through_a_jump_host() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let jump = support::start(11, ServerOptions::default()).await;
    let inner = support::start(12, ServerOptions::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let kh = trusting(&dir, &[&jump, &inner]);
    let jump_client = connect(&jump, &kh, &password(PASSWORD)).await.unwrap();
    let inner_client = SshClient::connect(
        &target(inner.port),
        Via::Jump(&jump_client),
        &kh,
        &password(PASSWORD),
        &ConnectOptions::default(),
    )
    .await
    .unwrap();
    let mut stream = inner_client.open_subsystem("echo").await.unwrap();
    stream.write_all(b"hop").await.unwrap();
    let mut buf = [0u8; 3];
    stream.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"hop");
}
