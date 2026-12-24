use helix_core::{NodeValidationError, endpoint};
use helix_env::docker::DockerError;
use helix_env::k8s::K8sError;
use helix_env::wsl::WslError;
use helix_fs::FsError;
use helix_pty::PtyError;
use helix_rdp::RdpError;
use helix_ssh::forward::ForwardError;
use helix_ssh::{KeyError, SshError};
use helix_sync::{GitError, SyncError};
use helix_vault::VaultError;
use serde::Serialize;
use serde_json::json;

/// Error shape sent to the frontend. `code` is stable; `message` is for humans.
#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ApiError {
    pub code: &'static str,
    pub message: String,
    /// Structured data for errors the UI acts on (e.g. the host key to confirm).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

impl ApiError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(details);
        self
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

impl From<VaultError> for ApiError {
    fn from(e: VaultError) -> Self {
        let code = match &e {
            VaultError::WrongPassword => "wrong_password",
            VaultError::AlreadyExists => "vault_exists",
            VaultError::NotFound(_) => "not_found",
            VaultError::Corrupt(_) | VaultError::Crypto(_) | VaultError::Json(_) => "vault_corrupt",
            VaultError::Io(_) => "io",
        };
        Self::new(code, e.to_string())
    }
}

/// A broken tree (`executing_parent`) or a node that cannot be saved.
impl From<NodeValidationError> for ApiError {
    fn from(e: NodeValidationError) -> Self {
        let code = match e {
            NodeValidationError::UnknownParent => "not_found",
            _ => "invalid",
        };
        Self::new(code, e.to_string())
    }
}

impl From<PtyError> for ApiError {
    fn from(e: PtyError) -> Self {
        Self::new("pty_failed", e.to_string())
    }
}

impl From<SshError> for ApiError {
    fn from(e: SshError) -> Self {
        let message = e.to_string();
        match e {
            SshError::Unreachable { .. } => Self::new("host_unreachable", message),
            SshError::Timeout { .. } => Self::new("timeout", message),
            SshError::HostKeyUnknown { host, port, key } => Self::new("host_key_unknown", message)
                .with_details(json!({ "host": host, "port": port, "key": *key })),
            SshError::HostKeyChanged {
                host,
                port,
                key,
                known,
            } => Self::new("host_key_changed", message)
                .with_details(json!({ "host": host, "port": port, "key": *key, "known": known })),
            SshError::AuthFailed { .. } => Self::new("auth_failed", message),
            SshError::Agent(_) => Self::new("agent_unavailable", message),
            SshError::SubsystemUnavailable(_) => Self::new("unsupported", message),
            SshError::ExecRefused => Self::new("ssh", message),
            SshError::RemoteForwardRefused { .. } => Self::new("forward_remote_refused", message),
            SshError::Protocol(_) => Self::new("ssh", message),
        }
    }
}

impl From<KeyError> for ApiError {
    fn from(e: KeyError) -> Self {
        let code = match e {
            KeyError::PassphraseRequired => "passphrase_required",
            KeyError::WrongPassphrase => "wrong_passphrase",
            KeyError::Invalid(_) => "invalid_key",
        };
        Self::new(code, e.to_string())
    }
}

impl From<FsError> for ApiError {
    fn from(e: FsError) -> Self {
        Self::new(e.code(), e.to_string())
    }
}

/// Maps an RDP failure for the UI. The certificate errors carry the `CertDetails` the
/// prompt shows.
pub fn rdp_error(e: RdpError) -> ApiError {
    let message = e.to_string();
    match e {
        RdpError::CertUnknown(details) => {
            ApiError::new("rdp_cert_unknown", message).with_details(json!(*details))
        }
        RdpError::CertChanged(details) => {
            ApiError::new("rdp_cert_changed", message).with_details(json!(*details))
        }
        RdpError::PasswordRequired => ApiError::new("rdp_password_required", message),
        RdpError::AuthFailed => ApiError::new("rdp_auth_failed", message),
        RdpError::AccountRestricted(_) => ApiError::new("rdp_account_restricted", message),
        RdpError::SecurityUnsupported => ApiError::new("rdp_security_unsupported", message),
        RdpError::NlaUnavailable => ApiError::new("rdp_nla_unavailable", message),
        RdpError::Ended(_) => ApiError::new("rdp_ended", message),
        RdpError::Protocol(_) => ApiError::new("rdp_protocol", message),
        RdpError::Cancelled => ApiError::new("cancelled", message),
    }
}

/// Maps a sync failure for the UI. Messages carry no URL user info or token (the git
/// runner scrubs stderr).
pub fn sync_error(e: SyncError) -> ApiError {
    let message = e.to_string();
    let code = match &e {
        SyncError::Git(GitError::Missing) => "git_missing",
        SyncError::Git(GitError::AuthFailed) => "sync_auth_failed",
        SyncError::Git(GitError::Offline { .. }) => "sync_offline",
        SyncError::Git(GitError::Rejected) | SyncError::Rejected => "sync_rejected",
        SyncError::Git(GitError::Cancelled) => "cancelled",
        SyncError::ForeignVault => "sync_foreign_vault",
        SyncError::KeyRotated => "sync_key_rotated",
        SyncError::Locked => "vault_locked",
        SyncError::WrongPassword => "wrong_password",
        SyncError::Git(GitError::NoBranch | GitError::Failed(_))
        | SyncError::NoVault
        | SyncError::MissingFolder(_)
        | SyncError::UnsafeRemote(_)
        | SyncError::InvalidHeader(_)
        | SyncError::Vault(_)
        | SyncError::Io(_) => "sync_failed",
    };
    let message = match e {
        SyncError::Git(GitError::Rejected) => SyncError::Rejected.to_string(),
        _ => message,
    };
    ApiError::new(code, message)
}

/// Why a port forward could not connect to its SSH host. Shown by its message: it is the
/// reason of "Reconnecting".
#[derive(Debug, Clone)]
pub struct ConnectError(pub ApiError);

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.message)
    }
}

/// Maps a port forward failure for the UI; `via` is the SSH host's name.
pub fn forward_error(e: ForwardError<ConnectError>, via: &str) -> ApiError {
    match e {
        ForwardError::Bind { endpoint, reason } => ApiError::new(
            "forward_bind_failed",
            format!("Can't listen on {endpoint}: {reason}"),
        ),
        ForwardError::RemoteRefused { address, port } => ApiError::new(
            "forward_remote_refused",
            format!("{via} refused to listen on {}", endpoint(&address, port)),
        ),
        ForwardError::Locked => ApiError::new("vault_locked", "The vault is locked"),
        ForwardError::Connect(ConnectError(e)) => e,
        ForwardError::Ssh(e) => e.into(),
    }
}

/// Maps a Docker failure for the UI. `local`: the Docker host is this computer, where
/// a stopped daemon usually means Docker Desktop is not started (on Windows).
pub fn docker_error(e: DockerError, local: bool) -> ApiError {
    match e {
        DockerError::NotFound => {
            ApiError::new("docker_not_found", "Docker isn't installed on this host")
        }
        DockerError::DaemonDown => {
            let hint = if local && cfg!(windows) {
                " — start Docker Desktop"
            } else {
                ""
            };
            ApiError::new("docker_daemon_down", format!("Docker isn't running{hint}"))
        }
        DockerError::PermissionDenied {
            sudo_password: false,
        } => ApiError::new(
            "docker_permission_denied",
            "Permission denied on the Docker socket — add the user to the docker group, or turn on Use sudo for passwordless sudo",
        ),
        DockerError::PermissionDenied {
            sudo_password: true,
        } => ApiError::new(
            "docker_permission_denied",
            "sudo asks for a password; passwordless sudo is required",
        ),
        DockerError::ContainerGone => ApiError::new(
            "container_gone",
            "The container stopped or no longer exists",
        ),
        DockerError::Timeout => ApiError::new("timeout", "Docker did not answer within 30 seconds"),
        DockerError::Other(message) => ApiError::new("docker_failed", message),
    }
}

/// Maps a WSL failure for the UI; `distro` and `user` fill in the message.
pub fn wsl_error(e: WslError, distro: &str, user: Option<&str>) -> ApiError {
    match e {
        WslError::NotInstalled => {
            ApiError::new("wsl_not_installed", "WSL isn't installed on this computer")
        }
        WslError::DistroNotFound => ApiError::new(
            "wsl_distro_not_found",
            format!("There is no WSL distribution '{distro}' on this computer"),
        ),
        WslError::UserNotFound => ApiError::new(
            "wsl_user_not_found",
            match user {
                Some(user) => format!("User '{user}' doesn't exist in {distro}"),
                None => format!("The default user doesn't exist in {distro}"),
            },
        ),
        WslError::Timeout => ApiError::new("timeout", "WSL did not answer within 30 seconds"),
        WslError::Wsl(message) => ApiError::new("wsl_error", message),
    }
}

/// The names a Kubernetes failure's message mentions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct K8sLabels {
    /// `None`: the kubeconfig's current-context.
    pub context: Option<String>,
    /// The SSH host kubectl runs on; `None`: this computer.
    pub host: Option<String>,
    pub namespace: String,
    pub pod: String,
    pub container: String,
}

/// Maps a Kubernetes failure for the UI.
pub fn k8s_error(e: K8sError, labels: &K8sLabels) -> ApiError {
    let context = labels.context.as_deref();
    match e {
        K8sError::NotFound => ApiError::new(
            "k8s_not_found",
            match &labels.host {
                Some(host) => format!("kubectl isn't installed on {host}"),
                None => "kubectl isn't installed on this computer".to_string(),
            },
        ),
        K8sError::SudoPassword => ApiError::new(
            "k8s_sudo_password",
            "sudo asks for a password; passwordless sudo is required",
        ),
        K8sError::KubeconfigUnreadable => ApiError::new(
            "k8s_kubeconfig_unreadable",
            if labels.host.is_some() {
                "Can't read the kubeconfig — turn on Use sudo (k3s keeps it root-only)"
            } else {
                "Can't read the kubeconfig"
            },
        ),
        K8sError::ContextNotFound => ApiError::new(
            "k8s_context_not_found",
            match context {
                Some(c) => format!("There is no context '{c}' in the kubeconfig"),
                None => "The kubeconfig has no current context".to_string(),
            },
        ),
        K8sError::Unreachable => ApiError::new(
            "k8s_unreachable",
            match context {
                Some(c) => format!("Can't reach the cluster for '{c}'"),
                None => "Can't reach the cluster for the current context".to_string(),
            },
        ),
        K8sError::Unauthorized => ApiError::new(
            "k8s_unauthorized",
            match context {
                Some(c) => format!("Not logged in to '{c}' (credentials expired?)"),
                None => "Not logged in to the current context (credentials expired?)".to_string(),
            },
        ),
        K8sError::Forbidden(message) => {
            ApiError::new("k8s_forbidden", format!("No permission: {message}"))
        }
        K8sError::PodNotFound => ApiError::new(
            "k8s_pod_not_found",
            format!(
                "Pod '{}' no longer exists in {}",
                labels.pod, labels.namespace
            ),
        ),
        K8sError::ContainerNotRunning => ApiError::new(
            "k8s_container_not_running",
            format!(
                "Container '{}' in '{}' isn't running",
                labels.container, labels.pod
            ),
        ),
        K8sError::Timeout => ApiError::new("timeout", "kubectl did not answer within 30 seconds"),
        K8sError::NoShell => ApiError::new(
            "files_unsupported",
            "This container has no POSIX shell or misses tools (no POSIX shell (sh)); files can't be browsed",
        ),
        K8sError::Other(message) => ApiError::new("k8s_failed", message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_errors_keep_their_code() {
        let err = ApiError::from(FsError::PermissionDenied("/etc/shadow".into()));
        assert_eq!(err.code, "permission_denied");
        assert_eq!(err.message, "Permission denied: /etc/shadow");
    }

    #[test]
    fn vault_errors_map_to_stable_codes() {
        assert_eq!(
            ApiError::from(VaultError::WrongPassword).code,
            "wrong_password"
        );
        assert_eq!(
            ApiError::from(VaultError::AlreadyExists).code,
            "vault_exists"
        );
        assert_eq!(
            ApiError::from(VaultError::NotFound("x".into())).code,
            "not_found"
        );
        assert_eq!(
            ApiError::from(VaultError::Corrupt("x".into())).code,
            "vault_corrupt"
        );
    }

    #[test]
    fn host_key_errors_carry_the_key_for_the_ui() {
        let key = helix_ssh::KeyInfo {
            algorithm: "ssh-ed25519".into(),
            fingerprint: "SHA256:abc".into(),
            public_key: "ssh-ed25519 AAAA".into(),
        };
        let err = ApiError::from(SshError::HostKeyUnknown {
            host: "nas".into(),
            port: 22,
            key: Box::new(key),
        });
        assert_eq!(err.code, "host_key_unknown");
        assert_eq!(
            serde_json::to_value(&err).unwrap()["details"],
            serde_json::json!({
                "host": "nas",
                "port": 22,
                "key": { "algorithm": "ssh-ed25519", "fingerprint": "SHA256:abc", "public_key": "ssh-ed25519 AAAA" }
            })
        );
        assert_eq!(
            ApiError::from(KeyError::PassphraseRequired).code,
            "passphrase_required"
        );
    }

    #[test]
    fn rdp_errors_map_to_stable_codes() {
        assert_eq!(rdp_error(RdpError::AuthFailed).code, "rdp_auth_failed");
        assert_eq!(
            rdp_error(RdpError::Ended("signed out".into())).message,
            "Session ended: signed out"
        );
        assert_eq!(rdp_error(RdpError::Cancelled).code, "cancelled");
        let details = helix_rdp::cert::CertDetails {
            key: "win11:3389".into(),
            sha256: "AB:CD".into(),
            sha1: "ABCD".into(),
            subject: "win11".into(),
            issuer: "win11".into(),
            self_signed: true,
            not_before: Some(1),
            not_after: Some(2),
            stored_sha256: Some("EF:01".into()),
        };
        let err = rdp_error(RdpError::CertChanged(Box::new(details)));
        assert_eq!(err.code, "rdp_cert_changed");
        let json = serde_json::to_value(&err).unwrap();
        assert_eq!(json["details"]["key"], "win11:3389");
        assert_eq!(json["details"]["stored_sha256"], "EF:01");
        assert_eq!(json["details"]["self_signed"], true);
    }

    #[test]
    fn forward_errors_map_to_stable_codes() {
        let bind = forward_error(
            ForwardError::Bind {
                endpoint: "127.0.0.1:8080".into(),
                reason: "address in use".into(),
            },
            "nas",
        );
        assert_eq!(bind.code, "forward_bind_failed");
        assert_eq!(
            bind.message,
            "Can't listen on 127.0.0.1:8080: address in use"
        );
        let refused = forward_error(
            ForwardError::RemoteRefused {
                address: "::1".into(),
                port: 9000,
            },
            "nas",
        );
        assert_eq!(refused.code, "forward_remote_refused");
        assert_eq!(refused.message, "nas refused to listen on [::1]:9000");
        assert_eq!(
            forward_error(ForwardError::Locked, "nas").code,
            "vault_locked"
        );
        // A connect failure keeps its code and details (the host key prompt needs them).
        let key = helix_ssh::KeyInfo {
            algorithm: "ssh-ed25519".into(),
            fingerprint: "SHA256:abc".into(),
            public_key: "ssh-ed25519 AAAA".into(),
        };
        let unknown = ApiError::from(SshError::HostKeyUnknown {
            host: "nas".into(),
            port: 22,
            key: Box::new(key),
        });
        let passed = forward_error(ForwardError::Connect(ConnectError(unknown)), "nas");
        assert_eq!(passed.code, "host_key_unknown");
        assert_eq!(passed.details.unwrap()["host"], "nas");
        let ssh = forward_error(
            ForwardError::Ssh(SshError::Timeout {
                host: "nas".into(),
                port: 22,
            }),
            "nas",
        );
        assert_eq!(ssh.code, "timeout");
        assert_eq!(
            ConnectError(ApiError::new("timeout", "Connecting timed out")).to_string(),
            "Connecting timed out"
        );
    }

    #[test]
    fn sync_errors_map_to_stable_codes() {
        let cases = [
            (SyncError::Git(GitError::Missing), "git_missing"),
            (SyncError::Git(GitError::AuthFailed), "sync_auth_failed"),
            (
                SyncError::Git(GitError::Offline {
                    detail: "Could not resolve host: x".into(),
                }),
                "sync_offline",
            ),
            (SyncError::Rejected, "sync_rejected"),
            (SyncError::Git(GitError::Rejected), "sync_rejected"),
            (SyncError::Git(GitError::Cancelled), "cancelled"),
            (SyncError::ForeignVault, "sync_foreign_vault"),
            (SyncError::NoVault, "sync_failed"),
            (SyncError::MissingFolder("nodes"), "sync_failed"),
            (SyncError::UnsafeRemote("symlink".into()), "sync_failed"),
            (SyncError::Locked, "vault_locked"),
            (SyncError::WrongPassword, "wrong_password"),
            (
                SyncError::Git(GitError::Failed("boom".into())),
                "sync_failed",
            ),
            (SyncError::Io("disk".into()), "sync_failed"),
        ];
        for (error, code) in cases {
            assert_eq!(sync_error(error.clone()).code, code, "{error:?}");
        }
        assert_eq!(
            sync_error(SyncError::Git(GitError::Missing)).message,
            "Sync needs Git 2.39 or newer. Install Git and restart Helix."
        );
        assert_eq!(
            sync_error(SyncError::Git(GitError::Rejected)).message,
            "Another device kept pushing; try again."
        );
        assert_eq!(
            sync_error(SyncError::Git(GitError::Failed(
                "repository 'https://h/x/' not found".into()
            )))
            .message,
            "repository 'https://h/x/' not found"
        );
    }

    #[test]
    fn serializes_as_code_and_message() {
        let json = serde_json::to_value(ApiError::new("invalid", "nope")).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "code": "invalid", "message": "nope" })
        );
    }
}
