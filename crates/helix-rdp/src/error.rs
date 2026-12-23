use ironrdp_connector::sspi::credssp::NStatusCode;
use ironrdp_connector::{ConnectorError, ConnectorErrorKind};
use ironrdp_pdu::nego::FailureCode;
use ironrdp_pdu::rdp::server_error_info::ProtocolIndependentCode as Code;
use ironrdp_session::GracefulDisconnectReason;

use crate::cert::CertDetails;

/// Why a connection could not be made or a session ended.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RdpError {
    #[error("The server's certificate isn't trusted yet")]
    CertUnknown(Box<CertDetails>),
    #[error("The server's certificate has changed")]
    CertChanged(Box<CertDetails>),
    /// Stopped after the certificate check: no password was given or stored.
    #[error("A password is required")]
    PasswordRequired,
    #[error("The user name or password is incorrect")]
    AuthFailed,
    /// The reason, e.g. `the account is locked`.
    #[error("This account can't sign in: {0}")]
    AccountRestricted(String),
    #[error("The server only offers legacy RDP security, which Helix doesn't support")]
    SecurityUnsupported,
    #[error(
        "The server requires a sign-in method Helix doesn't support (Kerberos only, or a smartcard)"
    )]
    NlaUnavailable,
    /// The reason, e.g. `signed out`.
    #[error("Session ended: {0}")]
    Ended(String),
    /// The first line of the underlying error.
    #[error("RDP error: {0}")]
    Protocol(String),
    #[error("Cancelled")]
    Cancelled,
}

impl RdpError {
    /// A protocol error from any error, keeping only its first line.
    pub fn protocol(e: impl std::fmt::Display) -> Self {
        Self::Protocol(first_line(&e.to_string()))
    }
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or("").trim().to_string()
}

/// Maps a failed connection step to what the user can act on.
pub fn from_connector(e: &ConnectorError) -> RdpError {
    match e.kind() {
        ConnectorErrorKind::Credssp(sspi) => match sspi.nstatus {
            Some(s) if s == NStatusCode::ACCOUNT_LOCKED_OUT => {
                RdpError::AccountRestricted("the account is locked".into())
            }
            Some(s) if s == NStatusCode::ACCOUNT_DISABLED => {
                RdpError::AccountRestricted("the account is disabled".into())
            }
            Some(s)
                if s == NStatusCode::PASSWORD_EXPIRED || s == NStatusCode::PASSWORD_MUST_CHANGE =>
            {
                RdpError::AccountRestricted("the password has expired".into())
            }
            Some(s) if s == NStatusCode::SMARTCARD_LOGON_REQUIRED => RdpError::NlaUnavailable,
            Some(_) => RdpError::AuthFailed,
            None if sspi.error_type == ironrdp_connector::sspi::ErrorKind::LogonDenied => {
                RdpError::AuthFailed
            }
            None => RdpError::protocol(e),
        },
        // The early user authorization result: signed in, but not allowed in remotely.
        ConnectorErrorKind::AccessDenied => {
            RdpError::AccountRestricted("it isn't allowed to sign in remotely".into())
        }
        ConnectorErrorKind::Negotiation(failure) => {
            let code = failure.code();
            if code == FailureCode::SSL_NOT_ALLOWED_BY_SERVER {
                RdpError::SecurityUnsupported
            } else if code == FailureCode::SSL_WITH_USER_AUTH_REQUIRED_BY_SERVER
                || code == FailureCode::ENTRA_AUTH_REQUIRED_BY_SERVER
            {
                RdpError::NlaUnavailable
            } else {
                RdpError::protocol(e)
            }
        }
        // Offered TLS and NLA, the server picked standard RDP security anyway.
        ConnectorErrorKind::Reason(reason) if reason.contains("STANDARD_RDP_SECURITY") => {
            RdpError::SecurityUnsupported
        }
        _ => RdpError::protocol(e),
    }
}

/// The reason shown after "Session ended: " for a disconnect the server announced.
pub fn ended_reason(reason: &GracefulDisconnectReason) -> String {
    let text = match reason {
        // A logoff without Error Info (xrdp sends only "user requested"). Our own close
        // never gets here: the session ignores the Terminate it asked for.
        GracefulDisconnectReason::UserInitiated => return "signed out".into(),
        GracefulDisconnectReason::ServerInitiated => return "the server closed the session".into(),
        GracefulDisconnectReason::Other(text) => text,
    };
    // An Error Info PDU reads "[Protocol independent error] <description>".
    let is = |code: Code| text.contains(code.description());
    if is(Code::LogoffByUser) {
        "signed out".into()
    } else if is(Code::DisconnectedByOtherconnection) {
        "another user connected".into()
    } else if is(Code::IdleTimeout) || is(Code::LogonTimeout) {
        "idle timeout".into()
    } else if is(Code::RpcInitiatedDisconnect)
        || is(Code::RpcInitiatedLogoff)
        || is(Code::RpcInitiatedDisconnectByuser)
    {
        "disconnected by an admin".into()
    } else if is(Code::ServerShutdown) || is(Code::ServerReboot) {
        "server shutdown".into()
    } else {
        first_line(text)
    }
}

/// The session's connection broke (EOF, reset, a read error).
pub fn connection_lost() -> RdpError {
    RdpError::Ended("connection lost".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_connector::sspi;

    fn credssp(nstatus: Option<NStatusCode>) -> ConnectorError {
        let error = match nstatus {
            Some(code) => {
                sspi::Error::new_with_nstatus(sspi::ErrorKind::LogonDenied, "denied", code)
            }
            None => sspi::Error::new(sspi::ErrorKind::LogonDenied, "denied"),
        };
        ConnectorError::new("CredSSP", ConnectorErrorKind::Credssp(error))
    }

    #[test]
    fn credssp_failures_say_what_is_wrong() {
        assert_eq!(from_connector(&credssp(None)), RdpError::AuthFailed);
        assert_eq!(
            from_connector(&credssp(Some(NStatusCode::LOGON_FAILURE))),
            RdpError::AuthFailed
        );
        assert_eq!(
            from_connector(&credssp(Some(NStatusCode::ACCOUNT_LOCKED_OUT))),
            RdpError::AccountRestricted("the account is locked".into())
        );
        assert_eq!(
            from_connector(&credssp(Some(NStatusCode::ACCOUNT_DISABLED))),
            RdpError::AccountRestricted("the account is disabled".into())
        );
        assert_eq!(
            from_connector(&credssp(Some(NStatusCode::PASSWORD_MUST_CHANGE))),
            RdpError::AccountRestricted("the password has expired".into())
        );
        assert_eq!(
            from_connector(&credssp(Some(NStatusCode::SMARTCARD_LOGON_REQUIRED))),
            RdpError::NlaUnavailable
        );
    }

    #[test]
    fn negotiation_failures_name_the_security() {
        let nego = |code| {
            ConnectorError::new(
                "negotiation",
                ConnectorErrorKind::Negotiation(ironrdp_connector::NegotiationFailure::from(code)),
            )
        };
        assert_eq!(
            from_connector(&nego(FailureCode::SSL_NOT_ALLOWED_BY_SERVER)),
            RdpError::SecurityUnsupported
        );
        assert_eq!(
            from_connector(&nego(FailureCode::SSL_WITH_USER_AUTH_REQUIRED_BY_SERVER)),
            RdpError::NlaUnavailable
        );
        assert!(matches!(
            from_connector(&nego(FailureCode::SSL_CERT_NOT_ON_SERVER)),
            RdpError::Protocol(_)
        ));
        assert!(matches!(
            from_connector(&ConnectorError::new("x", ConnectorErrorKind::AccessDenied)),
            RdpError::AccountRestricted(_)
        ));
        // What a client that offers only NLA gets from xrdp.
        let standard = ConnectorError::new(
            "Initiation",
            ConnectorErrorKind::Reason(
                "client advertised HYBRID | HYBRID_EX, but server selected STANDARD_RDP_SECURITY"
                    .into(),
            ),
        );
        assert_eq!(from_connector(&standard), RdpError::SecurityUnsupported);
    }

    #[test]
    fn protocol_errors_keep_one_line() {
        assert_eq!(
            RdpError::protocol("bad pdu\nat line 2"),
            RdpError::Protocol("bad pdu".into())
        );
    }

    #[test]
    fn error_info_becomes_a_short_reason() {
        let other = |code: Code| {
            GracefulDisconnectReason::Other(format!(
                "[Protocol independent error] {}",
                code.description()
            ))
        };
        assert_eq!(ended_reason(&other(Code::LogoffByUser)), "signed out");
        assert_eq!(
            ended_reason(&other(Code::DisconnectedByOtherconnection)),
            "another user connected"
        );
        assert_eq!(ended_reason(&other(Code::IdleTimeout)), "idle timeout");
        assert_eq!(
            ended_reason(&other(Code::RpcInitiatedDisconnect)),
            "disconnected by an admin"
        );
        assert_eq!(ended_reason(&other(Code::ServerReboot)), "server shutdown");
        assert_eq!(
            ended_reason(&GracefulDisconnectReason::UserInitiated),
            "signed out"
        );
        assert_eq!(
            ended_reason(&GracefulDisconnectReason::ServerInitiated),
            "the server closed the session"
        );
        assert_eq!(
            ended_reason(&GracefulDisconnectReason::Other("weird\nmore".into())),
            "weird"
        );
    }
}
