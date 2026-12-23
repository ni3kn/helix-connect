use helix_core::{
    Node, NodeId, NodeKind, ScriptDialect, SecretRef, ShellDialect, Snippet, SnippetId,
};
use helix_vault::{
    ExposeSecret, KdfParams, SecretKind, SecretMeta, SecretString, Vault, VaultError,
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

#[test]
fn create_then_unlock() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!Vault::exists(dir.path()));
    Vault::create(dir.path(), &pw("correct horse"), KDF).unwrap();
    assert!(Vault::exists(dir.path()));
    Vault::unlock(dir.path(), &pw("correct horse")).unwrap();
}

#[test]
fn wrong_password_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    Vault::create(dir.path(), &pw("right"), KDF).unwrap();
    let err = Vault::unlock(dir.path(), &pw("wrong")).err().unwrap();
    assert!(matches!(err, VaultError::WrongPassword));
}

#[test]
fn create_twice_fails() {
    let dir = tempfile::tempdir().unwrap();
    Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let err = Vault::create(dir.path(), &pw("a"), KDF).err().unwrap();
    assert!(matches!(err, VaultError::AlreadyExists));
}

#[test]
fn nodes_roundtrip_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let a = shell("alpha");
    let b = shell("beta");
    vault.save_node(&a).unwrap();
    vault.save_node(&b).unwrap();

    let reopened = Vault::unlock(dir.path(), &pw("a")).unwrap();
    let mut names: Vec<_> = reopened
        .load_nodes()
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    names.sort();
    assert_eq!(names, ["alpha", "beta"]);

    reopened.delete_node(a.id).unwrap();
    assert_eq!(reopened.load_nodes().unwrap(), vec![b]);
}

#[test]
fn node_files_are_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    vault.save_node(&shell("very-visible-name")).unwrap();
    for entry in std::fs::read_dir(dir.path().join("nodes")).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("very-visible-name"));
    }
}

#[test]
fn swapped_files_are_detected() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let a = shell("a");
    let b = shell("b");
    vault.save_node(&a).unwrap();
    vault.save_node(&b).unwrap();
    let nodes = dir.path().join("nodes");
    std::fs::copy(
        nodes.join(format!("{}.json.enc", a.id)),
        nodes.join(format!("{}.json.enc", b.id)),
    )
    .unwrap();
    assert_eq!(vault.load_nodes().unwrap(), vec![a]);
    assert_eq!(
        vault.unreadable_items().unwrap(),
        [format!("nodes/{}.json.enc", b.id)]
    );
}

#[test]
fn junk_secret_is_skipped_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let good = SecretMeta {
        id: SecretRef::new(),
        label: "good".into(),
        kind: SecretKind::Password,
    };
    vault.save_secret(&good, &pw("x")).unwrap();
    let bad = SecretRef::new();
    std::fs::write(
        dir.path().join("secrets").join(format!("{bad}.json.enc")),
        b"junk",
    )
    .unwrap();
    assert_eq!(vault.list_secrets().unwrap(), vec![good]);
    assert_eq!(
        vault.unreadable_items().unwrap(),
        [format!("secrets/{bad}.json.enc")]
    );
    assert!(matches!(
        vault.get_secret(bad).err().unwrap(),
        VaultError::Corrupt(_)
    ));
}

#[test]
fn secrets_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let meta = SecretMeta {
        id: SecretRef::new(),
        label: "prod root".into(),
        kind: SecretKind::Password,
    };
    vault.save_secret(&meta, &pw("hunter2")).unwrap();

    assert_eq!(vault.list_secrets().unwrap(), vec![meta.clone()]);
    assert_eq!(
        vault.get_secret(meta.id).unwrap().expose_secret(),
        "hunter2"
    );

    vault.delete_secret(meta.id).unwrap();
    assert!(vault.list_secrets().unwrap().is_empty());
    assert!(matches!(
        vault.get_secret(meta.id).err().unwrap(),
        VaultError::NotFound(_)
    ));
}

#[test]
fn change_password_keeps_data() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("old"), KDF).unwrap();
    let node = shell("kept");
    vault.save_node(&node).unwrap();
    vault.change_password(&pw("new"), KDF).unwrap();

    assert!(matches!(
        Vault::unlock(dir.path(), &pw("old")).err().unwrap(),
        VaultError::WrongPassword
    ));
    let reopened = Vault::unlock(dir.path(), &pw("new")).unwrap();
    assert_eq!(reopened.load_nodes().unwrap(), vec![node]);
}

#[test]
fn conflict_files_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let node = shell("n");
    vault.save_node(&node).unwrap();
    std::fs::write(
        dir.path()
            .join("nodes")
            .join(format!("{}.conflict-1.json.enc", node.id)),
        b"junk",
    )
    .unwrap();
    assert_eq!(vault.load_nodes().unwrap(), vec![node]);
    assert!(vault.unreadable_items().unwrap().is_empty());
}

#[test]
fn absurd_kdf_params_in_header_are_refused_before_deriving() {
    let dir = tempfile::tempdir().unwrap();
    Vault::create(dir.path(), &pw("correct horse"), KDF).unwrap();
    let path = dir.path().join("vault.json");
    let mut header: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    // 4 TiB of memory and a huge time cost: deriving would hang or abort the app.
    header["kdf"]["m_kib"] = serde_json::json!(u32::MAX);
    header["kdf"]["t"] = serde_json::json!(u32::MAX);
    std::fs::write(&path, serde_json::to_vec(&header).unwrap()).unwrap();
    match Vault::unlock(dir.path(), &pw("correct horse")) {
        Err(VaultError::Corrupt(_)) => {}
        other => panic!("expected Corrupt, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn default_kdf_params_are_within_bounds() {
    assert!(KdfParams::DEFAULT.within_bounds());
    assert!(KdfParams::INSECURE_FAST.within_bounds());
    assert!(
        !KdfParams {
            m_kib: u32::MAX,
            t: 3,
            p: 1
        }
        .within_bounds()
    );
    assert!(
        !KdfParams {
            m_kib: 65536,
            t: 1000,
            p: 1
        }
        .within_bounds()
    );
    assert!(
        !KdfParams {
            m_kib: 65536,
            t: 3,
            p: 64
        }
        .within_bounds()
    );
}

#[test]
fn saving_leaves_no_temp_files() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("correct horse"), KDF).unwrap();
    vault.save_node(&shell("a")).unwrap();
    vault.change_password(&pw("battery staple"), KDF).unwrap();
    let mut leftovers = Vec::new();
    for entry in walk(dir.path()) {
        if entry.extension().is_some_and(|e| e == "tmp") {
            leftovers.push(entry);
        }
    }
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

fn snippet(name: &str, body: &str) -> Snippet {
    Snippet {
        id: SnippetId::new(),
        name: name.into(),
        body: body.into(),
        dialect: ScriptDialect::Sh,
    }
}

#[test]
fn snippets_roundtrip_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let a = snippet("uptime", "uptime\n");
    let b = Snippet {
        dialect: ScriptDialect::Pwsh,
        ..snippet("disk", "Get-PSDrive {{name:C}}\n")
    };
    vault.save_snippet(&a).unwrap();
    vault.save_snippet(&b).unwrap();

    let reopened = Vault::unlock(dir.path(), &pw("a")).unwrap();
    let mut loaded = reopened.load_snippets().unwrap();
    loaded.sort_by(|x, y| x.name.cmp(&y.name));
    assert_eq!(loaded, vec![b.clone(), a.clone()]);

    reopened.delete_snippet(a.id).unwrap();
    assert_eq!(reopened.load_snippets().unwrap(), vec![b]);
    assert!(matches!(
        reopened.delete_snippet(a.id).unwrap_err(),
        VaultError::NotFound(_)
    ));
}

#[test]
fn snippet_files_are_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    vault
        .save_snippet(&snippet("deploy", "echo very-visible-body"))
        .unwrap();
    for entry in std::fs::read_dir(dir.path().join("snippets")).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("very-visible-body"));
        assert!(!text.contains("deploy"));
    }
}

#[test]
fn a_snippet_item_cannot_be_read_as_a_node() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let s = snippet("x", "ls");
    vault.save_snippet(&s).unwrap();
    let name = format!("{}.json.enc", s.id);
    std::fs::copy(
        dir.path().join("snippets").join(&name),
        dir.path().join("nodes").join(&name),
    )
    .unwrap();
    assert!(vault.load_nodes().unwrap().is_empty());
    assert_eq!(vault.unreadable_items().unwrap(), [format!("nodes/{name}")]);
}

#[test]
fn a_vault_without_a_snippets_folder_works() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    // A vault made before snippets existed has no `snippets/` folder.
    let _ = std::fs::remove_dir_all(dir.path().join("snippets"));
    assert!(vault.load_snippets().unwrap().is_empty());
    assert!(vault.unreadable_items().unwrap().is_empty());
    let s = snippet("first", "echo hi");
    vault.save_snippet(&s).unwrap();
    assert!(dir.path().join("snippets").is_dir());
    assert_eq!(vault.load_snippets().unwrap(), vec![s]);
}

#[test]
fn a_broken_snippet_is_skipped_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), &pw("a"), KDF).unwrap();
    let good = snippet("good", "true");
    vault.save_snippet(&good).unwrap();
    let bad = SnippetId::new();
    std::fs::write(
        dir.path().join("snippets").join(format!("{bad}.json.enc")),
        b"junk",
    )
    .unwrap();
    assert_eq!(vault.load_snippets().unwrap(), vec![good]);
    assert_eq!(
        vault.unreadable_items().unwrap(),
        [format!("snippets/{bad}.json.enc")]
    );
}
