use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use helix_fs::testing::FakeFs;
use helix_fs::transfer::{self, Choice, Conflict, Event, Mode, Observer, Summary, Transfer};
use helix_fs::{FileSystem, FsError, FsPath, LocalFs};
use tokio_util::sync::CancellationToken;

/// Records events and answers conflicts from a queue (Cancel when it runs out).
#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<Event>>,
    answers: Mutex<VecDeque<Choice>>,
    asked: Mutex<Vec<String>>,
    differ: Mutex<Vec<bool>>,
    /// Cancels this token at the first Progress event.
    cancel_on_progress: Option<CancellationToken>,
}

impl Recorder {
    fn answering(answers: &[Choice]) -> Self {
        Self {
            answers: Mutex::new(answers.iter().copied().collect()),
            ..Self::default()
        }
    }

    fn events(&self) -> Vec<Event> {
        self.events.lock().unwrap().clone()
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl Observer for Recorder {
    fn event(&self, event: Event) {
        if matches!(event, Event::Progress { .. })
            && let Some(token) = &self.cancel_on_progress
        {
            token.cancel();
        }
        self.events.lock().unwrap().push(event);
    }

    async fn conflict(&self, conflict: Conflict) -> Choice {
        self.asked.lock().unwrap().push(conflict.path.to_string());
        self.differ.lock().unwrap().push(conflict.kinds_differ);
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Choice::Cancel)
    }
}

fn p(s: &str) -> FsPath {
    FsPath::new(s).unwrap()
}

async fn run(
    src: &dyn FileSystem,
    dst: &dyn FileSystem,
    same_fs: bool,
    sources: &[&str],
    target: &str,
    mode: Mode,
    observer: &Recorder,
) -> Summary {
    let transfer = Transfer {
        src,
        dst,
        same_fs,
        sources: sources.iter().map(|s| p(s)).collect(),
        target_dir: p(target),
        mode,
    };
    transfer::run(transfer, observer, &CancellationToken::new()).await
}

fn local(dir: &tempfile::TempDir) -> String {
    LocalFs::from_native(dir.path()).unwrap().to_string()
}

#[tokio::test]
async fn copies_files_and_folders_recursively() {
    let src = FakeFs::new()
        .file("/s/a.txt", b"aaa")
        .file("/s/dir/b.txt", b"bb")
        .file("/s/dir/sub/c.txt", b"c");
    let dst = FakeFs::new().dir("/t");
    let rec = Recorder::default();
    let summary = run(
        &src,
        &dst,
        false,
        &["/s/a.txt", "/s/dir"],
        "/t",
        Mode::Copy,
        &rec,
    )
    .await;
    assert_eq!(summary.copied, 3);
    assert_eq!(summary.failed, 0);
    assert_eq!(dst.read("/t/a.txt").unwrap(), b"aaa");
    assert_eq!(dst.read("/t/dir/b.txt").unwrap(), b"bb");
    assert_eq!(dst.read("/t/dir/sub/c.txt").unwrap(), b"c");
    assert!(src.exists("/s/a.txt"), "copy keeps the source");
    let events = rec.events();
    assert_eq!(events[0], Event::Planned { files: 3, bytes: 6 });
    assert!(matches!(
        events.last(),
        Some(Event::Finished {
            copied: 3,
            cancelled: false,
            ..
        })
    ));
}

#[tokio::test]
async fn local_to_local_across_folders() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    std::fs::create_dir(a.path().join("d")).unwrap();
    std::fs::write(a.path().join("d/x.bin"), vec![7u8; 600_000]).unwrap();
    let rec = Recorder::default();
    let from = format!("{}/d", local(&a));
    let summary = run(
        &LocalFs,
        &LocalFs,
        false,
        &[&from],
        &local(&b),
        Mode::Copy,
        &rec,
    )
    .await;
    assert_eq!(summary.copied, 1);
    assert_eq!(
        std::fs::read(b.path().join("d/x.bin")).unwrap(),
        vec![7u8; 600_000]
    );
}

#[tokio::test]
async fn move_across_deletes_only_what_was_fully_copied() {
    let src = FakeFs::new()
        .file("/s/ok.txt", b"1")
        .file("/s/bad.txt", b"2")
        .fail_read("/s/bad.txt", FsError::PermissionDenied("/s/bad.txt".into()));
    let dst = FakeFs::new().dir("/t");
    let rec = Recorder::default();
    let summary = run(
        &src,
        &dst,
        false,
        &["/s/ok.txt", "/s/bad.txt"],
        "/t",
        Mode::Move,
        &rec,
    )
    .await;
    assert_eq!((summary.copied, summary.failed), (1, 1));
    assert!(!src.exists("/s/ok.txt"));
    assert!(src.exists("/s/bad.txt"));
    assert!(
        !dst.exists("/t/bad.txt"),
        "a failed file leaves nothing behind"
    );
    assert!(
        rec.events()
            .iter()
            .any(|e| matches!(e, Event::Failed { code, .. } if code == "permission_denied"))
    );
}

#[tokio::test]
async fn move_across_removes_emptied_source_folders() {
    let src = FakeFs::new().file("/s/d/x", b"1").file("/s/d/e/y", b"2");
    let dst = FakeFs::new().dir("/t");
    let rec = Recorder::default();
    run(&src, &dst, false, &["/s/d"], "/t", Mode::Move, &rec).await;
    assert!(!src.exists("/s/d"));
    assert_eq!(dst.read("/t/d/e/y").unwrap(), b"2");
}

#[tokio::test]
async fn skip_and_replace() {
    let src = FakeFs::new().file("/s/a", b"new a").file("/s/b", b"new b");
    let dst = FakeFs::new().file("/t/a", b"old a").file("/t/b", b"old b");
    let rec = Recorder::answering(&[Choice::Skip, Choice::Replace]);
    let summary = run(&src, &dst, false, &["/s/a", "/s/b"], "/t", Mode::Copy, &rec).await;
    assert_eq!(rec.asked(), ["/t/a", "/t/b"]);
    assert_eq!((summary.copied, summary.skipped), (1, 1));
    assert_eq!(dst.read("/t/a").unwrap(), b"old a");
    assert_eq!(dst.read("/t/b").unwrap(), b"new b");
}

#[tokio::test]
async fn an_all_choice_is_remembered() {
    let src = FakeFs::new()
        .file("/s/a", b"1")
        .file("/s/b", b"2")
        .file("/s/c", b"3");
    let dst = FakeFs::new()
        .file("/t/a", b"x")
        .file("/t/b", b"x")
        .file("/t/c", b"x");
    let rec = Recorder::answering(&[Choice::ReplaceAll]);
    run(
        &src,
        &dst,
        false,
        &["/s/a", "/s/b", "/s/c"],
        "/t",
        Mode::Copy,
        &rec,
    )
    .await;
    assert_eq!(rec.asked().len(), 1);
    assert_eq!(dst.read("/t/c").unwrap(), b"3");
}

#[tokio::test]
async fn rename_picks_the_next_free_number() {
    let src = FakeFs::new().file("/s/a.txt", b"new");
    let dst = FakeFs::new()
        .file("/t/a.txt", b"x")
        .file("/t/a_1.txt", b"y");
    let rec = Recorder::answering(&[Choice::Rename]);
    run(&src, &dst, false, &["/s/a.txt"], "/t", Mode::Copy, &rec).await;
    assert_eq!(dst.read("/t/a_2.txt").unwrap(), b"new");
    assert_eq!(dst.read("/t/a.txt").unwrap(), b"x");
}

#[tokio::test]
async fn cancel_from_the_dialog_stops_the_job() {
    let src = FakeFs::new().file("/s/a", b"1").file("/s/b", b"2");
    let dst = FakeFs::new().file("/t/a", b"x");
    let rec = Recorder::answering(&[Choice::Cancel]);
    let summary = run(&src, &dst, false, &["/s/a", "/s/b"], "/t", Mode::Copy, &rec).await;
    assert!(summary.cancelled);
    assert!(!dst.exists("/t/b"));
}

#[tokio::test]
async fn an_existing_folder_is_merged() {
    let src = FakeFs::new().file("/s/d/new.txt", b"n");
    let dst = FakeFs::new().file("/t/d/old.txt", b"o");
    let rec = Recorder::default();
    let summary = run(&src, &dst, false, &["/s/d"], "/t", Mode::Copy, &rec).await;
    assert!(rec.asked().is_empty());
    assert_eq!(summary.copied, 1);
    assert!(dst.exists("/t/d/old.txt") && dst.exists("/t/d/new.txt"));
}

#[tokio::test]
async fn copy_into_its_own_folder_makes_a_numbered_copy() {
    let fs = FakeFs::new().file("/s/a.txt", b"1");
    let rec = Recorder::default();
    run(&fs, &fs, true, &["/s/a.txt"], "/s", Mode::Copy, &rec).await;
    assert!(rec.asked().is_empty());
    assert_eq!(fs.read("/s/a_1.txt").unwrap(), b"1");
}

#[tokio::test]
async fn a_folder_cannot_go_into_itself() {
    let fs = FakeFs::new().file("/s/d/x", b"1").dir("/s/d/sub");
    let rec = Recorder::default();
    let summary = run(&fs, &fs, true, &["/s/d"], "/s/d/sub", Mode::Move, &rec).await;
    assert_eq!(summary.copied, 0);
    assert!(fs.exists("/s/d/x"));
    assert!(
        rec.events()
            .iter()
            .any(|e| matches!(e, Event::Skipped { .. }))
    );
}

#[tokio::test]
async fn same_fs_move_is_a_rename() {
    let fs = FakeFs::new().file("/s/d/x", b"1").dir("/t");
    let rec = Recorder::default();
    let summary = run(&fs, &fs, true, &["/s/d"], "/t", Mode::Move, &rec).await;
    assert_eq!(summary.copied, 1);
    assert_eq!(fs.read("/t/d/x").unwrap(), b"1");
    assert!(!fs.exists("/s/d"));
}

#[tokio::test]
async fn a_changed_size_fails_and_cleans_up() {
    let src = FakeFs::new().file("/s/a", b"12345").report_size("/s/a", 10);
    let dst = FakeFs::new().dir("/t");
    let rec = Recorder::default();
    let summary = run(&src, &dst, false, &["/s/a"], "/t", Mode::Copy, &rec).await;
    assert_eq!(summary.failed, 1);
    assert!(!dst.exists("/t/a"));
    assert!(
        rec.events()
            .iter()
            .any(|e| matches!(e, Event::Failed { code, .. } if code == "file_changed"))
    );
}

#[tokio::test]
async fn names_are_made_valid_for_the_target() {
    let src = FakeFs::new().file("/s/a:b.txt", b"1");
    let dst = FakeFs::new().dir("/t");
    let rec = Recorder::default();
    run(&src, &dst, false, &["/s/a:b.txt"], "/t", Mode::Copy, &rec).await;
    assert_eq!(dst.read("/t/a_b.txt").unwrap(), b"1");
    assert!(rec.events().contains(&Event::Renamed {
        from: "/s/a:b.txt".into(),
        to: "/t/a_b.txt".into()
    }));
}

#[tokio::test]
async fn a_lost_connection_stops_the_job() {
    let src = FakeFs::new()
        .file("/s/a", b"1")
        .file("/s/b", b"2")
        .fail_read("/s/a", FsError::Disconnected("gone".into()));
    let dst = FakeFs::new().dir("/t");
    let rec = Recorder::default();
    let summary = run(&src, &dst, false, &["/s/a", "/s/b"], "/t", Mode::Copy, &rec).await;
    assert_eq!((summary.copied, summary.failed), (0, 1));
    assert!(!dst.exists("/t/b"));
}

#[tokio::test]
async fn cancel_mid_file_removes_the_partial_file_and_keeps_the_source() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    std::fs::write(a.path().join("big"), vec![1u8; 4 * 1024 * 1024]).unwrap();
    let token = CancellationToken::new();
    let rec = Recorder {
        cancel_on_progress: Some(token.clone()),
        ..Recorder::default()
    };
    let transfer = Transfer {
        src: &LocalFs,
        dst: &LocalFs,
        same_fs: false,
        sources: vec![p(&format!("{}/big", local(&a)))],
        target_dir: p(&local(&b)),
        mode: Mode::Move,
    };
    let summary = transfer::run(transfer, &rec, &token).await;
    assert!(summary.cancelled);
    assert!(!b.path().join("big").exists());
    assert!(a.path().join("big").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn symlinked_folders_are_not_followed() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    std::fs::create_dir(a.path().join("d")).unwrap();
    std::fs::write(a.path().join("d/f"), b"1").unwrap();
    std::os::unix::fs::symlink("..", a.path().join("d/loop")).unwrap();
    let rec = Recorder::default();
    let from = format!("{}/d", local(&a));
    let summary = run(
        &LocalFs,
        &LocalFs,
        false,
        &[&from],
        &local(&b),
        Mode::Copy,
        &rec,
    )
    .await;
    assert_eq!(summary.copied, 1);
    assert!(!b.path().join("d/loop").exists());
    assert!(
        rec.events()
            .iter()
            .any(|e| matches!(e, Event::Skipped { path, .. } if path.ends_with("/d/loop")))
    );
}

#[tokio::test]
async fn same_fs_move_merges_into_an_existing_folder() {
    let fs = FakeFs::new()
        .file("/s/d/new.txt", b"n")
        .file("/s/d/sub/deep.txt", b"d")
        .file("/t/d/old.txt", b"o")
        .file("/t/d/sub/keep.txt", b"k");
    let rec = Recorder::default();
    let summary = run(&fs, &fs, true, &["/s/d"], "/t", Mode::Move, &rec).await;
    assert!(rec.asked().is_empty(), "folder on folder is no conflict");
    assert_eq!(summary.failed, 0);
    assert_eq!(fs.read("/t/d/old.txt").unwrap(), b"o");
    assert_eq!(fs.read("/t/d/new.txt").unwrap(), b"n");
    assert_eq!(fs.read("/t/d/sub/keep.txt").unwrap(), b"k");
    assert_eq!(fs.read("/t/d/sub/deep.txt").unwrap(), b"d");
    assert!(!fs.exists("/s/d"), "the emptied source folder is removed");
}

#[tokio::test]
async fn same_fs_move_merge_asks_per_file_and_keeps_what_stays() {
    let fs = FakeFs::new()
        .file("/s/d/a", b"new a")
        .file("/s/d/b", b"new b")
        .file("/t/d/a", b"old a");
    let rec = Recorder::answering(&[Choice::Skip]);
    let summary = run(&fs, &fs, true, &["/s/d"], "/t", Mode::Move, &rec).await;
    assert_eq!(rec.asked(), ["/t/d/a"]);
    assert_eq!(summary.skipped, 1);
    assert_eq!(fs.read("/t/d/a").unwrap(), b"old a");
    assert_eq!(fs.read("/t/d/b").unwrap(), b"new b");
    assert_eq!(fs.read("/s/d/a").unwrap(), b"new a", "skipped file stays");
}

#[tokio::test]
async fn replace_never_deletes_the_source_on_move() {
    let fs = FakeFs::new().file("/t/x/x", b"precious");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&fs, &fs, true, &["/t/x/x"], "/t", Mode::Move, &rec).await;
    assert_eq!(fs.read("/t/x/x").unwrap(), b"precious");
    assert_eq!(summary.failed, 1);
    assert_eq!(summary.skipped, 0);
}

#[tokio::test]
async fn replace_never_deletes_the_source_on_copy() {
    let fs = FakeFs::new().file("/t/x/x", b"precious");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&fs, &fs, true, &["/t/x/x"], "/t", Mode::Copy, &rec).await;
    assert_eq!(fs.read("/t/x/x").unwrap(), b"precious");
    assert_eq!(summary.failed, 1);
}

#[tokio::test]
async fn progress_is_throttled_and_ends_at_the_total() {
    let mut src = FakeFs::new();
    for i in 0..200 {
        src = src.file(&format!("/s/f{i:03}"), b"x");
    }
    let dst = FakeFs::new().dir("/t");
    let rec = Recorder::default();
    run(&src, &dst, false, &["/s"], "/t", Mode::Copy, &rec).await;
    let progress: Vec<(u64, u64)> = rec
        .events()
        .iter()
        .filter_map(|e| match e {
            Event::Progress { done, total, .. } => Some((*done, *total)),
            _ => None,
        })
        .collect();
    assert!(
        progress.len() <= 3,
        "got {} progress events",
        progress.len()
    );
    assert_eq!(progress.last().copied(), Some((200, 200)));
}

#[tokio::test]
async fn a_skipped_file_does_not_stop_progress_reaching_the_total() {
    let src = FakeFs::new().file("/s/a", b"123").file("/s/b", b"45");
    let dst = FakeFs::new().file("/t/a", b"old");
    let rec = Recorder::answering(&[Choice::Skip]);
    run(&src, &dst, false, &["/s/a", "/s/b"], "/t", Mode::Copy, &rec).await;
    let last = rec.events().into_iter().rev().find_map(|e| match e {
        Event::Progress { done, total, .. } => Some((done, total)),
        _ => None,
    });
    assert_eq!(last, Some((2, 2)));
}

#[tokio::test]
async fn move_across_removes_each_source_as_soon_as_it_is_copied() {
    let src = FakeFs::new()
        .file("/s/a", b"1")
        .file("/s/b", b"2")
        .file("/s/c", b"3")
        .fail_read("/s/b", FsError::Disconnected("gone".into()));
    let dst = FakeFs::new().dir("/t");
    let rec = Recorder::default();
    let summary = run(
        &src,
        &dst,
        false,
        &["/s/a", "/s/b", "/s/c"],
        "/t",
        Mode::Move,
        &rec,
    )
    .await;
    assert_eq!(summary.copied, 1);
    assert!(!src.exists("/s/a"));
    assert_eq!(dst.read("/t/a").unwrap(), b"1");
    assert!(src.exists("/s/b") && src.exists("/s/c"));
    assert!(!dst.exists("/t/b") && !dst.exists("/t/c"));
}

// --- Case-insensitive file systems and safe replace -------------------------------------

#[tokio::test]
async fn copy_into_its_own_folder_ignores_case() {
    let fs = FakeFs::new().case_insensitive().file("/S/a.txt", b"orig");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&fs, &fs, true, &["/S/a.txt"], "/s", Mode::Copy, &rec).await;
    assert!(rec.asked().is_empty(), "same folder, so a numbered copy");
    assert_eq!(summary.failed, 0);
    assert_eq!(fs.read("/s/a.txt").unwrap(), b"orig");
    assert_eq!(fs.read("/s/a_1.txt").unwrap(), b"orig");
}

#[tokio::test]
async fn move_into_its_own_folder_ignores_case() {
    let fs = FakeFs::new().case_insensitive().file("/S/a.txt", b"orig");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&fs, &fs, true, &["/S/a.txt"], "/s", Mode::Move, &rec).await;
    assert!(rec.asked().is_empty());
    assert_eq!(summary.skipped, 1);
    assert_eq!(fs.read("/s/a.txt").unwrap(), b"orig");
}

#[tokio::test]
async fn a_folder_cannot_go_into_itself_ignoring_case() {
    let fs = FakeFs::new()
        .case_insensitive()
        .file("/s/d/x", b"1")
        .dir("/s/d/sub");
    let rec = Recorder::default();
    let summary = run(&fs, &fs, true, &["/S/D"], "/s/d/sub", Mode::Move, &rec).await;
    assert_eq!(summary.copied, 0);
    assert_eq!(fs.read("/s/d/x").unwrap(), b"1");
}

#[tokio::test]
async fn replace_writes_first_so_a_source_that_is_the_target_survives() {
    // The guards cannot see that /S/a.txt and /s/a.txt are one file (same_fs is false),
    // so only the safe replace stands between Replace and data loss.
    let fs = FakeFs::new().case_insensitive().file("/S/a.txt", b"orig");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&fs, &fs, false, &["/S/a.txt"], "/s", Mode::Copy, &rec).await;
    assert_eq!(rec.asked(), ["/s/a.txt"]);
    assert_eq!(summary.failed, 0, "{:?}", rec.events());
    assert_eq!(fs.read("/s/a.txt").unwrap(), b"orig");
    assert_eq!(fs.paths(), ["/s", "/s/a.txt"], "no temporary file left");
}

#[tokio::test]
async fn cancel_during_a_replace_keeps_the_old_target() {
    let src = FakeFs::new().file("/s/big", &vec![1u8; 600_000]);
    let dst = FakeFs::new().file("/t/big", b"old");
    let token = CancellationToken::new();
    let rec = Recorder {
        answers: Mutex::new([Choice::Replace].into_iter().collect()),
        cancel_on_progress: Some(token.clone()),
        ..Recorder::default()
    };
    let transfer = Transfer {
        src: &src,
        dst: &dst,
        same_fs: false,
        sources: vec![p("/s/big")],
        target_dir: p("/t"),
        mode: Mode::Move,
    };
    let summary = transfer::run(transfer, &rec, &token).await;
    assert!(summary.cancelled);
    assert_eq!(dst.read("/t/big").unwrap(), b"old");
    assert_eq!(dst.paths(), ["/t", "/t/big"], "no temporary file left");
    assert!(src.exists("/s/big"));
}

#[tokio::test]
async fn a_failed_replace_keeps_the_old_target() {
    let src = FakeFs::new().file("/s/a", b"12345").report_size("/s/a", 10);
    let dst = FakeFs::new().file("/t/a", b"old");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&src, &dst, false, &["/s/a"], "/t", Mode::Copy, &rec).await;
    assert_eq!(summary.failed, 1);
    assert_eq!(dst.read("/t/a").unwrap(), b"old");
    assert_eq!(dst.paths(), ["/t", "/t/a"]);
}

#[tokio::test]
async fn replace_of_another_file_leaves_no_temporary_file() {
    let src = FakeFs::new().file("/s/a", b"new");
    let dst = FakeFs::new().file("/t/a", b"old").file("/t/b", b"b");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&src, &dst, false, &["/s/a"], "/t", Mode::Move, &rec).await;
    assert_eq!((summary.copied, summary.failed), (1, 0));
    assert_eq!(dst.read("/t/a").unwrap(), b"new");
    assert_eq!(dst.paths(), ["/t", "/t/a", "/t/b"]);
    assert!(!src.exists("/s/a"));
}

#[tokio::test]
async fn replace_keeps_the_permissions_of_the_replaced_file() {
    let src = FakeFs::new().file("/s/key", b"new").file("/s/run", b"new");
    let dst = FakeFs::new().file("/t/key", b"old").file("/t/run", b"old");
    dst.set_mode(&p("/t/key"), 0o600).await.unwrap();
    dst.set_mode(&p("/t/run"), 0o755).await.unwrap();
    let rec = Recorder::answering(&[Choice::ReplaceAll]);
    let summary = run(
        &src,
        &dst,
        false,
        &["/s/key", "/s/run"],
        "/t",
        Mode::Copy,
        &rec,
    )
    .await;
    assert_eq!((summary.copied, summary.failed), (2, 0));
    assert_eq!(dst.read("/t/key").unwrap(), b"new");
    assert_eq!(dst.stat(&p("/t/key")).await.unwrap().mode, Some(0o600));
    assert_eq!(dst.stat(&p("/t/run")).await.unwrap().mode, Some(0o755));
}

#[tokio::test]
async fn replace_drops_setuid_and_setgid() {
    let src = FakeFs::new().file("/s/tool", b"new");
    let dst = FakeFs::new().file("/t/tool", b"old");
    dst.set_mode(&p("/t/tool"), 0o6755).await.unwrap();
    let rec = Recorder::answering(&[Choice::Replace]);
    run(&src, &dst, false, &["/s/tool"], "/t", Mode::Copy, &rec).await;
    assert_eq!(dst.stat(&p("/t/tool")).await.unwrap().mode, Some(0o755));

    let src = FakeFs::new().file("/s/tool", b"new");
    let dst = FakeFs::new().file("/t/tool", b"old");
    dst.set_mode(&p("/t/tool"), 0o4755).await.unwrap();
    let rec = Recorder::answering(&[Choice::Replace]);
    run(&src, &dst, false, &["/s/tool"], "/t", Mode::Copy, &rec).await;
    assert_eq!(dst.stat(&p("/t/tool")).await.unwrap().mode, Some(0o755));
}

#[tokio::test]
async fn a_new_file_gets_no_mode_from_the_engine() {
    let src = FakeFs::new().file("/s/a", b"new");
    let dst = FakeFs::new().dir("/t");
    let rec = Recorder::default();
    run(&src, &dst, false, &["/s/a"], "/t", Mode::Copy, &rec).await;
    assert_eq!(dst.mode("/t/a"), None);
}

#[tokio::test]
async fn same_fs_move_replace_swaps_the_file() {
    let fs = FakeFs::new().file("/s/a", b"new").file("/t/a", b"old");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&fs, &fs, true, &["/s/a"], "/t", Mode::Move, &rec).await;
    assert_eq!((summary.copied, summary.failed), (1, 0));
    assert_eq!(fs.read("/t/a").unwrap(), b"new");
    assert_eq!(fs.paths(), ["/s", "/t", "/t/a"]);
}

// --- Type mismatches -------------------------------------------------------------------

fn failed_messages(rec: &Recorder) -> Vec<(String, String)> {
    rec.events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Failed { code, message, .. } => Some((code, message)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn replace_is_refused_when_a_file_meets_a_folder() {
    let src = FakeFs::new().file("/s/d", b"f");
    let dst = FakeFs::new().file("/t/d/keep.txt", b"k");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&src, &dst, false, &["/s/d"], "/t", Mode::Move, &rec).await;
    assert_eq!(summary.failed, 1);
    assert_eq!(dst.read("/t/d/keep.txt").unwrap(), b"k");
    assert!(src.exists("/s/d"));
    let failed = failed_messages(&rec);
    assert_eq!(failed[0].0, "already_exists");
    assert!(
        failed[0].1.contains("A folder named d already exists"),
        "{failed:?}"
    );
}

#[tokio::test]
async fn replace_is_refused_when_a_folder_meets_a_file() {
    let src = FakeFs::new().file("/s/d/x", b"1");
    let dst = FakeFs::new().file("/t/d", b"f");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&src, &dst, false, &["/s/d"], "/t", Mode::Copy, &rec).await;
    assert_eq!(summary.failed, 1);
    assert_eq!(dst.read("/t/d").unwrap(), b"f");
    let failed = failed_messages(&rec);
    assert_eq!(failed[0].0, "already_exists");
    assert!(
        failed[0].1.contains("A file named d already exists"),
        "{failed:?}"
    );
}

#[tokio::test]
async fn replace_all_does_not_cover_a_type_mismatch() {
    let src = FakeFs::new().file("/s/a", b"new").file("/s/b", b"new");
    let dst = FakeFs::new().file("/t/a", b"old").file("/t/b/keep", b"k");
    let rec = Recorder::answering(&[Choice::ReplaceAll, Choice::Skip]);
    let summary = run(&src, &dst, false, &["/s/a", "/s/b"], "/t", Mode::Copy, &rec).await;
    assert_eq!(rec.asked(), ["/t/a", "/t/b"]);
    assert_eq!((summary.copied, summary.skipped), (1, 1));
    assert_eq!(dst.read("/t/a").unwrap(), b"new");
    assert_eq!(dst.read("/t/b/keep").unwrap(), b"k");
}

#[tokio::test]
async fn same_fs_move_refuses_replace_on_a_type_mismatch() {
    let fs = FakeFs::new().file("/s/d", b"f").file("/t/d/keep", b"k");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&fs, &fs, true, &["/s/d"], "/t", Mode::Move, &rec).await;
    assert_eq!(summary.failed, 1);
    assert_eq!(fs.read("/t/d/keep").unwrap(), b"k");
    assert_eq!(fs.read("/s/d").unwrap(), b"f");
}

// --- Server-side copy ------------------------------------------------------------------

#[tokio::test]
async fn server_copy_copies_a_folder() {
    let fs = FakeFs::new()
        .server_copy()
        .file("/s/d/x", b"1")
        .file("/s/d/e/y", b"22")
        .dir("/t");
    let rec = Recorder::default();
    let summary = run(&fs, &fs, true, &["/s/d"], "/t", Mode::Copy, &rec).await;
    assert_eq!((summary.copied, summary.failed), (2, 0));
    assert_eq!(fs.copies(), 2, "the bytes did not go through Helix");
    assert_eq!(fs.read("/t/d/x").unwrap(), b"1");
    assert_eq!(fs.read("/t/d/e/y").unwrap(), b"22");
    assert!(fs.exists("/s/d/x"));
    let last = rec.events().into_iter().rev().find_map(|e| match e {
        Event::Progress { done, total, .. } => Some((done, total)),
        _ => None,
    });
    assert_eq!(last, Some((3, 3)));
}

#[tokio::test]
async fn server_copy_makes_a_numbered_copy_in_its_own_folder() {
    let fs = FakeFs::new().server_copy().file("/s/a.txt", b"1");
    let rec = Recorder::default();
    run(&fs, &fs, true, &["/s/a.txt"], "/s", Mode::Copy, &rec).await;
    assert_eq!(fs.copies(), 1);
    assert_eq!(fs.read("/s/a_1.txt").unwrap(), b"1");
    assert_eq!(fs.read("/s/a.txt").unwrap(), b"1");
}

#[tokio::test]
async fn a_replace_that_keeps_permissions_streams_instead_of_server_copying() {
    let fs = FakeFs::new()
        .server_copy()
        .file("/s/key", b"new")
        .file("/t/key", b"old");
    fs.set_mode(&p("/t/key"), 0o600).await.unwrap();
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&fs, &fs, true, &["/s/key"], "/t", Mode::Copy, &rec).await;
    assert_eq!((summary.copied, summary.failed), (1, 0));
    assert_eq!(fs.copies(), 0, "the mode must be set before the content");
    assert_eq!(fs.read("/t/key").unwrap(), b"new");
    assert_eq!(fs.stat(&p("/t/key")).await.unwrap().mode, Some(0o600));
}

#[tokio::test]
async fn a_new_target_still_uses_the_server_copy() {
    let fs = FakeFs::new().server_copy().file("/s/a", b"1").dir("/t");
    let rec = Recorder::default();
    run(&fs, &fs, true, &["/s/a"], "/t", Mode::Copy, &rec).await;
    assert_eq!(fs.copies(), 1);
    assert_eq!(fs.read("/t/a").unwrap(), b"1");
}

#[tokio::test]
async fn a_failing_server_copy_removes_its_partial_target() {
    let fs = FakeFs::new()
        .server_copy()
        .file("/s/a", b"123456")
        .dir("/t")
        .fail_copy("/s/a", FsError::Io("quota".into()));
    let rec = Recorder::default();
    let summary = run(&fs, &fs, true, &["/s/a"], "/t", Mode::Copy, &rec).await;
    assert_eq!(summary.failed, 1);
    assert!(!fs.exists("/t/a"));
    assert!(fs.exists("/s/a"));
}

#[tokio::test]
async fn local_same_fs_copy_of_a_folder_and_a_numbered_copy() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    std::fs::create_dir(a.path().join("d")).unwrap();
    std::fs::write(a.path().join("d/f.txt"), b"data").unwrap();
    let from = format!("{}/d", local(&a));
    let rec = Recorder::default();
    let summary = run(
        &LocalFs,
        &LocalFs,
        true,
        &[&from],
        &local(&b),
        Mode::Copy,
        &rec,
    )
    .await;
    assert_eq!((summary.copied, summary.failed), (1, 0));
    assert_eq!(std::fs::read(b.path().join("d/f.txt")).unwrap(), b"data");
    let rec = Recorder::default();
    let summary = run(
        &LocalFs,
        &LocalFs,
        true,
        &[&from],
        &local(&a),
        Mode::Copy,
        &rec,
    )
    .await;
    assert_eq!((summary.copied, summary.failed), (1, 0));
    assert!(rec.asked().is_empty());
    assert_eq!(std::fs::read(a.path().join("d_1/f.txt")).unwrap(), b"data");
    assert_eq!(std::fs::read(a.path().join("d/f.txt")).unwrap(), b"data");
}

// --- Moves across devices --------------------------------------------------------------

#[tokio::test]
async fn same_fs_move_across_devices_copies_then_removes() {
    let fs = FakeFs::new()
        .file("/s/d/x", b"1")
        .file("/s/d/e/y", b"22")
        .dir("/mnt/t")
        .device("/mnt");
    let rec = Recorder::default();
    let summary = run(&fs, &fs, true, &["/s/d"], "/mnt/t", Mode::Move, &rec).await;
    assert_eq!(
        (summary.copied, summary.failed),
        (2, 0),
        "{:?}",
        rec.events()
    );
    assert_eq!(fs.read("/mnt/t/d/x").unwrap(), b"1");
    assert_eq!(fs.read("/mnt/t/d/e/y").unwrap(), b"22");
    assert!(!fs.exists("/s/d"));
}

#[tokio::test]
async fn a_conflict_says_when_a_file_meets_a_folder() {
    let src = FakeFs::new().file("/s/a", b"1").file("/s/b", b"2");
    let dst = FakeFs::new().file("/t/a", b"x").dir("/t/b");
    let rec = Recorder::answering(&[Choice::Skip, Choice::Skip]);
    run(&src, &dst, false, &["/s/a", "/s/b"], "/t", Mode::Copy, &rec).await;
    assert_eq!(*rec.differ.lock().unwrap(), [false, true]);
}

// --- Connection lost during a safe replace -----------------------------------------------

fn failures(rec: &Recorder) -> Vec<(String, String, String)> {
    rec.events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Failed {
                path,
                code,
                message,
            } => Some((path, code, message)),
            _ => None,
        })
        .collect()
}

fn temps(fs: &FakeFs, dir: &str) -> Vec<String> {
    fs.paths()
        .into_iter()
        .filter(|p| p.starts_with(&format!("{dir}/.")) && p.contains(".helix-"))
        .collect()
}

#[tokio::test]
async fn lost_connection_before_the_old_target_goes_names_the_leftover_temp() {
    let src = FakeFs::new().file("/s/a", b"new").file("/s/b", b"2");
    let dst = FakeFs::new().file("/t/a", b"old").offline_on_remove("/t/a");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&src, &dst, false, &["/s/a", "/s/b"], "/t", Mode::Copy, &rec).await;
    // The job stops: the connection is gone.
    assert_eq!(summary.copied, 0);
    assert!(!dst.exists("/t/b"));
    assert_eq!(dst.read("/t/a").unwrap(), b"old");
    let left = temps(&dst, "/t");
    assert_eq!(left.len(), 1, "{:?}", dst.paths());
    let failed = failures(&rec);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].1, "disconnected");
    assert!(failed[0].2.contains(&left[0]), "{failed:?}");
}

#[tokio::test]
async fn lost_connection_after_the_old_target_went_says_where_the_content_is() {
    let src = FakeFs::new().file("/s/a", b"new");
    let dst = FakeFs::new()
        .file("/t/a", b"old")
        .offline_on_rename_to("/t/a");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&src, &dst, false, &["/s/a"], "/t", Mode::Copy, &rec).await;
    assert_eq!(summary.copied, 0);
    let left = temps(&dst, "/t");
    assert_eq!(left.len(), 1, "{:?}", dst.paths());
    assert_eq!(dst.read(&left[0]).unwrap(), b"new");
    let failed = failures(&rec);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].1, "disconnected");
    assert!(failed[0].2.contains(&left[0]), "{failed:?}");
}

#[tokio::test]
async fn a_partial_file_that_cannot_be_removed_still_stops_the_job() {
    // A server-side copy writes half of a, then the connection drops.
    let fs = FakeFs::new()
        .server_copy()
        .file("/s/a", b"1111")
        .file("/s/b", b"2")
        .dir("/t")
        .fail_copy("/s/a", FsError::Disconnected("gone".into()))
        .offline_on_remove("/t/a");
    let rec = Recorder::default();
    run(&fs, &fs, true, &["/s/a", "/s/b"], "/t", Mode::Copy, &rec).await;
    let failed = failures(&rec);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].1, "disconnected");
    assert!(
        failed[0].2.contains("/t/a could not be removed"),
        "{failed:?}"
    );
    assert!(!fs.exists("/t/b"));
}

// --- One file system seen as two (two hosts entries for one server) -----------------------

#[tokio::test]
async fn move_replacing_itself_through_another_route_keeps_the_file() {
    // Same server, opened through two nodes: the engine is told they differ.
    let fs = FakeFs::new().file("/s/a", b"keep me");
    let rec = Recorder::answering(&[Choice::Replace]);
    run(&fs, &fs, false, &["/s/a"], "/s", Mode::Move, &rec).await;
    assert_eq!(
        fs.read("/s/a").as_deref(),
        Some(&b"keep me"[..]),
        "{:?}",
        fs.paths()
    );
    assert!(temps(&fs, "/s").is_empty(), "{:?}", fs.paths());
}

#[tokio::test]
async fn move_folder_onto_itself_through_another_route_keeps_everything() {
    let fs = FakeFs::new().file("/s/d/a", b"1").file("/s/d/sub/b", b"2");
    let rec = Recorder::answering(&[Choice::ReplaceAll]);
    run(&fs, &fs, false, &["/s/d"], "/s", Mode::Move, &rec).await;
    assert_eq!(
        fs.read("/s/d/a").as_deref(),
        Some(&b"1"[..]),
        "{:?}",
        fs.paths()
    );
    assert_eq!(
        fs.read("/s/d/sub/b").as_deref(),
        Some(&b"2"[..]),
        "{:?}",
        fs.paths()
    );
}

// --- Modification times --------------------------------------------------------------------

#[tokio::test]
async fn a_copy_keeps_the_modification_time() {
    let src = FakeFs::new()
        .file("/s/a", b"1")
        .modified("/s/a", 1_600_000_000)
        .file("/s/d/b", b"2")
        .modified("/s/d/b", 1_500_000_000);
    let dst = FakeFs::new().file("/t/a", b"old");
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&src, &dst, false, &["/s/a", "/s/d"], "/t", Mode::Copy, &rec).await;
    assert_eq!(summary.copied, 2);
    assert_eq!(
        dst.stat(&p("/t/a")).await.unwrap().modified,
        Some(1_600_000_000)
    );
    assert_eq!(
        dst.stat(&p("/t/d/b")).await.unwrap().modified,
        Some(1_500_000_000)
    );
}

#[tokio::test]
async fn local_files_take_a_modification_time() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), b"x").unwrap();
    let path = p(&format!("{}/a", local(&dir)));
    LocalFs.set_modified(&path, 1_600_000_000).await.unwrap();
    assert_eq!(
        LocalFs.stat(&path).await.unwrap().modified,
        Some(1_600_000_000)
    );
}

#[tokio::test]
async fn replace_never_overwrites_a_file_this_job_just_wrote() {
    // `a:b` is stored as `a_b`, which the second source is already called.
    let fs = FakeFs::new()
        .file("/s/a:b", b"one")
        .file("/s/a_b", b"two")
        .dir("/t");
    let rec = Recorder::answering(&[Choice::ReplaceAll]);
    let summary = run(
        &fs,
        &fs,
        true,
        &["/s/a:b", "/s/a_b"],
        "/t",
        Mode::Move,
        &rec,
    )
    .await;
    assert_eq!((summary.copied, summary.failed), (2, 0));
    assert_eq!(fs.read("/t/a_b").unwrap(), b"one");
    assert_eq!(fs.read("/t/a_b_1").unwrap(), b"two");
    assert!(!fs.exists("/s/a_b"));

    // The same for a copy to another file system that ignores case.
    let src = FakeFs::new()
        .file("/s/Makefile", b"one")
        .file("/s/makefile", b"two");
    let dst = FakeFs::new().case_insensitive().dir("/t");
    let rec = Recorder::answering(&[Choice::ReplaceAll]);
    let sources = ["/s/Makefile", "/s/makefile"];
    let summary = run(&src, &dst, false, &sources, "/t", Mode::Copy, &rec).await;
    assert_eq!((summary.copied, summary.failed), (2, 0));
    assert_eq!(dst.paths().len(), 3, "{:?}", dst.paths());
}

/// A `FakeFs` where one path is a symlink to another (FakeFs has no links of its own).
struct Linked {
    inner: FakeFs,
    link: &'static str,
    to: &'static str,
}

#[async_trait]
impl FileSystem for Linked {
    fn caps(&self) -> helix_fs::Caps {
        self.inner.caps()
    }
    async fn list(&self, dir: &FsPath) -> helix_fs::Result<Vec<helix_fs::Entry>> {
        self.inner.list(dir).await
    }
    async fn stat(&self, path: &FsPath) -> helix_fs::Result<helix_fs::Entry> {
        let mut e = self.inner.stat(path).await?;
        if path.as_str() == self.link {
            e.kind = helix_fs::Kind::Symlink;
            e.link_target = Some(self.to.into());
            e.resolved = Some(helix_fs::Kind::File);
        }
        Ok(e)
    }
    async fn open_read(&self, path: &FsPath) -> helix_fs::Result<helix_fs::Reader> {
        self.inner.open_read(path).await
    }
    async fn open_write(&self, path: &FsPath) -> helix_fs::Result<helix_fs::Writer> {
        self.inner.open_write(path).await
    }
    async fn mkdir(&self, path: &FsPath) -> helix_fs::Result<()> {
        self.inner.mkdir(path).await
    }
    async fn rename(&self, from: &FsPath, to: &FsPath) -> helix_fs::Result<()> {
        self.inner.rename(from, to).await
    }
    async fn copy(&self, from: &FsPath, to: &FsPath) -> helix_fs::Result<()> {
        self.inner.copy(from, to).await
    }
    async fn remove(&self, path: &FsPath, recursive: bool) -> helix_fs::Result<()> {
        self.inner.remove(path, recursive).await
    }
    async fn set_mode(&self, path: &FsPath, mode: u32) -> helix_fs::Result<()> {
        self.inner.set_mode(path, mode).await
    }
    async fn home(&self) -> helix_fs::Result<FsPath> {
        self.inner.home().await
    }
    async fn realpath(&self, path: &FsPath) -> helix_fs::Result<FsPath> {
        if path.as_str() == self.link {
            return Ok(p(self.to));
        }
        self.inner.realpath(path).await
    }
    fn sanitize_name(&self, name: &str) -> String {
        self.inner.sanitize_name(name)
    }
}

#[tokio::test]
async fn a_symlink_cannot_replace_its_own_target() {
    // /s/real is a link to /t/real: replacing /t/real with it would leave a link to itself.
    let fs = Linked {
        inner: FakeFs::new().file("/s/real", b"").file("/t/real", b"data"),
        link: "/s/real",
        to: "/t/real",
    };
    let rec = Recorder::answering(&[Choice::Replace]);
    let summary = run(&fs, &fs, true, &["/s/real"], "/t", Mode::Move, &rec).await;
    assert_eq!((summary.copied, summary.failed), (0, 1));
    assert_eq!(fs.inner.read("/t/real").unwrap(), b"data");
    assert!(fs.inner.exists("/s/real"));
}

/// Runs a copy of `/s/a` into `/t`, cancelling one second in; also returns how long it took.
async fn cancel_after_a_second(src: &FakeFs, dst: &FakeFs) -> (Summary, std::time::Duration) {
    let token = CancellationToken::new();
    let rec = Recorder::default();
    let transfer = Transfer {
        src,
        dst,
        same_fs: false,
        sources: vec![p("/s/a")],
        target_dir: p("/t"),
        mode: Mode::Move,
    };
    let started = tokio::time::Instant::now();
    let (summary, ()) = tokio::join!(transfer::run(transfer, &rec, &token), async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        token.cancel();
    });
    (summary, started.elapsed())
}

#[tokio::test(start_paused = true)]
async fn cancel_ends_a_stuck_read_and_removes_the_partial_file() {
    let src = FakeFs::new().file("/s/a", b"abc").hang_read("/s/a");
    let dst = FakeFs::new().dir("/t");
    let (summary, took) = cancel_after_a_second(&src, &dst).await;
    assert!(summary.cancelled);
    assert!(took < std::time::Duration::from_secs(2), "{took:?}");
    assert!(!dst.exists("/t/a"));
    assert!(src.exists("/s/a"));
}

#[tokio::test(start_paused = true)]
async fn cancel_ends_a_stuck_listing() {
    let src = FakeFs::new().file("/s/a/b", b"x").hang_list("/s/a");
    let dst = FakeFs::new().file("/t/keep", b"k");
    let (summary, took) = cancel_after_a_second(&src, &dst).await;
    assert!(summary.cancelled);
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
    assert!(src.exists("/s/a/b"));
    assert_eq!(dst.paths(), ["/t", "/t/keep"], "nothing removed");
}

/// Copies `/s/a` over the existing `/t/a` (Replace), cancelling one second in.
async fn replace_cancelled_after_a_second(src: &FakeFs, dst: &FakeFs) -> Summary {
    let token = CancellationToken::new();
    let rec = Recorder::answering(&[Choice::Replace]);
    let transfer = Transfer {
        src,
        dst,
        same_fs: false,
        sources: vec![p("/s/a")],
        target_dir: p("/t"),
        mode: Mode::Copy,
    };
    let (summary, ()) = tokio::join!(transfer::run(transfer, &rec, &token), async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        token.cancel();
    });
    summary
}

#[tokio::test(start_paused = true)]
async fn an_abandoned_replace_removes_its_temporary_file() {
    // Removing the old target never returns, so the job is abandoned during the swap.
    let src = FakeFs::new().file("/s/a", b"new");
    let dst = FakeFs::new().file("/t/a", b"old").hang_remove("/t/a");
    let summary = replace_cancelled_after_a_second(&src, &dst).await;
    assert!(summary.cancelled);
    assert_eq!(dst.paths(), ["/t", "/t/a"], "no temporary file left");
    assert_eq!(dst.read("/t/a").unwrap(), b"old");
}

#[tokio::test(start_paused = true)]
async fn an_abandoned_replace_keeps_a_temporary_file_that_may_be_the_only_copy() {
    // The old target is gone and the rename onto it never returns.
    let src = FakeFs::new().file("/s/a", b"new");
    let dst = FakeFs::new().file("/t/a", b"old").hang_rename_to("/t/a");
    let summary = replace_cancelled_after_a_second(&src, &dst).await;
    assert!(summary.cancelled);
    let paths = dst.paths();
    assert_eq!(paths.len(), 2, "{paths:?}");
    assert!(paths[1].starts_with("/t/.a.helix-"), "{paths:?}");
    assert_eq!(dst.read(&paths[1]).unwrap(), b"new");
}
