//! Minimal ironrdp-server for tests: TLS or Hybrid (NLA), one 64x64 red bitmap at (10,10),
//! keyboard/mouse events forwarded to an mpsc channel.
use std::num::{NonZeroU16, NonZeroUsize};
use std::sync::Arc;

use ironrdp_server::{
    BitmapUpdate, CredentialDecision, CredentialValidationError, CredentialValidator, Credentials,
    DesktopSize, DisplayContext, DisplayUpdate, KeyboardEvent, MouseEvent, PixelFormat, RdpServer,
    RdpServerDisplay, RdpServerDisplayUpdates, RdpServerInputHandler, ServerResult,
};
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::{self, pki_types::PrivateKeyDer, pki_types::PrivatePkcs8KeyDer};

pub const WIDTH: u16 = 1024;
pub const HEIGHT: u16 = 768;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sec {
    Tls,
    Hybrid,
}

/// A self-signed cert (rcgen, ring) and an acceptor on the ring provider.
/// Returns (acceptor, SubjectPublicKey bits for CredSSP, cert DER).
#[allow(deprecated)] // ring's default_provider: no post-quantum key exchange, fine for tests
pub fn ring_acceptor() -> (TlsAcceptor, Vec<u8>, Vec<u8>) {
    let ck = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("rcgen");
    let cert_der = ck.cert.der().to_vec();
    let pub_key = ck.signing_key.public_key_raw().to_vec();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(ck.signing_key.serialize_der()));
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("versions")
    .with_no_client_auth()
    .with_single_cert(vec![cert_der.clone().into()], key)
    .expect("cert");
    (TlsAcceptor::from(Arc::new(config)), pub_key, cert_der)
}

#[derive(Debug)]
pub enum InputEv {
    Key(KeyboardEvent),
    Mouse(MouseEvent),
}

struct Input(mpsc::UnboundedSender<InputEv>);
impl RdpServerInputHandler for Input {
    fn keyboard(&mut self, e: KeyboardEvent) {
        let _ = self.0.send(InputEv::Key(e));
    }
    fn mouse(&mut self, e: MouseEvent) {
        let _ = self.0.send(InputEv::Mouse(e));
    }
}

struct Display;
struct Updates {
    sent: bool,
}

#[async_trait::async_trait]
impl RdpServerDisplay for Display {
    async fn size(&mut self) -> DesktopSize {
        DesktopSize {
            width: WIDTH,
            height: HEIGHT,
        }
    }
    async fn updates(
        &mut self,
        _: DisplayContext,
    ) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        Ok(Box::new(Updates { sent: false }))
    }
}

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Updates {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        if !self.sent {
            self.sent = true;
            // BgrA32: B,G,R,A -> pure red.
            let px = [0u8, 0, 255, 255];
            let data: Vec<u8> = px.iter().copied().cycle().take(64 * 64 * 4).collect();
            return Ok(Some(DisplayUpdate::Bitmap(BitmapUpdate {
                x: 10,
                y: 10,
                width: NonZeroU16::new(64).unwrap(),
                height: NonZeroU16::new(64).unwrap(),
                format: PixelFormat::BgrA32,
                data: bytes::Bytes::from(data),
                stride: NonZeroUsize::new(64 * 4).unwrap(),
            })));
        }
        core::future::pending::<()>().await;
        unreachable!()
    }
}

/// Prints `AUTH <user>` for every sign-in it sees, then compares with the one account.
struct PrintingValidator(Credentials);

#[async_trait::async_trait]
impl CredentialValidator for PrintingValidator {
    async fn validate(
        &self,
        credentials: &Credentials,
    ) -> Result<CredentialDecision, CredentialValidationError> {
        println!("AUTH {}", credentials.username);
        let ok = credentials.username == self.0.username && credentials.password == self.0.password;
        Ok(if ok {
            CredentialDecision::Accept
        } else {
            CredentialDecision::Reject
        })
    }
}

/// Build a server. `addr` is only used by `run()`; `run_connection(stream)` ignores it.
pub fn build(
    sec: Sec,
    user: &str,
    pass: &str,
    addr: std::net::SocketAddr,
) -> (RdpServer, mpsc::UnboundedReceiver<InputEv>) {
    let (acceptor, pub_key, _der) = ring_acceptor();
    let (tx, rx) = mpsc::unbounded_channel();
    let b = RdpServer::builder().with_addr(addr);
    let b = match sec {
        Sec::Tls => b.with_tls(acceptor),
        Sec::Hybrid => b.with_hybrid(acceptor, pub_key),
    };
    let credentials = Credentials {
        username: user.to_owned(),
        password: pass.to_owned(),
        domain: None,
    };
    let mut server = b
        .with_input_handler(Input(tx))
        .with_display_handler(Display)
        .with_credential_validator(Some(Arc::new(PrintingValidator(credentials.clone()))))
        .build();
    server.set_credentials(Some(credentials));
    (server, rx)
}
