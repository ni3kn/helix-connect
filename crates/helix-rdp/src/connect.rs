use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use ironrdp_cliprdr::CliprdrClient;
use ironrdp_connector::ConnectorErrorExt as _;
use ironrdp_connector::sspi::generator::NetworkRequest;
use ironrdp_connector::{
    BitmapConfig, ClientConnector, ClientConnectorState, Config, ConnectionOutcome,
    ConnectionResult, ConnectorError, ConnectorResult, Credentials, ServerName,
};
use ironrdp_displaycontrol::client::DisplayControlClient;
use ironrdp_dvc::DrdynvcClient;
use ironrdp_pdu::gcc::{ConnectionType, KeyboardType};
use ironrdp_pdu::nego::SecurityProtocol;
use ironrdp_pdu::rdp::capability_sets::{
    MajorPlatformType, RailSupportLevel, client_codecs_capabilities,
};
use ironrdp_pdu::rdp::client_info::{PerformanceFlags, TimezoneInfo};
use ironrdp_tokio::{
    MovableTokioFramed, NetworkClient, connect_begin, connect_finalize, mark_as_upgraded,
};
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::sync::CancellationToken;
use x509_cert::der::Encode;

use crate::clipboard::{ClipBackend, ClipEvents};
use crate::error::{RdpError, from_connector};
use crate::size::DesktopSize;
use crate::user::split_user;

/// Boxes an IronRDP future as `Send`. The compiler proves `Send` here, at a call with
/// concrete lifetimes; on the bare futures inside a spawned task it fails with
/// "`Send` is not general enough" (rust-lang/rust#110338).
pub(crate) fn send<'a, T>(
    future: impl Future<Output = T> + Send + 'a,
) -> Pin<Box<dyn Future<Output = T> + Send + 'a>> {
    Box::pin(future)
}

/// Any byte stream: a TCP connection or an SSH tunnel.
pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

pub(crate) type BoxStream = Box<dyn Stream>;
/// `MovableTokioFramed` only needs `Send` (no `Sync`), so an SSH channel stream fits.
pub(crate) type RdpFramed = MovableTokioFramed<BoxStream>;

/// What to connect with.
pub struct RdpParams {
    /// For TLS (SNI) and the SPN `TERMSRV/<server_name>`: the host as the user typed it.
    pub server_name: String,
    pub user: String,
    pub domain: Option<String>,
    /// `None`: stop with `PasswordRequired` right after the certificate check.
    pub password: Option<SecretString>,
    /// Already clamped (`clamp_size`).
    pub size: DesktopSize,
    /// 100, 125, 150, 175 or 200 (`clamp_scale`).
    pub scale: u32,
    /// The keyboard layout (KLID), e.g. 0x0409.
    pub keyboard_layout: u32,
}

/// Decides whether the server's certificate is trusted.
pub trait CertCheck: Send + Sync {
    /// Called after TLS, before CredSSP. Err aborts the connection.
    fn check(&self, cert_der: &[u8]) -> Result<(), RdpError>;
}

/// The security the server chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// TLS; the server checks the password itself (xrdp, Windows with NLA off).
    Tls,
    /// TLS with CredSSP (Network Level Authentication).
    Nla,
}

/// A connection that finished the RDP handshake; `run` starts its session.
pub struct Connected {
    pub(crate) framed: RdpFramed,
    pub(crate) result: ConnectionResult,
    pub(crate) security: Security,
    pub(crate) clip: ClipEvents,
}

impl Connected {
    pub fn security(&self) -> Security {
        self.security
    }

    /// The desktop size the server chose (it may differ from the one asked for).
    pub fn size(&self) -> DesktopSize {
        DesktopSize {
            width: self.result.desktop_size.width,
            height: self.result.desktop_size.height,
        }
    }
}

/// Kerberos would talk to a KDC here; Helix only does NTLM.
struct NoNetwork;

impl NetworkClient for NoNetwork {
    fn send(
        &mut self,
        _request: &NetworkRequest,
    ) -> impl Future<Output = ConnectorResult<Vec<u8>>> {
        std::future::ready(Err(ConnectorError::general("Kerberos is not supported")))
    }
}

pub(crate) fn config(
    p: &RdpParams,
    user: String,
    domain: Option<String>,
    password: String,
) -> Config {
    Config {
        desktop_size: ironrdp_connector::DesktopSize {
            width: p.size.width,
            height: p.size.height,
        },
        monitor_layout: None,
        desktop_scale_factor: p.scale,
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: None,
        monitor_extended_layout: None,
        relative_mouse_input: false,
        // TLS too: xrdp and Windows without NLA only speak TLS.
        enable_tls: true,
        enable_credssp: true,
        enable_standard_rdp_security: false,
        credentials: Credentials::UsernamePassword {
            username: user,
            password,
        },
        domain,
        client_build: 0,
        client_name: "helix".to_string(),
        keyboard_type: KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_functional_keys_count: 12,
        keyboard_layout: p.keyboard_layout,
        connection_type: ConnectionType::Lan,
        ime_file_name: String::new(),
        bitmap: Some(BitmapConfig {
            lossy_compression: true,
            color_depth: 32,
            codecs: client_codecs_capabilities(&[]).expect("the default codecs are valid"),
        }),
        dig_product_id: String::new(),
        client_dir: "C:\\Windows\\System32\\mstscax.dll".to_string(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: RailSupportLevel::empty(),
        platform: MajorPlatformType::WINDOWS,
        hardware_id: None,
        request_data: None,
        autologon: true,
        enable_audio_playback: false,
        enable_audio_capture: false,
        performance_flags: PerformanceFlags::default(),
        license_cache: None,
        timezone_info: TimezoneInfo::default(),
        compression_type: None,
        enable_server_pointer: true,
        pointer_software_rendering: false,
        multitransport_flags: None,
        support_dyn_vc_gfx_protocol: false,
    }
}

/// The whole handshake (negotiation, TLS, CredSSP) may take this long: a port that accepts
/// TCP but does not speak RDP must not keep "Connecting…" up until the user cancels.
const TOTAL_TIMEOUT: Duration = Duration::from_secs(60);

/// Connects over `stream`: negotiation, TLS, the certificate check, then (NLA) CredSSP.
/// The password leaves only after `cert` accepted the certificate. Cancelling drops the
/// stream and gives `RdpError::Cancelled`. Owns its arguments, so the future is
/// `'static + Send` and can be spawned (a borrowed `&dyn CertCheck` trips the compiler's
/// "`Send` is not general enough" inside other async fns). Gives up after `TOTAL_TIMEOUT`.
pub async fn connect<S>(
    stream: S,
    p: RdpParams,
    cert: Arc<dyn CertCheck>,
    cancel: CancellationToken,
) -> Result<Connected, RdpError>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    tokio::select! {
        result = connect_inner(Box::new(stream), p, &*cert) => result,
        () = cancel.cancelled() => Err(RdpError::Cancelled),
        () = tokio::time::sleep(TOTAL_TIMEOUT) => {
            cancel.cancel();
            Err(RdpError::Protocol("the server didn't answer in time".into()))
        }
    }
}

async fn connect_inner(
    stream: BoxStream,
    p: RdpParams,
    cert: &dyn CertCheck,
) -> Result<Connected, RdpError> {
    let (user, domain) = split_user(&p.user, p.domain.as_deref());
    let password = p
        .password
        .as_ref()
        .map(|s| s.expose_secret().to_string())
        .unwrap_or_default();
    let clip = ClipEvents::default();
    let drdynvc = DrdynvcClient::new()
        .with_dynamic_channel(DisplayControlClient::new(|_capabilities| Ok(Vec::new())));
    let mut connector = ClientConnector::new(
        config(&p, user, domain, password),
        SocketAddr::from(([0, 0, 0, 0], 0)),
    )
    .with_static_channel(drdynvc)
    .with_static_channel(CliprdrClient::new(Box::new(ClipBackend::new(clip.clone()))));

    let mut framed = RdpFramed::new(stream);
    let should_upgrade = send(connect_begin(&mut framed, &mut connector))
        .await
        .map_err(|e| from_connector(&e))?;
    let security = match &connector.state {
        ClientConnectorState::EnhancedSecurityUpgrade { selected_protocol }
            if selected_protocol
                .intersects(SecurityProtocol::HYBRID | SecurityProtocol::HYBRID_EX) =>
        {
            Security::Nla
        }
        _ => Security::Tls,
    };

    let (stream, leftover) = framed.into_inner();
    let (tls, server_cert) = send(ironrdp_tls::upgrade(stream, &p.server_name))
        .await
        .map_err(|e| RdpError::Protocol(format!("TLS: {e}")))?;
    let der = server_cert.to_der().map_err(RdpError::protocol)?;
    cert.check(&der)?;
    if p.password.is_none() {
        return Err(RdpError::PasswordRequired);
    }

    let upgraded = mark_as_upgraded(should_upgrade, &mut connector);
    let public_key = ironrdp_tls::extract_tls_server_public_key(&server_cert)
        .ok_or_else(|| RdpError::Protocol("the certificate has no public key".into()))?
        .to_vec();
    let mut framed = RdpFramed::new_with_leftover(Box::new(tls), leftover);
    let outcome = send(connect_finalize(
        upgraded,
        connector,
        &mut framed,
        &mut NoNetwork,
        ServerName::new(p.server_name.clone()),
        public_key,
        None,
    ))
    .await
    .map_err(|e| from_connector(&e))?;
    match outcome {
        ConnectionOutcome::Connected(result) => Ok(Connected {
            framed,
            result,
            security,
            clip,
        }),
        ConnectionOutcome::Redirected(_) => Err(RdpError::Protocol(
            "the server redirects to another server, which Helix doesn't support".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TrustAll;

    impl CertCheck for TrustAll {
        fn check(&self, _: &[u8]) -> Result<(), RdpError> {
            Ok(())
        }
    }

    fn params() -> RdpParams {
        RdpParams {
            server_name: "win11".to_string(),
            user: "jan".to_string(),
            domain: None,
            password: Some(SecretString::from("pw".to_string())),
            size: DesktopSize {
                width: 1024,
                height: 768,
            },
            scale: 100,
            keyboard_layout: 0x0409,
        }
    }

    #[tokio::test]
    async fn cancelling_stops_a_connect_that_hangs() {
        // The "server" never answers.
        let (client, _server) = tokio::io::duplex(1024);
        let cancel = CancellationToken::new();
        // `tokio::spawn` also proves the future is `Send`.
        let task = tokio::spawn(connect(
            client,
            params(),
            Arc::new(TrustAll),
            cancel.clone(),
        ));
        tokio::task::yield_now().await;
        cancel.cancel();
        let result = task.await.expect("the task");
        assert_eq!(result.err(), Some(RdpError::Cancelled));
    }

    #[tokio::test(start_paused = true)]
    async fn a_connect_without_any_answer_times_out() {
        let (client, _server) = tokio::io::duplex(1024);
        let cancel = CancellationToken::new();
        let started = tokio::time::Instant::now();
        let result = connect(client, params(), Arc::new(TrustAll), cancel.clone()).await;
        assert_eq!(
            result.err(),
            Some(RdpError::Protocol(
                "the server didn't answer in time".into()
            ))
        );
        assert!(started.elapsed() >= TOTAL_TIMEOUT);
        assert!(cancel.is_cancelled());
    }
}
