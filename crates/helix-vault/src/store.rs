use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use helix_core::{Node, NodeId, SecretRef, Snippet, SnippetId};
use secrecy::{ExposeSecret, SecretString};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::crypto::{self, KEY_LEN, KdfParams, Key, SALT_LEN};
use crate::error::{Result, VaultError};

pub const HEADER_FILE: &str = "vault.json";
const NODES_DIR: &str = "nodes";
const SECRETS_DIR: &str = "secrets";
/// Missing in vaults made before snippets existed; the first save creates it.
const SNIPPETS_DIR: &str = "snippets";
/// The SSH host keys Helix trusts (OpenSSH text), sealed like an item.
pub const KNOWN_HOSTS_FILE: &str = "known_hosts.enc";
/// The remote desktop certificates Helix trusts (JSON: key → {sha256, updated_at}).
pub const RDP_CERTS_FILE: &str = "rdp_certs.enc";
/// The token for the sync remote. Never synced (`.gitignore`).
pub const SYNC_TOKEN_FILE: &str = "sync_token.enc";
/// Before sync the trust files were plain text; unlocking migrates them.
const KNOWN_HOSTS_PLAIN: &str = "known_hosts";
const RDP_CERTS_PLAIN: &str = "rdp_certs";
const TRUST_KIND: &str = "trust";
const ITEM_SUFFIX: &str = ".json.enc";
/// An empty file sync keeps in every item folder: a folder that was lost and then made
/// again by a save does not have it.
pub const FOLDER_MARKER: &str = ".helix-folder";
const CONFLICT_MARK: &str = ".conflict-";
const DATA_KEY_AAD: &[u8] = b"helix:data-key";
const FORMAT_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Header {
    version: u32,
    /// Random, set at create (or when sync is turned on for an older vault). Two vaults
    /// with another id never merge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vault_id: Option<String>,
    kdf: KdfParams,
    salt: String,
    wrapped_key: String,
}

/// Wrapper stored inside every encrypted item; `updated_at` drives sync conflict resolution.
#[derive(Serialize, Deserialize)]
struct Envelope<T> {
    updated_at: i64,
    data: T,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    Password,
    SshKey,
    Passphrase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretMeta {
    pub id: SecretRef,
    pub label: String,
    pub kind: SecretKind,
}

#[derive(Serialize, Deserialize)]
struct SecretFile {
    meta: SecretMeta,
    value: String,
}

impl Drop for SecretFile {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

/// The three kinds of encrypted items, each in its own folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Node,
    Secret,
    Snippet,
}

impl ItemKind {
    pub const ALL: [ItemKind; 3] = [ItemKind::Node, ItemKind::Secret, ItemKind::Snippet];

    pub fn dir(self) -> &'static str {
        match self {
            ItemKind::Node => NODES_DIR,
            ItemKind::Secret => SECRETS_DIR,
            ItemKind::Snippet => SNIPPETS_DIR,
        }
    }

    /// The `kind` of the AAD `{kind}:{id}`.
    pub fn aad_kind(self) -> &'static str {
        match self {
            ItemKind::Node => "node",
            ItemKind::Secret => "secret",
            ItemKind::Snippet => "snippet",
        }
    }

    /// `nodes/<id>.json.enc`, relative to the vault root with `/`.
    pub fn path(self, id: &str) -> String {
        format!("{}/{id}{ITEM_SUFFIX}", self.dir())
    }

    /// `nodes/<id>.conflict-<updated_at>.json.enc`.
    pub fn conflict_path(self, id: &str, updated_at: i64) -> String {
        format!(
            "{}/{id}{CONFLICT_MARK}{updated_at}{ITEM_SUFFIX}",
            self.dir()
        )
    }

    fn from_dir(dir: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.dir() == dir)
    }
}

/// What a file in the vault folder is, by its relative path (`/`-separated).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultPath {
    /// `vault.json`: plain JSON with the wrapped data key.
    Header,
    Item {
        kind: ItemKind,
        id: String,
    },
    /// A sync conflict's losing version; sealed for the item `id`.
    ConflictCopy {
        kind: ItemKind,
        id: String,
        at: i64,
    },
    KnownHosts,
    RdpCerts,
    SyncToken,
    /// `FOLDER_MARKER` in an item folder.
    FolderMarker,
    /// Anything else (`.gitignore`, temp files, unknown names).
    Other,
}

impl VaultPath {
    pub fn parse(rel: &str) -> Self {
        match rel {
            HEADER_FILE => return Self::Header,
            KNOWN_HOSTS_FILE => return Self::KnownHosts,
            RDP_CERTS_FILE => return Self::RdpCerts,
            SYNC_TOKEN_FILE => return Self::SyncToken,
            _ => {}
        }
        let Some((dir, name)) = rel.split_once('/') else {
            return Self::Other;
        };
        if name == FOLDER_MARKER && ItemKind::from_dir(dir).is_some() {
            return Self::FolderMarker;
        }
        let (Some(kind), Some(stem)) = (ItemKind::from_dir(dir), name.strip_suffix(ITEM_SUFFIX))
        else {
            return Self::Other;
        };
        if valid_id(stem) {
            return Self::Item {
                kind,
                id: stem.to_string(),
            };
        }
        match stem.split_once(CONFLICT_MARK) {
            Some((id, at))
                if valid_id(id) && !at.is_empty() && at.bytes().all(|b| b.is_ascii_digit()) =>
            {
                match at.parse() {
                    Ok(at) => Self::ConflictCopy {
                        kind,
                        id: id.to_string(),
                        at,
                    },
                    Err(_) => Self::Other,
                }
            }
            _ => Self::Other,
        }
    }

    /// The AAD (`kind`, `id`) the file is sealed with; `None` for plain files.
    pub fn aad(&self) -> Option<(&'static str, String)> {
        match self {
            Self::Item { kind, id } | Self::ConflictCopy { kind, id, .. } => {
                Some((kind.aad_kind(), id.clone()))
            }
            Self::KnownHosts => Some((TRUST_KIND, "known_hosts".to_string())),
            Self::RdpCerts => Some((TRUST_KIND, "rdp_certs".to_string())),
            Self::SyncToken => Some(("sync", "token".to_string())),
            Self::Header | Self::FolderMarker | Self::Other => None,
        }
    }
}

/// Item ids are UUIDs; anything with a dot, slash or other syntax is not an item.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A sync conflict copy, as the conflict list shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConflictCopy {
    /// Relative to the vault root, e.g. `nodes/<id>.conflict-<ts>.json.enc`.
    pub path: String,
    pub kind: ItemKind,
    pub id: String,
    /// The node or snippet name, or the secret's label; empty when unreadable.
    pub name: String,
    /// `updated_at` of the copy.
    pub copy_at: i64,
    /// `updated_at` of the current item; `None` when it is gone or unreadable.
    pub current_at: Option<i64>,
}

/// Called after every write that sync must pick up.
pub type ChangeHook = Arc<dyn Fn() + Send + Sync>;

/// An unlocked vault. Holds the data key in memory until dropped.
pub struct Vault {
    root: PathBuf,
    data_key: Key,
    on_change: Option<ChangeHook>,
}

impl Vault {
    pub fn exists(root: &Path) -> bool {
        root.join(HEADER_FILE).is_file()
    }

    pub fn create(root: &Path, password: &SecretString, kdf: KdfParams) -> Result<Self> {
        if Self::exists(root) {
            return Err(VaultError::AlreadyExists);
        }
        create_private_dir_all(root)?;
        create_private_dir_all(&root.join(NODES_DIR))?;
        create_private_dir_all(&root.join(SECRETS_DIR))?;
        let vault = Self {
            root: root.to_path_buf(),
            data_key: crypto::random_key(),
            on_change: None,
        };
        vault.write_header(password, kdf, Some(new_vault_id()))?;
        Ok(vault)
    }

    pub fn unlock(root: &Path, password: &SecretString) -> Result<Self> {
        let header_bytes = read_bounded(&root.join(HEADER_FILE), MAX_HEADER_BYTES)?;
        let header: Header = serde_json::from_slice(&header_bytes)?;
        if header.version != FORMAT_VERSION {
            return Err(VaultError::Corrupt(format!(
                "unsupported vault version {}",
                header.version
            )));
        }
        let salt = B64
            .decode(&header.salt)
            .map_err(|_| VaultError::Corrupt("salt".into()))?;
        if salt.len() != SALT_LEN {
            return Err(VaultError::Corrupt("salt length".into()));
        }
        let wrapped = B64
            .decode(&header.wrapped_key)
            .map_err(|_| VaultError::Corrupt("wrapped key".into()))?;
        if !header.kdf.within_bounds() {
            return Err(VaultError::Corrupt(format!(
                "key derivation parameters out of range: {:?}",
                header.kdf
            )));
        }
        let kek = crypto::derive_key(password.expose_secret().as_bytes(), &salt, header.kdf)?;
        let raw =
            crypto::open(&kek, DATA_KEY_AAD, &wrapped).map_err(|_| VaultError::WrongPassword)?;
        let key: [u8; KEY_LEN] = raw
            .as_slice()
            .try_into()
            .map_err(|_| VaultError::Corrupt("data key length".into()))?;
        let vault = Self {
            root: root.to_path_buf(),
            data_key: Zeroizing::new(key),
            on_change: None,
        };
        vault.migrate_trust_files()?;
        Ok(vault)
    }

    /// Re-wraps the data key; item files stay untouched. So versions in the Git history
    /// still open with the old password, also with a new data key: they hold the old
    /// header. A UI for this must say so first (audit round 4 spec).
    pub fn change_password(&self, new_password: &SecretString, kdf: KdfParams) -> Result<()> {
        let vault_id = self.vault_id()?;
        self.write_header(new_password, kdf, vault_id)?;
        self.changed();
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The same unlocked vault after its folder was moved to `root` (a sync clone).
    pub fn moved_to(mut self, root: &Path) -> Self {
        self.root = root.to_path_buf();
        self
    }

    /// `hook` runs after every write that sync must pick up: items, the header and the
    /// trust files (not the sync token).
    pub fn set_change_hook(&mut self, hook: ChangeHook) {
        self.on_change = Some(hook);
    }

    fn changed(&self) {
        if let Some(hook) = &self.on_change {
            hook();
        }
    }

    /// The vault's id; `None` for a vault from before sync that never had it set.
    pub fn vault_id(&self) -> Result<Option<String>> {
        Ok(self.read_header()?.vault_id)
    }

    /// The vault's id, added to `vault.json` first when it is missing.
    pub fn ensure_vault_id(&self) -> Result<String> {
        let mut header = self.read_header()?;
        if let Some(id) = &header.vault_id {
            return Ok(id.clone());
        }
        let id = new_vault_id();
        header.vault_id = Some(id.clone());
        atomic_write(
            &self.root.join(HEADER_FILE),
            &serde_json::to_vec_pretty(&header)?,
        )?;
        self.changed();
        Ok(id)
    }

    fn read_header(&self) -> Result<Header> {
        Ok(serde_json::from_slice(&fs::read(
            self.root.join(HEADER_FILE),
        )?)?)
    }

    /// The trusted SSH host keys (OpenSSH `known_hosts` text); empty when none.
    pub fn known_hosts(&self) -> Result<String> {
        Ok(self
            .read_root_item::<String>(KNOWN_HOSTS_FILE)?
            .unwrap_or_default())
    }

    pub fn save_known_hosts(&self, text: &str) -> Result<()> {
        self.write_root_item(KNOWN_HOSTS_FILE, &text)?;
        self.changed();
        Ok(())
    }

    /// The trusted remote desktop certificates as JSON (`{"key": {"sha256", "updated_at"}}`);
    /// `{}` when none.
    pub fn rdp_certs(&self) -> Result<String> {
        let certs =
            self.read_root_item::<serde_json::Map<String, serde_json::Value>>(RDP_CERTS_FILE)?;
        Ok(serde_json::to_string(&certs.unwrap_or_default())?)
    }

    /// `json` must be a JSON object.
    pub fn save_rdp_certs(&self, json: &str) -> Result<()> {
        let certs: serde_json::Map<String, serde_json::Value> = serde_json::from_str(json)?;
        self.write_root_item(RDP_CERTS_FILE, &certs)?;
        self.changed();
        Ok(())
    }

    /// The access token for the sync remote, if one is stored.
    pub fn sync_token(&self) -> Result<Option<SecretString>> {
        Ok(self
            .read_root_item::<String>(SYNC_TOKEN_FILE)?
            .map(SecretString::from))
    }

    /// Stores the token. Not a change for sync: the token never leaves this device.
    pub fn save_sync_token(&self, token: &SecretString) -> Result<()> {
        self.write_root_item(SYNC_TOKEN_FILE, &token.expose_secret())
    }

    /// Removes the token; no token is fine.
    pub fn delete_sync_token(&self) -> Result<()> {
        match fs::remove_file(self.root.join(SYNC_TOKEN_FILE)) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            other => Ok(other?),
        }
    }

    /// Opens sealed bytes (an item, a trust file or a conflict copy, e.g. from a Git
    /// tree) with the AAD `{kind}:{id}`: its `updated_at` and data.
    pub fn open_sealed<T: DeserializeOwned>(
        &self,
        kind: &str,
        id: &str,
        sealed: &[u8],
    ) -> Result<(i64, T)> {
        let plain = crypto::open(&self.data_key, format!("{kind}:{id}").as_bytes(), sealed)
            .map_err(|_| VaultError::Corrupt(format!("{kind}:{id}")))?;
        let envelope: Envelope<T> = serde_json::from_slice(&plain)?;
        Ok((envelope.updated_at, envelope.data))
    }

    /// Seals `data` with the AAD `{kind}:{id}` and the given `updated_at`, as an item
    /// file holds it.
    pub fn seal<T: Serialize>(
        &self,
        kind: &str,
        id: &str,
        updated_at: i64,
        data: &T,
    ) -> Result<Vec<u8>> {
        let plain = Zeroizing::new(serde_json::to_vec(&Envelope { updated_at, data })?);
        Ok(crypto::seal(
            &self.data_key,
            format!("{kind}:{id}").as_bytes(),
            &plain,
        ))
    }

    /// Every sync conflict copy in the vault, sorted by path.
    pub fn conflict_copies(&self) -> Result<Vec<ConflictCopy>> {
        let mut copies = Vec::new();
        for kind in ItemKind::ALL {
            let entries = match fs::read_dir(self.root.join(kind.dir())) {
                Ok(entries) => entries,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            for entry in entries {
                let name = entry?.file_name();
                let Some(name) = name.to_str() else { continue };
                let path = format!("{}/{name}", kind.dir());
                let VaultPath::ConflictCopy { id, at, .. } = VaultPath::parse(&path) else {
                    continue;
                };
                let (copy_at, name) = match fs::read(self.root.join(&path)) {
                    Ok(bytes) => self.label(kind, &id, &bytes).unwrap_or((at, String::new())),
                    Err(e) if e.kind() == ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.into()),
                };
                let current_at = fs::read(self.root.join(kind.path(&id)))
                    .ok()
                    .and_then(|bytes| self.label(kind, &id, &bytes).ok())
                    .map(|(at, _)| at);
                copies.push(ConflictCopy {
                    path,
                    kind,
                    id,
                    name,
                    copy_at,
                    current_at,
                });
            }
        }
        copies.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(copies)
    }

    /// `updated_at` and the name shown for an item's sealed bytes.
    fn label(&self, kind: ItemKind, id: &str, sealed: &[u8]) -> Result<(i64, String)> {
        let aad = kind.aad_kind();
        Ok(match kind {
            ItemKind::Node => {
                let (at, node): (i64, Node) = self.open_sealed(aad, id, sealed)?;
                (at, node.name)
            }
            ItemKind::Snippet => {
                let (at, snippet): (i64, Snippet) = self.open_sealed(aad, id, sealed)?;
                (at, snippet.name)
            }
            ItemKind::Secret => {
                let (at, secret): (i64, SecretFile) = self.open_sealed(aad, id, sealed)?;
                (at, secret.meta.label.clone())
            }
        })
    }

    /// Resolves a conflict copy (`path` as `conflict_copies` gives it). `use_copy`: the
    /// copy becomes the item with a new `updated_at`, and the current item becomes a
    /// conflict copy itself, so the choice can be undone. Otherwise the copy is removed.
    pub fn resolve_conflict(&self, path: &str, use_copy: bool) -> Result<()> {
        let VaultPath::ConflictCopy { kind, id, .. } = VaultPath::parse(path) else {
            return Err(VaultError::NotFound(path.to_string()));
        };
        let copy_file = self.root.join(path);
        if !copy_file.is_file() {
            return Err(VaultError::NotFound(path.to_string()));
        }
        let new_copy = if use_copy {
            match kind {
                ItemKind::Node => self.restore_copy::<Node>(kind, &id, &copy_file)?,
                ItemKind::Snippet => self.restore_copy::<Snippet>(kind, &id, &copy_file)?,
                ItemKind::Secret => self.restore_copy::<SecretFile>(kind, &id, &copy_file)?,
            }
        } else {
            None
        };
        // With equal times the current item was renamed onto the copy's name: keep it.
        if new_copy.as_deref() != Some(copy_file.as_path()) {
            fs::remove_file(&copy_file)?;
        }
        self.changed();
        Ok(())
    }

    /// Writes a conflict copy of item `id` from `updated_at` (`at`) without replacing
    /// another copy: while the name holds other bytes, `at` in the name moves on by one.
    /// A copy with the same bytes is not written twice. `at` may come from another device:
    /// a negative one is named 0, so the name stays one `VaultPath::parse` reads (the
    /// conflict list shows the copy's own `updated_at`). Returns the file.
    pub fn write_conflict_copy(
        &self,
        kind: ItemKind,
        id: &str,
        at: i64,
        bytes: &[u8],
    ) -> Result<PathBuf> {
        let mut at = at.max(0);
        loop {
            let file = self.root.join(kind.conflict_path(id, at));
            match fs::read(&file) {
                Ok(existing) if existing == bytes => return Ok(file),
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    fs::create_dir_all(self.root.join(kind.dir()))?;
                    atomic_write(&file, bytes)?;
                    return Ok(file);
                }
                Err(e) => return Err(e.into()),
            }
            // Past the largest time, on from 0: some name is always free.
            at = at.checked_add(1).unwrap_or(0);
        }
    }

    /// Makes the copy the item; returns where the current item went (as a copy).
    fn restore_copy<T: Serialize + DeserializeOwned>(
        &self,
        kind: ItemKind,
        id: &str,
        copy_file: &Path,
    ) -> Result<Option<PathBuf>> {
        let (_, data): (i64, T) = self.open_sealed(kind.aad_kind(), id, &fs::read(copy_file)?)?;
        let current = self.item_path(kind.dir(), id);
        let mut moved = None;
        // Only a missing item has nothing to keep; one that cannot be read must not be
        // overwritten.
        let bytes = match fs::read(&current) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if let Some(bytes) = bytes {
            let at = self
                .open_sealed::<serde::de::IgnoredAny>(kind.aad_kind(), id, &bytes)
                .map_or_else(|_| now_unix(), |(at, _)| at);
            let target = self.root.join(kind.conflict_path(id, at));
            // The copy being restored is read already: the current item may take its name.
            moved = Some(if target == copy_file {
                fs::rename(&current, &target)?;
                target
            } else {
                self.write_conflict_copy(kind, id, at, &bytes)?
            });
        }
        self.write_item(kind.dir(), kind.aad_kind(), id, &data)?;
        Ok(moved)
    }

    /// Converts the plain `known_hosts` and `rdp_certs` of a vault from before sync into
    /// sealed items. When both exist the item wins; the plain file goes either way. It
    /// never locks the user out: a file that is not UTF-8 is read lossily, and a plain
    /// file that cannot be removed stays (the item wins over it at the next unlock).
    fn migrate_trust_files(&self) -> Result<()> {
        let plain = self.root.join(KNOWN_HOSTS_PLAIN);
        if plain.is_file() {
            if !self.root.join(KNOWN_HOSTS_FILE).exists() {
                let text = read_lossy(&plain)?;
                self.write_root_item(KNOWN_HOSTS_FILE, &text)?;
            }
            let _ = fs::remove_file(&plain);
        }
        let plain = self.root.join(RDP_CERTS_PLAIN);
        if plain.is_file() {
            if !self.root.join(RDP_CERTS_FILE).exists() {
                let updated_at = fs::metadata(&plain)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or_else(now_unix, |d| d.as_secs() as i64);
                let certs = legacy_rdp_certs(&read_lossy(&plain)?, updated_at);
                self.write_root_item(RDP_CERTS_FILE, &certs)?;
            }
            let _ = fs::remove_file(&plain);
        }
        Ok(())
    }

    /// A sealed file in the vault root (`known_hosts.enc`, …); `None` when missing.
    fn read_root_item<T: DeserializeOwned>(&self, file: &str) -> Result<Option<T>> {
        let (kind, id) = VaultPath::parse(file).aad().expect("a sealed root file");
        match fs::read(self.root.join(file)) {
            Ok(sealed) => Ok(Some(self.open_sealed(kind, &id, &sealed)?.1)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn write_root_item<T: Serialize>(&self, file: &str, data: &T) -> Result<()> {
        let (kind, id) = VaultPath::parse(file).aad().expect("a sealed root file");
        let sealed = self.seal(kind, &id, now_unix(), data)?;
        atomic_write(&self.root.join(file), &sealed)
    }

    pub fn save_node(&self, node: &Node) -> Result<()> {
        self.write_item(NODES_DIR, "node", &node.id.to_string(), node)
    }

    pub fn load_nodes(&self) -> Result<Vec<Node>> {
        self.read_all(NODES_DIR, "node")
    }

    pub fn delete_node(&self, id: NodeId) -> Result<()> {
        self.delete_item(NODES_DIR, &id.to_string())
    }

    /// Creates `snippets/` when it is missing (a vault from before snippets).
    pub fn save_snippet(&self, snippet: &Snippet) -> Result<()> {
        fs::create_dir_all(self.root.join(SNIPPETS_DIR))?;
        self.write_item(SNIPPETS_DIR, "snippet", &snippet.id.to_string(), snippet)
    }

    /// Every readable snippet; none when `snippets/` does not exist yet.
    pub fn load_snippets(&self) -> Result<Vec<Snippet>> {
        self.read_all(SNIPPETS_DIR, "snippet")
    }

    pub fn delete_snippet(&self, id: SnippetId) -> Result<()> {
        self.delete_item(SNIPPETS_DIR, &id.to_string())
    }

    pub fn save_secret(&self, meta: &SecretMeta, value: &SecretString) -> Result<()> {
        let file = SecretFile {
            meta: meta.clone(),
            value: value.expose_secret().to_string(),
        };
        self.write_item(SECRETS_DIR, "secret", &meta.id.to_string(), &file)
    }

    pub fn list_secrets(&self) -> Result<Vec<SecretMeta>> {
        let files: Vec<SecretFile> = self.read_all(SECRETS_DIR, "secret")?;
        Ok(files.iter().map(|f| f.meta.clone()).collect())
    }

    pub fn get_secret(&self, id: SecretRef) -> Result<SecretString> {
        let mut file: SecretFile = self.read_item(SECRETS_DIR, "secret", &id.to_string())?;
        Ok(SecretString::from(std::mem::take(&mut file.value)))
    }

    pub fn delete_secret(&self, id: SecretRef) -> Result<()> {
        self.delete_item(SECRETS_DIR, &id.to_string())
    }

    fn write_header(
        &self,
        password: &SecretString,
        kdf: KdfParams,
        vault_id: Option<String>,
    ) -> Result<()> {
        let salt = crypto::random_bytes::<SALT_LEN>();
        let kek = crypto::derive_key(password.expose_secret().as_bytes(), &salt, kdf)?;
        let wrapped = crypto::seal(&kek, DATA_KEY_AAD, self.data_key.as_ref());
        let header = Header {
            version: FORMAT_VERSION,
            vault_id,
            kdf,
            salt: B64.encode(salt),
            wrapped_key: B64.encode(wrapped),
        };
        atomic_write(
            &self.root.join(HEADER_FILE),
            &serde_json::to_vec_pretty(&header)?,
        )
    }

    fn item_path(&self, dir: &str, id: &str) -> PathBuf {
        self.root.join(dir).join(format!("{id}{ITEM_SUFFIX}"))
    }

    fn write_item<T: Serialize>(&self, dir: &str, kind: &str, id: &str, data: &T) -> Result<()> {
        let envelope = Envelope {
            updated_at: now_unix(),
            data,
        };
        let plain = Zeroizing::new(serde_json::to_vec(&envelope)?);
        let sealed = crypto::seal(&self.data_key, format!("{kind}:{id}").as_bytes(), &plain);
        // Git keeps no empty folders: after a clone or a sync that removed the last item
        // the folder may be gone.
        create_private_dir_all(&self.root.join(dir))?;
        atomic_write(&self.item_path(dir, id), &sealed)?;
        self.changed();
        Ok(())
    }

    fn read_item<T: DeserializeOwned>(&self, dir: &str, kind: &str, id: &str) -> Result<T> {
        let sealed = match fs::read(self.item_path(dir, id)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(VaultError::NotFound(format!("{dir}/{id}")));
            }
            Err(e) => return Err(e.into()),
        };
        let plain = crypto::open(&self.data_key, format!("{kind}:{id}").as_bytes(), &sealed)
            .map_err(|_| VaultError::Corrupt(format!("{dir}/{id}")))?;
        let envelope: Envelope<T> = serde_json::from_slice(&plain)?;
        Ok(envelope.data)
    }

    /// Walks `dir` and reads every item; only a failure to list the directory is an `Err`.
    /// A directory that does not exist holds no items.
    /// Per-item failures (corrupt, bad JSON, I/O other than NotFound) are yielded as `Err`
    /// next to the item id, so callers skip them (`read_all`) or report them (`unreadable_items`).
    /// Items that vanish mid-scan (NotFound) are dropped silently.
    fn scan<T: DeserializeOwned>(&self, dir: &str, kind: &str) -> Result<Vec<(String, Result<T>)>> {
        let mut items = Vec::new();
        let entries = match fs::read_dir(self.root.join(dir)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(items),
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let name = entry?.file_name();
            let Some(id) = name.to_str().and_then(|n| n.strip_suffix(ITEM_SUFFIX)) else {
                continue;
            };
            // Sync conflict copies are named "<id>.conflict-<ts>.json.enc".
            if id.contains('.') {
                continue;
            }
            match self.read_item(dir, kind, id) {
                Err(VaultError::NotFound(_)) => {}
                result => items.push((id.to_string(), result)),
            }
        }
        Ok(items)
    }

    fn read_all<T: DeserializeOwned>(&self, dir: &str, kind: &str) -> Result<Vec<T>> {
        Ok(self
            .scan(dir, kind)?
            .into_iter()
            .filter_map(|(_, item)| item.ok())
            .collect())
    }

    /// Relative paths (e.g. `nodes/<id>.json.enc`) of items that cannot be read, sorted.
    pub fn unreadable_items(&self) -> Result<Vec<String>> {
        let mut bad = Vec::new();
        for (id, item) in self.scan::<Node>(NODES_DIR, "node")? {
            if item.is_err() {
                bad.push(format!("{NODES_DIR}/{id}{ITEM_SUFFIX}"));
            }
        }
        for (id, item) in self.scan::<SecretFile>(SECRETS_DIR, "secret")? {
            if item.is_err() {
                bad.push(format!("{SECRETS_DIR}/{id}{ITEM_SUFFIX}"));
            }
        }
        for (id, item) in self.scan::<Snippet>(SNIPPETS_DIR, "snippet")? {
            if item.is_err() {
                bad.push(format!("{SNIPPETS_DIR}/{id}{ITEM_SUFFIX}"));
            }
        }
        bad.sort();
        Ok(bad)
    }

    fn delete_item(&self, dir: &str, id: &str) -> Result<()> {
        match fs::remove_file(self.item_path(dir, id)) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                Err(VaultError::NotFound(format!("{dir}/{id}")))
            }
            other => {
                other?;
                self.changed();
                Ok(())
            }
        }
    }
}

/// Default vault location: `%APPDATA%\Helix\vault` on Windows, `$XDG_DATA_HOME/helix/vault` elsewhere.
pub fn default_vault_dir() -> Option<PathBuf> {
    let app = if cfg!(windows) { "Helix" } else { "helix" };
    dirs::data_dir().map(|d| d.join(app).join("vault"))
}

/// One entry of the JSON in `rdp_certs.enc`.
#[derive(Serialize)]
struct LegacyCert {
    sha256: String,
    updated_at: i64,
}

/// The plain `rdp_certs` format (`<key> <sha256-hex>` per line) as the JSON map.
/// Lines that do not parse are dropped, as the old reader did.
/// A text file, with invalid UTF-8 replaced.
fn read_lossy(path: &Path) -> Result<String> {
    Ok(String::from_utf8_lossy(&fs::read(path)?).into_owned())
}

fn legacy_rdp_certs(text: &str, updated_at: i64) -> BTreeMap<String, LegacyCert> {
    text.lines()
        .filter_map(|line| {
            let (key, sha) = line.trim().rsplit_once(' ')?;
            let valid = sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit());
            (valid && !key.trim().is_empty()).then(|| {
                (
                    key.trim().to_string(),
                    LegacyCert {
                        sha256: sha.to_ascii_lowercase(),
                        updated_at,
                    },
                )
            })
        })
        .collect()
}

fn new_vault_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Maximum accepted `vault.json` size (prevents OOM from a tampered header).
const MAX_HEADER_BYTES: u64 = 16 * 1024;

fn read_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let file = fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(VaultError::Corrupt(
            "vault header exceeds size limit".into(),
        ));
    }
    Ok(buf)
}

fn create_private_dir_all(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// Writes `bytes` to a fresh temp file next to `path`, flushes it to disk, then renames
/// it over `path`, so a crash leaves either the old or the new file, never a torn one.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("{}.tmp", hex_id()));
    let written = (|| -> std::io::Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        sync_dir(path.parent())
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(written?)
}

/// Makes the rename itself durable. Windows has no directory handles to flush;
/// NTFS journals the rename.
#[cfg(unix)]
fn sync_dir(dir: Option<&Path>) -> std::io::Result<()> {
    match dir {
        Some(dir) => fs::File::open(dir)?.sync_all(),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn sync_dir(_dir: Option<&Path>) -> std::io::Result<()> {
    Ok(())
}

fn hex_id() -> String {
    crypto::random_bytes::<8>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn unlock_rejects_oversized_header() {
        let dir = tempfile::tempdir().unwrap();
        let huge = vec![b' '; (MAX_HEADER_BYTES + 64) as usize];
        fs::write(dir.path().join(HEADER_FILE), huge).unwrap();
        let err = Vault::unlock(dir.path(), &SecretString::from("password".to_string()))
            .err()
            .expect("oversized header must fail");
        assert!(matches!(err, VaultError::Corrupt(_)));
    }
}
