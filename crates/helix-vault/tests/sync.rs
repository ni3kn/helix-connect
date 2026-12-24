//! What sync needs from the vault: the vault id, the sealed trust files (and their
//! migration from plain text), the sync token, the change hook, sealing raw bytes and
//! conflict copies.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use helix_core::{Node, NodeId, NodeKind, SecretRef, ShellDialect};
use helix_vault::{
    ExposeSecret, ItemKind, KdfParams, SecretKind, SecretMeta, SecretString, Vault, VaultPath,
};

const KDF: KdfParams = KdfParams::INSECURE_FAST;

fn pw(s: &str) -> SecretString {
    SecretString::from(s.to_string())
}

fn shell(name: &str) -> Node {
    Node {
        id: NodeId::new(),
        parent: None,
        name: name.into(),
        tags: vec![],
        kind: NodeKind::LocalShell {
            dialect: ShellDialect::Sh,
        },
    }
}

fn header(dir: &std::path::Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(dir.join("vault.json")).unwrap()).unwrap()
}

#[test]
fn new_vaults_get_a_vault_id_that_survives_a_password_change() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let id = vault.vault_id().unwrap().expect("a new vault has an id");
    assert_eq!(id.len(), 36, "{id}");
    assert_eq!(header(dir.path())["vault_id"], id.as_str());
    vault.change_password(&pw("b"), KDF).unwrap();
    let vault = Vault::unlock(dir.path(), &pw("b")).unwrap();
    assert_eq!(vault.vault_id().unwrap(), Some(id));
}

#[test]
fn an_old_vault_gets_its_id_once() {
    let dir = tempfile::tempdir().unwrap();
    Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let mut old = header(dir.path());
    let obj = old.as_object_mut().unwrap();
    obj.remove("vault_id");
    obj.remove("epoch");
    obj.remove("mac");
    std::fs::write(
        dir.path().join("vault.json"),
        serde_json::to_vec_pretty(&old).unwrap(),
    )
    .unwrap();

    let vault = Vault::unlock(dir.path(), &pw("a")).unwrap();
    assert_eq!(vault.vault_id().unwrap(), None);
    let id = vault.ensure_vault_id().unwrap();
    assert_eq!(vault.ensure_vault_id().unwrap(), id);
    assert_eq!(vault.vault_id().unwrap(), Some(id));
    // Only the id was added: the password still opens it.
    Vault::unlock(dir.path(), &pw("a")).unwrap();
}

#[test]
fn trust_items_are_sealed_under_their_own_names() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    assert_eq!(vault.known_hosts().unwrap(), "");
    assert_eq!(vault.rdp_certs().unwrap(), "{}");

    vault
        .save_known_hosts("nas.local ssh-ed25519 AAAAC3Nza\n")
        .unwrap();
    let certs = r#"{"win11:3389":{"sha256":"ab","updated_at":5}}"#;
    vault.save_rdp_certs(certs).unwrap();
    assert_eq!(
        vault.known_hosts().unwrap(),
        "nas.local ssh-ed25519 AAAAC3Nza\n"
    );
    let read: serde_json::Value = serde_json::from_str(&vault.rdp_certs().unwrap()).unwrap();
    assert_eq!(read["win11:3389"]["sha256"], "ab");

    let sealed = std::fs::read(dir.path().join("known_hosts.enc")).unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains("nas.local"));
    assert!(!dir.path().join("known_hosts").exists());
    // Swapping the two files is detected: each has its own AAD.
    std::fs::copy(
        dir.path().join("known_hosts.enc"),
        dir.path().join("rdp_certs.enc"),
    )
    .unwrap();
    assert!(vault.rdp_certs().is_err());
    // Certificates must be a JSON object.
    assert!(vault.save_rdp_certs("[1, 2]").is_err());
}

#[test]
fn plain_trust_files_become_items_at_unlock() {
    let dir = tempfile::tempdir().unwrap();
    Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    std::fs::write(
        dir.path().join("known_hosts"),
        "nas ssh-ed25519 AAAA\n# kept\n",
    )
    .unwrap();
    let sha = "ab".repeat(32);
    std::fs::write(
        dir.path().join("rdp_certs"),
        format!(
            "win11:3389 {sha}\n10.0.0.5:3390 via nas:22 {}\njunk\n",
            "CD".repeat(32)
        ),
    )
    .unwrap();

    let vault = Vault::unlock(dir.path(), &pw("a")).unwrap();
    assert!(!dir.path().join("known_hosts").exists());
    assert!(!dir.path().join("rdp_certs").exists());
    assert_eq!(
        vault.known_hosts().unwrap(),
        "nas ssh-ed25519 AAAA\n# kept\n"
    );
    let certs: serde_json::Value = serde_json::from_str(&vault.rdp_certs().unwrap()).unwrap();
    let certs = certs.as_object().unwrap();
    assert_eq!(certs.len(), 2);
    assert_eq!(certs["win11:3389"]["sha256"], sha.as_str());
    assert_eq!(certs["10.0.0.5:3390 via nas:22"]["sha256"], "cd".repeat(32));
    assert!(certs["win11:3389"]["updated_at"].as_i64().unwrap() > 0);
}

#[test]
fn plain_trust_files_that_are_not_utf8_still_unlock() {
    let dir = tempfile::tempdir().unwrap();
    Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    std::fs::write(
        dir.path().join("known_hosts"),
        b"nas ssh-ed25519 AAAA\n\xff\n",
    )
    .unwrap();
    let sha = "ab".repeat(32);
    std::fs::write(
        dir.path().join("rdp_certs"),
        [format!("win11:3389 {sha}\n").as_bytes(), b"\xfe junk\n"].concat(),
    )
    .unwrap();

    let vault = Vault::unlock(dir.path(), &pw("a")).unwrap();
    assert_eq!(
        vault.known_hosts().unwrap(),
        "nas ssh-ed25519 AAAA\n\u{fffd}\n"
    );
    let certs: serde_json::Value = serde_json::from_str(&vault.rdp_certs().unwrap()).unwrap();
    assert_eq!(certs["win11:3389"]["sha256"], sha.as_str());
    assert!(!dir.path().join("known_hosts").exists());
    assert!(!dir.path().join("rdp_certs").exists());
}

/// A plain file that cannot be removed (a backup tool holds it open) does not block the
/// unlock; the item exists, so the next unlock removes the leftover.
#[cfg(windows)]
#[test]
fn a_plain_trust_file_that_cannot_be_removed_does_not_block_the_unlock() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;

    let dir = tempfile::tempdir().unwrap();
    Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let plain = dir.path().join("known_hosts");
    std::fs::write(&plain, "nas ssh-ed25519 AAAA\n").unwrap();
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&plain)
        .unwrap();

    let vault = Vault::unlock(dir.path(), &pw("a")).unwrap();
    assert_eq!(vault.known_hosts().unwrap(), "nas ssh-ed25519 AAAA\n");
    assert!(plain.exists());
    drop(vault);
    drop(held);
    let vault = Vault::unlock(dir.path(), &pw("a")).unwrap();
    assert_eq!(vault.known_hosts().unwrap(), "nas ssh-ed25519 AAAA\n");
    assert!(!plain.exists());
}

#[test]
fn when_both_exist_the_item_wins_and_the_plain_file_goes() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    vault.save_known_hosts("item\n").unwrap();
    vault.save_rdp_certs("{}").unwrap();
    drop(vault);
    std::fs::write(dir.path().join("known_hosts"), "plain\n").unwrap();
    std::fs::write(
        dir.path().join("rdp_certs"),
        format!("x:1 {}\n", "ab".repeat(32)),
    )
    .unwrap();

    let vault = Vault::unlock(dir.path(), &pw("a")).unwrap();
    assert_eq!(vault.known_hosts().unwrap(), "item\n");
    assert_eq!(vault.rdp_certs().unwrap(), "{}");
    assert!(!dir.path().join("known_hosts").exists());
    assert!(!dir.path().join("rdp_certs").exists());
}

#[test]
fn every_synced_write_calls_the_change_hook() {
    let dir = tempfile::tempdir().unwrap();
    let mut vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    vault.set_change_hook(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    let count = || calls.load(Ordering::SeqCst);

    let node = shell("a");
    vault.save_node(&node).unwrap();
    assert_eq!(count(), 1);
    vault.delete_node(node.id).unwrap();
    assert_eq!(count(), 2);
    let meta = SecretMeta {
        id: SecretRef::new(),
        label: "pw".into(),
        kind: SecretKind::Password,
    };
    vault.save_secret(&meta, &pw("s")).unwrap();
    vault.delete_secret(meta.id).unwrap();
    assert_eq!(count(), 4);
    vault.save_known_hosts("x\n").unwrap();
    vault.save_rdp_certs("{}").unwrap();
    assert_eq!(count(), 6);
    vault.change_password(&pw("b"), KDF).unwrap();
    assert_eq!(count(), 7);
    // Not synced, so not a change: the token, and a vault id that is already there.
    vault.save_sync_token(&pw("tok")).unwrap();
    vault.delete_sync_token().unwrap();
    vault.ensure_vault_id().unwrap();
    assert_eq!(count(), 7);
    // A failed write is not a change.
    assert!(vault.delete_node(node.id).is_err());
    assert_eq!(count(), 7);
}

#[test]
fn the_sync_token_is_sealed_and_can_be_removed() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    assert!(vault.sync_token().unwrap().is_none());
    vault.save_sync_token(&pw("glpat-secret")).unwrap();
    let raw = std::fs::read(dir.path().join("sync_token.enc")).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("glpat"));
    let token = vault.sync_token().unwrap().unwrap();
    assert_eq!(token.expose_secret(), "glpat-secret");
    vault.delete_sync_token().unwrap();
    vault.delete_sync_token().unwrap();
    assert!(vault.sync_token().unwrap().is_none());
}

#[test]
fn raw_bytes_open_with_their_kind_and_id() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let node = shell("raw");
    vault.save_node(&node).unwrap();
    let id = node.id.to_string();
    let bytes = std::fs::read(dir.path().join("nodes").join(format!("{id}.json.enc"))).unwrap();

    let (updated_at, opened): (i64, Node) = vault.open_sealed("node", &id, &bytes).unwrap();
    assert!(updated_at > 0);
    assert_eq!(opened, node);
    assert!(vault.open_sealed::<Node>("node", "other", &bytes).is_err());
    assert!(vault.open_sealed::<Node>("snippet", &id, &bytes).is_err());

    let sealed = vault.seal("node", &id, 42, &node).unwrap();
    let (at, again): (i64, Node) = vault.open_sealed("node", &id, &sealed).unwrap();
    assert_eq!((at, again), (42, node));
}

#[test]
fn conflict_copies_are_listed_and_resolved_both_ways() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let mut node = shell("current");
    vault.save_node(&node).unwrap();
    let id = node.id.to_string();
    node.name = "older".into();
    let copy = vault.seal("node", &id, 100, &node).unwrap();
    let copy_path = format!("nodes/{id}.conflict-100.json.enc");
    std::fs::write(dir.path().join(&copy_path), copy).unwrap();

    let copies = vault.conflict_copies().unwrap();
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].path, copy_path);
    assert_eq!(copies[0].kind, ItemKind::Node);
    assert_eq!(copies[0].id, id);
    assert_eq!(copies[0].name, "older");
    assert_eq!(copies[0].copy_at, 100);
    let current_at = copies[0].current_at.unwrap();
    assert!(current_at > 100);

    // Use this version: the copy becomes the item, the current one becomes a copy.
    vault.resolve_conflict(&copy_path, true).unwrap();
    let nodes = vault.load_nodes().unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].name, "older");
    let copies = vault.conflict_copies().unwrap();
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].name, "current");
    assert_eq!(
        copies[0].path,
        format!("nodes/{id}.conflict-{current_at}.json.enc")
    );
    assert!(copies[0].current_at.unwrap() >= current_at);

    // Keep current: the copy goes.
    vault.resolve_conflict(&copies[0].path, false).unwrap();
    assert!(vault.conflict_copies().unwrap().is_empty());
    assert_eq!(vault.load_nodes().unwrap()[0].name, "older");
    // Only conflict copies can be resolved.
    assert!(
        vault
            .resolve_conflict(&format!("nodes/{id}.json.enc"), false)
            .is_err()
    );
    assert!(vault.resolve_conflict("../vault.json", false).is_err());
}

#[test]
fn vault_paths_are_classified() {
    let id = NodeId::new().to_string();
    assert_eq!(VaultPath::parse("vault.json"), VaultPath::Header);
    assert_eq!(
        VaultPath::parse(&format!("nodes/{id}.json.enc")),
        VaultPath::Item {
            kind: ItemKind::Node,
            id: id.clone()
        }
    );
    assert_eq!(
        VaultPath::parse(&format!("snippets/{id}.conflict-17.json.enc")),
        VaultPath::ConflictCopy {
            kind: ItemKind::Snippet,
            id: id.clone(),
            at: 17
        }
    );
    assert_eq!(VaultPath::parse("known_hosts.enc"), VaultPath::KnownHosts);
    assert_eq!(VaultPath::parse("rdp_certs.enc"), VaultPath::RdpCerts);
    assert_eq!(VaultPath::parse("sync_token.enc"), VaultPath::SyncToken);
    for other in [
        ".gitignore",
        "nodes/../vault.json",
        "nodes/a/b.json.enc",
        "secrets/.json.enc",
        "secrets/x.conflict-abc.json.enc",
        "known_hosts",
    ] {
        assert_eq!(VaultPath::parse(other), VaultPath::Other, "{other}");
    }
    assert_eq!(
        VaultPath::parse(&format!("secrets/{id}.json.enc")).aad(),
        Some(("secret", id.clone()))
    );
    assert_eq!(
        VaultPath::parse("known_hosts.enc").aad(),
        Some(("trust", "known_hosts".to_string()))
    );
    assert_eq!(VaultPath::Header.aad(), None);
    assert_eq!(ItemKind::Secret.path(&id), format!("secrets/{id}.json.enc"));
    assert_eq!(
        ItemKind::Node.conflict_path(&id, 9),
        format!("nodes/{id}.conflict-9.json.enc")
    );
}

#[test]
fn using_a_copy_as_old_as_the_current_item_keeps_both() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let mut node = shell("current");
    let id = node.id.to_string();
    let item = dir.path().join("nodes").join(format!("{id}.json.enc"));
    std::fs::write(&item, vault.seal("node", &id, 500, &node).unwrap()).unwrap();
    node.name = "copy".into();
    let copy_path = format!("nodes/{id}.conflict-500.json.enc");
    std::fs::write(
        dir.path().join(&copy_path),
        vault.seal("node", &id, 500, &node).unwrap(),
    )
    .unwrap();

    vault.resolve_conflict(&copy_path, true).unwrap();
    assert_eq!(vault.load_nodes().unwrap()[0].name, "copy");
    let copies = vault.conflict_copies().unwrap();
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].path, copy_path);
    assert_eq!(copies[0].name, "current");
}

#[test]
fn using_a_copy_never_overwrites_a_current_item_it_cannot_read() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let mut node = shell("current");
    vault.save_node(&node).unwrap();
    let id = node.id.to_string();
    node.name = "copy".into();
    let copy_path = ItemKind::Node.conflict_path(&id, 100);
    std::fs::write(
        dir.path().join(&copy_path),
        vault.seal("node", &id, 100, &node).unwrap(),
    )
    .unwrap();
    let item = dir.path().join(ItemKind::Node.path(&id));
    let before = std::fs::read(&item).unwrap();
    // Unreadable, but it could still be replaced.
    #[cfg(windows)]
    let hold = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_DELETE: u32 = 4;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_DELETE)
            .open(&item)
            .unwrap()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&item, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&item).is_ok() {
            eprintln!("running as root: the item stays readable, nothing to test");
            return;
        }
    }

    assert!(vault.resolve_conflict(&copy_path, true).is_err());

    #[cfg(windows)]
    drop(hold);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&item, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert_eq!(std::fs::read(&item).unwrap(), before);
    assert!(dir.path().join(&copy_path).is_file());
}

#[test]
fn using_a_copy_never_replaces_another_copy_with_the_current_items_time() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let mut node = shell("current");
    let id = node.id.to_string();
    let seal_to = |path: String, node: &Node, at: i64| {
        let file = dir.path().join(path);
        std::fs::write(file, vault.seal("node", &id, at, node).unwrap()).unwrap();
    };
    seal_to(ItemKind::Node.path(&id), &node, 500);
    node.name = "other copy".into();
    seal_to(ItemKind::Node.conflict_path(&id, 500), &node, 500);
    node.name = "restore me".into();
    seal_to(ItemKind::Node.conflict_path(&id, 100), &node, 100);

    vault
        .resolve_conflict(&ItemKind::Node.conflict_path(&id, 100), true)
        .unwrap();
    assert_eq!(vault.load_nodes().unwrap()[0].name, "restore me");
    let mut copies: Vec<(String, i64)> = vault
        .conflict_copies()
        .unwrap()
        .into_iter()
        .map(|c| (c.name, c.copy_at))
        .collect();
    copies.sort();
    assert_eq!(
        copies,
        [
            ("current".to_string(), 500),
            ("other copy".to_string(), 500)
        ]
    );
    // The same bytes again are not a second copy.
    let other = ItemKind::Node.conflict_path(&id, 500);
    let bytes = std::fs::read(dir.path().join(&other)).unwrap();
    let file = vault
        .write_conflict_copy(ItemKind::Node, &id, 500, &bytes)
        .unwrap();
    assert_eq!(file, dir.path().join(&other));
    assert_eq!(vault.conflict_copies().unwrap().len(), 2);
}

#[test]
fn items_can_be_saved_after_git_removed_their_empty_folder() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    std::fs::remove_dir(dir.path().join("nodes")).unwrap();
    std::fs::remove_dir(dir.path().join("secrets")).unwrap();
    vault.save_node(&shell("n")).unwrap();
    let meta = SecretMeta {
        id: SecretRef::new(),
        label: "pw".into(),
        kind: SecretKind::Password,
    };
    vault.save_secret(&meta, &pw("s")).unwrap();
    assert_eq!(vault.load_nodes().unwrap().len(), 1);
}
