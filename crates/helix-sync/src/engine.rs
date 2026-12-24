//! The sync cycle on a vault folder that is also a Git work tree: turning sync on,
//! cloning a vault from a remote, and syncing (commit, fetch, merge, push).
//!
//! Everything here blocks; run it off the async workers. The remote URL is passed per
//! call and never stored in `.git/config`.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use helix_vault::{
    FOLDER_MARKER, HEADER_FILE, HeaderUpdate, ItemKind, Vault, VaultError, VaultPath, atomic_write,
    read_bounded_header,
};
use secrecy::SecretString;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError, NETWORK_TIMEOUT};
use crate::merge::{self, Crypt, ItemRef, MergeError, Report, Tree};

/// No conversion of any kind: `.enc` files are binary, and attributes a remote commits
/// (`working-tree-encoding`, `ident`, a `filter`) must not change their bytes.
pub const GITATTRIBUTES: &str = "* -text -ident -filter -working-tree-encoding\n";
/// Temp files, rekey staging/journals, conflict copies and the token stay on this device.
pub const GITIGNORE: &str =
    "*.tmp\n*.conflict-*\n.rekey-*\nsync_token.enc\n/known_hosts\n/rdp_certs\n";
pub const COMMIT_MESSAGE: &str = "Helix sync";
/// Where a fetch puts the remote's `main`.
pub const REMOTE_REF: &str = "refs/remotes/helix/main";
/// A rejected push goes back to the fetch at most this often.
pub const PUSH_RETRIES: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(
        "This repository holds a different vault. Use an empty repository, or clone this one from the unlock screen."
    )]
    ForeignVault,
    #[error("Another device kept pushing; try again.")]
    Rejected,
    /// A clone from a repository without a Helix vault in it.
    #[error("This repository holds no Helix vault.")]
    NoVault,
    #[error("The vault is locked")]
    Locked,
    #[error("wrong master password")]
    WrongPassword,
    /// An item folder the last sync had files in is gone from the vault folder.
    #[error(
        "The {0} folder is missing from the vault folder or was recreated. Sync stopped so its items are not deleted on every device: restore the folder, or clone the vault again from the unlock screen."
    )]
    MissingFolder(&'static str),
    #[error("The remote repository contains unsafe entries: {0}")]
    UnsafeRemote(String),
    #[error("The remote vault header failed authentication or rollback checks: {0}")]
    InvalidHeader(String),
    #[error(
        "The vault encryption key was rotated on another device. Clone the vault again with the new master password to continue syncing."
    )]
    KeyRotated,
    #[error("{0}")]
    Vault(String),
    #[error("{0}")]
    Io(String),
}

impl From<VaultError> for SyncError {
    fn from(e: VaultError) -> Self {
        match e {
            VaultError::WrongPassword => SyncError::WrongPassword,
            e => SyncError::Vault(e.to_string()),
        }
    }
}

impl From<std::io::Error> for SyncError {
    fn from(e: std::io::Error) -> Self {
        SyncError::Io(e.to_string())
    }
}

impl From<MergeError> for SyncError {
    fn from(e: MergeError) -> Self {
        match e {
            MergeError::ForeignVault => SyncError::ForeignVault,
        }
    }
}

pub type Result<T> = std::result::Result<T, SyncError>;

/// Access to the unlocked vault, serialized with every other use of it (the app's vault
/// lock). The merge phase runs inside it, fetch and push outside.
pub trait VaultAccess {
    /// Runs `f` while nothing else uses the vault; `Locked` when the vault is locked.
    fn with_vault<T>(&self, f: impl FnOnce(&Vault) -> Result<T>) -> Result<T>;
}

impl VaultAccess for Mutex<Option<Vault>> {
    fn with_vault<T>(&self, f: impl FnOnce(&Vault) -> Result<T>) -> Result<T> {
        let guard = self.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(vault) => f(vault),
            None => Err(SyncError::Locked),
        }
    }
}

/// Where to sync with.
#[derive(Debug, Clone)]
pub struct Remote {
    /// `https://…` (a `file://` URL only with `Git::allow_file_protocol`).
    pub url: String,
    pub token: Option<SecretString>,
}

/// Points in the cycle a test can hook into, outside the vault lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The fetch finished; the merge phase is next.
    Fetched,
    /// Right before each push attempt.
    BeforePush,
}

pub type PhaseHook = Arc<dyn Fn(Phase) + Send + Sync>;

/// What a sync did: the `vault-synced` event.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SyncReport {
    /// Synced files that came in from the remote.
    pub pulled: usize,
    /// Synced files that went out to the remote.
    pub pushed: usize,
    pub conflicts: usize,
    pub restored: Vec<ItemRef>,
    pub password_changed: bool,
    /// Ids of the items the sync changed locally.
    pub changed_ids: Vec<String>,
    pub unreadable: Vec<String>,
}

impl SyncReport {
    fn absorb(&mut self, report: Report) {
        self.pulled += report.pulled;
        self.conflicts += report.conflicts;
        self.password_changed |= report.password_changed;
        let restored: BTreeSet<ItemRef> = self.restored.drain(..).chain(report.restored).collect();
        self.restored = restored.into_iter().collect();
        let ids: BTreeSet<String> = self
            .changed_ids
            .drain(..)
            .chain(report.changed_ids)
            .collect();
        self.changed_ids = ids.into_iter().collect();
        let bad: BTreeSet<String> = self.unreadable.drain(..).chain(report.unreadable).collect();
        self.unreadable = bad.into_iter().collect();
    }
}

/// Runs the cycle with one git runner. One sync at a time per engine.
pub struct Engine {
    git: Git,
    hook: Option<PhaseHook>,
    running: Mutex<()>,
}

impl Engine {
    pub fn new(git: Git) -> Self {
        Self {
            git,
            hook: None,
            running: Mutex::new(()),
        }
    }

    /// Only for tests: called at each `Phase`, outside the vault lock.
    pub fn with_phase_hook(mut self, hook: PhaseHook) -> Self {
        self.hook = Some(hook);
        self
    }

    pub fn git(&self) -> &Git {
        &self.git
    }

    /// Acquires exclusive ownership of the sync cycle, waiting for any in-flight sync
    /// to finish and blocking new ones until the guard drops.
    pub fn lock_exclusive(&self) -> std::sync::MutexGuard<'_, ()> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn phase(&self, phase: Phase) {
        if let Some(hook) = &self.hook {
            hook(phase);
        }
    }

    /// Turns sync on: makes the vault folder a repository (once), gives the vault an id,
    /// commits it and pushes to an empty remote, or syncs with a remote that holds the
    /// same vault. A remote with another (or no) vault is refused.
    pub fn enable(
        &self,
        access: &impl VaultAccess,
        remote: &Remote,
        cancel: &CancellationToken,
    ) -> Result<SyncReport> {
        let _one = self.running.lock().unwrap_or_else(|e| e.into_inner());
        self.git.version()?;
        let repo = access.with_vault(|vault| {
            let repo = self.repo(vault.root());
            if !vault.root().join(".git").exists() {
                repo.git(&["init", "-q"])?;
            }
            vault.ensure_vault_id()?;
            repo.prepare()?;
            repo.commit_all()?;
            Ok(repo)
        })?;
        let listed = self.git.run_network(
            &repo.dir,
            &["ls-remote", &remote.url],
            remote.token.as_ref(),
            cancel,
        )?;
        let refs = listed.text();
        if refs.is_empty() {
            let head = repo
                .head()?
                .ok_or(SyncError::Vault("nothing to push".into()))?;
            self.phase(Phase::BeforePush);
            repo.push(remote, cancel)?;
            return Ok(SyncReport {
                pushed: count(&repo.paths(&head)?).0,
                ..SyncReport::default()
            });
        }
        if !refs.lines().any(|l| l.ends_with("\trefs/heads/main")) {
            return Err(SyncError::ForeignVault);
        }
        self.cycle(access, &repo, remote, cancel)
    }

    /// One sync: commit local changes, fetch, merge (or fast-forward), push; a rejected
    /// push starts over at the fetch, at most `PUSH_RETRIES` times.
    pub fn sync(
        &self,
        access: &impl VaultAccess,
        remote: &Remote,
        cancel: &CancellationToken,
    ) -> Result<SyncReport> {
        let _one = self.running.lock().unwrap_or_else(|e| e.into_inner());
        self.git.version()?;
        let repo = access.with_vault(|vault| {
            // Without its own `.git`, git would use a repository in a parent folder.
            if !vault.root().join(".git").is_dir() {
                return Err(SyncError::Vault(
                    "The vault folder is not a Git repository. Turn sync off and on again.".into(),
                ));
            }
            Ok(self.repo(vault.root()))
        })?;
        self.cycle(access, &repo, remote, cancel)
    }

    fn cycle(
        &self,
        access: &impl VaultAccess,
        repo: &Repo<'_>,
        remote: &Remote,
        cancel: &CancellationToken,
    ) -> Result<SyncReport> {
        let mut report = SyncReport::default();
        // 1. Under the lock: commit what changed locally.
        access.with_vault(|_| {
            repo.prepare()?;
            repo.commit_all()
        })?;
        for _ in 0..=PUSH_RETRIES {
            // 2. Without the lock: fetch. Editing goes on meanwhile.
            let remote_head = repo.fetch(remote, cancel)?;
            self.phase(Phase::Fetched);
            // 3. Under the lock: commit edits made during the fetch, then merge.
            access.with_vault(|vault| {
                if cancel.is_cancelled() {
                    return Err(GitError::Cancelled.into());
                }
                repo.commit_all()?;
                if let Some(remote_head) = &remote_head {
                    report.absorb(integrate(repo, vault, remote_head)?);
                }
                Ok(())
            })?;
            // 4. Without the lock: push what the remote does not have yet.
            let Some(head) = repo.head()? else {
                return Ok(report);
            };
            if let Some(remote_head) = &remote_head
                && repo.is_ancestor(&head, remote_head)?
            {
                return Ok(report);
            }
            report.pushed = match &remote_head {
                Some(remote_head) => count(&repo.diff(remote_head, &head)?).0,
                None => count(&repo.paths(&head)?).0,
            };
            self.phase(Phase::BeforePush);
            match repo.push(remote, cancel) {
                Ok(()) => return Ok(report),
                Err(SyncError::Git(GitError::Rejected)) => continue,
                Err(e) => return Err(e),
            }
        }
        Err(SyncError::Rejected)
    }

    /// Clones the vault at `remote` into a temporary folder next to `vault_dir` and
    /// unlocks it with `password`. Nothing at `vault_dir` changes until `install`; on any
    /// failure (or when dropped) the temporary folder is removed.
    pub fn clone_vault(
        &self,
        vault_dir: &Path,
        remote: &Remote,
        password: &SecretString,
        cancel: &CancellationToken,
    ) -> Result<Cloned> {
        self.git.version()?;
        let (parent, name) = split(vault_dir)?;
        std::fs::create_dir_all(&parent)?;
        let temp = parent.join(format!("{name}.clone-{}", stamp()));
        create_private_dir(&temp)?;
        let mut cloned = Cloned {
            dir: Some(temp.clone()),
            vault: None,
        };
        let repo = self.repo(&temp);
        repo.git(&["init", "-q"])?;
        repo.write_settings()?;
        if repo.fetch(remote, cancel)?.is_none() {
            return Err(SyncError::NoVault);
        }
        repo.validate_tree(REMOTE_REF)?;
        repo.git(&["reset", "-q", "--hard", REMOTE_REF])?;
        // Files the sync does not carry (a token, conflict copies, temp files) are not
        // taken over; drop them from both disk and the Git index so a later sync can
        // never commit a newly written local `sync_token.enc`.
        let mut drop_from_index = Vec::new();
        for path in repo.paths(REMOTE_REF)? {
            if !is_stageable(&path) {
                drop_from_index.push(path.clone());
                match std::fs::remove_file(temp.join(&path)) {
                    Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
            }
        }
        repo.unstage_paths(&drop_from_index)?;
        repo.write_settings()?;
        let header =
            read_bounded_header(&temp.join(HEADER_FILE)).map_err(|_| SyncError::NoVault)?;
        if merge::header_vault_id(&header).is_none() {
            return Err(SyncError::NoVault);
        }
        cloned.vault = Some(Vault::unlock(&temp, password)?);
        Ok(cloned)
    }

    fn repo<'a>(&'a self, dir: &Path) -> Repo<'a> {
        Repo {
            git: &self.git,
            dir: dir.to_path_buf(),
        }
    }
}

/// A cloned, unlocked vault in a temporary folder, waiting to replace the vault folder.
pub struct Cloned {
    dir: Option<PathBuf>,
    vault: Option<Vault>,
}

impl Cloned {
    pub fn vault(&self) -> &Vault {
        self.vault
            .as_ref()
            .expect("a clone holds its vault until installed")
    }

    /// Moves the folder at `vault_dir` (if any) to `<name>.bak-<ts>`, never deleting it,
    /// and the clone into its place. Returns the vault at `vault_dir` and the backup.
    pub fn install(mut self, vault_dir: &Path) -> Result<(Vault, Option<PathBuf>)> {
        let temp = self.dir.clone().expect("not installed yet");
        let (parent, name) = split(vault_dir)?;
        let backup = if vault_dir.exists() {
            let backup = parent.join(format!("{name}.bak-{}", stamp()));
            std::fs::rename(vault_dir, &backup)?;
            Some(backup)
        } else {
            None
        };
        if let Err(e) = std::fs::rename(&temp, vault_dir) {
            if let Some(backup) = &backup {
                let _ = std::fs::rename(backup, vault_dir);
            }
            return Err(e.into());
        }
        self.dir = None;
        let vault = self.vault.take().expect("a clone holds its vault");
        Ok((vault.moved_to(vault_dir), backup))
    }
}

impl Drop for Cloned {
    fn drop(&mut self) {
        // Not installed: the vault goes first, then its folder.
        self.vault = None;
        if let Some(dir) = self.dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Opens and seals with the unlocked vault's data key.
struct VaultCrypt<'a>(&'a Vault);

impl Crypt for VaultCrypt<'_> {
    fn open<T: DeserializeOwned>(&self, kind: &str, id: &str, bytes: &[u8]) -> Option<(i64, T)> {
        self.0.open_sealed(kind, id, bytes).ok()
    }

    fn seal<T: Serialize>(&self, kind: &str, id: &str, updated_at: i64, data: &T) -> Vec<u8> {
        self.0
            .seal(kind, id, updated_at, data)
            .expect("trust files serialize to JSON")
    }
}

/// Brings in `remote_head` (fetched to `REMOTE_REF`) under the vault lock, with local
/// changes already committed: nothing when the remote is not newer, a fast-forward when
/// the local branch is behind, else Helix's own merge.
fn integrate(repo: &Repo<'_>, vault: &Vault, remote_head: &str) -> Result<Report> {
    repo.validate_tree(remote_head)?;
    let remote_header = repo.show(remote_head, HEADER_FILE)?;
    let remote_id = remote_header.as_deref().and_then(merge::header_vault_id);
    if remote_id.is_none() || remote_id != vault.vault_id()? {
        return Err(SyncError::ForeignVault);
    }
    let Some(head) = repo.head()? else {
        // Nothing local yet (not reached after `enable`): take the remote as it is.
        repo.git(&["reset", "-q", "--hard", REMOTE_REF])?;
        return Ok(Report::default());
    };
    if repo.is_ancestor(remote_head, &head)? {
        return Ok(Report::default());
    }
    // Cryptographically authenticate any remote header change and block rollbacks
    // before touching HEAD or the work tree.
    let local_header = repo.show(&head, HEADER_FILE)?;
    if remote_header != local_header {
        let remote_bytes = remote_header
            .as_deref()
            .ok_or_else(|| SyncError::InvalidHeader("missing remote header".into()))?;
        let update = vault
            .verify_header_update(remote_bytes)
            .map_err(|e| SyncError::InvalidHeader(e.to_string()))?;
        let local_epoch = vault.header_epoch()?;
        let remote_epoch = match update {
            HeaderUpdate::SameKey { epoch } | HeaderUpdate::KeyRotated { epoch } => epoch,
        };
        if remote_epoch <= local_epoch {
            return Err(SyncError::InvalidHeader(format!(
                "remote epoch {remote_epoch} is not newer than local epoch {local_epoch}"
            )));
        }
        if matches!(update, HeaderUpdate::KeyRotated { .. }) {
            return Err(SyncError::KeyRotated);
        }
    }
    let changed = repo.diff(&head, remote_head)?;
    // A fast-forward takes the remote's files as they are, so only when it changes
    // nothing but vault files and each of them opens; anything else goes through the
    // merge, which keeps the local state of other paths (and never touches the local
    // `sync_token.enc`) and keeps a readable local version over one that does not open.
    if repo.is_ancestor(&head, remote_head)?
        && changed.iter().all(|p| merge::is_synced(p))
        && all_open(repo, vault, remote_head, &changed)?
    {
        let old_header = repo.show(&head, HEADER_FILE)?;
        repo.git(&["merge", "-q", "--ff-only", REMOTE_REF])?;
        let (pulled, changed_ids) = count(&changed);
        let password_changed = match (old_header, remote_header) {
            (Some(old), Some(new)) => merge::key_wrap_differs(&old, &new),
            _ => false,
        };
        return Ok(Report {
            pulled,
            changed_ids,
            password_changed,
            ..Report::default()
        });
    }
    let base = repo.merge_base(&head, remote_head)?;
    let mut args = vec!["merge", "-q", "--no-ff", "--no-commit", "-s", "ours"];
    if base.is_none() {
        args.push("--allow-unrelated-histories");
    }
    args.push(REMOTE_REF);
    repo.git(&args)?;
    let report = match write_merge(repo, vault, base.as_deref(), &head, remote_head) {
        Ok(report) => report,
        Err(e) => {
            // Files written so far are valid versions; the next sync commits and
            // merges them again.
            let _ = repo.git(&["merge", "--quit"]);
            return Err(e);
        }
    };
    // MERGE_HEAD is set: the commit gets both parents.
    repo.stage_synced()?;
    repo.git(&["commit", "-q", "-m", COMMIT_MESSAGE])?;
    Ok(report)
}

/// Whether the versions of `paths` in `rev` all open (a path `rev` lacks has nothing to
/// open).
fn all_open(repo: &Repo<'_>, vault: &Vault, rev: &str, paths: &[String]) -> Result<bool> {
    let names: Vec<String> = paths.iter().map(|p| format!("{rev}:{p}")).collect();
    let blobs = repo.batch(&names)?;
    let crypt = VaultCrypt(vault);
    Ok(paths
        .iter()
        .zip(blobs)
        .all(|(path, blob)| blob.is_none_or(|bytes| merge::opens(&crypt, path, &bytes))))
}

/// Merges the three trees and writes the conflict copies, then the outcome, into the
/// work tree, each file with `atomic_write`.
fn write_merge(
    repo: &Repo<'_>,
    vault: &Vault,
    base: Option<&str>,
    head: &str,
    remote_head: &str,
) -> Result<Report> {
    let base = match base {
        Some(base) => repo.tree(base)?,
        None => Tree::new(),
    };
    let merged = merge::merge(
        &base,
        &repo.tree(head)?,
        &repo.tree(remote_head)?,
        &VaultCrypt(vault),
        now(),
    )?;
    // Copies first: a winner written before a copy that then fails replaces the losing
    // local version with nothing left of it.
    for (item, at, bytes) in &merged.copies {
        vault.write_conflict_copy(item.kind, &item.id, *at, bytes)?;
    }
    for (path, change) in &merged.changes {
        let file = vault.root().join(path);
        match change {
            Some(bytes) => {
                if let Some(dir) = file.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                atomic_write(&file, bytes)?;
            }
            None => match std::fs::remove_file(&file) {
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            },
        }
    }
    Ok(merged.report)
}

/// How many paths are synced vault files, and the item ids among them.
fn count(paths: &[String]) -> (usize, Vec<String>) {
    let mut n = 0;
    let mut ids = Vec::new();
    for path in paths {
        match VaultPath::parse(path) {
            VaultPath::Item { id, .. } => {
                n += 1;
                ids.push(id);
            }
            VaultPath::Header | VaultPath::KnownHosts | VaultPath::RdpCerts => n += 1,
            _ => {}
        }
    }
    ids.sort();
    ids.dedup();
    (n, ids)
}

/// The vault folder as a Git work tree.
struct Repo<'a> {
    git: &'a Git,
    dir: PathBuf,
}

impl Repo<'_> {
    fn git(&self, args: &[&str]) -> Result<crate::git::GitOutput> {
        Ok(self.git.run(&self.dir, args)?)
    }

    /// Readies the work tree at the start of a cycle, under the vault lock: Helix's own
    /// Git settings, a lock file a crashed git left behind, a half-finished merge.
    fn prepare(&self) -> Result<()> {
        self.write_settings()?;
        self.clear_stale_lock()?;
        self.recover()
    }

    /// `.gitattributes` and `.gitignore`, and the same rules in `.git/info`, which a
    /// remote cannot change and which win over the committed files.
    fn write_settings(&self) -> Result<()> {
        write_if_changed(&self.dir.join(".gitattributes"), GITATTRIBUTES)?;
        write_if_changed(&self.dir.join(".gitignore"), GITIGNORE)?;
        let info = self.dir.join(".git").join("info");
        std::fs::create_dir_all(&info)?;
        write_if_changed(&info.join("attributes"), GITATTRIBUTES)?;
        write_if_changed(&info.join("exclude"), GITIGNORE)?;
        Ok(())
    }

    /// Removes `.git/index.lock` when it is older than the network timeout: no git of
    /// this engine runs (one cycle at a time), so a crash left it, and every git command
    /// would fail on it. A younger one may belong to the user's own git and stays.
    fn clear_stale_lock(&self) -> Result<()> {
        let lock = self.dir.join(".git").join("index.lock");
        let Ok(meta) = std::fs::metadata(&lock) else {
            return Ok(());
        };
        let age = meta.modified().ok().and_then(|at| at.elapsed().ok());
        if age.is_some_and(|age| age > NETWORK_TIMEOUT) {
            match std::fs::remove_file(&lock) {
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }

    /// Ends a merge a crash left half done (`MERGE_HEAD`), keeping the files as they
    /// are; the next commit takes them as local changes.
    fn recover(&self) -> Result<()> {
        if self.dir.join(".git").join("MERGE_HEAD").exists() {
            self.git(&["merge", "--quit"])?;
        }
        Ok(())
    }

    /// `git add -A` and a commit when anything changed. A lost item folder stops it: the
    /// vault reads a missing folder as empty, so the commit would delete all its items on
    /// every device. Lost means `HEAD` has files in it and the disk has no folder, or
    /// `HEAD` has its marker and the disk has not (a save made the folder again).
    /// (Deleting the last item keeps the folder, and git only removes a folder `HEAD` has
    /// no files in.)
    fn commit_all(&self) -> Result<()> {
        let head = self.head()?;
        if head.is_some() {
            for kind in ItemKind::ALL {
                let dir = kind.dir();
                let marker = format!("{dir}/{FOLDER_MARKER}");
                let lost = (!self.dir.join(dir).is_dir()
                    && self.rev(&format!("HEAD:{dir}"))?.is_some())
                    || (!self.dir.join(&marker).is_file()
                        && self.rev(&format!("HEAD:{marker}"))?.is_some());
                if lost {
                    return Err(SyncError::MissingFolder(dir));
                }
            }
        }
        for kind in ItemKind::ALL {
            let marker = self.dir.join(kind.dir()).join(FOLDER_MARKER);
            if self.dir.join(kind.dir()).is_dir() && !marker.is_file() {
                std::fs::write(marker, "")?;
            }
        }
        self.stage_synced()?;
        let staged = self
            .git
            .run_status(&self.dir, &["diff", "--cached", "--quiet"])?;
        if staged.status == Some(1) || head.is_none() {
            self.git(&["commit", "-q", "--allow-empty", "-m", COMMIT_MESSAGE])?;
        }
        Ok(())
    }

    /// Stages only allowed vault paths (plus `.gitattributes`/`.gitignore`) and evicts
    /// any forbidden local-only files (such as `sync_token.enc`) from the Git index.
    fn stage_synced(&self) -> Result<()> {
        self.git(&[
            "rm",
            "--cached",
            "-q",
            "--ignore-unmatch",
            "--",
            "sync_token.enc",
            "known_hosts",
            "rdp_certs",
        ])?;
        let mut paths: BTreeSet<String> = BTreeSet::new();
        // Existing tracked files that are allowed (captures deletions too).
        let tracked = self.git(&["ls-files", "-z"])?;
        for path in split_z(&tracked.stdout) {
            if is_stageable(&path) {
                paths.insert(path);
            }
        }
        // Allowed files currently on disk (never following symlinks).
        for root_file in [
            ".gitattributes",
            ".gitignore",
            HEADER_FILE,
            "known_hosts.enc",
            "rdp_certs.enc",
        ] {
            if is_regular_file(&self.dir.join(root_file)) {
                paths.insert(root_file.to_string());
            }
        }
        for kind in ItemKind::ALL {
            let dir = kind.dir();
            let Ok(entries) = std::fs::read_dir(self.dir.join(dir)) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if !ft.is_file() {
                    continue;
                }
                let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                let rel = format!("{dir}/{name}");
                if is_stageable(&rel) {
                    paths.insert(rel);
                }
            }
        }
        if paths.is_empty() {
            return Ok(());
        }
        let mut input = Vec::new();
        for p in &paths {
            input.extend_from_slice(p.as_bytes());
            input.push(0);
        }
        self.git.run_input(
            &self.dir,
            &["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"],
            &input,
        )?;
        Ok(())
    }

    fn unstage_paths(&self, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut input = Vec::new();
        for p in paths {
            input.extend_from_slice(p.as_bytes());
            input.push(0);
        }
        self.git.run_input(
            &self.dir,
            &[
                "rm",
                "--cached",
                "-q",
                "--ignore-unmatch",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
            &input,
        )?;
        Ok(())
    }

    /// Validates every entry in `rev` before any checkout or merge: only regular
    /// `100644` blobs, safe UTF-8 relative paths, and no case-insensitive collisions.
    fn validate_tree(&self, rev: &str) -> Result<()> {
        let out = self.git(&["ls-tree", "-r", "-z", rev])?;
        let mut seen_lower: BTreeSet<String> = BTreeSet::new();
        for entry in out.stdout.split(|b| *b == 0).filter(|e| !e.is_empty()) {
            let text = std::str::from_utf8(entry)
                .map_err(|_| SyncError::UnsafeRemote("non-UTF-8 path".into()))?;
            let Some((meta, path)) = text.split_once('\t') else {
                return Err(SyncError::UnsafeRemote("malformed tree entry".into()));
            };
            let mut parts = meta.split(' ');
            let (mode, kind) = (parts.next(), parts.next());
            if mode != Some("100644") || kind != Some("blob") {
                return Err(SyncError::UnsafeRemote(format!(
                    "unsupported git mode {} for {path}",
                    mode.unwrap_or("?")
                )));
            }
            if !is_safe_rel_path(path) {
                return Err(SyncError::UnsafeRemote(format!("unsafe path {path}")));
            }
            if !seen_lower.insert(path.to_ascii_lowercase()) {
                return Err(SyncError::UnsafeRemote(format!(
                    "case-colliding path {path}"
                )));
            }
        }
        Ok(())
    }

    fn head(&self) -> Result<Option<String>> {
        self.rev("HEAD")
    }

    fn rev(&self, name: &str) -> Result<Option<String>> {
        let out = self
            .git
            .run_status(&self.dir, &["rev-parse", "-q", "--verify", name])?;
        Ok(out.success().then(|| out.text()))
    }

    /// Fetches the remote's `main` to `REMOTE_REF`; `None` when the remote is empty.
    fn fetch(&self, remote: &Remote, cancel: &CancellationToken) -> Result<Option<String>> {
        let refspec = format!("+refs/heads/main:{REMOTE_REF}");
        // Otherwise the fetch ends with `maintenance run --auto` (gc on a grown repository)
        // inside the network timeout. Local commits and merges still run it.
        let args = [
            "fetch",
            "-q",
            "--no-tags",
            "--no-auto-maintenance",
            &remote.url,
            &refspec,
        ];
        match self
            .git
            .run_network(&self.dir, &args, remote.token.as_ref(), cancel)
        {
            Ok(_) => self.rev(REMOTE_REF),
            Err(GitError::NoBranch) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn push(&self, remote: &Remote, cancel: &CancellationToken) -> Result<()> {
        self.git.run_network(
            &self.dir,
            &["push", "-q", &remote.url, "main:main"],
            remote.token.as_ref(),
            cancel,
        )?;
        Ok(())
    }

    fn is_ancestor(&self, ancestor: &str, of: &str) -> Result<bool> {
        let out = self
            .git
            .run_status(&self.dir, &["merge-base", "--is-ancestor", ancestor, of])?;
        match out.status {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(GitError::Failed(out.stderr).into()),
        }
    }

    fn merge_base(&self, a: &str, b: &str) -> Result<Option<String>> {
        let out = self.git.run_status(&self.dir, &["merge-base", a, b])?;
        match out.status {
            Some(0) => Ok(Some(out.text())),
            Some(1) => Ok(None),
            _ => Err(GitError::Failed(out.stderr).into()),
        }
    }

    /// Paths that differ between two commits.
    fn diff(&self, from: &str, to: &str) -> Result<Vec<String>> {
        let out = self.git(&["diff", "--name-only", "--no-renames", "-z", from, to])?;
        Ok(split_z(&out.stdout))
    }

    /// Every file path in a commit.
    fn paths(&self, rev: &str) -> Result<Vec<String>> {
        let out = self.git(&["ls-tree", "-r", "-z", "--name-only", rev])?;
        Ok(split_z(&out.stdout))
    }

    /// One file of a commit; `None` when it has no such file.
    fn show(&self, rev: &str, path: &str) -> Result<Option<Vec<u8>>> {
        let mut blobs = self.batch(&[format!("{rev}:{path}")])?;
        Ok(blobs.pop().flatten())
    }

    /// Every file of a commit with its bytes.
    fn tree(&self, rev: &str) -> Result<Tree> {
        let out = self.git(&["ls-tree", "-r", "-z", rev])?;
        let mut entries = Vec::new();
        for entry in out.stdout.split(|b| *b == 0).filter(|e| !e.is_empty()) {
            // "<mode> <type> <object>\t<path>"
            let text = String::from_utf8_lossy(entry);
            let Some((meta, path)) = text.split_once('\t') else {
                continue;
            };
            let mut parts = meta.split(' ');
            let (mode, kind, object) = (parts.next(), parts.next(), parts.next());
            if let (Some("100644"), Some("blob"), Some(object)) = (mode, kind, object) {
                entries.push((path.to_string(), object.to_string()));
            }
        }
        let names: Vec<String> = entries.iter().map(|(_, o)| o.clone()).collect();
        let blobs = self.batch(&names)?;
        Ok(entries
            .into_iter()
            .zip(blobs)
            .filter_map(|((path, _), blob)| blob.map(|b| (path, b)))
            .collect())
    }

    /// `git cat-file --batch` for `names`; `None` for a missing one.
    fn batch(&self, names: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let mut input = names.join("\n");
        input.push('\n');
        let out = self
            .git
            .run_input(&self.dir, &["cat-file", "--batch"], input.as_bytes())?;
        let mut rest = out.stdout.as_slice();
        let mut blobs = Vec::with_capacity(names.len());
        for _ in names {
            let bad = || SyncError::Git(GitError::Failed("unexpected cat-file output".into()));
            let end = rest.iter().position(|b| *b == b'\n').ok_or_else(bad)?;
            let header = String::from_utf8_lossy(&rest[..end]).to_string();
            rest = &rest[end + 1..];
            if header.ends_with(" missing") || header.ends_with(" ambiguous") {
                blobs.push(None);
                continue;
            }
            let size: usize = header
                .rsplit(' ')
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(bad)?;
            if rest.len() < size + 1 {
                return Err(bad());
            }
            blobs.push(Some(rest[..size].to_vec()));
            rest = &rest[size + 1..];
        }
        Ok(blobs)
    }
}

fn is_stageable(path: &str) -> bool {
    merge::is_synced(path) || matches!(path, ".gitattributes" | ".gitignore")
}

fn is_regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(dir)
    }
}

fn is_safe_rel_path(path: &str) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.chars().any(|c| c.is_control())
    {
        return false;
    }
    path.split('/')
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn split_z(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect()
}

fn write_if_changed(path: &Path, text: &str) -> Result<()> {
    match std::fs::read(path) {
        Ok(bytes) if bytes == text.as_bytes() => Ok(()),
        _ => Ok(atomic_write(path, text.as_bytes())?),
    }
}

fn split(vault_dir: &Path) -> Result<(PathBuf, String)> {
    let parent = vault_dir
        .parent()
        .ok_or_else(|| SyncError::Io("the vault folder has no parent folder".into()))?;
    let name = vault_dir
        .file_name()
        .ok_or_else(|| SyncError::Io("the vault folder has no name".into()))?;
    Ok((parent.to_path_buf(), name.to_string_lossy().into_owned()))
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// The current UTC time as `YYYYMMDD-HHMMSS`, for `vault.bak-<ts>` and `vault.clone-<ts>`.
pub fn stamp() -> String {
    stamp_at(now())
}

fn stamp_at(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_are_utc_dates() {
        assert_eq!(stamp_at(0), "19700101-000000");
        assert_eq!(stamp_at(1_796_837_829), "20261209-173709");
        assert_eq!(stamp_at(951_782_400), "20000229-000000");
    }

    #[test]
    fn counts_only_synced_files() {
        let id = "11111111-1111-1111-1111-111111111111";
        let paths = vec![
            format!("nodes/{id}.json.enc"),
            "vault.json".to_string(),
            "known_hosts.enc".to_string(),
            ".gitignore".to_string(),
            format!("snippets/{id}.json.enc"),
        ];
        assert_eq!(count(&paths), (4, vec![id.to_string()]));
    }

    #[test]
    fn errors_map_from_their_sources() {
        assert_eq!(
            SyncError::from(VaultError::WrongPassword),
            SyncError::WrongPassword
        );
        assert_eq!(
            SyncError::from(MergeError::ForeignVault),
            SyncError::ForeignVault
        );
        assert_eq!(
            SyncError::from(GitError::AuthFailed).to_string(),
            "The repository refused the token. Check it under Change token."
        );
    }

    #[test]
    fn validate_tree_rejects_symlinks_and_case_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new();
        let repo = Repo {
            git: &git,
            dir: dir.path().to_path_buf(),
        };
        repo.git(&["init", "-q"]).unwrap();
        let blob = repo
            .git
            .run_input(dir.path(), &["hash-object", "-w", "--stdin"], b"target")
            .unwrap()
            .text();
        // Tree containing a symlink (mode 120000).
        let tree_in = format!("120000 blob {blob}\tevil-link\n");
        let tree = repo
            .git
            .run_input(dir.path(), &["mktree"], tree_in.as_bytes())
            .unwrap()
            .text();
        let commit = repo
            .git
            .run_input(dir.path(), &["commit-tree", &tree], b"sym\n")
            .unwrap()
            .text();
        assert!(matches!(
            repo.validate_tree(&commit),
            Err(SyncError::UnsafeRemote(_))
        ));

        // Tree containing a case-insensitive path collision.
        let collide_in =
            format!("100644 blob {blob}\tvault.json\n100644 blob {blob}\tVAULT.JSON\n");
        let collide_tree = repo
            .git
            .run_input(dir.path(), &["mktree"], collide_in.as_bytes())
            .unwrap()
            .text();
        let collide_commit = repo
            .git
            .run_input(dir.path(), &["commit-tree", &collide_tree], b"collide\n")
            .unwrap()
            .text();
        assert!(matches!(
            repo.validate_tree(&collide_commit),
            Err(SyncError::UnsafeRemote(_))
        ));
    }

    #[test]
    fn stage_synced_never_commits_sync_token_or_untracked_files() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new();
        let repo = Repo {
            git: &git,
            dir: dir.path().to_path_buf(),
        };
        repo.git(&["init", "-q"]).unwrap();
        repo.write_settings().unwrap();
        // Force-track sync_token.enc in the index to simulate a malicious remote.
        std::fs::write(dir.path().join("sync_token.enc"), b"secret-token").unwrap();
        std::fs::write(dir.path().join("stray.txt"), b"should-not-commit").unwrap();
        std::fs::write(dir.path().join(HEADER_FILE), b"{}").unwrap();
        repo.git(&["add", "-f", "sync_token.enc"]).unwrap();

        repo.commit_all().unwrap();

        let committed = repo.paths("HEAD").unwrap();
        assert!(committed.contains(&HEADER_FILE.to_string()));
        assert!(!committed.contains(&"sync_token.enc".to_string()));
        assert!(!committed.contains(&"stray.txt".to_string()));
        // Local sync_token.enc must still exist on disk.
        assert!(dir.path().join("sync_token.enc").is_file());
    }

    #[test]
    fn integrate_rejects_unauthenticated_and_rolled_back_remote_header() {
        let dir = tempfile::tempdir().unwrap();
        let pw1 = SecretString::from("password-one".to_string());
        let pw2 = SecretString::from("password-two".to_string());
        let vault = Vault::create(dir.path(), &pw1, helix_vault::KdfParams::INSECURE_FAST).unwrap();
        let git = Git::new();
        let repo = Repo {
            git: &git,
            dir: dir.path().to_path_buf(),
        };
        repo.git(&["init", "-q"]).unwrap();
        repo.write_settings().unwrap();
        repo.commit_all().unwrap();
        let old_header = std::fs::read(dir.path().join(HEADER_FILE)).unwrap();

        // Legitimately bump header to epoch 2 on local.
        vault
            .change_password(&pw2, helix_vault::KdfParams::INSECURE_FAST)
            .unwrap();
        repo.commit_all().unwrap();
        let head = repo.head().unwrap().unwrap();

        // Build a remote commit with a tampered header (same vault_id, forged epoch 3).
        let mut tampered: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join(HEADER_FILE)).unwrap()).unwrap();
        tampered["epoch"] = serde_json::json!(3);
        let tampered_blob = repo
            .git
            .run_input(
                dir.path(),
                &["hash-object", "-w", "--stdin"],
                &serde_json::to_vec(&tampered).unwrap(),
            )
            .unwrap()
            .text();
        let tree_in = format!("100644 blob {tampered_blob}\t{HEADER_FILE}\n");
        let tree = repo
            .git
            .run_input(dir.path(), &["mktree"], tree_in.as_bytes())
            .unwrap()
            .text();
        let forged_commit = repo
            .git
            .run_input(
                dir.path(),
                &["commit-tree", &tree, "-p", &head],
                b"forged\n",
            )
            .unwrap()
            .text();
        assert!(matches!(
            integrate(&repo, &vault, &forged_commit),
            Err(SyncError::InvalidHeader(_))
        ));
        // Local HEAD must be untouched.
        assert_eq!(repo.head().unwrap().as_deref(), Some(head.as_str()));

        // Build a remote commit that tries to roll back to the valid epoch-1 header.
        let old_blob = repo
            .git
            .run_input(dir.path(), &["hash-object", "-w", "--stdin"], &old_header)
            .unwrap()
            .text();
        let rb_tree_in = format!("100644 blob {old_blob}\t{HEADER_FILE}\n");
        let rb_tree = repo
            .git
            .run_input(dir.path(), &["mktree"], rb_tree_in.as_bytes())
            .unwrap()
            .text();
        let rb_commit = repo
            .git
            .run_input(
                dir.path(),
                &["commit-tree", &rb_tree, "-p", &head],
                b"rollback\n",
            )
            .unwrap()
            .text();
        assert!(matches!(
            integrate(&repo, &vault, &rb_commit),
            Err(SyncError::InvalidHeader(_))
        ));
        assert_eq!(repo.head().unwrap().as_deref(), Some(head.as_str()));
    }

    #[test]
    fn integrate_signals_key_rotated_after_peer_rekey_without_touching_head() {
        let dir = tempfile::tempdir().unwrap();
        let pw1 = SecretString::from("password-one".to_string());
        let pw2 = SecretString::from("password-two".to_string());
        let mut peer_a =
            Vault::create(dir.path(), &pw1, helix_vault::KdfParams::INSECURE_FAST).unwrap();
        // Peer B holds the old data key from before rotation.
        let peer_b = Vault::unlock(dir.path(), &pw1).unwrap();
        let git = Git::new();
        let repo = Repo {
            git: &git,
            dir: dir.path().to_path_buf(),
        };
        repo.git(&["init", "-q"]).unwrap();
        repo.write_settings().unwrap();
        repo.commit_all().unwrap();
        let head = repo.head().unwrap().unwrap();

        // Peer A rotates the data key and commits the new header.
        peer_a
            .rekey_password(&pw2, helix_vault::KdfParams::INSECURE_FAST)
            .unwrap();
        let rotated_header = std::fs::read(dir.path().join(HEADER_FILE)).unwrap();
        // Restore local working tree header to epoch 1 so peer_b sees its own epoch 1.
        let orig_header = repo.show(&head, HEADER_FILE).unwrap().unwrap();
        std::fs::write(dir.path().join(HEADER_FILE), &orig_header).unwrap();

        let rot_blob = repo
            .git
            .run_input(
                dir.path(),
                &["hash-object", "-w", "--stdin"],
                &rotated_header,
            )
            .unwrap()
            .text();
        let tree_in = format!("100644 blob {rot_blob}\t{HEADER_FILE}\n");
        let tree = repo
            .git
            .run_input(dir.path(), &["mktree"], tree_in.as_bytes())
            .unwrap()
            .text();
        let rotated_commit = repo
            .git
            .run_input(dir.path(), &["commit-tree", &tree, "-p", &head], b"rekey\n")
            .unwrap()
            .text();

        assert!(matches!(
            integrate(&repo, &peer_b, &rotated_commit),
            Err(SyncError::KeyRotated)
        ));
        assert_eq!(repo.head().unwrap().as_deref(), Some(head.as_str()));
    }
}
