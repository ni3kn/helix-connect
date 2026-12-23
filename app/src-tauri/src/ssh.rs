use std::sync::Arc;
use std::time::Duration;

use helix_core::{AuthMethod, NodeId, NodeKind, connection_chain};
use helix_ssh::pool::{Connection, Lease, Pool};
use helix_ssh::{ConnectOptions, Credentials, KnownHosts, SshClient, Target, Via, keys};
use helix_vault::{ExposeSecret, Vault};

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// A pooled connection closes this long after its last tab is gone.
pub const IDLE_CLOSE: Duration = Duration::from_secs(60);

pub struct PooledSsh {
    pub client: SshClient,
    /// Keeps the jump host's connection open while this one tunnels through it.
    _via: Option<SshLease>,
}

impl Connection for PooledSsh {
    fn is_closed(&self) -> bool {
        self.client.is_closed()
    }
}

/// Keyed by the vault's folder and the whole route (each hop's node, target and sign-in
/// method), not just the node: editing a host's user, address, credentials or jump host
/// must not reuse a connection made with the old settings.
pub type SshPool = Pool<String, PooledSsh>;
pub type SshLease = Lease<String, PooledSsh>;

/// One SSH connection to make, read from the vault up front so the slow network part
/// runs without holding the vault lock.
struct Hop {
    key: String,
    target: Target,
    credentials: Credentials,
}

/// Connects every hop on the way to `id` (reusing pooled connections) and returns a
/// lease on `id`'s connection.
pub async fn acquire(state: &AppState, id: NodeId) -> ApiResult<SshLease> {
    let planned = state.with_vault(|vault| plan_hops(vault, id))?;
    connect_hops(state, planned).await
}

/// `acquire` for work in the background (a forward reconnecting): reading the vault does
/// not count as user activity.
pub async fn acquire_quietly(state: &AppState, id: NodeId) -> ApiResult<SshLease> {
    let planned = state.with_vault_quietly(|vault| plan_hops(vault, id))?;
    connect_hops(state, planned).await
}

async fn connect_hops(
    state: &AppState,
    (hops, known_hosts): (Vec<Hop>, KnownHosts),
) -> ApiResult<SshLease> {
    let options = ConnectOptions::default();
    let mut via: Option<SshLease> = None;
    for hop in hops {
        let lease = state
            .ssh
            .acquire(hop.key, || async {
                let route = via.as_ref().map_or(Via::Direct, |v| Via::Jump(&v.client));
                let client = SshClient::connect(
                    &hop.target,
                    route,
                    &known_hosts,
                    &hop.credentials,
                    &options,
                )
                .await
                .inspect_err(|e| state.note_presented_key(e))?;
                Ok::<_, ApiError>(PooledSsh {
                    client,
                    _via: via.clone(),
                })
            })
            .await?;
        via = Some(lease);
    }
    via.ok_or_else(|| ApiError::new("not_found", "Host does not exist"))
}

fn plan_hops(vault: &Vault, id: NodeId) -> ApiResult<(Vec<Hop>, KnownHosts)> {
    let nodes = vault.load_nodes()?;
    let mut hops = Vec::new();
    // A connect still running during a vault switch lands in the cleared pool: the folder
    // keeps another vault from reusing it.
    let mut route = vault.root().display().to_string();
    for hop_id in connection_chain(&nodes, id)? {
        let node = nodes
            .iter()
            .find(|n| n.id == hop_id)
            .expect("chain ids come from nodes");
        let NodeKind::Ssh(cfg) = &node.kind else {
            return Err(ApiError::new(
                "unsupported",
                format!("Connecting through {} is not supported yet", node.name),
            ));
        };
        let missing = |what: &str| {
            ApiError::new(
                "not_found",
                format!(
                    "The {what} for {} is missing from the vault; edit the host to set it again",
                    node.name
                ),
            )
        };
        let credentials = match &cfg.auth {
            AuthMethod::Password { secret } => {
                Credentials::Password(vault.get_secret(*secret).map_err(|_| missing("password"))?)
            }
            AuthMethod::Key { secret } => {
                let pem = vault.get_secret(*secret).map_err(|_| missing("SSH key"))?;
                Credentials::Key(Arc::new(keys::decode(pem.expose_secret(), None)?))
            }
            AuthMethod::Agent => Credentials::Agent,
        };
        // Uses the secret's reference, not its value; a new password under the same
        // reference reuses the connection, which is fine: it is already signed in.
        route.push_str(&format!(
            "/{hop_id}|{}@{}:{}|{:?}",
            cfg.user, cfg.host, cfg.port, cfg.auth
        ));
        hops.push(Hop {
            key: route.clone(),
            target: Target {
                host: cfg.host.clone(),
                port: cfg.port,
                user: cfg.user.clone(),
            },
            credentials,
        });
    }
    let known_hosts = KnownHosts::parse(&vault.known_hosts()?);
    Ok((hops, known_hosts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_core::{Node, SshConfig};
    use helix_vault::{KdfParams, SecretString};

    #[test]
    fn the_same_host_in_two_vault_folders_has_different_pool_keys() {
        let dir = tempfile::tempdir().unwrap();
        // The same node id in both, as in two clones of one repository.
        let node = Node {
            id: NodeId::new(),
            parent: None,
            name: "nas".into(),
            tags: vec![],
            kind: NodeKind::Ssh(SshConfig {
                host: "nas".into(),
                port: 22,
                user: "root".into(),
                auth: AuthMethod::Agent,
            }),
        };
        let key = |folder: &str| {
            let vault = Vault::create(
                &dir.path().join(folder),
                &SecretString::from("pw".to_string()),
                KdfParams::INSECURE_FAST,
            )
            .unwrap();
            vault.save_node(&node).unwrap();
            plan_hops(&vault, node.id).unwrap().0.remove(0).key
        };
        assert_ne!(key("a"), key("b"));
    }

    #[test]
    fn a_host_whose_jump_host_is_gone_is_not_connected_directly() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::create(
            dir.path(),
            &SecretString::from("pw".to_string()),
            KdfParams::INSECURE_FAST,
        )
        .unwrap();
        // Its jump host was deleted (or does not open) on this device.
        let inner = Node {
            id: NodeId::new(),
            parent: Some(NodeId::new()),
            name: "inner".into(),
            tags: vec![],
            kind: NodeKind::Ssh(SshConfig {
                host: "inner".into(),
                port: 22,
                user: "root".into(),
                auth: AuthMethod::Agent,
            }),
        };
        vault.save_node(&inner).unwrap();
        match plan_hops(&vault, inner.id) {
            Ok((hops, _)) => panic!("{} hop(s), the first one direct", hops.len()),
            Err(e) => assert_eq!(e.code, "not_found"),
        }
    }
}
