use helix_fs::FsPath;
use helix_fs::ops::set_mode_all;
use helix_fs::testing::FakeFs;

#[tokio::test]
async fn set_mode_all_changes_children_before_their_folder() {
    // 644 takes away the x bit: a folder changed first could no longer be listed.
    let fs = FakeFs::new().file("/d/e/f", b"").file("/d/g", b"");
    set_mode_all(&fs, &[FsPath::new("/d").unwrap()], 0o644, true)
        .await
        .unwrap();
    for path in ["/d", "/d/e", "/d/e/f", "/d/g"] {
        assert_eq!(fs.mode(path), Some(0o644), "{path}");
    }
}
