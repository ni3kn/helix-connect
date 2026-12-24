//! Copies or moves files and folders between two file systems (or within one).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::error::FsError;
use crate::names::free_name;
use crate::path::FsPath;
use crate::types::{Entry, FileSystem, Kind};

const BUFFER: usize = 256 * 1024;
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
/// How long removing a partial target may take: the connection may be what hangs.
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
/// How long after a cancel a job gets to stop by itself; longer than `CLEANUP_TIMEOUT`.
const CANCEL_GRACE: Duration = Duration::from_secs(8);
/// How long each step of the last cleanup of an abandoned job may take.
const ABANDON_CLEANUP: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Copy,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Cancel,
    Skip,
    SkipAll,
    Replace,
    ReplaceAll,
    Rename,
    RenameAll,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Planned {
        files: u64,
        bytes: u64,
    },
    /// `done`/`total` are bytes over the whole job.
    Progress {
        file: String,
        done: u64,
        total: u64,
    },
    /// A target name was changed to be valid on the target file system.
    Renamed {
        from: String,
        to: String,
    },
    Skipped {
        path: String,
        reason: String,
    },
    Failed {
        path: String,
        code: String,
        message: String,
    },
    Finished {
        copied: u64,
        skipped: u64,
        failed: u64,
        cancelled: bool,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct Conflict {
    /// The target that already exists.
    pub path: FsPath,
    /// The source is a folder.
    pub is_dir: bool,
    /// More than one item is being transferred, so the "…all" choices make sense.
    pub multiple: bool,
    /// A file meets a folder (or the other way round): Replace is not offered, and the
    /// engine refuses it, so a folder is never deleted to make room for a file.
    pub kinds_differ: bool,
    pub source: Entry,
    pub target: Entry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Summary {
    pub copied: u64,
    pub skipped: u64,
    pub failed: u64,
    pub cancelled: bool,
}

pub struct Transfer<'a> {
    pub src: &'a dyn FileSystem,
    pub dst: &'a dyn FileSystem,
    /// `src` and `dst` are the same file system: moves become renames.
    pub same_fs: bool,
    pub sources: Vec<FsPath>,
    pub target_dir: FsPath,
    pub mode: Mode,
}

#[async_trait]
pub trait Observer: Send + Sync {
    fn event(&self, event: Event);
    /// Asked for every conflict that no earlier "…all" choice covers.
    async fn conflict(&self, conflict: Conflict) -> Choice;
}

/// One planned item. `rel` is the path below the target folder, as source names.
struct Item {
    src: FsPath,
    entry: Entry,
    rel: Vec<String>,
    /// Name to use for the top-level item (a numbered copy), instead of its own.
    rename_to: Option<String>,
}

/// Why a job stops early.
enum Stop {
    Cancelled,
    Disconnected,
}

struct Job<'a, 'o> {
    t: &'a Transfer<'a>,
    observer: &'o dyn Observer,
    cancel: &'o CancellationToken,
    summary: Summary,
    multiple: bool,
    /// A move within one file system and one device: top items are renamed. Otherwise a
    /// move copies and then removes what was copied.
    rename_moves: bool,
    sticky: Option<Choice>,
    /// Targets this job has written: replacing one would destroy an item it just moved.
    written: Vec<FsPath>,
    total_bytes: u64,
    done_bytes: u64,
    last_progress: Option<Instant>,
    /// Bytes of the file being copied, so a failure can take them back out.
    file_done: u64,
    last_file: String,
    /// The temporary file of a Replace and its target, from `free_temp` until the swap,
    /// discard or cleanup is over: what a job abandoned after a cancel still removes.
    pending_temp: Option<(FsPath, FsPath)>,
}

/// What to do with a conflicting item.
enum Resolution {
    Skipped,
    /// Already reported and counted as failed.
    Failed,
    Use(FsPath),
    /// Replace the existing item at this path, safely: the old one goes only once the new
    /// one is complete.
    Replace(FsPath),
}

/// `path` is `dir` or lies somewhere inside it, as `fs` compares paths.
fn inside(fs: &dyn FileSystem, path: &FsPath, dir: &FsPath) -> bool {
    let mut current = Some(path.clone());
    while let Some(p) = current {
        if fs.same_path(&p, dir) {
            return true;
        }
        current = p.parent();
    }
    false
}

/// A name for a temporary file next to `target`, unlikely to be taken.
fn temp_name(fs: &dyn FileSystem, target: &FsPath, attempt: u32) -> FsPath {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nonce = format!("{:x}{:x}{attempt:x}", nanos ^ std::process::id(), n);
    // Keep the whole name well below the usual 255-byte limit.
    let mut base = target.name();
    while base.len() > 200 {
        let mut cut = base.len() - 1;
        while !base.is_char_boundary(cut) {
            cut -= 1;
        }
        base = &base[..cut];
    }
    let name = fs.sanitize_name(&format!(".{base}.helix-{nonce}"));
    target.parent().unwrap_or_else(FsPath::root).join(&name)
}

pub async fn run(
    transfer: Transfer<'_>,
    observer: &dyn Observer,
    cancel: &CancellationToken,
) -> Summary {
    let rename_moves = transfer.same_fs
        && transfer.mode == Mode::Move
        && transfer
            .sources
            .iter()
            .all(|s| transfer.src.same_device(s, &transfer.target_dir));
    let mut job = Job {
        t: &transfer,
        observer,
        cancel,
        summary: Summary::default(),
        multiple: false,
        rename_moves,
        sticky: None,
        written: Vec::new(),
        total_bytes: 0,
        done_bytes: 0,
        last_progress: None,
        file_done: 0,
        last_file: String::new(),
        pending_temp: None,
    };
    // A call that never returns (a dead connection) is abandoned after a cancel.
    let (stopped, abandoned) = tokio::select! {
        outcome = job.execute() => (matches!(outcome, Err(Stop::Cancelled)), false),
        _ = async {
            cancel.cancelled().await;
            tokio::time::sleep(CANCEL_GRACE).await;
        } => (true, true),
    };
    // The abandoned call is dropped by now, so the job is free to use again.
    if abandoned {
        job.remove_pending_temp().await;
    }
    if stopped || cancel.is_cancelled() {
        job.summary.cancelled = true;
    }
    if job.done_bytes > 0 {
        job.progress(true);
    }
    let s = job.summary;
    observer.event(Event::Finished {
        copied: s.copied,
        skipped: s.skipped,
        failed: s.failed,
        cancelled: s.cancelled,
    });
    s
}

impl Job<'_, '_> {
    async fn execute(&mut self) -> std::result::Result<(), Stop> {
        let items = self.plan().await?;
        let files = items
            .iter()
            .filter(|i| i.entry.effective_kind() == Kind::File)
            .count() as u64;
        self.multiple = items.len() > 1;
        self.observer.event(Event::Planned {
            files,
            bytes: self.total_bytes,
        });
        if self.rename_moves {
            return self.move_within(items).await;
        }
        self.copy_items(items).await
    }

    fn check_cancel(&self) -> std::result::Result<(), Stop> {
        if self.cancel.is_cancelled() {
            Err(Stop::Cancelled)
        } else {
            Ok(())
        }
    }

    fn fail(&mut self, path: &FsPath, error: &FsError) -> std::result::Result<(), Stop> {
        self.summary.failed += 1;
        self.observer.event(Event::Failed {
            path: path.to_string(),
            code: error.code().to_string(),
            message: error.to_string(),
        });
        if matches!(error, FsError::Disconnected(_)) {
            Err(Stop::Disconnected)
        } else {
            Ok(())
        }
    }

    /// Reports a failure with its own message (not an `FsError`'s).
    fn fail_with(&mut self, path: &FsPath, code: &str, message: String) {
        self.summary.failed += 1;
        self.observer.event(Event::Failed {
            path: path.to_string(),
            code: code.to_string(),
            message,
        });
    }

    fn skip(&mut self, path: &FsPath, reason: &str) {
        self.summary.skipped += 1;
        self.observer.event(Event::Skipped {
            path: path.to_string(),
            reason: reason.to_string(),
        });
    }

    /// Stats the sources, applies the guards and walks folders.
    async fn plan(&mut self) -> std::result::Result<Vec<Item>, Stop> {
        let t = self.t;
        let mut items = Vec::new();
        for source in &t.sources {
            self.check_cancel()?;
            let entry = match t.src.stat(source).await {
                Ok(e) => e,
                Err(e) => {
                    self.fail(source, &e)?;
                    continue;
                }
            };
            // Compared the way the file system does: on Windows `/C:/a` is `/c:/A`.
            let in_own_folder = source
                .parent()
                .is_some_and(|parent| t.src.same_path(&parent, &t.target_dir));
            if t.same_fs && entry.kind == Kind::Dir && inside(t.src, &t.target_dir, source) {
                self.skip(source, "a folder cannot go into itself");
                continue;
            }
            if t.same_fs && t.mode == Mode::Move && in_own_folder {
                self.skip(source, "already in this folder");
                continue;
            }
            let rename_to = if t.same_fs && t.mode == Mode::Copy && in_own_folder {
                match free_name(t.dst, &t.target_dir, source.name(), entry.kind == Kind::Dir).await
                {
                    Ok(name) => Some(name),
                    Err(e) => {
                        self.fail(source, &e)?;
                        continue;
                    }
                }
            } else {
                None
            };
            let top = Item {
                src: source.clone(),
                rel: vec![source.name().to_string()],
                entry,
                rename_to,
            };
            // A move within one file system renames the top item; no need to walk it.
            if self.rename_moves {
                items.push(top);
                continue;
            }
            self.walk(top, &mut items).await?;
        }
        Ok(items)
    }

    /// Adds `top` and, for a folder, everything below it (folders before their contents).
    async fn walk(&mut self, top: Item, items: &mut Vec<Item>) -> std::result::Result<(), Stop> {
        let mut visited = HashSet::new();
        let mut stack = vec![top];
        while let Some(item) = stack.pop() {
            self.check_cancel()?;
            match (item.entry.kind, item.entry.effective_kind()) {
                (Kind::Symlink, Kind::Dir) => {
                    self.skip(&item.src, "symlinked folders are not followed");
                }
                (_, Kind::File) => {
                    self.total_bytes += item.entry.size.unwrap_or(0);
                    items.push(item);
                }
                (Kind::Dir, _) => {
                    if !visited.insert(item.src.clone()) {
                        continue;
                    }
                    let children = match self.t.src.list(&item.src).await {
                        Ok(c) => c,
                        Err(e) => {
                            self.fail(&item.src, &e)?;
                            continue;
                        }
                    };
                    let mut children: Vec<Item> = children
                        .into_iter()
                        .map(|entry| {
                            let mut rel = item.rel.clone();
                            rel.push(entry.name.clone());
                            Item {
                                src: item.src.join(&entry.name),
                                rel,
                                entry,
                                rename_to: None,
                            }
                        })
                        .collect();
                    // Reverse name order on the stack gives name order when popped.
                    children.sort_by(|a, b| b.entry.name.cmp(&a.entry.name));
                    items.push(item);
                    stack.extend(children);
                }
                _ => self.skip(&item.src, "not a regular file or folder"),
            }
        }
        Ok(())
    }

    /// Resolves a conflict on `target`: `Ok(None)` = skip, `Ok(Some(path))` = write there.
    async fn resolve(
        &mut self,
        item: &Item,
        target: FsPath,
        existing: Entry,
    ) -> std::result::Result<Resolution, Stop> {
        let kinds_differ = (item.entry.kind == Kind::Dir) != (existing.kind == Kind::Dir);
        let choice = match self.sticky {
            // "Replace all" never covers a file meeting a folder: ask instead.
            Some(choice) if !(kinds_differ && choice == Choice::Replace) => choice,
            _ => {
                let asked = self
                    .observer
                    .conflict(Conflict {
                        path: target.clone(),
                        is_dir: item.entry.kind == Kind::Dir,
                        multiple: self.multiple,
                        kinds_differ,
                        source: item.entry.clone(),
                        target: existing.clone(),
                    })
                    .await;
                match asked {
                    Choice::SkipAll => self.sticky = Some(Choice::Skip),
                    Choice::ReplaceAll => self.sticky = Some(Choice::Replace),
                    Choice::RenameAll => self.sticky = Some(Choice::Rename),
                    _ => {}
                }
                asked
            }
        };
        self.check_cancel()?;
        let dst = self.t.dst;
        // Two sources whose names collide here (`a:b` and `a?b`, `Makefile` and `makefile`):
        // the later one gets a free name instead of replacing the earlier.
        let choice = match choice {
            Choice::Replace | Choice::ReplaceAll
                if self.written.iter().any(|w| dst.same_path(w, &target)) =>
            {
                Choice::Rename
            }
            c => c,
        };
        let parent = target.parent().unwrap_or_else(FsPath::root);
        match choice {
            Choice::Cancel => Err(Stop::Cancelled),
            Choice::Skip | Choice::SkipAll => Ok(Resolution::Skipped),
            Choice::Replace | Choice::ReplaceAll => {
                // Never delete a folder (and all in it) to make room for a file, or a file
                // for a folder.
                if kinds_differ {
                    let what = if existing.kind == Kind::Dir {
                        "folder"
                    } else {
                        "file"
                    };
                    let message = format!("A {what} named {} already exists", target.name());
                    self.fail_with(&target, "already_exists", message);
                    return Ok(Resolution::Failed);
                }
                // Replacing the source (or a folder holding it) would destroy it.
                if self.t.same_fs && inside(self.t.src, &item.src, &target) {
                    let e = FsError::InvalidPath(format!(
                        "{} cannot replace {target}: it is the source or contains it",
                        item.src
                    ));
                    self.fail(&item.src, &e)?;
                    return Ok(Resolution::Failed);
                }
                // A link moved over the very file it points to would end up pointing at itself.
                if self.t.same_fs
                    && item.entry.kind == Kind::Symlink
                    && let Ok(real) = self.t.src.realpath(&item.src).await
                    && let Ok(old) = dst.realpath(&target).await
                    && dst.same_path(&real, &old)
                {
                    let e = FsError::InvalidPath(format!(
                        "{} is a link to {target}, which it cannot replace",
                        item.src
                    ));
                    self.fail(&item.src, &e)?;
                    return Ok(Resolution::Failed);
                }
                Ok(Resolution::Replace(target))
            }
            Choice::Rename | Choice::RenameAll => {
                match free_name(dst, &parent, target.name(), item.entry.kind == Kind::Dir).await {
                    Ok(name) => Ok(Resolution::Use(parent.join(&name))),
                    Err(e) => {
                        self.fail(&target, &e)?;
                        Ok(Resolution::Failed)
                    }
                }
            }
        }
    }

    /// Where `item` goes, or `None` when its folder was skipped or failed.
    fn target_for(
        &mut self,
        item: &Item,
        dirs: &HashMap<Vec<String>, Option<FsPath>>,
    ) -> Option<FsPath> {
        let parent = if item.rel.len() == 1 {
            self.t.target_dir.clone()
        } else {
            dirs.get(&item.rel[..item.rel.len() - 1])?.clone()?
        };
        let wanted = item
            .rename_to
            .clone()
            .unwrap_or_else(|| item.entry.name.clone());
        let name = self.t.dst.sanitize_name(&wanted);
        let target = parent.join(&name);
        if name != wanted {
            self.observer.event(Event::Renamed {
                from: item.src.to_string(),
                to: target.to_string(),
            });
        }
        Some(target)
    }

    async fn existing(&self, target: &FsPath) -> std::result::Result<Option<Entry>, FsError> {
        match self.t.dst.stat(target).await {
            Ok(e) => Ok(Some(e)),
            Err(FsError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// A planned file will not be transferred: take its bytes out of the total.
    fn drop_planned(&mut self, item: &Item) {
        if item.entry.effective_kind() == Kind::File {
            self.total_bytes = self
                .total_bytes
                .saturating_sub(item.entry.size.unwrap_or(0));
        }
    }

    async fn copy_items(&mut self, items: Vec<Item>) -> std::result::Result<(), Stop> {
        // Where each source folder ended up (None: skipped or failed, so skip its contents).
        let mut dirs: HashMap<Vec<String>, Option<FsPath>> = HashMap::new();
        let mut moved_dirs: Vec<FsPath> = Vec::new();
        for item in items {
            self.check_cancel()?;
            let Some(mut target) = self.target_for(&item, &dirs) else {
                if item.entry.effective_kind() == Kind::File {
                    self.summary.skipped += 1;
                    self.drop_planned(&item);
                }
                dirs.insert(item.rel.clone(), None);
                continue;
            };
            let existing = match self.existing(&target).await {
                Ok(e) => e,
                Err(e) => {
                    self.fail(&target, &e)?;
                    self.drop_planned(&item);
                    dirs.insert(item.rel.clone(), None);
                    continue;
                }
            };
            if item.entry.kind == Kind::Dir {
                let placed = match existing {
                    Some(e) if e.kind == Kind::Dir => Some(target),
                    Some(e) => match self.resolve(&item, target, e).await? {
                        Resolution::Use(t) => self.make_dir(&t).await?,
                        Resolution::Skipped => {
                            self.summary.skipped += 1;
                            None
                        }
                        // A folder meets a non-folder here, so Replace was refused.
                        Resolution::Failed | Resolution::Replace(_) => None,
                    },
                    None => self.make_dir(&target).await?,
                };
                if placed.is_some() && self.t.mode == Mode::Move {
                    moved_dirs.push(item.src.clone());
                }
                dirs.insert(item.rel.clone(), placed);
                continue;
            }
            let mut replace = false;
            // A replaced file keeps its permissions (an edited script stays executable).
            let old_mode = existing
                .as_ref()
                .filter(|e| e.effective_kind() == Kind::File)
                .and_then(|e| e.mode);
            if let Some(e) = existing {
                match self.resolve(&item, target, e).await? {
                    Resolution::Use(t) => target = t,
                    Resolution::Replace(t) => {
                        target = t;
                        replace = true;
                    }
                    Resolution::Skipped => {
                        self.summary.skipped += 1;
                        self.drop_planned(&item);
                        continue;
                    }
                    Resolution::Failed => {
                        self.drop_planned(&item);
                        continue;
                    }
                }
            }
            // Safe replace: write next to the target first; the old one goes only once the
            // new one is complete. Should the old one be the source itself (a path that
            // differs only in case), its content is safe in the temporary file by then.
            let write_to = if replace {
                match self.free_temp(&target).await {
                    Ok(p) => {
                        self.pending_temp = Some((p.clone(), target.clone()));
                        p
                    }
                    Err(e) => {
                        self.drop_planned(&item);
                        self.fail(&target, &e)?;
                        continue;
                    }
                }
            } else {
                target.clone()
            };
            let keep_mode = if replace { old_mode } else { None };
            let mut copied = self.copy_file(&item, &write_to, &target, keep_mode).await;
            // The old target was the source itself, reached another way: it is gone and
            // its content now sits at `target`, so the source must not be removed again.
            let mut source_was_target = false;
            if replace && copied.is_ok() {
                copied = match self.swap_in(&write_to, &target, &item.src).await {
                    Ok(was) => {
                        source_was_target = was;
                        Ok(())
                    }
                    Err(e) => Err(Copy::Failed(e)),
                };
            }
            // Swapped in, discarded or cleaned up: nothing left for an abandoned job.
            self.pending_temp = None;
            match copied {
                Ok(()) => {
                    if !self.t.src.is_local() && self.t.dst.is_local() {
                        self.t.dst.mark_remote_download(&target).await;
                    }
                    self.summary.copied += 1;
                    self.written.push(target.clone());
                    // Move across file systems: a file goes as soon as it is fully copied.
                    if self.t.mode == Mode::Move
                        && !source_was_target
                        && let Err(e) = self.t.src.remove(&item.src, false).await
                    {
                        self.fail(&item.src, &e)?;
                    }
                }
                Err(Copy::Cancelled) => return Err(Stop::Cancelled),
                Err(Copy::Failed(e)) => {
                    self.done_bytes = self.done_bytes.saturating_sub(self.file_done);
                    self.drop_planned(&item);
                    self.fail(&item.src, &e)?;
                }
            }
        }
        // Folders last, deepest first, and only when empty: anything left there was not moved.
        self.remove_empty_dirs(moved_dirs).await
    }

    /// Removes source folders deepest first; ones that are not empty stay.
    async fn remove_empty_dirs(&mut self, mut dirs: Vec<FsPath>) -> std::result::Result<(), Stop> {
        dirs.sort_by_key(|p| std::cmp::Reverse(p.as_str().matches('/').count()));
        for path in dirs {
            match self.t.src.remove(&path, false).await {
                Ok(()) | Err(FsError::NotEmpty(_)) | Err(FsError::NotFound(_)) => {}
                Err(e) => self.fail(&path, &e)?,
            }
        }
        Ok(())
    }

    async fn make_dir(&mut self, target: &FsPath) -> std::result::Result<Option<FsPath>, Stop> {
        match self.t.dst.mkdir(target).await {
            Ok(()) => Ok(Some(target.clone())),
            Err(e) => {
                self.fail(target, &e)?;
                Ok(None)
            }
        }
    }

    /// Same file system: rename each top item. A folder that meets an existing folder is
    /// merged: its children are moved into it one by one, conflicts asked per file.
    async fn move_within(&mut self, items: Vec<Item>) -> std::result::Result<(), Stop> {
        let mut merged: Vec<FsPath> = Vec::new();
        for item in items {
            let Some(target) = self.target_for(&item, &HashMap::new()) else {
                continue;
            };
            let mut stack = vec![(item, target)];
            while let Some((item, mut target)) = stack.pop() {
                self.check_cancel()?;
                match self.existing(&target).await {
                    Ok(Some(e)) if e.kind == Kind::Dir && item.entry.kind == Kind::Dir => {
                        let children = match self.t.src.list(&item.src).await {
                            Ok(c) => c,
                            Err(e) => {
                                self.fail(&item.src, &e)?;
                                continue;
                            }
                        };
                        merged.push(item.src.clone());
                        let mut children: Vec<(Item, FsPath)> = children
                            .into_iter()
                            .map(|entry| {
                                let name = self.t.dst.sanitize_name(&entry.name);
                                let child = Item {
                                    src: item.src.join(&entry.name),
                                    rel: Vec::new(),
                                    entry,
                                    rename_to: None,
                                };
                                (child, target.join(&name))
                            })
                            .collect();
                        // Reverse name order on the stack gives name order when popped.
                        children.sort_by(|a, b| b.0.entry.name.cmp(&a.0.entry.name));
                        stack.extend(children);
                        continue;
                    }
                    Ok(Some(e)) => match self.resolve(&item, target, e).await? {
                        Resolution::Use(t) => target = t,
                        Resolution::Replace(t) => {
                            self.rename_over(&item.src, &t).await?;
                            continue;
                        }
                        Resolution::Skipped => {
                            self.summary.skipped += 1;
                            continue;
                        }
                        Resolution::Failed => continue,
                    },
                    Ok(None) => {}
                    Err(e) => {
                        self.fail(&target, &e)?;
                        continue;
                    }
                }
                match self.t.src.rename(&item.src, &target).await {
                    Ok(()) => {
                        self.summary.copied += 1;
                        self.written.push(target);
                    }
                    Err(e) => self.fail(&item.src, &e)?,
                }
            }
        }
        // The emptied source folders of merges; a folder that still holds something stays.
        self.remove_empty_dirs(merged).await
    }

    /// Moves `src` over the existing `target` without ever losing either: the old target
    /// is renamed aside first and comes back if the move fails.
    async fn rename_over(
        &mut self,
        src: &FsPath,
        target: &FsPath,
    ) -> std::result::Result<(), Stop> {
        let fs = self.t.src;
        let aside = match self.free_temp(target).await {
            Ok(p) => p,
            Err(e) => return self.fail(target, &e),
        };
        match fs.rename(target, &aside).await {
            Ok(()) => {}
            // Gone in the meantime: nothing to put aside.
            Err(FsError::NotFound(_)) => {
                return match fs.rename(src, target).await {
                    Ok(()) => {
                        self.summary.copied += 1;
                        self.written.push(target.clone());
                        Ok(())
                    }
                    Err(e) => self.fail(src, &e),
                };
            }
            Err(e) => return self.fail(target, &e),
        }
        match fs.rename(src, target).await {
            Ok(()) => {
                self.summary.copied += 1;
                self.written.push(target.clone());
                match fs.remove(&aside, false).await {
                    Ok(()) | Err(FsError::NotFound(_)) => Ok(()),
                    Err(e) => self.fail(&aside, &e),
                }
            }
            Err(e) => {
                // Put the old one back (it may have been the source itself).
                let e = match fs.rename(&aside, target).await {
                    Ok(()) => e,
                    Err(back) => FsError::Io(format!(
                        "{e} (the replaced item is kept as {aside}: {back})"
                    )),
                };
                self.fail(src, &e)
            }
        }
    }

    /// A free temporary path next to `target`.
    async fn free_temp(&self, target: &FsPath) -> std::result::Result<FsPath, FsError> {
        for attempt in 0..50 {
            let path = temp_name(self.t.dst, target, attempt);
            if !crate::names::exists(self.t.dst, &path).await? {
                return Ok(path);
            }
        }
        Err(FsError::AlreadyExists(format!(
            "no free temporary name next to {target}"
        )))
    }

    /// Puts the complete `temp` in place of `target`. If that fails, the old target stays
    /// where it can (and `temp` is removed), or `temp` is kept when the old one is gone.
    ///
    /// Returns whether removing the old target also removed `source`: then both were one
    /// file (one server reached through two hosts entries, say), and a move must not
    /// delete the source afterwards, as that is now the new target.
    async fn swap_in(
        &self,
        temp: &FsPath,
        target: &FsPath,
        source: &FsPath,
    ) -> std::result::Result<bool, FsError> {
        let dst = self.t.dst;
        let mut source_was_target = false;
        match dst.remove(target, false).await {
            Ok(()) => {
                // Only a move removes the source later, so only a move needs to know.
                if self.t.mode == Mode::Move && !self.t.same_fs {
                    source_was_target =
                        matches!(self.t.src.stat(source).await, Err(FsError::NotFound(_)));
                }
            }
            // The old target is gone already (it may have been the source).
            Err(FsError::NotFound(_)) => {}
            // No way to clean up now: say what is left behind.
            Err(FsError::Disconnected(m)) => {
                return Err(FsError::Disconnected(format!(
                    "{m} ({target} is unchanged; the new content is left as {temp})"
                )));
            }
            Err(e) => return Err(self.cleanup(temp, e).await),
        }
        dst.rename(temp, target).await.map_err(|e| match e {
            FsError::Disconnected(m) => {
                FsError::Disconnected(format!("{m} (the new content is kept as {temp})"))
            }
            e => FsError::Io(format!("{e} (the new content is kept as {temp})")),
        })?;
        Ok(source_was_target)
    }

    /// Gives a new file `mode` (the permissions of the file it replaces), where the
    /// target file system has permissions. Best effort: the copy goes on without.
    /// Setuid and setgid are dropped: the new file belongs to whoever uploads it.
    async fn keep_mode(&self, path: &FsPath, mode: Option<u32>) {
        if let Some(mode) = mode
            && self.t.dst.caps().chmod
        {
            let _ = self.t.dst.set_mode(path, mode & 0o1777).await;
        }
    }

    /// Copies one file to `write_to`; `target` is where it ends up (shown in progress).
    /// `mode`: permissions to give the new file.
    async fn copy_file(
        &mut self,
        item: &Item,
        write_to: &FsPath,
        target: &FsPath,
        mode: Option<u32>,
    ) -> std::result::Result<(), Copy> {
        let t = self.t;
        self.file_done = 0;
        self.last_file = target.name().to_string();
        let target = write_to;
        // A server-side copy would leave the content readable under the wrong mode for a
        // moment; when permissions are kept, streaming sets the mode before the content.
        let keeps_mode = mode.is_some() && t.dst.caps().chmod;
        let cancel = self.cancel;
        if t.same_fs && t.src.caps().server_copy && !keeps_mode {
            // `biased`: a copy that just finished wins over a cancel.
            let copied = tokio::select! {
                biased;
                copied = t.src.copy(&item.src, target) => Some(copied),
                _ = cancel.cancelled() => None,
            };
            return match copied {
                Some(Ok(())) => {
                    let size = item.entry.size.unwrap_or(0);
                    self.done_bytes += size;
                    self.file_done = size;
                    self.progress(false);
                    Ok(())
                }
                // A server-side copy may have left a partial target.
                Some(Err(e)) => Err(Copy::Failed(self.cleanup(target, e).await)),
                None => {
                    self.discard(target).await;
                    Err(Copy::Cancelled)
                }
            };
        }
        let mut opened = false;
        let streamed = tokio::select! {
            biased;
            streamed = self.stream(item, target, mode, &mut opened) => streamed,
            _ = cancel.cancelled() => Err(Copy::Cancelled),
        };
        match streamed {
            Err(Copy::Failed(e)) if opened => Err(Copy::Failed(self.cleanup(target, e).await)),
            Err(Copy::Cancelled) if opened => {
                // Never leave a half-written file behind.
                self.discard(target).await;
                Err(Copy::Cancelled)
            }
            other => other,
        }
    }

    async fn remove_partial(&self, target: &FsPath) -> std::result::Result<(), FsError> {
        match tokio::time::timeout(CLEANUP_TIMEOUT, self.t.dst.remove(target, false)).await {
            Ok(Err(FsError::NotFound(_))) => Ok(()),
            Ok(removed) => removed,
            Err(_) => Err(FsError::Io("timed out".into())),
        }
    }

    /// Removes the partial target of a cancelled copy, and says so when that fails.
    async fn discard(&mut self, target: &FsPath) {
        if let Err(e) = self.remove_partial(target).await {
            let message = format!("the partial file {target} could not be removed: {e}");
            self.fail_with(target, "io", message);
        }
    }

    /// Best effort once the job was abandoned: removes the temporary file of an unfinished
    /// Replace, but only while the old target is still there. Once that is gone the
    /// temporary file may hold the only copy (the old target may have been the source).
    async fn remove_pending_temp(&mut self) {
        let Some((temp, target)) = self.pending_temp.take() else {
            return;
        };
        let dst = self.t.dst;
        if matches!(
            tokio::time::timeout(ABANDON_CLEANUP, dst.stat(&target)).await,
            Ok(Ok(_))
        ) {
            let _ = tokio::time::timeout(ABANDON_CLEANUP, dst.remove(&temp, false)).await;
        }
    }

    /// Removes a partial target; a failing cleanup is added to the error message.
    async fn cleanup(&self, target: &FsPath, error: FsError) -> FsError {
        match self.remove_partial(target).await {
            Ok(()) => error,
            Err(c) => {
                let note = format!("the partial file {target} could not be removed: {c}");
                match error {
                    // Keep the kind: a lost connection still stops the job.
                    FsError::Disconnected(m) => FsError::Disconnected(format!("{m} ({note})")),
                    e => FsError::Io(format!("{e} ({note})")),
                }
            }
        }
    }

    /// `opened` is set once the target has been opened for writing.
    async fn stream(
        &mut self,
        item: &Item,
        target: &FsPath,
        mode: Option<u32>,
        opened: &mut bool,
    ) -> std::result::Result<(), Copy> {
        let t = self.t;
        let mut reader = t.src.open_read(&item.src).await.map_err(Copy::Failed)?;
        let mut writer = t.dst.open_write(target).await.map_err(Copy::Failed)?;
        *opened = true;
        // Before any content arrives, so a private file is never readable by others.
        self.keep_mode(target, mode).await;
        let mut buf = vec![0u8; BUFFER];
        let mut read_total: u64 = 0;
        loop {
            if self.cancel.is_cancelled() {
                return Err(Copy::Cancelled);
            }
            let n = reader
                .read(&mut buf)
                .await
                .map_err(|e| Copy::Failed(FsError::from_io(e, &item.src)))?;
            if n == 0 {
                break;
            }
            writer
                .write_all(&buf[..n])
                .await
                .map_err(|e| Copy::Failed(FsError::from_io(e, target)))?;
            read_total += n as u64;
            self.done_bytes += n as u64;
            self.file_done += n as u64;
            self.progress(false);
        }
        writer
            .shutdown()
            .await
            .map_err(|e| Copy::Failed(FsError::from_io(e, target)))?;
        if let Some(expected) = item.entry.size
            && expected > 0
            && read_total != expected
        {
            return Err(Copy::Failed(FsError::FileChanged(item.src.to_string())));
        }
        // Keep the original's time, like `cp -p` or WinSCP. Not worth failing the copy over.
        if let Some(modified) = item.entry.modified {
            let _ = self.t.dst.set_modified(target, modified).await;
        }
        Ok(())
    }

    /// At most every `PROGRESS_EVERY`; `force` is for the one final event of the job.
    fn progress(&mut self, force: bool) {
        let due = self
            .last_progress
            .is_none_or(|t| t.elapsed() >= PROGRESS_EVERY);
        if force || due {
            self.last_progress = Some(Instant::now());
            self.observer.event(Event::Progress {
                file: self.last_file.clone(),
                done: self.done_bytes,
                total: self.total_bytes.max(self.done_bytes),
            });
        }
    }
}

enum Copy {
    Cancelled,
    Failed(FsError),
}
