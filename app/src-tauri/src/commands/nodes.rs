use helix_core::{
    AuthMethod, Node, NodeId, NodeKind, RdpConfig, SecretRef, SshConfig, normalize_node,
    validate_node,
};
use helix_vault::{ExposeSecret, SecretKind, SecretMeta, SecretString, Vault, VaultError};
use tauri::{AppHandle, State};

use crate::commands::forwards;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[tauri::command(async)]
pub fn nodes_list(state: State<'_, AppState>) -> ApiResult<Vec<Node>> {
    list(&state)
}

/// Reading the tree is not user activity: the frontend reloads it after a background
/// sync, which must not hold off the auto-lock.
pub(crate) fn list(state: &AppState) -> ApiResult<Vec<Node>> {
    state.with_vault_quietly(|vault| Ok(vault.load_nodes()?))
}

/// Saves a node. `password` is a new password for an SSH host that signs in with one,
/// or for a remote desktop: it is stored under the entry's password reference in the
/// same call, so a failed save never leaves a stray password in the vault. Port forwards
/// follow the save: a new config or SSH host restarts them, a rename updates their texts.
#[tauri::command(async)]
pub fn node_save(
    app: AppHandle,
    state: State<'_, AppState>,
    node: Node,
    password: Option<String>,
) -> ApiResult<Node> {
    let password = password.map(SecretString::from);
    state.with_vault(|vault| {
        let saved = save(vault, node, password.as_ref())?;
        // Under the vault lock, so two saves reach the forwards in the order they were
        // saved (the later config wins). `after_save` only spawns, it never waits.
        forwards::after_save(&app, &vault.load_nodes()?);
        Ok(saved)
    })
}

/// Deletes a node without children. A port forward stops first.
#[tauri::command]
pub async fn node_delete(app: AppHandle, state: State<'_, AppState>, id: NodeId) -> ApiResult<()> {
    let nodes = state.with_vault(|vault| Ok(vault.load_nodes()?))?;
    // A delete that is refused (children) leaves the forwards alone.
    if !nodes.iter().any(|n| n.parent == Some(id)) {
        forwards::before_delete(&app, &nodes, id).await;
    }
    state.with_vault(|vault| delete(vault, id))
}

/// The tag that puts a host on Home (`PIN_TAG` in `app/src/lib/home.ts`).
const PIN_TAG: &str = "pinned";

/// Pins an entry to Home or unpins it. Only its tags change, read and written under one
/// vault lock, so a background sync cannot slip in between. The write tells sync like
/// `node_save` does (the vault's change hook); port forwards are left alone.
#[tauri::command(async)]
pub fn node_set_pinned(state: State<'_, AppState>, id: NodeId, pinned: bool) -> ApiResult<()> {
    state.with_vault(|vault| set_pinned(vault, id, pinned))
}

/// Sets the pin tag as asked; writes nothing when it already is.
fn set_pinned(vault: &Vault, id: NodeId, pinned: bool) -> ApiResult<()> {
    let mut node = vault
        .load_nodes()?
        .into_iter()
        .find(|n| n.id == id)
        .ok_or_else(|| ApiError::new("not_found", "Entry does not exist"))?;
    if node.tags.iter().any(|t| t == PIN_TAG) == pinned {
        return Ok(());
    }
    node.tags.retain(|t| t != PIN_TAG);
    if pinned {
        node.tags.push(PIN_TAG.into());
    }
    Ok(vault.save_node(&node)?)
}

pub(crate) fn save(vault: &Vault, node: Node, password: Option<&SecretString>) -> ApiResult<Node> {
    let existing = vault.load_nodes()?;
    let node = normalize_node(&existing, node);
    validate_node(&existing, &node).map_err(|e| ApiError::new("invalid", e.to_string()))?;
    // A host's password belongs to that host alone (it is deleted with it).
    if node.owned_secrets().iter().any(|s| {
        existing
            .iter()
            .any(|n| n.id != node.id && n.owned_secrets().contains(s))
    }) {
        return Err(ApiError::new(
            "invalid",
            "That password belongs to another host",
        ));
    }
    let created = match password {
        Some(password) => store_password(vault, &node, password)?,
        None => None,
    };
    let saved = check_auth_secret(vault, &node).and_then(|()| Ok(vault.save_node(&node)?));
    if let Err(e) = saved {
        if let Some(id) = created {
            delete_secret_if_present(vault, id)?;
        }
        return Err(e);
    }
    // A password the node no longer uses would otherwise linger in the vault.
    if let Some(previous) = existing.iter().find(|n| n.id == node.id) {
        let kept = node.owned_secrets();
        for secret in previous.owned_secrets() {
            if !kept.contains(&secret) {
                delete_secret_if_present(vault, secret)?;
            }
        }
    }
    Ok(node)
}

fn delete(vault: &Vault, id: NodeId) -> ApiResult<()> {
    let nodes = vault.load_nodes()?;
    if nodes.iter().any(|n| n.parent == Some(id)) {
        return Err(ApiError::new(
            "has_children",
            "Delete or move the children first",
        ));
    }
    vault.delete_node(id)?;
    if let Some(node) = nodes.iter().find(|n| n.id == id) {
        for secret in node.owned_secrets() {
            delete_secret_if_present(vault, secret)?;
        }
    }
    Ok(())
}

/// Writes `password` under the host's password reference. Returns the reference if the
/// secret is new, so a failed node save can remove it again.
fn store_password(
    vault: &Vault,
    node: &Node,
    password: &SecretString,
) -> ApiResult<Option<SecretRef>> {
    let secret = match &node.kind {
        NodeKind::Ssh(SshConfig {
            auth: AuthMethod::Password { secret },
            ..
        })
        | NodeKind::Rdp(RdpConfig {
            password: Some(secret),
            ..
        }) => secret,
        _ => {
            return Err(ApiError::new(
                "invalid",
                "A password was given for an entry that does not sign in with one",
            ));
        }
    };
    if password.expose_secret().is_empty() {
        return Err(ApiError::new("invalid", "Enter a password"));
    }
    let current = vault
        .list_secrets()?
        .into_iter()
        .find(|m| m.id == *secret)
        .map(|m| m.kind);
    if current.is_some_and(|kind| kind != SecretKind::Password) {
        return Err(ApiError::new("invalid", "That secret is not a password"));
    }
    let meta = SecretMeta {
        id: *secret,
        label: format!("{} password", node.name),
        kind: SecretKind::Password,
    };
    vault.save_secret(&meta, password)?;
    Ok(current.is_none().then_some(*secret))
}

/// The password or key an SSH host or a remote desktop points at must exist and be of
/// the right kind.
fn check_auth_secret(vault: &Vault, node: &Node) -> ApiResult<()> {
    let (secret, kind, what) = match &node.kind {
        NodeKind::Ssh(cfg) => match cfg.auth {
            AuthMethod::Password { secret } => (secret, SecretKind::Password, "password"),
            AuthMethod::Key { secret } => (secret, SecretKind::SshKey, "key"),
            AuthMethod::Agent => return Ok(()),
        },
        NodeKind::Rdp(RdpConfig {
            password: Some(secret),
            ..
        }) => (*secret, SecretKind::Password, "password"),
        _ => return Ok(()),
    };
    if vault
        .list_secrets()?
        .iter()
        .any(|m| m.id == secret && m.kind == kind)
    {
        Ok(())
    } else {
        Err(ApiError::new(
            "invalid",
            format!("The selected {what} does not exist in the vault"),
        ))
    }
}

fn delete_secret_if_present(vault: &Vault, id: SecretRef) -> ApiResult<()> {
    match vault.delete_secret(id) {
        Ok(()) | Err(VaultError::NotFound(_)) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_vault::KdfParams;

    fn vault(dir: &tempfile::TempDir) -> Vault {
        Vault::create(
            dir.path(),
            &SecretString::from("pw".to_string()),
            KdfParams::INSECURE_FAST,
        )
        .unwrap()
    }

    #[test]
    fn k8s_entries_are_normalised_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(&dir);
        let node = Node {
            id: NodeId::new(),
            parent: None,
            name: "kind".into(),
            tags: vec![],
            kind: NodeKind::K8sContext {
                context: Some("".into()),
                namespace: Some(" ".into()),
                sudo: true,
            },
        };
        let saved = save_plain(&vault, node).unwrap();
        let expected = NodeKind::K8sContext {
            context: None,
            namespace: None,
            sudo: false,
        };
        assert_eq!(saved.kind, expected);
        assert_eq!(vault.load_nodes().unwrap()[0].kind, expected);
    }

    fn password(vault: &Vault) -> SecretRef {
        let meta = SecretMeta {
            id: SecretRef::new(),
            label: "pw".into(),
            kind: SecretKind::Password,
        };
        vault
            .save_secret(&meta, &SecretString::from("hunter22".to_string()))
            .unwrap();
        meta.id
    }

    fn host(auth: AuthMethod) -> Node {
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

    fn save_plain(vault: &Vault, node: Node) -> ApiResult<Node> {
        save(vault, node, None)
    }

    fn pw(s: &str) -> SecretString {
        SecretString::from(s.to_string())
    }

    #[test]
    fn password_is_stored_with_the_node_and_removed_if_the_save_fails() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(&dir);
        let secret = SecretRef::new();
        let node = save(
            &vault,
            host(AuthMethod::Password { secret }),
            Some(&pw("one")),
        )
        .unwrap();
        assert_eq!(vault.get_secret(secret).unwrap().expose_secret(), "one");
        // Same reference again: the password is replaced, not duplicated.
        save(&vault, node.clone(), Some(&pw("two"))).unwrap();
        assert_eq!(vault.get_secret(secret).unwrap().expose_secret(), "two");
        assert_eq!(vault.list_secrets().unwrap().len(), 1);

        // A save that fails validation never writes the new password.
        let fresh = SecretRef::new();
        let mut bad = host(AuthMethod::Password { secret: fresh });
        bad.name = " ".into();
        assert!(save(&vault, bad, Some(&pw("x"))).is_err());
        assert!(!secret_exists(&vault, fresh));
        assert!(save(&vault, host(AuthMethod::Agent), Some(&pw("x"))).is_err());
    }

    #[test]
    fn a_password_cannot_be_shared_between_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(&dir);
        let secret = SecretRef::new();
        save(
            &vault,
            host(AuthMethod::Password { secret }),
            Some(&pw("one")),
        )
        .unwrap();
        let other = host(AuthMethod::Password { secret });
        assert_eq!(save_plain(&vault, other).unwrap_err().code, "invalid");
    }

    #[test]
    fn a_password_never_overwrites_a_key() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(&dir);
        let key = SecretMeta {
            id: SecretRef::new(),
            label: "k".into(),
            kind: SecretKind::SshKey,
        };
        vault.save_secret(&key, &pw("PEM")).unwrap();
        let node = host(AuthMethod::Password { secret: key.id });
        assert_eq!(
            save(&vault, node, Some(&pw("x"))).unwrap_err().code,
            "invalid"
        );
        assert_eq!(vault.get_secret(key.id).unwrap().expose_secret(), "PEM");
    }

    fn secret_exists(vault: &Vault, id: SecretRef) -> bool {
        vault.list_secrets().unwrap().iter().any(|m| m.id == id)
    }

    #[test]
    fn switching_away_from_a_password_deletes_it() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(&dir);
        let secret = password(&vault);
        let node = save_plain(&vault, host(AuthMethod::Password { secret })).unwrap();
        assert!(secret_exists(&vault, secret));
        save_plain(
            &vault,
            Node {
                kind: host(AuthMethod::Agent).kind,
                ..node
            },
        )
        .unwrap();
        assert!(!secret_exists(&vault, secret));
    }

    #[test]
    fn deleting_a_host_deletes_its_password() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(&dir);
        let secret = password(&vault);
        let node = save_plain(&vault, host(AuthMethod::Password { secret })).unwrap();
        delete(&vault, node.id).unwrap();
        assert!(!secret_exists(&vault, secret));
    }

    fn desktop(password: Option<SecretRef>) -> Node {
        Node {
            id: NodeId::new(),
            parent: None,
            name: "win11".into(),
            tags: vec![],
            kind: NodeKind::Rdp(RdpConfig {
                host: "win11".into(),
                port: 3389,
                user: "jan".into(),
                password,
                domain: None,
                width: None,
                height: None,
            }),
        }
    }

    #[test]
    fn a_remote_desktop_stores_its_password_or_none() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(&dir);
        // Without a password it is asked for when connecting.
        save_plain(&vault, desktop(None)).unwrap();
        assert!(save(&vault, desktop(None), Some(&pw("x"))).is_err());
        let secret = SecretRef::new();
        let node = save(&vault, desktop(Some(secret)), Some(&pw("one"))).unwrap();
        assert_eq!(vault.get_secret(secret).unwrap().expose_secret(), "one");
        // A reference without a stored password is refused.
        assert_eq!(
            save_plain(&vault, desktop(Some(SecretRef::new())))
                .unwrap_err()
                .code,
            "invalid"
        );
        // Forgetting the password deletes it.
        let NodeKind::Rdp(cfg) = &node.kind else {
            panic!("not rdp");
        };
        let cleared = Node {
            kind: NodeKind::Rdp(RdpConfig {
                password: None,
                ..cfg.clone()
            }),
            ..node
        };
        save_plain(&vault, cleared).unwrap();
        assert!(!secret_exists(&vault, secret));
    }

    #[test]
    fn auth_must_point_at_an_existing_secret_of_the_right_kind() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(&dir);
        let missing = host(AuthMethod::Password {
            secret: SecretRef::new(),
        });
        assert_eq!(save_plain(&vault, missing).unwrap_err().code, "invalid");
        // A password used as a key is rejected too.
        let secret = password(&vault);
        assert_eq!(
            save_plain(&vault, host(AuthMethod::Key { secret }))
                .unwrap_err()
                .code,
            "invalid"
        );
    }

    #[test]
    fn pinning_sets_and_clears_only_the_pin_tag_and_tells_sync() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let mut vault = vault(&dir);
        // The hook the app sets is what tells the sync scheduler about a change.
        let writes = Arc::new(AtomicUsize::new(0));
        let counter = writes.clone();
        vault.set_change_hook(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        let count = || writes.load(Ordering::SeqCst);
        let tags = |vault: &Vault| vault.load_nodes().unwrap()[0].tags.clone();
        let mut node = host(AuthMethod::Agent);
        node.tags = vec!["prod".into()];
        let node = save_plain(&vault, node).unwrap();
        assert_eq!(count(), 1, "a node_save write");

        set_pinned(&vault, node.id, true).unwrap();
        assert_eq!(tags(&vault), ["prod", "pinned"]);
        assert_eq!(count(), 2, "a pin goes through the same hook");
        // Twice is the same as once, and writes nothing.
        set_pinned(&vault, node.id, true).unwrap();
        assert_eq!(tags(&vault), ["prod", "pinned"]);
        assert_eq!(count(), 2);

        set_pinned(&vault, node.id, false).unwrap();
        assert_eq!(tags(&vault), ["prod"]);
        assert_eq!(count(), 3);
        set_pinned(&vault, node.id, false).unwrap();
        assert_eq!(count(), 3);
    }

    #[test]
    fn pinning_an_unknown_entry_fails() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(&dir);
        let err = set_pinned(&vault, NodeId::new(), true).unwrap_err();
        assert_eq!(err.code, "not_found");
    }
}
