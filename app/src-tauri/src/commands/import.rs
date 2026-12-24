use std::collections::HashMap;
use std::io::Read;

use helix_core::import::{
    ImportFormat, ImportProtocol, ImportedHost, MAX_IMPORT_BYTES, parse_import,
};
use helix_core::{AuthMethod, Node, NodeId, NodeKind, RdpConfig, SecretRef, SshConfig};
use helix_vault::SecretString;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::commands::nodes;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreview {
    pub format: ImportFormat,
    pub default_group_name: String,
    pub hosts: Vec<ImportedHost>,
    pub skipped: Vec<String>,
    pub password_count: usize,
    pub encrypted_password_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ImportTarget {
    NewGroup { name: String },
    ExistingGroup { id: NodeId },
    Root,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub imported_hosts: usize,
    pub created_groups: usize,
    pub imported_passwords: usize,
    pub skipped: Vec<String>,
}

/// Reads `~/.ssh/config` (bounded to `MAX_IMPORT_BYTES`) for one-click SSH/XPipe import.
#[tauri::command(async)]
pub fn import_read_ssh_config(state: State<'_, AppState>) -> ApiResult<Option<String>> {
    state.require_unlocked()?;
    let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
    else {
        return Ok(None);
    };
    let path = home.join(".ssh").join("config");
    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(ApiError::new(
                "io",
                format!("Could not read ~/.ssh/config: {e}"),
            ));
        }
    };
    let mut buf = Vec::new();
    file.take((MAX_IMPORT_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| ApiError::new("io", format!("Could not read ~/.ssh/config: {e}")))?;
    if buf.len() > MAX_IMPORT_BYTES {
        return Err(ApiError::new(
            "invalid_input",
            "~/.ssh/config is larger than 5 MiB",
        ));
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

#[tauri::command(async)]
pub fn import_preview(
    state: State<'_, AppState>,
    filename: Option<String>,
    content: String,
    format: Option<ImportFormat>,
) -> ApiResult<ImportPreview> {
    state.require_unlocked()?;
    let batch = parse_import(filename.as_deref(), &content, format)
        .map_err(|e| ApiError::new("invalid_input", e))?;
    Ok(ImportPreview {
        default_group_name: batch.format.default_group_name().to_string(),
        format: batch.format,
        hosts: batch.hosts,
        skipped: batch.skipped,
        password_count: batch.password_count,
        encrypted_password_count: batch.encrypted_password_count,
    })
}

#[tauri::command(async)]
pub fn import_commit(
    state: State<'_, AppState>,
    filename: Option<String>,
    content: String,
    format: Option<ImportFormat>,
    target: ImportTarget,
    import_passwords: bool,
) -> ApiResult<ImportResult> {
    let batch = parse_import(filename.as_deref(), &content, format)
        .map_err(|e| ApiError::new("invalid_input", e))?;
    if batch.hosts.is_empty() {
        return Err(ApiError::new(
            "invalid_input",
            "No supported hosts found to import",
        ));
    }

    state.with_vault(|vault| {
        let mut created_groups = 0usize;
        let mut imported_hosts = 0usize;
        let mut imported_passwords = 0usize;
        let mut skipped = batch.skipped;

        let root_parent: Option<NodeId> = match target {
            ImportTarget::Root => None,
            ImportTarget::ExistingGroup { id } => {
                let existing = vault.load_nodes()?;
                let valid = existing
                    .iter()
                    .any(|n| n.id == id && matches!(n.kind, NodeKind::Group));
                if !valid {
                    return Err(ApiError::new(
                        "not_found",
                        "Selected target group does not exist",
                    ));
                }
                Some(id)
            }
            ImportTarget::NewGroup { name } => {
                let name = name.trim();
                let name = if name.is_empty() {
                    batch.format.default_group_name()
                } else {
                    name
                };
                let group = Node {
                    id: NodeId::new(),
                    parent: None,
                    name: name.to_string(),
                    tags: Vec::new(),
                    kind: NodeKind::Group,
                };
                let saved = nodes::save(vault, group, None)?;
                created_groups += 1;
                Some(saved.id)
            }
        };

        // Cache created subgroups by (parent_id, lowercase_name).
        let mut group_cache: HashMap<(Option<NodeId>, String), NodeId> = HashMap::new();
        // Pre-assign IDs for SSH hosts so `ProxyJump` references within the batch can nest cleanly.
        let mut ssh_ids_by_alias: HashMap<String, NodeId> = HashMap::new();
        let host_ids: Vec<NodeId> = batch
            .hosts
            .iter()
            .map(|h| {
                let id = NodeId::new();
                if h.protocol == ImportProtocol::Ssh {
                    ssh_ids_by_alias
                        .entry(h.name.to_ascii_lowercase())
                        .or_insert(id);
                }
                id
            })
            .collect();

        // Save jump-host targets first (hosts without a jump_host in this batch), then dependents.
        let mut order: Vec<usize> = (0..batch.hosts.len()).collect();
        order.sort_by_key(|&i| {
            let has_local_jump = batch.hosts[i]
                .jump_host
                .as_ref()
                .is_some_and(|j| ssh_ids_by_alias.contains_key(&j.to_ascii_lowercase()));
            usize::from(has_local_jump)
        });

        let mut saved_ssh: HashMap<NodeId, bool> = HashMap::new();

        for idx in order {
            let h = &batch.hosts[idx];
            let id = host_ids[idx];

            let mut parent = root_parent;
            if let Some(jump) = &h.jump_host
                && h.protocol == ImportProtocol::Ssh
                && let Some(&jump_id) = ssh_ids_by_alias.get(&jump.to_ascii_lowercase())
                && jump_id != id
                && saved_ssh.contains_key(&jump_id)
            {
                parent = Some(jump_id);
            } else {
                for segment in &h.groups {
                    let key = (parent, segment.to_ascii_lowercase());
                    if let Some(&gid) = group_cache.get(&key) {
                        parent = Some(gid);
                    } else {
                        let group = Node {
                            id: NodeId::new(),
                            parent,
                            name: segment.clone(),
                            tags: Vec::new(),
                            kind: NodeKind::Group,
                        };
                        match nodes::save(vault, group, None) {
                            Ok(saved) => {
                                created_groups += 1;
                                group_cache.insert(key, saved.id);
                                parent = Some(saved.id);
                            }
                            Err(e) => {
                                skipped.push(format!(
                                    "Could not create group '{segment}': {}",
                                    e.message
                                ));
                                break;
                            }
                        }
                    }
                }
            }

            let pw = if import_passwords {
                h.password
                    .as_ref()
                    .filter(|p| !p.is_empty())
                    .map(|p| SecretString::from(p.clone()))
            } else {
                None
            };

            let kind = match h.protocol {
                ImportProtocol::Ssh => {
                    let auth = if pw.is_some() {
                        AuthMethod::Password {
                            secret: SecretRef::new(),
                        }
                    } else {
                        AuthMethod::Agent
                    };
                    NodeKind::Ssh(SshConfig {
                        host: h.host.clone(),
                        port: h.port,
                        user: h.user.clone(),
                        auth,
                    })
                }
                ImportProtocol::Rdp => NodeKind::Rdp(RdpConfig {
                    host: h.host.clone(),
                    port: h.port,
                    user: h.user.clone(),
                    password: pw.as_ref().map(|_| SecretRef::new()),
                    domain: h.domain.clone(),
                    width: None,
                    height: None,
                }),
            };

            let node = Node {
                id,
                parent,
                name: h.name.clone(),
                tags: h.tags.clone(),
                kind,
            };

            match nodes::save(vault, node, pw.as_ref()) {
                Ok(_) => {
                    imported_hosts += 1;
                    if pw.is_some() {
                        imported_passwords += 1;
                    }
                    if h.protocol == ImportProtocol::Ssh {
                        saved_ssh.insert(id, true);
                    }
                }
                Err(e) => {
                    skipped.push(format!("Skipped '{}': {}", h.name, e.message));
                }
            }
        }

        Ok(ImportResult {
            imported_hosts,
            created_groups,
            imported_passwords,
            skipped,
        })
    })
}
