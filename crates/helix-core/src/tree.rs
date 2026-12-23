use std::collections::HashMap;

use std::net::IpAddr;

use crate::node::{ForwardConfig, ForwardDirection, Node, NodeId, NodeKind, RdpConfig};

/// Returns the nearest non-group ancestor of `id`: the node whose connection
/// `id` executes through. `None` means the local machine. A broken tree (sync can make
/// one) is an error, never this computer: an ancestor that is not in `nodes` (deleted,
/// or unreadable and so not loaded; also `id` itself) is `UnknownParent`, a parent loop
/// `Cycle`.
pub fn executing_parent(nodes: &[Node], id: NodeId) -> Result<Option<NodeId>, NodeValidationError> {
    let by_id: HashMap<NodeId, &Node> = nodes.iter().map(|n| (n.id, n)).collect();
    let mut current = by_id
        .get(&id)
        .ok_or(NodeValidationError::UnknownParent)?
        .parent;
    for _ in 0..=nodes.len() {
        let Some(parent) = current else {
            return Ok(None);
        };
        let parent = by_id
            .get(&parent)
            .ok_or(NodeValidationError::UnknownParent)?;
        if parent.id == id {
            return Err(NodeValidationError::Cycle);
        }
        if parent.kind != NodeKind::Group {
            return Ok(Some(parent.id));
        }
        current = parent.parent;
    }
    Err(NodeValidationError::Cycle)
}

/// The non-group nodes a connection to `id` passes through: outermost first, `id` last.
/// Empty when `id` does not exist. A broken tree is an error (see `executing_parent`).
pub fn connection_chain(nodes: &[Node], id: NodeId) -> Result<Vec<NodeId>, NodeValidationError> {
    if !nodes.iter().any(|n| n.id == id) {
        return Ok(vec![]);
    }
    let mut chain = vec![id];
    while let Some(parent) = executing_parent(nodes, *chain.last().expect("never empty"))? {
        if chain.contains(&parent) {
            return Err(NodeValidationError::Cycle);
        }
        chain.push(parent);
    }
    chain.reverse();
    Ok(chain)
}

/// A host name or IP address: letters, digits and `. - _ : %` (IPv6 and zone ids). This
/// keeps whitespace and known_hosts syntax out of names that end up in that file.
pub fn is_host_name(host: &str) -> bool {
    !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%'))
}

/// True when moving `id` under `new_parent` would make `id` its own ancestor.
pub fn would_create_cycle(nodes: &[Node], id: NodeId, new_parent: NodeId) -> bool {
    let by_id: HashMap<NodeId, &Node> = nodes.iter().map(|n| (n.id, n)).collect();
    let mut current = Some(new_parent);
    for _ in 0..=nodes.len() {
        match current {
            None => return false,
            Some(c) if c == id => return true,
            Some(c) => current = by_id.get(&c).and_then(|n| n.parent),
        }
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NodeValidationError {
    #[error("Name is required")]
    EmptyName,
    #[error("Parent does not exist")]
    UnknownParent,
    #[error("A node cannot be placed inside itself")]
    Cycle,
    #[error("An entry that contains other entries cannot change its type")]
    GroupWithChildrenChangedKind,
    #[error("Host is required")]
    MissingHost,
    #[error("Host must be a host name or IP address")]
    InvalidHost,
    #[error("User is required")]
    MissingUser,
    #[error("Port must be between 1 and 65535")]
    InvalidPort,
    #[error("A local shell runs on this computer, so it can't be placed under a host")]
    LocalShellUnderHost,
    #[error("Choose a WSL distribution")]
    MissingDistro,
    #[error("A WSL distribution runs on this computer, so it can't be placed under a host")]
    WslUnderHost,
    #[error(
        "A Kubernetes context runs kubectl on this computer or on an SSH host, so it can only be placed at the top level, in a group, or under an SSH host"
    )]
    K8sUnderNonSsh,
    #[error(
        "A remote desktop connects directly or through an SSH host, so it can only be placed at the top level, in a group, or under an SSH host"
    )]
    RdpUnderNonSsh,
    #[error(
        "A port forward runs through an SSH host, so it can only be placed under an SSH host (directly or in a group)"
    )]
    ForwardUnderNonSsh,
    /// `remote`: the address is on the SSH host, where `*` (all addresses) is allowed too.
    #[error("{}", if *remote { "Listen on an IP address, localhost or *" } else { "Listen on an IP address or localhost" })]
    InvalidBindAddress { remote: bool },
    #[error("Enter the host and port to forward to")]
    MissingTarget,
}

/// The node `node` executes through once saved (see `executing_parent`); `None`: this
/// computer.
fn executing_parent_after_save(
    existing: &[Node],
    node: &Node,
) -> Result<Option<Node>, NodeValidationError> {
    let mut after: Vec<Node> = existing
        .iter()
        .filter(|n| n.id != node.id)
        .cloned()
        .collect();
    after.push(node.clone());
    let Some(id) = executing_parent(&after, node.id)? else {
        return Ok(None);
    };
    Ok(after.into_iter().find(|n| n.id == id))
}

/// Whether `node`, once saved, sits (through groups) under a host. A broken chain counts
/// as no: the callers' kinds run on this computer anyway and must stay editable.
fn runs_through_host(existing: &[Node], node: &Node) -> bool {
    matches!(executing_parent_after_save(existing, node), Ok(Some(_)))
}

/// Checks that saving `node` keeps the tree consistent, given the `existing` nodes.
pub fn validate_node(existing: &[Node], node: &Node) -> Result<(), NodeValidationError> {
    if node.name.trim().is_empty() {
        return Err(NodeValidationError::EmptyName);
    }
    if let Some(parent) = node.parent {
        if !existing.iter().any(|n| n.id == parent) {
            return Err(NodeValidationError::UnknownParent);
        }
        if would_create_cycle(existing, node.id, parent) {
            return Err(NodeValidationError::Cycle);
        }
    }
    let changes_type = existing.iter().any(|n| {
        n.id == node.id && std::mem::discriminant(&n.kind) != std::mem::discriminant(&node.kind)
    });
    if changes_type && existing.iter().any(|n| n.parent == Some(node.id)) {
        return Err(NodeValidationError::GroupWithChildrenChangedKind);
    }
    match &node.kind {
        NodeKind::Ssh(cfg) if cfg.host.trim().is_empty() => Err(NodeValidationError::MissingHost),
        NodeKind::Ssh(cfg) if !is_host_name(&cfg.host) => Err(NodeValidationError::InvalidHost),
        NodeKind::Ssh(cfg) if cfg.user.trim().is_empty() => Err(NodeValidationError::MissingUser),
        NodeKind::Ssh(cfg) if cfg.port == 0 => Err(NodeValidationError::InvalidPort),
        NodeKind::LocalShell { .. } if runs_through_host(existing, node) => {
            Err(NodeValidationError::LocalShellUnderHost)
        }
        NodeKind::Wsl { distro, .. } if distro.trim().is_empty() => {
            Err(NodeValidationError::MissingDistro)
        }
        NodeKind::Wsl { .. } if runs_through_host(existing, node) => {
            Err(NodeValidationError::WslUnderHost)
        }
        NodeKind::K8sContext { .. }
            if executing_parent_after_save(existing, node)?
                .is_some_and(|p| !matches!(p.kind, NodeKind::Ssh(_))) =>
        {
            Err(NodeValidationError::K8sUnderNonSsh)
        }
        NodeKind::Rdp(cfg) if cfg.host.trim().is_empty() => Err(NodeValidationError::MissingHost),
        NodeKind::Rdp(cfg) if !is_host_name(&cfg.host) => Err(NodeValidationError::InvalidHost),
        NodeKind::Rdp(cfg) if cfg.user.trim().is_empty() => Err(NodeValidationError::MissingUser),
        NodeKind::Rdp(cfg) if cfg.port == 0 => Err(NodeValidationError::InvalidPort),
        NodeKind::Rdp(_)
            if executing_parent_after_save(existing, node)?
                .is_some_and(|p| !matches!(p.kind, NodeKind::Ssh(_))) =>
        {
            Err(NodeValidationError::RdpUnderNonSsh)
        }
        NodeKind::PortForward(cfg) => {
            validate_forward(cfg)?;
            match executing_parent_after_save(existing, node)? {
                Some(p) if matches!(p.kind, NodeKind::Ssh(_)) => Ok(()),
                _ => Err(NodeValidationError::ForwardUnderNonSsh),
            }
        }
        _ => Ok(()),
    }
}

/// The fields of a port forward; its placement is checked by `validate_node`.
fn validate_forward(cfg: &ForwardConfig) -> Result<(), NodeValidationError> {
    if cfg.bind_port == 0 {
        return Err(NodeValidationError::InvalidPort);
    }
    let remote = cfg.direction == ForwardDirection::Remote;
    let address = cfg.bind_address.as_str();
    let valid_bind =
        address == "localhost" || address.parse::<IpAddr>().is_ok() || (remote && address == "*");
    if !valid_bind {
        return Err(NodeValidationError::InvalidBindAddress { remote });
    }
    if cfg.direction == ForwardDirection::Dynamic {
        return Ok(());
    }
    let host = cfg.target_host.as_deref().map(str::trim).unwrap_or("");
    let (false, Some(port)) = (host.is_empty(), cfg.target_port) else {
        return Err(NodeValidationError::MissingTarget);
    };
    if port == 0 {
        return Err(NodeValidationError::InvalidPort);
    }
    if !is_host_name(host) {
        return Err(NodeValidationError::InvalidHost);
    }
    Ok(())
}

/// `host:port`, with brackets around an IPv6 address: `[fe80::1]:22`.
pub fn endpoint(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// The automatic name of a port forward: `L 8080 → db:5432`, `R 9000 ← localhost:3000`
/// or `D SOCKS 1080`. A missing target shows as `?`.
pub fn forward_label(cfg: &ForwardConfig) -> String {
    let target = match (cfg.target_host.as_deref(), cfg.target_port) {
        (Some(host), Some(port)) => endpoint(host, port),
        _ => "?".to_string(),
    };
    match cfg.direction {
        ForwardDirection::Local => format!("L {} → {target}", cfg.bind_port),
        ForwardDirection::Remote => format!("R {} ← {target}", cfg.bind_port),
        ForwardDirection::Dynamic => format!("D SOCKS {}", cfg.bind_port),
    }
}

/// The smallest and largest side of a fixed RDP size (as helix-rdp clamps it).
const RDP_MIN_SIDE: u16 = 200;
const RDP_MAX_SIDE: u16 = 8192;

/// Tidies `node` before it is saved: a Kubernetes context's `context` and `namespace`
/// are trimmed (blank becomes `None`), and `sudo` only stays on when kubectl runs on an
/// SSH host. A remote desktop's host, user and domain are trimmed (a blank domain
/// becomes `None`); a fixed size is clamped (200 to 8192, an even width), and a half
/// size (only width or only height) becomes "fit to tab". A port forward is tidied by
/// `normalize_forward`, and a blank name becomes its automatic name (`forward_label`); so
/// does a name that is still the automatic name of the saved config.
pub fn normalize_node(existing: &[Node], mut node: Node) -> Node {
    if let NodeKind::Rdp(cfg) = &mut node.kind {
        normalize_rdp(cfg);
    }
    if let NodeKind::PortForward(cfg) = &mut node.kind {
        normalize_forward(cfg);
        // A name that is still the automatic name of the saved config was never chosen:
        // it follows the new config.
        let was_automatic = existing
            .iter()
            .find(|n| n.id == node.id)
            .is_some_and(|old| {
                old.name == node.name
                    && matches!(&old.kind, NodeKind::PortForward(c) if forward_label(c) == old.name)
            });
        if node.name.trim().is_empty() || was_automatic {
            node.name = forward_label(cfg);
        }
    }
    // A broken tree is not over SSH; `validate_node` refuses it anyway.
    let over_ssh = executing_parent_after_save(existing, &node)
        .ok()
        .flatten()
        .is_some_and(|p| matches!(p.kind, NodeKind::Ssh(_)));
    if let NodeKind::K8sContext {
        context,
        namespace,
        sudo,
    } = &mut node.kind
    {
        for field in [context, namespace] {
            *field = field
                .take()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if !over_ssh {
            *sudo = false;
        }
    }
    node
}

/// Trims the addresses and takes the brackets off IPv6 addresses. A blank bind address
/// becomes `127.0.0.1` (Local, Dynamic) or `localhost` (Remote), and `localhost` is
/// written in lower case (OpenSSH refuses other spellings). A blank target host is no
/// target, and a SOCKS proxy (Dynamic) has none.
fn normalize_forward(cfg: &mut ForwardConfig) {
    fn tidy(address: &str) -> String {
        let address = address.trim();
        let address = address
            .strip_prefix('[')
            .and_then(|a| a.strip_suffix(']'))
            .unwrap_or(address);
        address.trim().to_string()
    }
    let bind = tidy(&cfg.bind_address);
    cfg.bind_address = if bind.is_empty() {
        match cfg.direction {
            ForwardDirection::Remote => "localhost".to_string(),
            ForwardDirection::Local | ForwardDirection::Dynamic => "127.0.0.1".to_string(),
        }
    } else if bind.eq_ignore_ascii_case("localhost") {
        "localhost".to_string()
    } else {
        bind
    };
    if cfg.direction == ForwardDirection::Dynamic {
        cfg.target_host = None;
        cfg.target_port = None;
    } else {
        cfg.target_host = cfg
            .target_host
            .take()
            .map(|h| tidy(&h))
            .filter(|h| !h.is_empty());
    }
}

fn normalize_rdp(cfg: &mut RdpConfig) {
    cfg.host = cfg.host.trim().to_string();
    cfg.user = cfg.user.trim().to_string();
    cfg.domain = cfg
        .domain
        .take()
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty());
    (cfg.width, cfg.height) = match (cfg.width, cfg.height) {
        (Some(w), Some(h)) => (
            Some(w.clamp(RDP_MIN_SIDE, RDP_MAX_SIDE) & !1),
            Some(h.clamp(RDP_MIN_SIDE, RDP_MAX_SIDE)),
        ),
        _ => (None, None),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::{ForwardConfig, ForwardDirection, Node, NodeId, NodeKind, ShellDialect};

    fn node(parent: Option<NodeId>, kind: NodeKind) -> Node {
        Node {
            id: NodeId::new(),
            parent,
            name: "n".into(),
            tags: vec![],
            kind,
        }
    }
    fn named(parent: Option<NodeId>, kind: NodeKind, name: &str) -> Node {
        Node {
            name: name.into(),
            ..node(parent, kind)
        }
    }
    fn shell() -> NodeKind {
        NodeKind::LocalShell {
            dialect: ShellDialect::Sh,
        }
    }

    fn ssh_kind(host: &str, user: &str, port: u16) -> NodeKind {
        NodeKind::Ssh(crate::node::SshConfig {
            host: host.into(),
            port,
            user: user.into(),
            auth: crate::node::AuthMethod::Agent,
        })
    }

    #[test]
    fn connection_chain_lists_jump_hosts_outermost_first() {
        let jump = node(None, ssh_kind("jump", "u", 22));
        let group = node(Some(jump.id), NodeKind::Group);
        let inner = node(Some(group.id), ssh_kind("inner", "u", 22));
        let nodes = vec![jump.clone(), group, inner.clone()];
        assert_eq!(
            connection_chain(&nodes, inner.id),
            Ok(vec![jump.id, inner.id])
        );
        assert_eq!(connection_chain(&nodes, jump.id), Ok(vec![jump.id]));
        assert_eq!(connection_chain(&nodes, NodeId::new()), Ok(vec![]));
    }

    #[test]
    fn a_broken_chain_of_hosts_is_an_error_not_a_direct_connection() {
        // The jump host is gone: no direct connection to the inner host.
        let inner = node(Some(NodeId::new()), ssh_kind("inner", "u", 22));
        assert_eq!(
            connection_chain(std::slice::from_ref(&inner), inner.id),
            Err(NodeValidationError::UnknownParent)
        );
        // Two hosts that a sync made each other's jump host.
        let mut a = node(None, ssh_kind("a", "u", 22));
        let b = node(Some(a.id), ssh_kind("b", "u", 22));
        a.parent = Some(b.id);
        assert_eq!(
            connection_chain(&[a.clone(), b], a.id),
            Err(NodeValidationError::Cycle)
        );
    }

    #[test]
    fn ssh_fields_are_validated() {
        let check = |kind| validate_node(&[], &node(None, kind)).err();
        assert_eq!(
            check(ssh_kind(" ", "u", 22)),
            Some(NodeValidationError::MissingHost)
        );
        assert_eq!(
            check(ssh_kind("h", "", 22)),
            Some(NodeValidationError::MissingUser)
        );
        assert_eq!(
            check(ssh_kind("h", "u", 0)),
            Some(NodeValidationError::InvalidPort)
        );
        assert_eq!(check(ssh_kind("h", "u", 2222)), None);
        assert_eq!(
            check(ssh_kind("a b", "u", 22)),
            Some(NodeValidationError::InvalidHost)
        );
        assert_eq!(
            check(ssh_kind("x\ny", "u", 22)),
            Some(NodeValidationError::InvalidHost)
        );
        assert_eq!(check(ssh_kind("fe80::1", "u", 22)), None);
    }

    #[test]
    fn jump_host_with_entries_cannot_change_type() {
        let jump = node(None, ssh_kind("j", "u", 22));
        let inner = node(Some(jump.id), ssh_kind("i", "u", 22));
        let as_group = Node {
            kind: NodeKind::Group,
            ..jump.clone()
        };
        let err = validate_node(&[jump.clone(), inner], &as_group).unwrap_err();
        assert_eq!(err, NodeValidationError::GroupWithChildrenChangedKind);
        // Editing its fields (same type) is fine.
        let renamed = Node {
            kind: ssh_kind("j2", "u", 22),
            ..jump.clone()
        };
        assert!(validate_node(std::slice::from_ref(&jump), &renamed).is_ok());
    }

    fn k8s(context: Option<&str>, namespace: Option<&str>, sudo: bool) -> NodeKind {
        NodeKind::K8sContext {
            context: context.map(Into::into),
            namespace: namespace.map(Into::into),
            sudo,
        }
    }

    #[test]
    fn k8s_context_runs_here_or_under_ssh_only() {
        assert!(validate_node(&[], &node(None, k8s(None, None, false))).is_ok());
        let group = node(None, NodeKind::Group);
        assert!(
            validate_node(
                std::slice::from_ref(&group),
                &node(Some(group.id), k8s(None, None, false))
            )
            .is_ok()
        );
        let host = node(None, ssh_kind("nas", "root", 22));
        let inner = node(Some(host.id), NodeKind::Group);
        assert!(
            validate_node(
                &[host.clone(), inner.clone()],
                &node(Some(inner.id), k8s(Some("k3s"), None, true))
            )
            .is_ok()
        );
        let docker = node(Some(host.id), NodeKind::DockerHost { sudo: false });
        let err = validate_node(
            &[host.clone(), docker.clone()],
            &node(Some(docker.id), k8s(None, None, false)),
        )
        .unwrap_err();
        assert_eq!(err, NodeValidationError::K8sUnderNonSsh);
        let distro = node(None, wsl("Ubuntu"));
        let err = validate_node(
            std::slice::from_ref(&distro),
            &node(Some(distro.id), k8s(None, None, false)),
        )
        .unwrap_err();
        assert_eq!(err, NodeValidationError::K8sUnderNonSsh);
        let ctx = node(None, k8s(None, None, false));
        let err = validate_node(
            std::slice::from_ref(&ctx),
            &node(Some(ctx.id), k8s(None, None, false)),
        )
        .unwrap_err();
        assert_eq!(err, NodeValidationError::K8sUnderNonSsh);
    }

    #[test]
    fn normalize_clears_blank_k8s_fields_and_sudo_off_ssh() {
        let at_root = normalize_node(&[], node(None, k8s(Some("  "), Some(""), true)));
        assert_eq!(at_root.kind, k8s(None, None, false));
        let host = node(None, ssh_kind("nas", "root", 22));
        let group = node(Some(host.id), NodeKind::Group);
        let under = normalize_node(
            &[host.clone(), group.clone()],
            node(Some(group.id), k8s(Some(" k3s "), Some("web"), true)),
        );
        assert_eq!(under.kind, k8s(Some("k3s"), Some("web"), true));
        // Other kinds are left alone.
        let local = node(None, shell());
        assert_eq!(normalize_node(&[], local.clone()), local);
    }

    fn wsl(distro: &str) -> NodeKind {
        NodeKind::Wsl {
            distro: distro.into(),
            user: None,
            start_dir: None,
        }
    }

    #[test]
    fn wsl_needs_a_distro_and_stays_off_hosts() {
        assert_eq!(
            validate_node(&[], &node(None, wsl("  "))).unwrap_err(),
            NodeValidationError::MissingDistro
        );
        assert!(validate_node(&[], &node(None, wsl("Ubuntu"))).is_ok());
        let group = node(None, NodeKind::Group);
        assert!(
            validate_node(
                std::slice::from_ref(&group),
                &node(Some(group.id), wsl("Ubuntu"))
            )
            .is_ok()
        );
        let host = node(None, ssh_kind("nas", "root", 22));
        let inner = node(Some(host.id), NodeKind::Group);
        let err = validate_node(
            &[host.clone(), inner.clone()],
            &node(Some(inner.id), wsl("Ubuntu")),
        )
        .unwrap_err();
        assert_eq!(err, NodeValidationError::WslUnderHost);
    }

    #[test]
    fn local_shell_cannot_live_under_a_host() {
        let host = node(None, ssh_kind("h", "u", 22));
        let group = node(Some(host.id), NodeKind::Group);
        let shell_under_host = node(Some(group.id), shell());
        let err = validate_node(&[host.clone(), group.clone()], &shell_under_host).unwrap_err();
        assert_eq!(err, NodeValidationError::LocalShellUnderHost);
        let plain_group = node(None, NodeKind::Group);
        assert!(
            validate_node(
                std::slice::from_ref(&plain_group),
                &node(Some(plain_group.id), shell())
            )
            .is_ok()
        );
    }

    fn rdp(host: &str, user: &str, port: u16) -> NodeKind {
        NodeKind::Rdp(RdpConfig {
            host: host.into(),
            port,
            user: user.into(),
            password: None,
            domain: None,
            width: None,
            height: None,
        })
    }

    #[test]
    fn rdp_needs_host_user_and_port() {
        let check = |kind| validate_node(&[], &node(None, kind));
        assert_eq!(
            check(rdp(" ", "jan", 3389)),
            Err(NodeValidationError::MissingHost)
        );
        assert_eq!(
            check(rdp("win 11", "jan", 3389)),
            Err(NodeValidationError::InvalidHost)
        );
        assert_eq!(
            check(rdp("win11", "", 3389)),
            Err(NodeValidationError::MissingUser)
        );
        assert_eq!(
            check(rdp("win11", "jan", 0)),
            Err(NodeValidationError::InvalidPort)
        );
        assert_eq!(check(rdp("fe80::1", r"CORP\jan", 3389)), Ok(()));
    }

    #[test]
    fn rdp_goes_at_the_top_in_a_group_or_under_an_ssh_host() {
        assert!(validate_node(&[], &node(None, rdp("win11", "jan", 3389))).is_ok());
        let group = node(None, NodeKind::Group);
        assert!(
            validate_node(
                std::slice::from_ref(&group),
                &node(Some(group.id), rdp("win11", "jan", 3389))
            )
            .is_ok()
        );
        let host = node(None, ssh_kind("bastion", "root", 22));
        let inner = node(Some(host.id), NodeKind::Group);
        assert!(
            validate_node(
                &[host.clone(), inner.clone()],
                &node(Some(inner.id), rdp("10.0.0.5", "jan", 3389))
            )
            .is_ok()
        );
        let docker = node(Some(host.id), NodeKind::DockerHost { sudo: false });
        let err = validate_node(
            &[host.clone(), docker.clone()],
            &node(Some(docker.id), rdp("win11", "jan", 3389)),
        )
        .unwrap_err();
        assert_eq!(err, NodeValidationError::RdpUnderNonSsh);
        let distro = node(None, wsl("Ubuntu"));
        let err = validate_node(
            std::slice::from_ref(&distro),
            &node(Some(distro.id), rdp("win11", "jan", 3389)),
        )
        .unwrap_err();
        assert_eq!(err, NodeValidationError::RdpUnderNonSsh);
        let desktop = node(None, rdp("win11", "jan", 3389));
        let err = validate_node(
            std::slice::from_ref(&desktop),
            &node(Some(desktop.id), rdp("win12", "jan", 3389)),
        )
        .unwrap_err();
        assert_eq!(err, NodeValidationError::RdpUnderNonSsh);
    }

    #[test]
    fn normalize_tidies_rdp_entries() {
        let sized = |width, height| {
            let mut kind = rdp(" win11 ", " jan ", 3389);
            if let NodeKind::Rdp(cfg) = &mut kind {
                cfg.domain = Some("  ".into());
                cfg.width = width;
                cfg.height = height;
            }
            normalize_node(&[], node(None, kind)).kind
        };
        let NodeKind::Rdp(cfg) = sized(Some(1921), Some(100)) else {
            panic!("not rdp");
        };
        assert_eq!(
            (cfg.host.as_str(), cfg.user.as_str(), cfg.domain),
            ("win11", "jan", None)
        );
        assert_eq!((cfg.width, cfg.height), (Some(1920), Some(200)));
        let NodeKind::Rdp(cfg) = sized(Some(9000), Some(9000)) else {
            panic!("not rdp");
        };
        assert_eq!((cfg.width, cfg.height), (Some(8192), Some(8192)));
        let NodeKind::Rdp(cfg) = sized(Some(1280), None) else {
            panic!("not rdp");
        };
        assert_eq!((cfg.width, cfg.height), (None, None));
    }

    fn forward(
        direction: ForwardDirection,
        bind: &str,
        port: u16,
        target: Option<(&str, u16)>,
    ) -> NodeKind {
        NodeKind::PortForward(ForwardConfig {
            direction,
            bind_address: bind.into(),
            bind_port: port,
            target_host: target.map(|(h, _)| h.into()),
            target_port: target.map(|(_, p)| p),
        })
    }

    fn local(bind: &str, port: u16, host: &str, target_port: u16) -> NodeKind {
        forward(
            ForwardDirection::Local,
            bind,
            port,
            Some((host, target_port)),
        )
    }

    #[test]
    fn a_forward_goes_under_an_ssh_host_directly_or_in_a_group() {
        let host = node(None, ssh_kind("nas", "root", 22));
        let group = node(Some(host.id), NodeKind::Group);
        let existing = [host.clone(), group.clone()];
        let fwd = local("127.0.0.1", 8080, "db", 5432);
        assert_eq!(
            validate_node(&existing, &node(Some(host.id), fwd.clone())),
            Ok(())
        );
        assert_eq!(
            validate_node(&existing, &node(Some(group.id), fwd.clone())),
            Ok(())
        );
        let refused = Err(NodeValidationError::ForwardUnderNonSsh);
        assert_eq!(validate_node(&[], &node(None, fwd.clone())), refused);
        let top_group = node(None, NodeKind::Group);
        assert_eq!(
            validate_node(
                std::slice::from_ref(&top_group),
                &node(Some(top_group.id), fwd.clone())
            ),
            refused
        );
        let docker = node(Some(host.id), NodeKind::DockerHost { sudo: false });
        assert_eq!(
            validate_node(
                &[host.clone(), docker.clone()],
                &node(Some(docker.id), fwd.clone())
            ),
            refused
        );
        let distro = node(None, wsl("Ubuntu"));
        assert_eq!(
            validate_node(
                std::slice::from_ref(&distro),
                &node(Some(distro.id), fwd.clone())
            ),
            refused
        );
        let desktop = node(Some(host.id), rdp("win11", "jan", 3389));
        assert_eq!(
            validate_node(
                &[host.clone(), desktop.clone()],
                &node(Some(desktop.id), fwd.clone())
            ),
            refused
        );
        // Dragging a forward out from under its host is refused too.
        let placed = node(Some(host.id), fwd);
        let moved = Node {
            parent: None,
            ..placed.clone()
        };
        assert_eq!(validate_node(&[host, placed], &moved), refused);
    }

    #[test]
    fn forward_fields_are_validated_per_direction() {
        let host = node(None, ssh_kind("nas", "root", 22));
        let check = |kind| validate_node(std::slice::from_ref(&host), &node(Some(host.id), kind));
        let remote = |bind: &str| {
            forward(
                ForwardDirection::Remote,
                bind,
                9000,
                Some(("localhost", 3000)),
            )
        };
        let socks = |bind: &str| forward(ForwardDirection::Dynamic, bind, 1080, None);
        // Ports.
        assert_eq!(
            check(local("127.0.0.1", 0, "db", 5432)),
            Err(NodeValidationError::InvalidPort)
        );
        assert_eq!(
            check(local("127.0.0.1", 8080, "db", 0)),
            Err(NodeValidationError::InvalidPort)
        );
        assert_eq!(
            check(forward(ForwardDirection::Dynamic, "127.0.0.1", 0, None)),
            Err(NodeValidationError::InvalidPort)
        );
        // Bind addresses: IP literals and localhost everywhere, `*` only on the server.
        for ok in ["127.0.0.1", "0.0.0.0", "::1", "fe80::1", "localhost"] {
            assert_eq!(check(local(ok, 8080, "db", 5432)), Ok(()), "{ok}");
            assert_eq!(check(remote(ok)), Ok(()), "{ok}");
            assert_eq!(check(socks(ok)), Ok(()), "{ok}");
        }
        assert_eq!(check(remote("*")), Ok(()));
        let here = Err(NodeValidationError::InvalidBindAddress { remote: false });
        assert_eq!(check(local("*", 8080, "db", 5432)), here);
        assert_eq!(check(socks("*")), here);
        assert_eq!(check(socks("my-laptop")), here);
        assert_eq!(check(socks("")), here);
        assert_eq!(
            check(remote("nas.lan")),
            Err(NodeValidationError::InvalidBindAddress { remote: true })
        );
        // Targets: required for Local and Remote, never for Dynamic.
        let missing = Err(NodeValidationError::MissingTarget);
        assert_eq!(
            check(forward(ForwardDirection::Local, "127.0.0.1", 8080, None)),
            missing
        );
        assert_eq!(
            check(NodeKind::PortForward(ForwardConfig {
                direction: ForwardDirection::Remote,
                bind_address: "localhost".into(),
                bind_port: 9000,
                target_host: Some("localhost".into()),
                target_port: None,
            })),
            missing
        );
        assert_eq!(check(local("127.0.0.1", 8080, " ", 5432)), missing);
        assert_eq!(
            check(local("127.0.0.1", 8080, "db host", 5432)),
            Err(NodeValidationError::InvalidHost)
        );
        assert_eq!(check(local("127.0.0.1", 8080, "fe80::1", 22)), Ok(()));
        assert_eq!(check(socks("127.0.0.1")), Ok(()));
    }

    #[test]
    fn forward_errors_read_well() {
        assert_eq!(
            NodeValidationError::InvalidBindAddress { remote: false }.to_string(),
            "Listen on an IP address or localhost"
        );
        assert_eq!(
            NodeValidationError::InvalidBindAddress { remote: true }.to_string(),
            "Listen on an IP address, localhost or *"
        );
        assert_eq!(
            NodeValidationError::MissingTarget.to_string(),
            "Enter the host and port to forward to"
        );
        assert_eq!(
            NodeValidationError::ForwardUnderNonSsh.to_string(),
            "A port forward runs through an SSH host, so it can only be placed under an SSH host (directly or in a group)"
        );
    }

    #[test]
    fn normalize_tidies_forwards_and_names_them() {
        let host = node(None, ssh_kind("nas", "root", 22));
        let tidy = |kind, name: &str| {
            normalize_node(
                std::slice::from_ref(&host),
                named(Some(host.id), kind, name),
            )
        };
        // Blank bind addresses get the default per direction; a blank name the label.
        let n = tidy(local("  ", 8080, " db ", 5432), " ");
        assert_eq!(n.kind, local("127.0.0.1", 8080, "db", 5432));
        assert_eq!(n.name, "L 8080 → db:5432");
        let n = tidy(
            forward(
                ForwardDirection::Remote,
                "",
                9000,
                Some(("localhost", 3000)),
            ),
            "",
        );
        assert_eq!(
            n.kind,
            forward(
                ForwardDirection::Remote,
                "localhost",
                9000,
                Some(("localhost", 3000))
            )
        );
        assert_eq!(n.name, "R 9000 ← localhost:3000");
        // Brackets go, `localhost` is lower case (OpenSSH refuses other spellings).
        let n = tidy(local(" [::1] ", 8080, "[fe80::1]", 22), "tunnel");
        assert_eq!(n.kind, local("::1", 8080, "fe80::1", 22));
        assert_eq!(n.name, "tunnel");
        let n = tidy(local("LocalHost", 8080, "db", 5432), "x");
        assert_eq!(n.kind, local("localhost", 8080, "db", 5432));
        // A SOCKS proxy has no target; a blank target host is no target.
        let n = tidy(
            forward(ForwardDirection::Dynamic, "", 1080, Some(("db", 5432))),
            "",
        );
        assert_eq!(
            n.kind,
            forward(ForwardDirection::Dynamic, "127.0.0.1", 1080, None)
        );
        assert_eq!(n.name, "D SOCKS 1080");
        let n = tidy(local("127.0.0.1", 8080, "  ", 5432), "x");
        let NodeKind::PortForward(cfg) = n.kind else {
            panic!("not a forward");
        };
        assert_eq!(cfg.target_host, None);
    }

    #[test]
    fn automatic_forward_name_follows_config_changes() {
        let host = node(None, ssh_kind("nas", "root", 22));
        let first = named(Some(host.id), local("", 18080, "db", 5432), "");
        let first = normalize_node(std::slice::from_ref(&host), first);
        assert_eq!(first.name, "L 18080 → db:5432");
        let existing = vec![host.clone(), first.clone()];
        let edit = |name: &str, port: u16| Node {
            name: name.into(),
            kind: local("127.0.0.1", port, "db", 5432),
            ..first.clone()
        };
        // The name was never chosen: it follows the new port.
        let n = normalize_node(&existing, edit(&first.name, 18081));
        assert_eq!(n.name, "L 18081 → db:5432");
        // A blank name is automatic too.
        assert_eq!(
            normalize_node(&existing, edit("", 18082)).name,
            "L 18082 → db:5432"
        );
        // A name the user chose stays, also when it replaces the automatic one.
        assert_eq!(
            normalize_node(&existing, edit("postgres", 18081)).name,
            "postgres"
        );
        let custom = Node {
            name: "postgres".into(),
            ..first.clone()
        };
        let existing = vec![host, custom.clone()];
        let n = normalize_node(
            &existing,
            Node {
                kind: local("127.0.0.1", 18083, "db", 5432),
                ..custom
            },
        );
        assert_eq!(n.name, "postgres");
    }

    #[test]
    fn forward_labels_bracket_ipv6_targets() {
        let label = |kind| {
            let NodeKind::PortForward(cfg) = kind else {
                panic!("not a forward");
            };
            forward_label(&cfg)
        };
        assert_eq!(
            label(local("127.0.0.1", 8080, "fe80::1", 22)),
            "L 8080 → [fe80::1]:22"
        );
        assert_eq!(
            label(forward(
                ForwardDirection::Remote,
                "*",
                9000,
                Some(("::1", 3000))
            )),
            "R 9000 ← [::1]:3000"
        );
        assert_eq!(
            label(forward(ForwardDirection::Dynamic, "::1", 1080, None)),
            "D SOCKS 1080"
        );
        assert_eq!(
            label(forward(ForwardDirection::Local, "127.0.0.1", 8080, None)),
            "L 8080 → ?"
        );
        assert_eq!(endpoint("db", 5432), "db:5432");
        assert_eq!(endpoint("10.0.0.5", 22), "10.0.0.5:22");
        assert_eq!(endpoint("fe80::1", 22), "[fe80::1]:22");
    }

    #[test]
    fn root_node_executes_locally() {
        let a = node(None, shell());
        assert_eq!(executing_parent(std::slice::from_ref(&a), a.id), Ok(None));
    }

    #[test]
    fn a_missing_parent_is_an_error_not_this_computer() {
        let host = node(None, NodeKind::DockerHost { sudo: false });
        let group = node(Some(host.id), NodeKind::Group);
        let inner = node(
            Some(group.id),
            NodeKind::DockerContainer { id: "abc".into() },
        );
        // The host was deleted (or could not be read) on this device.
        let nodes = vec![group, inner.clone()];
        assert_eq!(
            executing_parent(&nodes, inner.id),
            Err(NodeValidationError::UnknownParent)
        );
        assert_eq!(
            executing_parent(&nodes, NodeId::new()),
            Err(NodeValidationError::UnknownParent)
        );
    }

    #[test]
    fn a_parent_cycle_is_an_error_not_this_computer() {
        // Groups that a sync made each other's parent.
        let mut a = node(None, NodeKind::Group);
        let b = node(Some(a.id), NodeKind::Group);
        a.parent = Some(b.id);
        let leaf = node(Some(b.id), shell());
        assert_eq!(
            executing_parent(&[a.clone(), b.clone(), leaf.clone()], leaf.id),
            Err(NodeValidationError::Cycle)
        );
        // A node under a group under itself.
        let mut host = node(None, ssh_kind("h", "u", 22));
        let group = node(Some(host.id), NodeKind::Group);
        host.parent = Some(group.id);
        assert_eq!(
            executing_parent(&[host.clone(), group], host.id),
            Err(NodeValidationError::Cycle)
        );
    }

    #[test]
    fn a_local_entry_under_a_broken_chain_can_still_be_saved() {
        // WSL and local shells run on this computer wherever they sit, so a gone
        // ancestor must not block renaming them.
        let group = node(Some(NodeId::new()), NodeKind::Group);
        let existing = [group.clone(), node(None, shell())];
        for kind in [wsl("Ubuntu"), shell()] {
            assert_eq!(
                validate_node(&existing, &node(Some(group.id), kind)),
                Ok(())
            );
        }
    }

    #[test]
    fn groups_are_skipped() {
        let host = node(None, NodeKind::DockerHost { sudo: false });
        let group = node(Some(host.id), NodeKind::Group);
        let inner = node(
            Some(group.id),
            NodeKind::DockerContainer { id: "abc".into() },
        );
        let nodes = vec![host.clone(), group, inner.clone()];
        assert_eq!(executing_parent(&nodes, inner.id), Ok(Some(host.id)));
    }

    #[test]
    fn group_chain_to_root_is_local() {
        let g1 = node(None, NodeKind::Group);
        let g2 = node(Some(g1.id), NodeKind::Group);
        let leaf = node(Some(g2.id), shell());
        let nodes = vec![g1, g2, leaf.clone()];
        assert_eq!(executing_parent(&nodes, leaf.id), Ok(None));
    }

    #[test]
    fn cycle_detection() {
        let a = node(None, NodeKind::Group);
        let b = node(Some(a.id), NodeKind::Group);
        let c = node(Some(b.id), NodeKind::Group);
        let nodes = vec![a.clone(), b.clone(), c.clone()];
        assert!(would_create_cycle(&nodes, a.id, c.id));
        assert!(would_create_cycle(&nodes, a.id, a.id));
        assert!(!would_create_cycle(&nodes, c.id, a.id));
    }

    #[test]
    fn empty_name_is_invalid() {
        let err = validate_node(&[], &named(None, NodeKind::Group, "  ")).unwrap_err();
        assert_eq!(err, NodeValidationError::EmptyName);
    }

    #[test]
    fn unknown_parent_is_invalid() {
        let err = validate_node(&[], &node(Some(NodeId::new()), NodeKind::Group)).unwrap_err();
        assert_eq!(err, NodeValidationError::UnknownParent);
    }

    #[test]
    fn moving_into_own_child_is_invalid() {
        let a = node(None, NodeKind::Group);
        let b = node(Some(a.id), NodeKind::Group);
        let moved = Node {
            parent: Some(b.id),
            ..a.clone()
        };
        let err = validate_node(&[a, b], &moved).unwrap_err();
        assert_eq!(err, NodeValidationError::Cycle);
    }

    #[test]
    fn valid_child_is_accepted() {
        let a = node(None, NodeKind::Group);
        let child = node(Some(a.id), shell());
        assert!(validate_node(&[a], &child).is_ok());
    }

    #[test]
    fn group_with_children_cannot_change_kind() {
        let g = node(None, NodeKind::Group);
        let child = node(Some(g.id), shell());
        let changed = Node {
            kind: shell(),
            ..g.clone()
        };
        let err = validate_node(&[g.clone(), child.clone()], &changed).unwrap_err();
        assert_eq!(err, NodeValidationError::GroupWithChildrenChangedKind);
        // An empty group may change kind, and a group keeping its kind is fine.
        assert!(validate_node(std::slice::from_ref(&g), &changed).is_ok());
        assert!(validate_node(&[g.clone(), child], &g).is_ok());
    }
}
