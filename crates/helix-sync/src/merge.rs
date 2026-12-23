//! The three-way merge of two vault versions: pure decisions, no I/O. It gets the files
//! of the merge base, the local and the remote version (relative path → bytes) and a
//! `Crypt` to open and seal items, and returns what to write plus a report.

use std::collections::{BTreeMap, BTreeSet};

use helix_core::{AuthMethod, Node, NodeKind, SshConfig};
use helix_vault::{ItemKind, VaultPath};
use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};

/// A version of the vault: relative path (`/`-separated) → file bytes.
pub type Tree = BTreeMap<String, Vec<u8>>;

/// Opens and seals vault files; the engine backs it with the unlocked vault.
pub trait Crypt {
    /// `updated_at` and data of `bytes` sealed with the AAD `{kind}:{id}`; `None` when
    /// they cannot be opened or parsed.
    fn open<T: DeserializeOwned>(&self, kind: &str, id: &str, bytes: &[u8]) -> Option<(i64, T)>;
    fn seal<T: Serialize>(&self, kind: &str, id: &str, updated_at: i64, data: &T) -> Vec<u8>;
}

/// One entry of `rdp_certs.enc` (the format of `helix_rdp::cert::CertStore`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertEntry {
    pub sha256: String,
    pub updated_at: i64,
}

pub type Certs = BTreeMap<String, CertEntry>;

/// An item named in the report.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ItemRef {
    pub kind: ItemKind,
    pub id: String,
}

/// What a merge (or fast-forward) did, for the `vault-synced` event.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Synced files (items, trust files, `vault.json`) the sync changed locally.
    pub pulled: usize,
    /// Items that came back: kept against a delete, or restored for a reference.
    pub restored: Vec<ItemRef>,
    /// Conflict copies made.
    pub conflicts: usize,
    /// `vault.json` came from the remote with another wrapped key.
    pub password_changed: bool,
    /// Ids of the items the sync wrote or deleted locally (for open editors).
    pub changed_ids: Vec<String>,
    /// Items that could not be opened on one or both sides (relative paths).
    pub unreadable: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MergeError {
    /// The remote's `vault.json` has no or another `vault_id`.
    #[error("This repository holds a different vault.")]
    ForeignVault,
}

/// The result of `merge`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Merged {
    /// Paths whose content must change locally: `Some` = write, `None` = delete.
    pub changes: BTreeMap<String, Option<Vec<u8>>>,
    /// Conflict copies to write: the item, the losing version's `updated_at` (from the
    /// other device, any value) and its sealed bytes.
    pub copies: Vec<(ItemRef, i64, Vec<u8>)>,
    pub report: Report,
}

/// The `vault_id` in a `vault.json`.
pub fn header_vault_id(bytes: &[u8]) -> Option<String> {
    let header: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    header.get("vault_id")?.as_str().map(str::to_string)
}

/// Whether two `vault.json` versions wrap the data key differently (another password).
pub fn key_wrap_differs(a: &[u8], b: &[u8]) -> bool {
    let wrap = |bytes: &[u8]| {
        let header: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        Some(
            ["salt", "wrapped_key", "kdf"]
                .map(|field| header.get(field).cloned().unwrap_or_default()),
        )
    };
    wrap(a) != wrap(b)
}

/// Whether `path` is a file the sync carries: an item, a trust file, `vault.json` or a
/// folder marker.
/// Anything else a remote holds (a token, conflict copies, temp files, `.gitignore`,
/// unknown names) never changes the local folder.
pub fn is_synced(path: &str) -> bool {
    matches!(
        VaultPath::parse(path),
        VaultPath::Item { .. }
            | VaultPath::Header
            | VaultPath::KnownHosts
            | VaultPath::RdpCerts
            | VaultPath::FolderMarker
    )
}

/// Whether `remote` may be merged into `local`: the same, present `vault_id`.
pub fn same_vault(local: &Tree, remote: &Tree) -> bool {
    let id = |tree: &Tree| {
        tree.get(helix_vault::HEADER_FILE)
            .and_then(|b| header_vault_id(b))
    };
    matches!((id(local), id(remote)), (Some(l), Some(r)) if l == r)
}

/// Merges `remote` into `local` with `base` as the common ancestor (empty when there is
/// none). `now` is the `updated_at` of merged trust files.
pub fn merge<C: Crypt>(
    base: &Tree,
    local: &Tree,
    remote: &Tree,
    crypt: &C,
    now: i64,
) -> Result<Merged, MergeError> {
    if !same_vault(local, remote) {
        return Err(MergeError::ForeignVault);
    }
    let mut result: BTreeMap<String, Vec<u8>> = local.clone();
    let mut merged = Merged::default();
    let mut restored = BTreeSet::new();
    let mut unreadable = BTreeSet::new();

    let paths: BTreeSet<&String> = base
        .keys()
        .chain(local.keys())
        .chain(remote.keys())
        .collect();
    for path in paths {
        let (b, l, r) = (
            base.get(path).map(Vec::as_slice),
            local.get(path).map(Vec::as_slice),
            remote.get(path).map(Vec::as_slice),
        );
        if l == r || r == b || !is_synced(path) {
            // Nothing new from the remote, or a file the sync does not carry: the
            // local state stays.
            continue;
        }
        let kind = VaultPath::parse(path);
        // An older Helix drops markers in its merges; that never removes one here.
        if kind == VaultPath::FolderMarker && r.is_none() {
            continue;
        }
        if l == b {
            // Only the remote changed it. The readable side wins here too: a remote
            // version that does not open never replaces a local one that does (a
            // missing trust file counts as an empty one); the next push repairs the
            // remote.
            if let Some(r) = r
                && !opens(crypt, path, r)
                && match l {
                    Some(l) => opens(crypt, path, l),
                    None => matches!(kind, VaultPath::KnownHosts | VaultPath::RdpCerts),
                }
            {
                unreadable.insert(path.clone());
                continue;
            }
            set(&mut result, path, r);
            if kind == VaultPath::Header {
                merged.report.password_changed = remote_password_changed(l, r);
            }
            continue;
        }
        // Both changed it, differently.
        match kind {
            VaultPath::Item { kind, id } => {
                let item = ItemRef {
                    kind,
                    id: id.clone(),
                };
                match (l, r) {
                    (None, Some(r)) => {
                        set(&mut result, path, Some(r));
                        restored.insert(item);
                    }
                    (Some(_), None) => {
                        restored.insert(item);
                    }
                    (Some(l), Some(r)) => {
                        let open = |bytes| {
                            crypt
                                .open::<IgnoredAny>(kind.aad_kind(), &id, bytes)
                                .map(|(at, _)| at)
                        };
                        match (open(l), open(r)) {
                            (Some(tl), Some(tr)) => {
                                // Last writer wins; on a tie the remote.
                                if tr >= tl {
                                    set(&mut result, path, Some(r));
                                    merged.copies.push((item, tl, l.to_vec()));
                                } else {
                                    merged.copies.push((item, tr, r.to_vec()));
                                }
                                merged.report.conflicts += 1;
                            }
                            (Some(_), None) => {
                                unreadable.insert(path.clone());
                            }
                            (None, _) => {
                                set(&mut result, path, Some(r));
                                unreadable.insert(path.clone());
                            }
                        }
                    }
                    (None, None) => {}
                }
            }
            VaultPath::KnownHosts => {
                let (kind, id) = kind.aad().expect("sealed");
                let open = |bytes: Option<&[u8]>| match bytes {
                    None => Some(String::new()),
                    Some(bytes) => crypt.open::<String>(kind, &id, bytes).map(|(_, t)| t),
                };
                match (open(l), open(r)) {
                    (Some(lt), Some(rt)) => {
                        let bt = open(b).unwrap_or_default();
                        let text = merge_lines(&bt, &lt, &rt);
                        if text != lt {
                            set(&mut result, path, Some(&crypt.seal(kind, &id, now, &text)));
                        }
                    }
                    (Some(_), None) => {
                        unreadable.insert(path.clone());
                    }
                    (None, _) => {
                        set(&mut result, path, r);
                        unreadable.insert(path.clone());
                    }
                }
            }
            VaultPath::RdpCerts => {
                let (kind, id) = kind.aad().expect("sealed");
                let open = |bytes: Option<&[u8]>| match bytes {
                    None => Some(Certs::new()),
                    Some(bytes) => crypt.open::<Certs>(kind, &id, bytes).map(|(_, c)| c),
                };
                match (open(l), open(r)) {
                    (Some(lc), Some(rc)) => {
                        let bc = open(b).unwrap_or_default();
                        let certs = merge_certs(&bc, &lc, &rc);
                        if certs != lc {
                            set(&mut result, path, Some(&crypt.seal(kind, &id, now, &certs)));
                        }
                    }
                    (Some(_), None) => {
                        unreadable.insert(path.clone());
                    }
                    (None, _) => {
                        set(&mut result, path, r);
                        unreadable.insert(path.clone());
                    }
                }
            }
            VaultPath::Header => {
                set(&mut result, path, r);
                merged.report.password_changed = remote_password_changed(l, r);
            }
            VaultPath::SyncToken
            | VaultPath::ConflictCopy { .. }
            | VaultPath::FolderMarker
            | VaultPath::Other => {}
        }
    }

    restore_references(base, &mut result, crypt, &mut restored);

    for path in local.keys().chain(result.keys()).collect::<BTreeSet<_>>() {
        let (before, after) = (local.get(path), result.get(path));
        if before == after {
            continue;
        }
        merged.changes.insert(path.clone(), after.cloned());
        match VaultPath::parse(path) {
            VaultPath::Item { id, .. } => {
                merged.report.pulled += 1;
                merged.report.changed_ids.push(id);
            }
            VaultPath::Header | VaultPath::KnownHosts | VaultPath::RdpCerts => {
                merged.report.pulled += 1;
            }
            _ => {}
        }
    }
    merged.report.restored = restored.into_iter().collect();
    merged.report.unreadable = unreadable.into_iter().collect();
    Ok(merged)
}

/// Whether `bytes`, the content of the synced file at `path`, opens: an item or a trust
/// file that decrypts and parses. Other files have nothing to open.
pub fn opens<C: Crypt>(crypt: &C, path: &str, bytes: &[u8]) -> bool {
    let kind = VaultPath::parse(path);
    let Some((aad_kind, id)) = kind.aad() else {
        return true;
    };
    match kind {
        VaultPath::Item { .. } => crypt.open::<IgnoredAny>(aad_kind, &id, bytes).is_some(),
        VaultPath::KnownHosts => crypt.open::<String>(aad_kind, &id, bytes).is_some(),
        VaultPath::RdpCerts => crypt.open::<Certs>(aad_kind, &id, bytes).is_some(),
        _ => true,
    }
}

fn set(result: &mut BTreeMap<String, Vec<u8>>, path: &str, bytes: Option<&[u8]>) {
    match bytes {
        Some(bytes) => {
            result.insert(path.to_string(), bytes.to_vec());
        }
        None => {
            result.remove(path);
        }
    }
}

fn remote_password_changed(local: Option<&[u8]>, remote: Option<&[u8]>) -> bool {
    match (local, remote) {
        (Some(l), Some(r)) => key_wrap_differs(l, r),
        _ => false,
    }
}

/// Brings back, in their base version, the parents, owned secrets and SSH keys of the
/// resulting nodes that this merge deleted (in the base, not in the result), until the
/// chains are complete. A parent that was already missing in the base stays missing.
fn restore_references<C: Crypt>(
    base: &Tree,
    result: &mut BTreeMap<String, Vec<u8>>,
    crypt: &C,
    restored: &mut BTreeSet<ItemRef>,
) {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    loop {
        let mut wanted: Vec<(ItemKind, String)> = Vec::new();
        for (path, bytes) in result.iter() {
            let VaultPath::Item {
                kind: ItemKind::Node,
                id,
            } = VaultPath::parse(path)
            else {
                continue;
            };
            if !seen.insert(path.clone()) {
                continue;
            }
            let Some((_, node)) = crypt.open::<Node>(ItemKind::Node.aad_kind(), &id, bytes) else {
                continue;
            };
            if let Some(parent) = node.parent {
                wanted.push((ItemKind::Node, parent.to_string()));
            }
            for secret in node.owned_secrets() {
                wanted.push((ItemKind::Secret, secret.to_string()));
            }
            // A shared SSH key is not owned, but a host using it keeps it (as `delete_key`).
            if let NodeKind::Ssh(SshConfig {
                auth: AuthMethod::Key { secret },
                ..
            }) = &node.kind
            {
                wanted.push((ItemKind::Secret, secret.to_string()));
            }
        }
        let mut added = false;
        for (kind, id) in wanted {
            let path = kind.path(&id);
            if result.contains_key(&path) {
                continue;
            }
            if let Some(bytes) = base.get(&path) {
                result.insert(path, bytes.clone());
                restored.insert(ItemRef { kind, id });
                added = true;
            }
        }
        if !added {
            break;
        }
    }
}

/// Three-way set merge per line: (local ∪ remote) minus what either side removed since
/// the base. Local order first, then the lines only the remote has.
pub fn merge_lines(base: &str, local: &str, remote: &str) -> String {
    let base: BTreeSet<&str> = base.lines().collect();
    let local_set: BTreeSet<&str> = local.lines().collect();
    let remote_set: BTreeSet<&str> = remote.lines().collect();
    let removed = |line: &str| {
        base.contains(line) && (!local_set.contains(line) || !remote_set.contains(line))
    };
    let mut seen = BTreeSet::new();
    let mut out = String::new();
    for line in local.lines().chain(remote.lines()) {
        if !removed(line) && seen.insert(line) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Three-way merge per certificate key. One side changed (or added, or forgot): that
/// side. Both changed differently: the newer entry, the remote on a tie; a change wins
/// over a forget.
pub fn merge_certs(base: &Certs, local: &Certs, remote: &Certs) -> Certs {
    let keys: BTreeSet<&String> = base
        .keys()
        .chain(local.keys())
        .chain(remote.keys())
        .collect();
    let mut out = Certs::new();
    for key in keys {
        let (b, l, r) = (base.get(key), local.get(key), remote.get(key));
        let chosen = if l == r || r == b {
            l
        } else if l == b {
            r
        } else {
            match (l, r) {
                (Some(l), Some(r)) => Some(if r.updated_at >= l.updated_at { r } else { l }),
                (l, r) => l.or(r),
            }
        };
        if let Some(entry) = chosen {
            out.insert(key.clone(), entry.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_core::{NodeId, SecretRef, ShellDialect};
    use serde_json::json;

    /// "Seals" as plain JSON with the AAD inside; `GARBAGE` never opens.
    struct Fake;

    const GARBAGE: &[u8] = b"\x00not sealed";

    impl Crypt for Fake {
        fn open<T: DeserializeOwned>(
            &self,
            kind: &str,
            id: &str,
            bytes: &[u8],
        ) -> Option<(i64, T)> {
            let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
            if v["aad"] != format!("{kind}:{id}") {
                return None;
            }
            Some((
                v["updated_at"].as_i64()?,
                serde_json::from_value(v["data"].clone()).ok()?,
            ))
        }

        fn seal<T: Serialize>(&self, kind: &str, id: &str, updated_at: i64, data: &T) -> Vec<u8> {
            serde_json::to_vec(
                &json!({"aad": format!("{kind}:{id}"), "updated_at": updated_at, "data": data}),
            )
            .unwrap()
        }
    }

    const NOW: i64 = 1_000;

    fn header(salt: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({"version": 1, "vault_id": "V", "kdf": {"m_kib": 8, "t": 1, "p": 1}, "salt": salt, "wrapped_key": format!("w-{salt}")})).unwrap()
    }

    fn tree<S: AsRef<str>>(files: &[(S, Vec<u8>)]) -> Tree {
        let mut t: Tree = files
            .iter()
            .map(|(p, b)| (p.as_ref().to_string(), b.clone()))
            .collect();
        t.entry("vault.json".into()).or_insert_with(|| header("s1"));
        t
    }

    fn snippet(id: &str, at: i64, body: &str) -> Vec<u8> {
        Fake.seal(
            "snippet",
            id,
            at,
            &json!({"id": id, "name": body, "body": body, "dialect": "sh"}),
        )
    }

    fn node(id: NodeId, parent: Option<NodeId>, at: i64, kind: NodeKind) -> Vec<u8> {
        let node = Node {
            id,
            parent,
            name: format!("n{at}"),
            tags: vec![],
            kind,
        };
        Fake.seal("node", &id.to_string(), at, &node)
    }

    fn shell() -> NodeKind {
        NodeKind::LocalShell {
            dialect: ShellDialect::Sh,
        }
    }

    fn npath(id: NodeId) -> String {
        ItemKind::Node.path(&id.to_string())
    }

    const ID: &str = "11111111-1111-1111-1111-111111111111";

    fn sp() -> String {
        ItemKind::Snippet.path(ID)
    }

    /// One row of the item table: base, local, remote → result, copies, restored.
    struct Row {
        name: &'static str,
        base: Option<Vec<u8>>,
        local: Option<Vec<u8>>,
        remote: Option<Vec<u8>>,
        result: Option<Vec<u8>>,
        copies: Vec<String>,
        restored: bool,
        unreadable: bool,
    }

    #[test]
    fn item_rules() {
        let v = |at: i64, body: &str| Some(snippet(ID, at, body));
        let conflict = |at: i64| vec![ItemKind::Snippet.conflict_path(ID, at)];
        let rows = vec![
            Row {
                name: "only local changed",
                base: v(1, "a"),
                local: v(2, "b"),
                remote: v(1, "a"),
                result: v(2, "b"),
                copies: vec![],
                restored: false,
                unreadable: false,
            },
            Row {
                name: "only remote changed",
                base: v(1, "a"),
                local: v(1, "a"),
                remote: v(3, "c"),
                result: v(3, "c"),
                copies: vec![],
                restored: false,
                unreadable: false,
            },
            Row {
                name: "only remote added",
                base: None,
                local: None,
                remote: v(3, "c"),
                result: v(3, "c"),
                copies: vec![],
                restored: false,
                unreadable: false,
            },
            Row {
                name: "only local added",
                base: None,
                local: v(3, "c"),
                remote: None,
                result: v(3, "c"),
                copies: vec![],
                restored: false,
                unreadable: false,
            },
            Row {
                name: "only remote deleted",
                base: v(1, "a"),
                local: v(1, "a"),
                remote: None,
                result: None,
                copies: vec![],
                restored: false,
                unreadable: false,
            },
            Row {
                name: "only local deleted",
                base: v(1, "a"),
                local: None,
                remote: v(1, "a"),
                result: None,
                copies: vec![],
                restored: false,
                unreadable: false,
            },
            Row {
                name: "both changed alike",
                base: v(1, "a"),
                local: v(2, "b"),
                remote: v(2, "b"),
                result: v(2, "b"),
                copies: vec![],
                restored: false,
                unreadable: false,
            },
            Row {
                name: "both changed, remote newer",
                base: v(1, "a"),
                local: v(2, "b"),
                remote: v(3, "c"),
                result: v(3, "c"),
                copies: conflict(2),
                restored: false,
                unreadable: false,
            },
            Row {
                name: "both changed, local newer",
                base: v(1, "a"),
                local: v(4, "b"),
                remote: v(3, "c"),
                result: v(4, "b"),
                copies: conflict(3),
                restored: false,
                unreadable: false,
            },
            Row {
                name: "both changed, same time: remote",
                base: v(1, "a"),
                local: v(3, "b"),
                remote: v(3, "c"),
                result: v(3, "c"),
                copies: conflict(3),
                restored: false,
                unreadable: false,
            },
            Row {
                name: "both added",
                base: None,
                local: v(5, "b"),
                remote: v(4, "c"),
                result: v(5, "b"),
                copies: conflict(4),
                restored: false,
                unreadable: false,
            },
            Row {
                name: "local deleted, remote changed",
                base: v(1, "a"),
                local: None,
                remote: v(3, "c"),
                result: v(3, "c"),
                copies: vec![],
                restored: true,
                unreadable: false,
            },
            Row {
                name: "remote deleted, local changed",
                base: v(1, "a"),
                local: v(2, "b"),
                remote: None,
                result: v(2, "b"),
                copies: vec![],
                restored: true,
                unreadable: false,
            },
            Row {
                name: "both deleted",
                base: v(1, "a"),
                local: None,
                remote: None,
                result: None,
                copies: vec![],
                restored: false,
                unreadable: false,
            },
            Row {
                name: "local unreadable",
                base: v(1, "a"),
                local: Some(GARBAGE.to_vec()),
                remote: v(3, "c"),
                result: v(3, "c"),
                copies: vec![],
                restored: false,
                unreadable: true,
            },
            Row {
                name: "remote unreadable",
                base: v(1, "a"),
                local: v(2, "b"),
                remote: Some(GARBAGE.to_vec()),
                result: v(2, "b"),
                copies: vec![],
                restored: false,
                unreadable: true,
            },
            Row {
                name: "only remote changed, unreadable: local stays",
                base: v(1, "a"),
                local: v(1, "a"),
                remote: Some(GARBAGE.to_vec()),
                result: v(1, "a"),
                copies: vec![],
                restored: false,
                unreadable: true,
            },
            Row {
                name: "only remote changed, both unreadable: remote",
                base: Some(b"\x00x".to_vec()),
                local: Some(b"\x00x".to_vec()),
                remote: Some(GARBAGE.to_vec()),
                result: Some(GARBAGE.to_vec()),
                copies: vec![],
                restored: false,
                unreadable: false,
            },
            Row {
                name: "only remote changed an unreadable local: remote",
                base: Some(GARBAGE.to_vec()),
                local: Some(GARBAGE.to_vec()),
                remote: v(3, "c"),
                result: v(3, "c"),
                copies: vec![],
                restored: false,
                unreadable: false,
            },
            Row {
                name: "both unreadable: remote",
                base: v(1, "a"),
                local: Some(b"\x00x".to_vec()),
                remote: Some(GARBAGE.to_vec()),
                result: Some(GARBAGE.to_vec()),
                copies: vec![],
                restored: false,
                unreadable: true,
            },
        ];
        for row in rows {
            let path = sp();
            let mk = |b: &Option<Vec<u8>>| {
                let mut t = tree::<&str>(&[]);
                if let Some(b) = b {
                    t.insert(path.clone(), b.clone());
                }
                t
            };
            let (base, local, remote) = (mk(&row.base), mk(&row.local), mk(&row.remote));
            let merged = merge(&base, &local, &remote, &Fake, NOW).unwrap();
            let mut result = local.clone();
            for (p, change) in &merged.changes {
                match change {
                    Some(b) => result.insert(p.clone(), b.clone()),
                    None => result.remove(p),
                };
            }
            assert_eq!(
                result.get(&path),
                row.result.as_ref(),
                "{}: result",
                row.name
            );
            let copies: Vec<String> = merged
                .copies
                .iter()
                .map(|(item, at, _)| item.kind.conflict_path(&item.id, *at))
                .collect();
            assert_eq!(copies, row.copies, "{}: copies", row.name);
            assert_eq!(merged.report.conflicts, row.copies.len(), "{}", row.name);
            if let Some((_, _, bytes)) = merged.copies.first() {
                // The copy is the loser's bytes, unchanged (its AAD stays the item's).
                let loser = if row.result == row.local {
                    &row.remote
                } else {
                    &row.local
                };
                assert_eq!(Some(bytes), loser.as_ref(), "{}: copy bytes", row.name);
            }
            let restored = merged.report.restored
                == vec![ItemRef {
                    kind: ItemKind::Snippet,
                    id: ID.into(),
                }];
            assert_eq!(restored, row.restored, "{}: restored", row.name);
            assert_eq!(
                !merged.report.unreadable.is_empty(),
                row.unreadable,
                "{}: unreadable",
                row.name
            );
            let changed = row.local.as_ref() != row.result.as_ref();
            assert_eq!(
                merged.report.changed_ids,
                if changed {
                    vec![ID.to_string()]
                } else {
                    vec![]
                },
                "{}: changed_ids",
                row.name
            );
            assert_eq!(
                merged.report.pulled,
                usize::from(changed),
                "{}: pulled",
                row.name
            );
        }
    }

    #[test]
    fn a_deleted_parent_chain_of_three_comes_back() {
        let (a, b, c, d) = (NodeId::new(), NodeId::new(), NodeId::new(), NodeId::new());
        let base = tree(&[
            (&npath(a), node(a, None, 1, shell())),
            (&npath(b), node(b, Some(a), 1, shell())),
            (&npath(c), node(c, Some(b), 1, shell())),
        ]);
        // The remote deleted the whole chain; locally a child was added under c.
        let mut local = base.clone();
        local.insert(npath(d), node(d, Some(c), 2, shell()));
        let remote = tree::<&str>(&[]);
        let merged = merge(&base, &local, &remote, &Fake, NOW).unwrap();
        assert!(merged.changes.is_empty(), "{:?}", merged.changes.keys());
        let mut want: Vec<ItemRef> = [a, b, c]
            .iter()
            .map(|id| ItemRef {
                kind: ItemKind::Node,
                id: id.to_string(),
            })
            .collect();
        want.sort();
        assert_eq!(merged.report.restored, want);
    }

    #[test]
    fn a_remotely_added_child_restores_a_locally_deleted_parent() {
        let (a, b) = (NodeId::new(), NodeId::new());
        let base = tree(&[(&npath(a), node(a, None, 1, shell()))]);
        let local = tree::<&str>(&[]);
        let remote = tree(&[
            (&npath(a), node(a, None, 1, shell())),
            (&npath(b), node(b, Some(a), 2, shell())),
        ]);
        let merged = merge(&base, &local, &remote, &Fake, NOW).unwrap();
        assert_eq!(
            merged.changes.get(&npath(a)),
            Some(&Some(node(a, None, 1, shell())))
        );
        assert!(merged.changes.contains_key(&npath(b)));
        assert_eq!(
            merged.report.restored,
            vec![ItemRef {
                kind: ItemKind::Node,
                id: a.to_string()
            }]
        );
        assert_eq!(merged.report.pulled, 2);
    }

    #[test]
    fn an_edited_host_brings_back_its_deleted_password() {
        let (n, s) = (NodeId::new(), SecretRef::new());
        let ssh = |at| {
            node(
                n,
                None,
                at,
                NodeKind::Ssh(SshConfig {
                    host: "nas".into(),
                    port: 22,
                    user: "me".into(),
                    auth: AuthMethod::Password { secret: s },
                }),
            )
        };
        let spath = ItemKind::Secret.path(&s.to_string());
        let secret = Fake.seal(
            "secret",
            &s.to_string(),
            1,
            &json!({"meta": {}, "value": "pw"}),
        );
        let base = tree(&[(&npath(n), ssh(1)), (&spath, secret.clone())]);
        // The remote deleted the host (and so its password); locally it was edited.
        let local = tree(&[(&npath(n), ssh(5)), (&spath, secret.clone())]);
        let remote = tree::<&str>(&[]);
        let merged = merge(&base, &local, &remote, &Fake, NOW).unwrap();
        assert!(merged.changes.is_empty());
        assert_eq!(
            merged.report.restored.len(),
            2,
            "{:?}",
            merged.report.restored
        );
        // The other way round the secret comes back from the base too.
        let local = tree::<&str>(&[]);
        let remote = tree(&[(&npath(n), ssh(5))]);
        let base = tree(&[(&npath(n), ssh(1)), (&spath, secret.clone())]);
        let merged = merge(&base, &local, &remote, &Fake, NOW).unwrap();
        assert_eq!(merged.changes.get(&spath), Some(&Some(secret)));
    }

    #[test]
    fn a_host_brings_back_its_deleted_ssh_key() {
        let (n, k) = (NodeId::new(), SecretRef::new());
        let ssh = |at| {
            node(
                n,
                None,
                at,
                NodeKind::Ssh(SshConfig {
                    host: "nas".into(),
                    port: 22,
                    user: "me".into(),
                    auth: AuthMethod::Key { secret: k },
                }),
            )
        };
        let kpath = ItemKind::Secret.path(&k.to_string());
        let key = Fake.seal(
            "secret",
            &k.to_string(),
            1,
            &json!({"meta": {}, "value": "pem"}),
        );
        // The remote deleted the host and then its key; locally the host was edited.
        let base = tree(&[(&npath(n), ssh(1)), (&kpath, key.clone())]);
        let local = tree(&[(&npath(n), ssh(5)), (&kpath, key.clone())]);
        let merged = merge(&base, &local, &tree::<&str>(&[]), &Fake, NOW).unwrap();
        assert!(merged.changes.is_empty(), "{:?}", merged.changes.keys());
        assert!(merged.report.restored.contains(&ItemRef {
            kind: ItemKind::Secret,
            id: k.to_string()
        }));
        // The other way round: the key deleted here, a host using it edited remotely.
        let local = tree::<&str>(&[]);
        let remote = tree(&[(&npath(n), ssh(5))]);
        let merged = merge(&base, &local, &remote, &Fake, NOW).unwrap();
        assert_eq!(merged.changes.get(&kpath), Some(&Some(key)));
    }

    #[test]
    fn a_parent_missing_before_the_base_stays_missing() {
        let (gone, child) = (NodeId::new(), NodeId::new());
        let base = tree::<&str>(&[]);
        let local = tree(&[(&npath(child), node(child, Some(gone), 1, shell()))]);
        let merged = merge(&base, &local, &tree::<&str>(&[]), &Fake, NOW).unwrap();
        assert!(merged.changes.is_empty());
        assert!(merged.report.restored.is_empty());
    }

    fn kh(text: &str, at: i64) -> Vec<u8> {
        Fake.seal("trust", "known_hosts", at, &text)
    }

    fn kh_text(bytes: &[u8]) -> String {
        Fake.open::<String>("trust", "known_hosts", bytes)
            .unwrap()
            .1
    }

    #[test]
    fn known_hosts_merge_per_line_and_respect_a_forget() {
        let p = "known_hosts.enc";
        let base = tree(&[(p, kh("h1 ssh-ed25519 K1\nh2 ssh-ed25519 K2\n", 1))]);
        // Local forgot h1; the remote added h3 (and a second key type for h2).
        let local = tree(&[(p, kh("h2 ssh-ed25519 K2\n", 2))]);
        let remote = tree(&[(
            p,
            kh(
                "h1 ssh-ed25519 K1\nh2 ssh-ed25519 K2\nh3 ssh-ed25519 K3\nh2 ecdsa-sha2-nistp256 E2\n",
                3,
            ),
        )]);
        let merged = merge(&base, &local, &remote, &Fake, NOW).unwrap();
        let bytes = merged.changes[p].clone().unwrap();
        assert_eq!(
            kh_text(&bytes),
            "h2 ssh-ed25519 K2\nh3 ssh-ed25519 K3\nh2 ecdsa-sha2-nistp256 E2\n"
        );
        assert_eq!(
            Fake.open::<String>("trust", "known_hosts", &bytes)
                .unwrap()
                .0,
            NOW
        );
        assert_eq!(merged.report.pulled, 1);
        assert!(merged.report.changed_ids.is_empty());
        // Only one side changed: its bytes as they are.
        let merged = merge(&base, &base, &remote, &Fake, NOW).unwrap();
        assert_eq!(merged.changes[p], Some(remote[p].clone()));
        // The merge adds nothing to the local version: no write.
        let local = tree(&[(
            p,
            kh(
                "h1 ssh-ed25519 K1\nh2 ssh-ed25519 K2\nh4 ssh-ed25519 K4\n",
                2,
            ),
        )]);
        let remote = tree(&[(p, kh("h2 ssh-ed25519 K2\nh1 ssh-ed25519 K1\n", 3))]);
        assert!(
            merge(&base, &local, &remote, &Fake, NOW)
                .unwrap()
                .changes
                .is_empty()
        );
    }

    #[test]
    fn an_unreadable_trust_file_from_the_remote_never_replaces_a_readable_one() {
        let rdp = |at| Fake.seal("trust", "rdp_certs", at, &certs(&[("a:1", cert("aa", 1))]));
        for (p, readable) in [
            ("known_hosts.enc", kh("h1 ssh-ed25519 K1\n", 1)),
            ("rdp_certs.enc", rdp(1)),
        ] {
            let base = tree(&[(p, readable.clone())]);
            // Only the remote changed it, to something that does not open.
            let remote = tree(&[(p, GARBAGE.to_vec())]);
            let merged = merge(&base, &base, &remote, &Fake, NOW).unwrap();
            assert!(merged.changes.is_empty(), "{p}");
            assert_eq!(merged.report.unreadable, [p], "{p}");
            assert_eq!(merged.report.pulled, 0, "{p}");
            // Added on the remote only: no local file counts as an empty, readable one.
            let empty = tree::<&str>(&[]);
            let merged = merge(&empty, &empty, &remote, &Fake, NOW).unwrap();
            assert!(merged.changes.is_empty(), "{p}");
            assert_eq!(merged.report.unreadable, [p], "{p}");
            // Both changed it, the remote to something that does not open: local.
            let local = tree(&[(p, kh("h2 ssh-ed25519 K2\n", 2))]);
            let local = if p == "rdp_certs.enc" {
                tree(&[(p, rdp(2))])
            } else {
                local
            };
            let merged = merge(&base, &local, &remote, &Fake, NOW).unwrap();
            assert!(merged.changes.is_empty(), "{p}");
            assert_eq!(merged.report.unreadable, [p], "{p}");
            // A readable remote version still comes in.
            let newer = if p == "rdp_certs.enc" {
                rdp(3)
            } else {
                kh("h3 ssh-ed25519 K3\n", 3)
            };
            let merged = merge(&base, &base, &tree(&[(p, newer.clone())]), &Fake, NOW).unwrap();
            assert_eq!(merged.changes[p], Some(newer), "{p}");
            assert!(merged.report.unreadable.is_empty(), "{p}");
        }
    }

    fn cert(sha: &str, at: i64) -> CertEntry {
        CertEntry {
            sha256: sha.into(),
            updated_at: at,
        }
    }

    fn certs(entries: &[(&str, CertEntry)]) -> Certs {
        entries
            .iter()
            .map(|(k, e)| (k.to_string(), e.clone()))
            .collect()
    }

    #[test]
    fn rdp_certs_merge_per_key() {
        let base = certs(&[
            ("a:1", cert("aa", 1)),
            ("b:1", cert("bb", 1)),
            ("c:1", cert("cc", 1)),
        ]);
        // a: both replaced (remote newer); b: local forgot, remote replaced; c: local
        // replaced, remote untouched; d: added remotely; e: added locally.
        let local = certs(&[
            ("a:1", cert("a2", 5)),
            ("c:1", cert("c2", 2)),
            ("e:1", cert("ee", 2)),
        ]);
        let remote = certs(&[
            ("a:1", cert("a3", 6)),
            ("b:1", cert("b3", 3)),
            ("c:1", cert("cc", 1)),
            ("d:1", cert("dd", 3)),
        ]);
        assert_eq!(
            merge_certs(&base, &local, &remote),
            certs(&[
                ("a:1", cert("a3", 6)),
                ("b:1", cert("b3", 3)),
                ("c:1", cert("c2", 2)),
                ("d:1", cert("dd", 3)),
                ("e:1", cert("ee", 2))
            ])
        );
        // Both changed at the same time: the remote; local newer: local.
        let tie = merge_certs(
            &base,
            &certs(&[("a:1", cert("l", 4))]),
            &certs(&[("a:1", cert("r", 4))]),
        );
        assert_eq!(tie["a:1"].sha256, "r");
        let newer = merge_certs(
            &base,
            &certs(&[("a:1", cert("l", 9))]),
            &certs(&[("a:1", cert("r", 4))]),
        );
        assert_eq!(newer["a:1"].sha256, "l");
        // A forget on one side and nothing on the other: forgotten.
        let forgot = merge_certs(&base, &certs(&[]), &base);
        assert!(forgot.is_empty());

        // Through `merge`, sealed.
        let seal = |c: &Certs, at| Fake.seal("trust", "rdp_certs", at, c);
        let p = "rdp_certs.enc";
        let merged = merge(
            &tree(&[(p, seal(&base, 1))]),
            &tree(&[(p, seal(&local, 2))]),
            &tree(&[(p, seal(&remote, 3))]),
            &Fake,
            NOW,
        )
        .unwrap();
        let (at, out) = Fake
            .open::<Certs>("trust", "rdp_certs", merged.changes[p].as_ref().unwrap())
            .unwrap();
        assert_eq!(at, NOW);
        assert_eq!(out.len(), 5);
    }

    #[test]
    fn vault_json_rules() {
        let h = "vault.json";
        let (s1, s2, s3) = (header("s1"), header("s2"), header("s3"));
        let mk = |b: &Vec<u8>| tree(&[(h, b.clone())]);
        // Only local: local, no banner.
        let m = merge(&mk(&s1), &mk(&s2), &mk(&s1), &Fake, NOW).unwrap();
        assert!(m.changes.is_empty());
        assert!(!m.report.password_changed);
        // Only remote: remote with the banner.
        let m = merge(&mk(&s1), &mk(&s1), &mk(&s2), &Fake, NOW).unwrap();
        assert_eq!(m.changes[h], Some(s2.clone()));
        assert!(m.report.password_changed);
        assert_eq!(m.report.pulled, 1);
        // Both: remote with the banner.
        let m = merge(&mk(&s1), &mk(&s3), &mk(&s2), &Fake, NOW).unwrap();
        assert_eq!(m.changes[h], Some(s2.clone()));
        assert!(m.report.password_changed);
        // Another vault_id: no merge.
        let mut other: serde_json::Value = serde_json::from_slice(&s2).unwrap();
        other["vault_id"] = json!("W");
        let other = serde_json::to_vec(&other).unwrap();
        assert_eq!(
            merge(&mk(&s1), &mk(&s1), &mk(&other), &Fake, NOW),
            Err(MergeError::ForeignVault)
        );
        // No vault.json at all on the remote: not this vault either.
        let mut empty = tree::<&str>(&[]);
        empty.remove(h);
        assert_eq!(
            merge(&mk(&s1), &mk(&s1), &empty, &Fake, NOW),
            Err(MergeError::ForeignVault)
        );
        // Same wrapped key, other formatting: no banner.
        let reformatted =
            serde_json::to_vec_pretty(&serde_json::from_slice::<serde_json::Value>(&s1).unwrap())
                .unwrap();
        let m = merge(&mk(&s1), &mk(&s1), &mk(&reformatted), &Fake, NOW).unwrap();
        assert!(!m.report.password_changed);
    }

    #[test]
    fn a_folder_marker_travels_but_is_never_removed() {
        let marker = "nodes/.helix-folder";
        let none = tree(&[("vault.json", header("s"))]);
        let with = tree(&[("vault.json", header("s")), (marker, Vec::new())]);
        let changes = |base, local, remote| merge(base, local, remote, &Fake, NOW).unwrap().changes;
        assert_eq!(
            changes(&none, &none, &with),
            BTreeMap::from([(marker.to_string(), Some(Vec::new()))])
        );
        // Both migrated at the same time.
        assert!(changes(&none, &with, &with).is_empty());
        // An older Helix drops it in its merges.
        assert!(changes(&with, &with, &none).is_empty());
        assert!(is_synced(marker));
    }

    #[test]
    fn files_the_sync_does_not_carry_keep_the_local_state() {
        let g = ".gitattributes";
        let base = tree(&[(g, b"a".to_vec())]);
        // Both changed, or only the remote: the local version stays.
        for local in [b"l".to_vec(), b"a".to_vec()] {
            let m = merge(
                &base,
                &tree(&[(g, local)]),
                &tree(&[(g, b"r".to_vec())]),
                &Fake,
                NOW,
            )
            .unwrap();
            assert!(m.changes.is_empty());
        }
        // A token, a conflict copy, a temp file or an unknown name from the remote is
        // not followed, and a local one is not deleted.
        let id = "11111111-1111-1111-1111-111111111111";
        for path in [
            "sync_token.enc".to_string(),
            format!("nodes/{id}.conflict-5.json.enc"),
            "vault.json.tmp".to_string(),
            "nodes/bad.name.json.enc".to_string(),
            "notes.txt".to_string(),
            ".gitignore".to_string(),
        ] {
            let m = merge(
                &tree::<&str>(&[]),
                &tree::<&str>(&[]),
                &tree(&[(path.as_str(), b"x".to_vec())]),
                &Fake,
                NOW,
            )
            .unwrap();
            assert!(m.changes.is_empty(), "{path}");
            let local = tree(&[(path.as_str(), b"mine".to_vec())]);
            let m = merge(&local, &local, &tree::<&str>(&[]), &Fake, NOW).unwrap();
            assert!(m.changes.is_empty(), "{path}");
            assert!(!is_synced(&path), "{path}");
        }
        for path in [
            "vault.json".to_string(),
            format!("secrets/{id}.json.enc"),
            "known_hosts.enc".to_string(),
            "rdp_certs.enc".to_string(),
        ] {
            assert!(is_synced(&path), "{path}");
        }
    }

    #[test]
    fn line_merge_keeps_order_and_drops_duplicates() {
        assert_eq!(merge_lines("", "a\nb\n", "b\nc\n"), "a\nb\nc\n");
        assert_eq!(merge_lines("a\nb\n", "a\n", "a\nb\n"), "a\n");
        assert_eq!(merge_lines("a\n", "", ""), "");
        assert_eq!(merge_lines("", "", ""), "");
    }
}
