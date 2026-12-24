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
    /// Monotonically increasing header revision for rollback protection during sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    epoch: Option<u64>,
    /// AEAD tag over the canonical header fields sealed under `data_key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mac: Option<String>,
    /// AEAD tag over the canonical header fields sealed under the *previous* `data_key`
    /// during a key rotation, allowing synced peers to verify a legitimate rekey.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prev_mac: Option<String>,
}

/// Outcome of verifying a remote `vault.json` update under the local vault's data key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderUpdate {
    /// Authenticated under the current data key (same key, e.g. password rewrap).
    SameKey { epoch: u64 },
    /// Authenticated via `prev_mac` under the current data key (data key was rotated).
    KeyRotated { epoch: u64 },
}

const REKEY_JOURNAL_FILE: &str = ".rekey-journal.json";

#[derive(Serialize, Deserialize)]
struct RekeyJournal {
    staging: String,
    files: Vec<String>,
    committed: bool,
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
        vault.write_header(password, kdf, Some(new_vault_id()), 1)?;
        Ok(vault)
    }

    pub fn unlock(root: &Path, password: &SecretString) -> Result<Self> {
        recover_rekey(root)?;
        let header_bytes = read_bounded_header(&root.join(HEADER_FILE))?;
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
        if let Some(mac_b64) = header.mac.as_deref() {
            let mac_bytes = B64
                .decode(mac_b64)
                .map_err(|_| VaultError::Corrupt("invalid header authentication tag".into()))?;
            crypto::open(&key, &header_aad(&header), &mac_bytes)
                .map_err(|_| VaultError::Corrupt("header authentication failed".into()))?;
        } else if header.epoch.is_some() {
            return Err(VaultError::Corrupt(
                "missing header authentication tag".into(),
            ));
        }
        let vault = Self {
            root: root.to_path_buf(),
            data_key: Zeroizing::new(key),
            on_change: None,
        };
        vault.migrate_trust_files()?;
        Ok(vault)
    }

    /// Re-wraps the data key with a new password and increments the header epoch.
    /// For full data-key rotation (emergency rekey), use `rekey_password`.
    pub fn change_password(&self, new_password: &SecretString, kdf: KdfParams) -> Result<()> {
        let current = self.read_header()?;
        let next_epoch = current.epoch.unwrap_or(0).saturating_add(1);
        self.write_header(new_password, kdf, current.vault_id, next_epoch)?;
        self.changed();
        Ok(())
    }

    /// Generates a new random data key, re-encrypts every item, conflict copy, trust file
    /// and local sync token in a private staging directory with a durable journal, and
    /// commits them with an updated header (`epoch + 1`, authenticated with both `mac`
    /// and `prev_mac`). A crash mid-commit is rolled back or completed automatically on
    /// the next `Vault::unlock`.
    pub fn rekey_password(&mut self, new_password: &SecretString, kdf: KdfParams) -> Result<()> {
        let current_bytes = read_bounded_header(&self.root.join(HEADER_FILE))?;
        let current: Header = serde_json::from_slice(&current_bytes)?;
        let next_epoch = current.epoch.unwrap_or(0).saturating_add(1);
        let new_key = crypto::random_key();

        let mut rel_paths: Vec<(String, &'static str, String)> = Vec::new();
        for root_file in [KNOWN_HOSTS_FILE, RDP_CERTS_FILE, SYNC_TOKEN_FILE] {
            if self.root.join(root_file).is_file()
                && let Some((kind, id)) = VaultPath::parse(root_file).aad()
            {
                rel_paths.push((root_file.to_string(), kind, id));
            }
        }
        for kind in ItemKind::ALL {
            let dir = kind.dir();
            let entries = match fs::read_dir(self.root.join(dir)) {
                Ok(e) => e,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            for entry in entries {
                let name = entry?.file_name();
                let Some(name) = name.to_str() else { continue };
                let rel = format!("{dir}/{name}");
                match VaultPath::parse(&rel) {
                    VaultPath::Item { kind, id } | VaultPath::ConflictCopy { kind, id, .. } => {
                        rel_paths.push((rel, kind.aad_kind(), id));
                    }
                    _ => {}
                }
            }
        }

        let staging_name = format!(".rekey-{}", hex_id());
        let staging = self.root.join(&staging_name);
        let new_dir = staging.join("new");
        let old_dir = staging.join("old");
        create_private_dir_all(&new_dir)?;
        create_private_dir_all(&old_dir)?;
        let staged = (|| -> Result<Vec<String>> {
            let mut written = Vec::with_capacity(rel_paths.len());
            for (rel, aad_kind, id) in &rel_paths {
                let aad = format!("{aad_kind}:{id}");
                let sealed = fs::read(self.root.join(rel))?;
                let plain = crypto::open(&self.data_key, aad.as_bytes(), &sealed)
                    .map_err(|_| VaultError::Corrupt(rel.clone()))?;
                let resealed = crypto::seal(&new_key, aad.as_bytes(), &plain);
                let old_dst = old_dir.join(rel);
                let new_dst = new_dir.join(rel);
                if let Some(parent) = old_dst.parent() {
                    create_private_dir_all(parent)?;
                }
                if let Some(parent) = new_dst.parent() {
                    create_private_dir_all(parent)?;
                }
                atomic_write(&old_dst, &sealed)?;
                atomic_write(&new_dst, &resealed)?;
                written.push(rel.clone());
            }
            atomic_write(&old_dir.join(HEADER_FILE), &current_bytes)?;
            let header = build_header(
                &new_key,
                new_password,
                kdf,
                current.vault_id,
                next_epoch,
                Some(&self.data_key),
            )?;
            atomic_write(
                &new_dir.join(HEADER_FILE),
                &serde_json::to_vec_pretty(&header)?,
            )?;
            Ok(written)
        })();
        let written = match staged {
            Ok(w) => w,
            Err(e) => {
                let _ = fs::remove_dir_all(&staging);
                return Err(e);
            }
        };

        let journal_path = self.root.join(REKEY_JOURNAL_FILE);
        let mut journal = RekeyJournal {
            staging: staging_name,
            files: written.clone(),
            committed: false,
        };
        atomic_write(&journal_path, &serde_json::to_vec(&journal)?)?;

        let commit = (|| -> Result<()> {
            for rel in &written {
                let dst = self.root.join(rel);
                if let Some(parent) = dst.parent() {
                    create_private_dir_all(parent)?;
                }
                let bytes = fs::read(new_dir.join(rel))?;
                atomic_write(&dst, &bytes)?;
            }
            let header_bytes = fs::read(new_dir.join(HEADER_FILE))?;
            atomic_write(&self.root.join(HEADER_FILE), &header_bytes)?;
            Ok(())
        })();
        if let Err(e) = commit {
            recover_rekey(&self.root)?;
            return Err(e);
        }

        journal.committed = true;
        atomic_write(&journal_path, &serde_json::to_vec(&journal)?)?;
        let _ = fs::remove_file(&journal_path);
        sync_dir(Some(&self.root))?;
        let _ = fs::remove_dir_all(&staging);
        sync_dir(Some(&self.root))?;

        self.data_key = new_key;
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

    /// The vault's id, added to `vault.json` first when it is missing. Also ensures
    /// legacy headers get an initial epoch and MAC before sync starts.
    pub fn ensure_vault_id(&self) -> Result<String> {
        let mut header = self.read_header()?;
        let id = header.vault_id.clone().unwrap_or_else(new_vault_id);
        if header.vault_id.is_some() && header.epoch.is_some() && header.mac.is_some() {
            return Ok(id);
        }
        header.vault_id = Some(id.clone());
        if header.epoch.is_none() {
            header.epoch = Some(1);
        }
        header.mac = Some(sign_header(&self.data_key, &header));
        atomic_write(
            &self.root.join(HEADER_FILE),
            &serde_json::to_vec_pretty(&header)?,
        )?;
        self.changed();
        Ok(id)
    }

    /// Current header epoch (0 for legacy headers created before epoch tracking).
    pub fn header_epoch(&self) -> Result<u64> {
        Ok(self.read_header()?.epoch.unwrap_or(0))
    }

    /// Cryptographically verifies a candidate remote `vault.json` under this vault's
    /// data key and returns whether the key stayed the same or was rotated (`prev_mac`).
    /// Fails on oversized/corrupt headers, out-of-bounds KDF parameters, missing MAC, or
    /// invalid MAC.
    pub fn verify_header_update(&self, bytes: &[u8]) -> Result<HeaderUpdate> {
        if bytes.len() as u64 > MAX_HEADER_BYTES {
            return Err(VaultError::Corrupt(
                "vault header exceeds size limit".into(),
            ));
        }
        let header: Header = serde_json::from_slice(bytes)?;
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
        if !header.kdf.within_bounds() {
            return Err(VaultError::Corrupt("kdf out of bounds".into()));
        }
        let mac_b64 = header
            .mac
            .as_deref()
            .ok_or_else(|| VaultError::Corrupt("missing header authentication tag".into()))?;
        let mac_bytes = B64
            .decode(mac_b64)
            .map_err(|_| VaultError::Corrupt("invalid header authentication tag".into()))?;
        let aad = header_aad(&header);
        let epoch = header.epoch.unwrap_or(0);
        if crypto::open(&self.data_key, &aad, &mac_bytes).is_ok() {
            return Ok(HeaderUpdate::SameKey { epoch });
        }
        if let Some(prev_b64) = header.prev_mac.as_deref() {
            let prev_bytes = B64.decode(prev_b64).map_err(|_| {
                VaultError::Corrupt("invalid previous header authentication tag".into())
            })?;
            if crypto::open(&self.data_key, &aad, &prev_bytes).is_ok() {
                return Ok(HeaderUpdate::KeyRotated { epoch });
            }
        }
        Err(VaultError::Corrupt("header authentication failed".into()))
    }

    fn read_header(&self) -> Result<Header> {
        let bytes = read_bounded_header(&self.root.join(HEADER_FILE))?;
        Ok(serde_json::from_slice(&bytes)?)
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
        epoch: u64,
    ) -> Result<()> {
        let header = build_header(&self.data_key, password, kdf, vault_id, epoch, None)?;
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

/// Reads a `vault.json` file with a strict upper size bound (`MAX_HEADER_BYTES`).
pub fn read_bounded_header(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read;
    let file = fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(MAX_HEADER_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_HEADER_BYTES {
        return Err(VaultError::Corrupt(
            "vault header exceeds size limit".into(),
        ));
    }
    Ok(buf)
}

fn header_aad(h: &Header) -> Vec<u8> {
    format!(
        "helix:header:v{}:{}:{}:{}:{}:{}:{}:{}",
        h.version,
        h.vault_id.as_deref().unwrap_or(""),
        h.kdf.m_kib,
        h.kdf.t,
        h.kdf.p,
        h.salt,
        h.wrapped_key,
        h.epoch.unwrap_or(0)
    )
    .into_bytes()
}

fn sign_header(data_key: &[u8; KEY_LEN], h: &Header) -> String {
    B64.encode(crypto::seal(data_key, &header_aad(h), &[]))
}

fn build_header(
    data_key: &[u8; KEY_LEN],
    password: &SecretString,
    kdf: KdfParams,
    vault_id: Option<String>,
    epoch: u64,
    prev_key: Option<&[u8; KEY_LEN]>,
) -> Result<Header> {
    let salt = crypto::random_bytes::<SALT_LEN>();
    let kek = crypto::derive_key(password.expose_secret().as_bytes(), &salt, kdf)?;
    let wrapped = crypto::seal(&kek, DATA_KEY_AAD, data_key);
    let mut header = Header {
        version: FORMAT_VERSION,
        vault_id,
        kdf,
        salt: B64.encode(salt),
        wrapped_key: B64.encode(wrapped),
        epoch: Some(epoch),
        mac: None,
        prev_mac: None,
    };
    header.mac = Some(sign_header(data_key, &header));
    if let Some(prev) = prev_key {
        header.prev_mac = Some(sign_header(prev, &header));
    }
    Ok(header)
}

/// Maximum accepted `.rekey-journal.json` size.
const MAX_JOURNAL_BYTES: u64 = 1024 * 1024;

fn valid_staging_name(name: &str) -> bool {
    let Some(hex) = name.strip_prefix(".rekey-") else {
        return false;
    };
    hex.len() == 16 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_journal_entry(rel: &str) -> bool {
    matches!(
        VaultPath::parse(rel),
        VaultPath::Item { .. }
            | VaultPath::ConflictCopy { .. }
            | VaultPath::KnownHosts
            | VaultPath::RdpCerts
            | VaultPath::SyncToken
    )
}

/// Completes or rolls back an interrupted `rekey_password` transaction left on disk.
/// Fail-closed: validates the staging directory and every listed backup file before
/// writing or deleting anything, leaving backups intact on any validation error.
fn recover_rekey(root: &Path) -> Result<()> {
    use std::io::Read;
    let journal_path = root.join(REKEY_JOURNAL_FILE);
    let file = match fs::File::open(&journal_path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_JOURNAL_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_JOURNAL_BYTES {
        return Err(VaultError::Corrupt(
            "rekey journal exceeds size limit".into(),
        ));
    }
    let journal: RekeyJournal = serde_json::from_slice(&bytes)?;
    if !valid_staging_name(&journal.staging) {
        return Err(VaultError::Corrupt(
            "invalid rekey journal staging path".into(),
        ));
    }
    let staging = root.join(&journal.staging);
    let source = staging.join(if journal.committed { "new" } else { "old" });
    if !source.is_dir() {
        return Err(VaultError::Corrupt(
            "rekey backup directory is missing".into(),
        ));
    }
    // Validate every path and verify every required backup file exists before mutating live files.
    for rel in &journal.files {
        if !valid_journal_entry(rel) {
            return Err(VaultError::Corrupt("invalid rekey journal entry".into()));
        }
        if !source.join(rel).is_file() {
            return Err(VaultError::Corrupt(format!(
                "missing rekey backup file: {rel}"
            )));
        }
    }
    if !source.join(HEADER_FILE).is_file() {
        return Err(VaultError::Corrupt("missing rekey backup header".into()));
    }
    for rel in journal
        .files
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(HEADER_FILE))
    {
        let dst = root.join(rel);
        if let Some(parent) = dst.parent() {
            create_private_dir_all(parent)?;
        }
        let data = fs::read(source.join(rel))?;
        atomic_write(&dst, &data)?;
    }
    fs::remove_file(&journal_path)?;
    sync_dir(Some(root))?;
    let _ = fs::remove_dir_all(&staging);
    sync_dir(Some(root))?;
    Ok(())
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

    #[test]
    fn verify_header_update_rejects_tampered_and_accepts_legitimate() {
        let dir = tempfile::tempdir().unwrap();
        let pw1 = SecretString::from("password-one".to_string());
        let pw2 = SecretString::from("password-two".to_string());
        let vault = Vault::create(dir.path(), &pw1, KdfParams::INSECURE_FAST).unwrap();
        assert_eq!(vault.header_epoch().unwrap(), 1);

        vault
            .change_password(&pw2, KdfParams::INSECURE_FAST)
            .unwrap();
        let updated = fs::read(dir.path().join(HEADER_FILE)).unwrap();
        assert_eq!(
            vault.verify_header_update(&updated).unwrap(),
            HeaderUpdate::SameKey { epoch: 2 }
        );

        // Tamper with a field (epoch or wrapped_key) -> MAC must fail.
        let mut tampered: serde_json::Value = serde_json::from_slice(&updated).unwrap();
        tampered["epoch"] = serde_json::json!(99);
        let tampered_bytes = serde_json::to_vec(&tampered).unwrap();
        assert!(vault.verify_header_update(&tampered_bytes).is_err());

        // Missing MAC -> must fail.
        let mut stripped: serde_json::Value = serde_json::from_slice(&updated).unwrap();
        stripped.as_object_mut().unwrap().remove("mac");
        let stripped_bytes = serde_json::to_vec(&stripped).unwrap();
        assert!(vault.verify_header_update(&stripped_bytes).is_err());
    }

    #[test]
    fn unlock_verifies_header_mac_and_rejects_stripped_epoch_header() {
        let dir = tempfile::tempdir().unwrap();
        let pw = SecretString::from("password-one".to_string());
        let _vault = Vault::create(dir.path(), &pw, KdfParams::INSECURE_FAST).unwrap();
        let raw = fs::read(dir.path().join(HEADER_FILE)).unwrap();

        // Tampering with epoch while wrapped_key stays valid must fail unlock.
        let mut tampered: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        tampered["epoch"] = serde_json::json!(99);
        fs::write(
            dir.path().join(HEADER_FILE),
            serde_json::to_vec(&tampered).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            Vault::unlock(dir.path(), &pw).err(),
            Some(VaultError::Corrupt(_))
        ));

        // Stripping MAC while epoch is present must also fail unlock.
        let mut stripped: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        stripped.as_object_mut().unwrap().remove("mac");
        fs::write(
            dir.path().join(HEADER_FILE),
            serde_json::to_vec(&stripped).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            Vault::unlock(dir.path(), &pw).err(),
            Some(VaultError::Corrupt(_))
        ));

        // Legacy header without epoch and without mac remains unlockable.
        let mut legacy: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        legacy.as_object_mut().unwrap().remove("mac");
        legacy.as_object_mut().unwrap().remove("epoch");
        fs::write(
            dir.path().join(HEADER_FILE),
            serde_json::to_vec(&legacy).unwrap(),
        )
        .unwrap();
        assert!(Vault::unlock(dir.path(), &pw).is_ok());
    }

    #[test]
    fn rekey_password_rotates_data_key_conflict_copies_and_sets_prev_mac() {
        let dir = tempfile::tempdir().unwrap();
        let pw1 = SecretString::from("old-password".to_string());
        let pw2 = SecretString::from("new-password".to_string());
        let mut vault = Vault::create(dir.path(), &pw1, KdfParams::INSECURE_FAST).unwrap();
        let peer = Vault::unlock(dir.path(), &pw1).unwrap();
        let node = helix_core::Node {
            id: NodeId::new(),
            parent: None,
            name: "prod".into(),
            tags: vec![],
            kind: helix_core::NodeKind::LocalShell {
                dialect: helix_core::ShellDialect::Bash,
            },
        };
        vault.save_node(&node).unwrap();
        // Create a conflict copy for the same node.
        let conflict_rel = ItemKind::Node.conflict_path(&node.id.to_string(), 1700000000);
        let conflict_sealed = vault
            .seal("node", &node.id.to_string(), 1700000000, &node)
            .unwrap();
        atomic_write(&dir.path().join(&conflict_rel), &conflict_sealed).unwrap();
        vault
            .save_known_hosts("example.com ssh-ed25519 AAAA")
            .unwrap();
        let old_key = vault.data_key.clone();

        vault
            .rekey_password(&pw2, KdfParams::INSECURE_FAST)
            .unwrap();
        assert_ne!(*vault.data_key, *old_key);
        assert_eq!(vault.header_epoch().unwrap(), 2);

        // Peer holding the old data key recognizes the header as a valid KeyRotated update.
        let rotated_header = fs::read(dir.path().join(HEADER_FILE)).unwrap();
        assert_eq!(
            peer.verify_header_update(&rotated_header).unwrap(),
            HeaderUpdate::KeyRotated { epoch: 2 }
        );

        // Old password no longer unlocks; new password unlocks and reads items + conflict copies.
        assert!(Vault::unlock(dir.path(), &pw1).is_err());
        let unlocked = Vault::unlock(dir.path(), &pw2).unwrap();
        assert_eq!(unlocked.load_nodes().unwrap().len(), 1);
        assert_eq!(unlocked.conflict_copies().unwrap().len(), 1);
        assert_eq!(unlocked.conflict_copies().unwrap()[0].name, "prod");
        assert_eq!(
            unlocked.known_hosts().unwrap(),
            "example.com ssh-ed25519 AAAA"
        );

        // Old data key cannot decrypt either the node or the re-encrypted conflict copy.
        let aad = format!("node:{}", node.id);
        let sealed_node =
            fs::read(dir.path().join(ItemKind::Node.path(&node.id.to_string()))).unwrap();
        let sealed_conflict = fs::read(dir.path().join(&conflict_rel)).unwrap();
        assert!(crypto::open(&old_key, aad.as_bytes(), &sealed_node).is_err());
        assert!(crypto::open(&old_key, aad.as_bytes(), &sealed_conflict).is_err());
    }

    #[test]
    fn unlock_recovers_interrupted_rekey_rollback_and_commit() {
        let dir = tempfile::tempdir().unwrap();
        let pw1 = SecretString::from("old-password".to_string());
        let vault = Vault::create(dir.path(), &pw1, KdfParams::INSECURE_FAST).unwrap();
        let node = helix_core::Node {
            id: NodeId::new(),
            parent: None,
            name: "alpha".into(),
            tags: vec![],
            kind: helix_core::NodeKind::LocalShell {
                dialect: helix_core::ShellDialect::Bash,
            },
        };
        vault.save_node(&node).unwrap();
        let node_rel = ItemKind::Node.path(&node.id.to_string());
        let old_node = fs::read(dir.path().join(&node_rel)).unwrap();
        let old_header = fs::read(dir.path().join(HEADER_FILE)).unwrap();

        // Simulate a crash mid-commit (committed: false): live node overwritten with garbage
        // (different key), while old backup + journal exist.
        let staging_name = ".rekey-0123456789abcdef";
        let staging = dir.path().join(staging_name);
        create_private_dir_all(&staging.join("old/nodes")).unwrap();
        create_private_dir_all(&staging.join("new/nodes")).unwrap();
        fs::write(staging.join("old").join(&node_rel), &old_node).unwrap();
        fs::write(staging.join("old").join(HEADER_FILE), &old_header).unwrap();
        fs::write(dir.path().join(&node_rel), b"corrupted-by-partial-rekey").unwrap();
        let journal = RekeyJournal {
            staging: staging_name.into(),
            files: vec![node_rel.clone()],
            committed: false,
        };
        fs::write(
            dir.path().join(REKEY_JOURNAL_FILE),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();

        // Next unlock must roll back cleanly to the old vault and remove the journal/staging.
        let recovered = Vault::unlock(dir.path(), &pw1).unwrap();
        assert_eq!(recovered.load_nodes().unwrap().len(), 1);
        assert_eq!(recovered.load_nodes().unwrap()[0].name, "alpha");
        assert!(!dir.path().join(REKEY_JOURNAL_FILE).exists());
        assert!(!staging.exists());

        // Simulate a crash after commit (committed: true): new backup must be re-applied cleanly.
        let pw2 = SecretString::from("new-password".to_string());
        let mut v2 = Vault::unlock(dir.path(), &pw1).unwrap();
        v2.rekey_password(&pw2, KdfParams::INSECURE_FAST).unwrap();
        let new_node = fs::read(dir.path().join(&node_rel)).unwrap();
        let new_header = fs::read(dir.path().join(HEADER_FILE)).unwrap();
        let staging2 = dir.path().join(".rekey-fedcba9876543210");
        create_private_dir_all(&staging2.join("new/nodes")).unwrap();
        fs::write(staging2.join("new").join(&node_rel), &new_node).unwrap();
        fs::write(staging2.join("new").join(HEADER_FILE), &new_header).unwrap();
        fs::write(dir.path().join(&node_rel), b"torn-after-commit").unwrap();
        let journal2 = RekeyJournal {
            staging: ".rekey-fedcba9876543210".into(),
            files: vec![node_rel.clone()],
            committed: true,
        };
        fs::write(
            dir.path().join(REKEY_JOURNAL_FILE),
            serde_json::to_vec(&journal2).unwrap(),
        )
        .unwrap();
        let recovered2 = Vault::unlock(dir.path(), &pw2).unwrap();
        assert_eq!(recovered2.load_nodes().unwrap()[0].name, "alpha");
        assert!(!dir.path().join(REKEY_JOURNAL_FILE).exists());
        assert!(!staging2.exists());
    }

    #[test]
    fn recover_rekey_fails_closed_on_missing_backup_or_invalid_entry() {
        let dir = tempfile::tempdir().unwrap();
        let pw1 = SecretString::from("old-password".to_string());
        let _vault = Vault::create(dir.path(), &pw1, KdfParams::INSECURE_FAST).unwrap();

        // Missing backup file -> must fail closed and keep journal intact.
        let staging = dir.path().join(".rekey-0011223344556677");
        create_private_dir_all(&staging.join("old")).unwrap();
        let journal = RekeyJournal {
            staging: ".rekey-0011223344556677".into(),
            files: vec![KNOWN_HOSTS_FILE.into()],
            committed: false,
        };
        fs::write(
            dir.path().join(REKEY_JOURNAL_FILE),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            Vault::unlock(dir.path(), &pw1).err(),
            Some(VaultError::Corrupt(_))
        ));
        assert!(dir.path().join(REKEY_JOURNAL_FILE).exists());

        // Non-VaultPath entry -> must also fail closed.
        let bad_journal = RekeyJournal {
            staging: ".rekey-0011223344556677".into(),
            files: vec!["arbitrary.txt".into()],
            committed: false,
        };
        fs::write(
            dir.path().join(REKEY_JOURNAL_FILE),
            serde_json::to_vec(&bad_journal).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            Vault::unlock(dir.path(), &pw1).err(),
            Some(VaultError::Corrupt(_))
        ));
    }
}
