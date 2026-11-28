use super::super::*;
use std::path::Path;

const SAMPLE: &str = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t\t\"label\"\t\t\"\"\n\t\t\"apps\"\n\t\t{\n\t\t\t\"228980\"\t\t\"123456\"\n\t\t\t\"620\"\t\t\"789012\"\n\t\t}\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t\t\"label\"\t\t\"\"\n\t\t\"apps\"\n\t\t{\n\t\t\t\"440\"\t\t\"111\"\n\t\t}\n\t}\n}\n";

#[test]
fn moves_entry_between_apps_blocks() {
    let out = update_libraryfolders_apps(
        SAMPLE,
        620,
        Path::new("C:\\Program Files (x86)\\Steam"),
        Path::new("D:\\SteamLibrary"),
        789012,
    )
    .expect("should rewrite");

    // Removed from source block.
    let zero_block = &out[..out.find("\"1\"").unwrap()];
    assert!(
        !zero_block.contains("\"620\""),
        "620 should be gone from folder 0"
    );
    // Other source entries are untouched.
    assert!(zero_block.contains("\"228980\""));
    // Added to destination block.
    let one_block = &out[out.find("\"1\"").unwrap()..];
    assert!(
        one_block.contains("\"620\"\t\t\"789012\""),
        "620 should be in folder 1"
    );
    assert!(one_block.contains("\"440\""));
}

#[test]
fn destination_missing_returns_none() {
    // Destination path not present in the file → don't touch it.
    let out = update_libraryfolders_apps(
        SAMPLE,
        620,
        Path::new("C:\\Program Files (x86)\\Steam"),
        Path::new("E:\\Nope"),
        1,
    );
    assert!(out.is_none());
}

#[test]
fn missing_source_entry_still_adds_to_destination() {
    // App not currently indexed anywhere, but destination exists → add it.
    let out = update_libraryfolders_apps(
        SAMPLE,
        999,
        Path::new("C:\\Program Files (x86)\\Steam"),
        Path::new("D:\\SteamLibrary"),
        42,
    )
    .expect("should add to destination");
    let one_block = &out[out.find("\"1\"").unwrap()..];
    assert!(one_block.contains("\"999\"\t\t\"42\""));
}

#[test]
fn move_dir_copies_all_files() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let dst = tmp.path().join("dst");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("a.bin"), vec![1u8; 100]).unwrap();
    std::fs::write(src.join("sub/b.bin"), vec![2u8; 200]).unwrap();

    let total = crate::core::fsutil::dir_size(&src);
    assert_eq!(total, 300);

    let mut last = 0u64;
    move_dir_with_progress(&src, &dst, total, |copied, _| last = copied).unwrap();

    assert!(!src.exists(), "source should be removed after move");
    assert_eq!(std::fs::read(dst.join("a.bin")).unwrap().len(), 100);
    assert_eq!(std::fs::read(dst.join("sub/b.bin")).unwrap().len(), 200);
    assert_eq!(last, total);
}

/// Tree with modes and links.
#[cfg(unix)]
fn sample_tree(src: &Path) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("game.x86_64"), vec![1u8; 100]).unwrap();
    std::fs::set_permissions(
        src.join("game.x86_64"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(src.join("sub/data.bin"), vec![2u8; 200]).unwrap();
    std::os::unix::fs::symlink("sub", src.join("dir_link")).unwrap();
    std::os::unix::fs::symlink("sub/data.bin", src.join("file_link")).unwrap();
    std::os::unix::fs::symlink("missing", src.join("dangling")).unwrap();
}

#[cfg(unix)]
#[test]
fn copy_keeps_mode_symlinks_and_mtime() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let dst = tmp.path().join("dst");
    sample_tree(&src);
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    std::fs::File::options()
        .write(true)
        .open(src.join("sub/data.bin"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    std::fs::set_permissions(src.join("sub"), std::fs::Permissions::from_mode(0o700)).unwrap();

    let mut last = 0u64;
    copy_dir(&src, &dst, LinkMode::Keep, &mut |copied, _| last = copied).unwrap();

    assert_eq!(last, 300, "links must not be followed and re-copied");
    let mode = |p: &str| std::fs::metadata(dst.join(p)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode("game.x86_64"), 0o755);
    assert_eq!(mode("sub"), 0o700);
    for (link, target) in [
        ("dir_link", "sub"),
        ("file_link", "sub/data.bin"),
        ("dangling", "missing"),
    ] {
        assert_eq!(
            std::fs::read_link(dst.join(link)).unwrap(),
            Path::new(target)
        );
    }
    assert_eq!(
        std::fs::metadata(dst.join("sub/data.bin"))
            .unwrap()
            .modified()
            .unwrap(),
        old
    );
}

#[test]
fn renamed_transfer_rolls_back_to_source() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let dst = tmp.path().join("dst");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.bin"), b"abc").unwrap();

    let transfer = transfer_dir(&src, &dst, 3, 3, LinkMode::Keep, |_, _| {}).unwrap();
    assert!(dst.join("a.bin").exists());

    transfer.rollback().unwrap();
    assert!(src.join("a.bin").exists());
    assert!(!dst.exists());
}

#[test]
fn copied_transfer_keeps_source_until_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let dst = tmp.path().join("dst");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.bin"), b"abc").unwrap();
    copy_dir(&src, &dst, LinkMode::Keep, &mut |_, _| {}).unwrap();
    let copied = || Transfer {
        src: src.clone(),
        dst: dst.clone(),
        copied: true,
    };

    // Rollback discards only the copy.
    copied().rollback().unwrap();
    assert!(src.join("a.bin").exists());
    assert!(!dst.exists());

    // Commit discards only the source.
    copy_dir(&src, &dst, LinkMode::Keep, &mut |_, _| {}).unwrap();
    copied().commit().unwrap();
    assert!(!src.exists());
    assert!(dst.join("a.bin").exists());
}

#[test]
fn failed_copy_leaves_no_partial_destination() {
    let tmp = tempfile::tempdir().unwrap();
    let dst = tmp.path().join("dst");

    let err = transfer_dir(
        &tmp.path().join("absent"),
        &dst,
        0,
        0,
        LinkMode::Keep,
        |_, _| {},
    );
    assert!(err.is_err());
    assert!(!dst.exists());
}

#[cfg(unix)]
#[test]
fn materialize_replaces_links_with_copies() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let dst = tmp.path().join("dst");
    sample_tree(&src);
    // Ancestor link must not recurse.
    std::os::unix::fs::symlink("..", src.join("sub/up")).unwrap();

    copy_dir(&src, &dst, LinkMode::Materialize, &mut |_, _| {}).unwrap();

    let is_link = |p: &str| {
        std::fs::symlink_metadata(dst.join(p))
            .unwrap()
            .file_type()
            .is_symlink()
    };
    assert!(!is_link("file_link"));
    assert_eq!(std::fs::read(dst.join("file_link")).unwrap().len(), 200);
    assert!(!is_link("dir_link"));
    assert_eq!(
        std::fs::read(dst.join("dir_link/data.bin")).unwrap().len(),
        200
    );
    assert!(std::fs::symlink_metadata(dst.join("dangling")).is_err());
    assert!(std::fs::symlink_metadata(dst.join("sub/up")).is_err());
    assert!(std::fs::symlink_metadata(dst.join("dir_link/up")).is_err());
}

#[test]
fn existing_destination_entry_is_replaced_not_duplicated() {
    // Unify: app indexed in both libraries.
    let both = SAMPLE.replace(
        "\"440\"\t\t\"111\"",
        "\"440\"\t\t\"111\"\n\t\t\t\"620\"\t\t\"5\"",
    );
    let out = update_libraryfolders_apps(
        &both,
        620,
        Path::new("C:\\Program Files (x86)\\Steam"),
        Path::new("D:\\SteamLibrary"),
        42,
    )
    .unwrap();
    assert_eq!(out.matches("\"620\"").count(), 1);
    assert!(out.contains("\"620\"\t\t\"42\""));
}
