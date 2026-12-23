//! Notices when an editor saved a file: watches its folder, because editors often save
//! to a temporary file and rename it over the original.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use notify_debouncer_mini::notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_mini::{DebounceEventResult, Debouncer, new_debouncer};

use crate::state::lock;

pub type WatchId = u64;

/// A running watch. Dropping it stops the events, also a wait for a quiet file.
pub struct Watch {
    cancelled: Arc<AtomicBool>,
    _debouncer: Debouncer<RecommendedWatcher>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Set first, so a wait inside the debouncer thread ends before that thread is joined.
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

/// Events within this window count as one save.
pub const DEBOUNCE: Duration = Duration::from_millis(500);
/// After a save the file must keep the same size and modification time this long.
pub const SETTLE: Duration = Duration::from_millis(1000);
/// How often the file is checked while waiting for it to settle.
pub const SETTLE_POLL: Duration = Duration::from_millis(250);
/// Longest wait for a file that keeps changing; after this it is reported anyway.
pub const SETTLE_MAX: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Watches {
    next: AtomicU64,
    map: Mutex<HashMap<WatchId, Watch>>,
}

impl Watches {
    /// Calls `on_change` (on a watcher thread) each time `file` was saved with new
    /// content: its size or modification time differs from the last one seen.
    pub fn watch(
        &self,
        file: &Path,
        on_change: impl Fn() + Send + 'static,
    ) -> std::io::Result<WatchId> {
        let dir = file
            .parent()
            .ok_or_else(|| std::io::Error::other("the file has no folder"))?
            .to_path_buf();
        let name = file
            .file_name()
            .ok_or_else(|| std::io::Error::other("the path has no file name"))?
            .to_os_string();
        let target = file.to_path_buf();
        let mut last = stamp(&target);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let mut debouncer = new_debouncer(DEBOUNCE, move |result: DebounceEventResult| {
            let Ok(events) = result else {
                return;
            };
            if !events
                .iter()
                .any(|e| e.path.file_name() == Some(name.as_os_str()))
            {
                return;
            }
            // Gone for a moment (mid-rename): the next event sees the new file.
            let now = stamp(&target);
            if now.is_none() || now == last {
                return;
            }
            // Waiting here blocks only this watch: every watch has its own debouncer
            // thread. Events that arrive meanwhile are handled afterwards and find the
            // stamp unchanged.
            let Some(settled) = wait_until_quiet(&target, now, &stop) else {
                return;
            };
            if Some(settled) != last {
                last = Some(settled);
                on_change();
            }
        })
        .map_err(std::io::Error::other)?;
        debouncer
            .watcher()
            .watch(&dir, RecursiveMode::NonRecursive)
            .map_err(std::io::Error::other)?;
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        lock(&self.map).insert(
            id,
            Watch {
                cancelled,
                _debouncer: debouncer,
            },
        );
        Ok(id)
    }

    /// Stops a watch and hands it back, so the caller decides where it is dropped
    /// (dropping joins the watcher thread).
    pub fn unwatch(&self, id: WatchId) -> Option<Watch> {
        lock(&self.map).remove(&id)
    }

    /// Stops every watch, e.g. when the page reloads.
    pub fn clear(&self) -> Vec<Watch> {
        lock(&self.map).drain().map(|(_, w)| w).collect()
    }
}

/// Polls until the file kept one stamp for `SETTLE`, or `SETTLE_MAX` passed. Returns the
/// final stamp, or `None` when cancelled or when the file is missing at the end.
fn wait_until_quiet(
    path: &Path,
    mut seen: Option<(u64, SystemTime)>,
    cancelled: &AtomicBool,
) -> Option<(u64, SystemTime)> {
    let start = Instant::now();
    let mut quiet = Duration::ZERO;
    loop {
        std::thread::sleep(SETTLE_POLL);
        if cancelled.load(Ordering::SeqCst) {
            return None;
        }
        let now = stamp(path);
        if now.is_some() && now == seen {
            quiet += SETTLE_POLL;
        } else {
            // Changed, or gone mid-rename: start counting again.
            quiet = Duration::ZERO;
            seen = now;
        }
        if quiet >= SETTLE || start.elapsed() >= SETTLE_MAX {
            return now;
        }
    }
}

fn stamp(path: &Path) -> Option<(u64, SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    fn counter() -> (Arc<AtomicUsize>, impl Fn() + Send + 'static) {
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        (count, move || {
            c.fetch_add(1, Ordering::SeqCst);
        })
    }

    fn wait_for(count: &AtomicUsize, n: usize) {
        for _ in 0..100 {
            if count.load(Ordering::SeqCst) >= n {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("expected {n} events, got {}", count.load(Ordering::SeqCst));
    }

    /// Longer than the debounce, so a stray second event would have arrived.
    fn settle() {
        std::thread::sleep(DEBOUNCE * 3);
    }

    #[test]
    fn a_direct_write_is_one_event() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"one").unwrap();
        let watches = Watches::default();
        let (count, on_change) = counter();
        watches.watch(&file, on_change).unwrap();
        std::fs::write(&file, b"second version").unwrap();
        wait_for(&count, 1);
        settle();
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_save_through_a_temp_file_and_rename_is_one_event() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"one").unwrap();
        let watches = Watches::default();
        let (count, on_change) = counter();
        watches.watch(&file, on_change).unwrap();
        let tmp = dir.path().join(".a.txt.swp");
        std::fs::write(&tmp, b"second version").unwrap();
        std::fs::rename(&tmp, &file).unwrap();
        wait_for(&count, 1);
        settle();
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn slow_writing_is_one_event_after_the_last_part() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"one").unwrap();
        let watches = Watches::default();
        let (count, on_change) = counter();
        watches.watch(&file, on_change).unwrap();
        for part in 0..3 {
            // Reopened per part: Windows reports an appended file late while a handle stays open.
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&file)
                .unwrap();
            f.write_all(b"part of the new content\n").unwrap();
            f.flush().unwrap();
            drop(f);
            assert_eq!(count.load(Ordering::SeqCst), 0, "after part {part}");
            if part < 2 {
                std::thread::sleep(Duration::from_millis(700));
            }
        }
        let last_write = Instant::now();
        wait_for(&count, 1);
        assert!(last_write.elapsed() >= SETTLE - Duration::from_millis(300));
        settle();
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn unwatch_while_waiting_for_quiet_gives_no_event() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"one").unwrap();
        let watches = Watches::default();
        let (count, on_change) = counter();
        let id = watches.watch(&file, on_change).unwrap();
        std::fs::write(&file, b"second version").unwrap();
        // Past the debounce, inside the settle wait.
        std::thread::sleep(DEBOUNCE + SETTLE_POLL);
        drop(watches.unwatch(id));
        std::thread::sleep(SETTLE * 3);
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn another_file_in_the_folder_is_no_event() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"one").unwrap();
        let watches = Watches::default();
        let (count, on_change) = counter();
        watches.watch(&file, on_change).unwrap();
        std::fs::write(dir.path().join("b.txt"), b"other").unwrap();
        settle();
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn unwatch_and_clear_stop_the_events() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        std::fs::write(&a, b"one").unwrap();
        std::fs::write(&b, b"one").unwrap();
        let watches = Watches::default();
        let (count, on_change) = counter();
        let id = watches.watch(&a, on_change).unwrap();
        let (count_b, on_change_b) = counter();
        watches.watch(&b, on_change_b).unwrap();
        assert!(watches.unwatch(id).is_some());
        assert!(watches.unwatch(id).is_none());
        assert_eq!(watches.clear().len(), 1);
        std::fs::write(&a, b"second version").unwrap();
        std::fs::write(&b, b"second version").unwrap();
        settle();
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert_eq!(count_b.load(Ordering::SeqCst), 0);
    }
}
