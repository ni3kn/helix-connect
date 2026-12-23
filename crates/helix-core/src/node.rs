use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Stable identifier of a node in the connection tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub Uuid);

impl NodeId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for NodeId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Reference to a secret stored in the vault. Nodes never hold secret values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretRef(pub Uuid);

impl SecretRef {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for SecretRef {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellDialect {
    Pwsh,
    WindowsPowershell,
    Cmd,
    Bash,
    Sh,
}

impl ShellDialect {
    pub fn program(self) -> &'static str {
        match self {
            Self::Pwsh => "pwsh",
            Self::WindowsPowershell => "powershell.exe",
            Self::Cmd => "cmd.exe",
            Self::Bash => "bash",
            Self::Sh => "sh",
        }
    }

    /// Shell that is guaranteed to exist on the current platform.
    pub fn platform_default() -> Self {
        if cfg!(windows) {
            Self::WindowsPowershell
        } else {
            Self::Bash
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum AuthMethod {
    Password { secret: SecretRef },
    Key { secret: SecretRef },
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: AuthMethod,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RdpConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// `None`: asked for when connecting.
    pub password: Option<SecretRef>,
    pub domain: Option<String>,
    /// A fixed desktop size: both `Some`. Both `None`: the size follows the tab.
    #[serde(default)]
    pub width: Option<u16>,
    #[serde(default)]
    pub height: Option<u16>,
}

/// Which way a port forward goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardDirection {
    /// `-L`: a port on this computer goes through the SSH host to the target.
    Local,
    /// `-R`: a port on the SSH host comes back to the target on this side.
    Remote,
    /// `-D`: a SOCKS5 proxy on this computer; the SSH host connects to each target.
    Dynamic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardConfig {
    pub direction: ForwardDirection,
    /// Where to listen: this computer (Local, Dynamic) or the SSH host (Remote).
    pub bind_address: String,
    pub bind_port: u16,
    /// `None` for Dynamic.
    #[serde(default)]
    pub target_host: Option<String>,
    #[serde(default)]
    pub target_port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NodeKind {
    Group,
    LocalShell {
        dialect: ShellDialect,
    },
    Ssh(SshConfig),
    Rdp(RdpConfig),
    Wsl {
        distro: String,
        /// `wsl -u`; `None`: the distribution's default user.
        #[serde(default)]
        user: Option<String>,
        /// Folder to start in (`~`, `~/x`, relative to home, or absolute); `None`: home.
        #[serde(default)]
        start_dir: Option<String>,
    },
    DockerHost {
        #[serde(default)]
        sudo: bool,
    },
    DockerContainer {
        id: String,
    },
    K8sContext {
        /// `None`: the kubeconfig's current-context where kubectl runs.
        #[serde(default)]
        context: Option<String>,
        /// `None`: list all namespaces.
        #[serde(default)]
        namespace: Option<String>,
        /// Run kubectl as `sudo -n kubectl` (only under an SSH host).
        #[serde(default)]
        sudo: bool,
    },
    /// A port forward through the SSH host it sits under.
    PortForward(ForwardConfig),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    /// `None` means the node lives directly under the local machine.
    pub parent: Option<NodeId>,
    pub name: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub kind: NodeKind,
}

impl Node {
    /// Secrets that belong to this node alone and go away with it (its passwords).
    /// SSH keys are shared between hosts and managed on their own, so they are not included.
    pub fn owned_secrets(&self) -> Vec<SecretRef> {
        match &self.kind {
            NodeKind::Ssh(SshConfig {
                auth: AuthMethod::Password { secret },
                ..
            }) => vec![*secret],
            NodeKind::Rdp(RdpConfig {
                password: Some(secret),
                ..
            }) => vec![*secret],
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_host_sudo_defaults_off_and_round_trips() {
        let k: NodeKind = serde_json::from_str(r#"{"type":"docker_host"}"#).unwrap();
        assert_eq!(k, NodeKind::DockerHost { sudo: false });
        let on = NodeKind::DockerHost { sudo: true };
        let back: NodeKind = serde_json::from_str(&serde_json::to_string(&on).unwrap()).unwrap();
        assert_eq!(back, on);
    }

    #[test]
    fn k8s_context_fields_default_and_round_trip() {
        let k: NodeKind = serde_json::from_str(r#"{"type":"k8s_context"}"#).unwrap();
        assert_eq!(
            k,
            NodeKind::K8sContext {
                context: None,
                namespace: None,
                sudo: false
            }
        );
        // The old shape (a plain context string) still reads.
        let old: NodeKind =
            serde_json::from_str(r#"{"type":"k8s_context","context":"kind-helix"}"#).unwrap();
        assert_eq!(
            old,
            NodeKind::K8sContext {
                context: Some("kind-helix".into()),
                namespace: None,
                sudo: false
            }
        );
        let full = NodeKind::K8sContext {
            context: Some("arn:aws:eks:eu-west-1:123456789012:cluster/prod".into()),
            namespace: Some("shop".into()),
            sudo: true,
        };
        let back: NodeKind = serde_json::from_str(&serde_json::to_string(&full).unwrap()).unwrap();
        assert_eq!(back, full);
        // Pods are not entries any more.
        assert!(
            serde_json::from_str::<NodeKind>(
                r#"{"type":"k8s_pod","namespace":"a","pod":"b","container":null}"#
            )
            .is_err()
        );
    }

    #[test]
    fn wsl_without_the_new_fields_still_reads() {
        let k: NodeKind = serde_json::from_str(r#"{"type":"wsl","distro":"Ubuntu"}"#).unwrap();
        assert_eq!(
            k,
            NodeKind::Wsl {
                distro: "Ubuntu".into(),
                user: None,
                start_dir: None
            }
        );
        let full = NodeKind::Wsl {
            distro: "Ubuntu".into(),
            user: Some("dev".into()),
            start_dir: Some("~/projects".into()),
        };
        let back: NodeKind = serde_json::from_str(&serde_json::to_string(&full).unwrap()).unwrap();
        assert_eq!(back, full);
    }

    fn ssh(auth: AuthMethod) -> Node {
        Node {
            id: NodeId::new(),
            parent: None,
            name: "nas".into(),
            tags: vec![],
            kind: NodeKind::Ssh(SshConfig {
                host: "nas".into(),
                port: 22,
                user: "root".into(),
                auth,
            }),
        }
    }

    #[test]
    fn rdp_size_is_optional_and_old_numbers_still_read() {
        let fit: NodeKind = serde_json::from_str(
            r#"{"type":"rdp","host":"win11","port":3389,"user":"jan","password":null,"domain":null}"#,
        )
        .unwrap();
        let NodeKind::Rdp(cfg) = fit else {
            panic!("not rdp");
        };
        assert_eq!((cfg.width, cfg.height), (None, None));
        let fixed: NodeKind = serde_json::from_str(
            r#"{"type":"rdp","host":"win11","port":3389,"user":"jan","password":null,"domain":null,"width":1920,"height":1080}"#,
        )
        .unwrap();
        let NodeKind::Rdp(cfg) = fixed else {
            panic!("not rdp");
        };
        assert_eq!((cfg.width, cfg.height), (Some(1920), Some(1080)));
        let back = serde_json::to_value(NodeKind::Rdp(cfg)).unwrap();
        assert_eq!(back["width"], 1920);
        assert_eq!(back["type"], "rdp");
    }

    #[test]
    fn only_passwords_are_owned_secrets() {
        let secret = SecretRef::new();
        assert_eq!(
            ssh(AuthMethod::Password { secret }).owned_secrets(),
            vec![secret]
        );
        assert!(ssh(AuthMethod::Key { secret }).owned_secrets().is_empty());
        assert!(ssh(AuthMethod::Agent).owned_secrets().is_empty());
    }

    #[test]
    fn local_shell_serializes_with_type_tag() {
        let node = Node {
            id: NodeId::new(),
            parent: None,
            name: "Local".into(),
            tags: vec![],
            kind: NodeKind::LocalShell {
                dialect: ShellDialect::Bash,
            },
        };
        let json = serde_json::to_value(&node).unwrap();
        assert_eq!(json["kind"]["type"], "local_shell");
        assert_eq!(json["kind"]["dialect"], "bash");
        assert!(json["id"].is_string());
    }

    #[test]
    fn ssh_node_roundtrips() {
        let node = Node {
            id: NodeId::new(),
            parent: Some(NodeId::new()),
            name: "web01".into(),
            tags: vec!["prod".into()],
            kind: NodeKind::Ssh(SshConfig {
                host: "10.0.0.5".into(),
                port: 22,
                user: "root".into(),
                auth: AuthMethod::Key {
                    secret: SecretRef::new(),
                },
            }),
        };
        let json = serde_json::to_string(&node).unwrap();
        let back: Node = serde_json::from_str(&json).unwrap();
        assert_eq!(back, node);
    }

    #[test]
    fn tags_default_to_empty() {
        let id = NodeId::new();
        let json = format!(r#"{{"id":"{id}","parent":null,"name":"g","kind":{{"type":"group"}}}}"#);
        let node: Node = serde_json::from_str(&json).unwrap();
        assert!(node.tags.is_empty());
        assert_eq!(node.kind, NodeKind::Group);
    }

    #[test]
    fn port_forward_serializes_flat_with_snake_case_direction() {
        let kind = NodeKind::PortForward(ForwardConfig {
            direction: ForwardDirection::Local,
            bind_address: "127.0.0.1".into(),
            bind_port: 8080,
            target_host: Some("db".into()),
            target_port: Some(5432),
        });
        assert_eq!(
            serde_json::to_value(&kind).unwrap(),
            serde_json::json!({
                "type": "port_forward",
                "direction": "local",
                "bind_address": "127.0.0.1",
                "bind_port": 8080,
                "target_host": "db",
                "target_port": 5432
            })
        );
        // A SOCKS proxy may leave the target out.
        let socks: NodeKind = serde_json::from_str(
            r#"{"type":"port_forward","direction":"dynamic","bind_address":"127.0.0.1","bind_port":1080}"#,
        )
        .unwrap();
        assert_eq!(
            socks,
            NodeKind::PortForward(ForwardConfig {
                direction: ForwardDirection::Dynamic,
                bind_address: "127.0.0.1".into(),
                bind_port: 1080,
                target_host: None,
                target_port: None,
            })
        );
        let remote: NodeKind = serde_json::from_str(
            r#"{"type":"port_forward","direction":"remote","bind_address":"*","bind_port":9000,"target_host":"localhost","target_port":3000}"#,
        )
        .unwrap();
        let back: NodeKind =
            serde_json::from_str(&serde_json::to_string(&remote).unwrap()).unwrap();
        assert_eq!(back, remote);
    }

    #[test]
    fn dialect_programs() {
        assert_eq!(ShellDialect::Cmd.program(), "cmd.exe");
        assert_eq!(ShellDialect::WindowsPowershell.program(), "powershell.exe");
        assert_eq!(ShellDialect::Bash.program(), "bash");
    }
}
