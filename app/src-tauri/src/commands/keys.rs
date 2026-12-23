use helix_core::{AuthMethod, NodeKind, SecretRef};
use helix_ssh::{KeyInfo, keys};
use helix_vault::{ExposeSecret, SecretKind, SecretMeta, SecretString, Vault};
use serde::Serialize;
use tauri::State;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// An SSH key as the UI sees it: name and public parts only.
#[derive(Debug, Serialize)]
pub struct SshKeyView {
    id: SecretRef,
    label: String,
    #[serde(flatten)]
    info: KeyInfo,
}

#[tauri::command(async)]
pub fn ssh_keys_list(state: State<'_, AppState>) -> ApiResult<Vec<SshKeyView>> {
    state.with_vault(list)
}

#[tauri::command(async)]
pub fn ssh_key_generate(state: State<'_, AppState>, label: String) -> ApiResult<SshKeyView> {
    state.with_vault(|vault| {
        let (private, info) = keys::generate_ed25519(label.trim());
        store(vault, &label, &private, info)
    })
}

#[tauri::command(async)]
pub fn ssh_key_import(
    state: State<'_, AppState>,
    label: String,
    private_key: String,
    passphrase: Option<String>,
) -> ApiResult<SshKeyView> {
    let private_key = SecretString::from(private_key);
    let passphrase = passphrase.map(SecretString::from);
    state.with_vault(|vault| {
        let (private, info) = keys::import(
            private_key.expose_secret(),
            passphrase.as_ref().map(|p| p.expose_secret()),
        )?;
        store(vault, &label, &private, info)
    })
}

#[tauri::command(async)]
pub fn ssh_key_delete(state: State<'_, AppState>, id: SecretRef) -> ApiResult<()> {
    state.with_vault(|vault| delete_key(vault, id))
}

fn list(vault: &Vault) -> ApiResult<Vec<SshKeyView>> {
    let mut views = Vec::new();
    for meta in vault.list_secrets()? {
        if meta.kind != SecretKind::SshKey {
            continue;
        }
        // A key that no longer decodes is left out instead of failing the whole list.
        let Ok(pem) = vault.get_secret(meta.id) else {
            continue;
        };
        let Ok(key) = keys::decode(pem.expose_secret(), None) else {
            continue;
        };
        views.push(SshKeyView {
            id: meta.id,
            label: meta.label,
            info: keys::describe(key.public_key()),
        });
    }
    views.sort_by_key(|v| v.label.to_lowercase());
    Ok(views)
}

fn store(
    vault: &Vault,
    label: &str,
    private: &SecretString,
    info: KeyInfo,
) -> ApiResult<SshKeyView> {
    let label = label.trim();
    if label.is_empty() {
        return Err(ApiError::new("invalid", "Give the key a name"));
    }
    let meta = SecretMeta {
        id: SecretRef::new(),
        label: label.to_string(),
        kind: SecretKind::SshKey,
    };
    vault.save_secret(&meta, private)?;
    Ok(SshKeyView {
        id: meta.id,
        label: meta.label,
        info,
    })
}

fn delete_key(vault: &Vault, id: SecretRef) -> ApiResult<()> {
    // Only keys: a host's password goes away with the host (node_save/node_delete).
    if !vault
        .list_secrets()?
        .iter()
        .any(|m| m.id == id && m.kind == SecretKind::SshKey)
    {
        return Err(ApiError::new("not_found", "That SSH key does not exist"));
    }
    let users: Vec<String> = vault
        .load_nodes()?
        .into_iter()
        .filter(|n| matches!(&n.kind, NodeKind::Ssh(c) if c.auth == AuthMethod::Key { secret: id }))
        .map(|n| n.name)
        .collect();
    if !users.is_empty() {
        return Err(ApiError::new(
            "in_use",
            format!("This key is still used by {}", users.join(", ")),
        ));
    }
    Ok(vault.delete_secret(id)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_core::{Node, NodeId, SshConfig};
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
    fn generated_and_listed_keys_never_expose_private_material() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(&dir);
        let (private, info) = keys::generate_ed25519("laptop");
        store(&vault, " laptop ", &private, info.clone()).unwrap();
        let listed = list(&vault).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].label, "laptop");
        assert_eq!(listed[0].info, info);
        let json = serde_json::to_string(&listed).unwrap();
        assert!(!json.contains("PRIVATE KEY"));
        assert!(store(&vault, "  ", &private, info).is_err());
    }

    #[test]
    fn key_in_use_cannot_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(&dir);
        let (private, info) = keys::generate_ed25519("k");
        let key = store(&vault, "k", &private, info).unwrap();
        let host = Node {
            id: NodeId::new(),
            parent: None,
            name: "nas".into(),
            tags: vec![],
            kind: NodeKind::Ssh(SshConfig {
                host: "nas".into(),
                port: 22,
                user: "root".into(),
                auth: AuthMethod::Key { secret: key.id },
            }),
        };
        vault.save_node(&host).unwrap();
        assert_eq!(delete_key(&vault, key.id).unwrap_err().code, "in_use");
        vault.delete_node(host.id).unwrap();
        delete_key(&vault, key.id).unwrap();
        assert!(list(&vault).unwrap().is_empty());
        // A password is not a key, whatever the caller claims.
        let pw = SecretMeta {
            id: SecretRef::new(),
            label: "pw".into(),
            kind: SecretKind::Password,
        };
        vault
            .save_secret(&pw, &SecretString::from("x".to_string()))
            .unwrap();
        assert_eq!(delete_key(&vault, pw.id).unwrap_err().code, "not_found");
    }
}
