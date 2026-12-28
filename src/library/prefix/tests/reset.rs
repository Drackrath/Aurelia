use super::super::*;
use tempfile::{TempDir, tempdir};

/// A prefix with one save file.
fn prefix() -> (TempDir, GamePrefix) {
    let tmp = tempdir().unwrap();
    let folder = tmp.path().join("compatdata/570");
    std::fs::create_dir_all(folder.join("pfx/drive_c")).unwrap();
    std::fs::write(folder.join("pfx/drive_c/save.dat"), "save").unwrap();
    let prefix = GamePrefix {
        app_id: 570,
        wine_prefix: folder.join("pfx"),
        folder,
        exists: true,
        custom: false,
        shared: false,
        also_used_by: Vec::new(),
    };
    (tmp, prefix)
}

fn refusal(prefix: &GamePrefix, keep: &[PathBuf]) -> String {
    check_folder(prefix, keep).unwrap_err().to_string()
}

#[test]
fn shared_prefix_is_refused() {
    let (_tmp, mut prefix) = prefix();
    prefix.shared = true;
    assert!(refusal(&prefix, &[]).contains("shared Steam prefix"));
}

#[test]
fn missing_prefix_is_not_found() {
    let (_tmp, mut prefix) = prefix();
    prefix.exists = false;
    let err = check_folder(&prefix, &[]).unwrap_err();
    assert_eq!(crate::core::error::classify(&err).kind, ErrorKind::NotFound);
}

#[test]
fn custom_folder_needs_a_pfx() {
    let (tmp, mut prefix) = prefix();
    prefix.custom = true;
    check_folder(&prefix, &[]).unwrap();
    prefix.folder = tmp.path().to_path_buf();
    assert!(refusal(&prefix, &[]).contains("no `pfx` folder"));
}

#[test]
fn folder_holding_a_library_is_refused() {
    let (_tmp, prefix) = prefix();
    let library = prefix.folder.join("library");
    std::fs::create_dir(&library).unwrap();
    assert!(refusal(&prefix, &[library]).contains("also contains"));
}

#[test]
fn delete_removes_only_the_prefix() {
    let (_tmp, prefix) = prefix();
    delete(&prefix.folder).unwrap();
    assert!(!prefix.folder.exists());
    assert!(prefix.folder.parent().unwrap().is_dir());
}

#[test]
fn backups_never_overwrite_each_other() {
    let (_tmp, prefix) = prefix();
    let first = move_aside(&prefix.folder).unwrap();
    assert!(first.ends_with("570.backup"));
    assert!(first.join("pfx/drive_c/save.dat").is_file());
    std::fs::create_dir(&prefix.folder).unwrap();
    let second = move_aside(&prefix.folder).unwrap();
    assert!(second.ends_with("570.backup-2"));
    assert!(!prefix.folder.exists());
}

#[cfg(unix)]
#[test]
fn linked_prefix_is_emptied_and_stays_linked() {
    let (tmp, prefix) = prefix();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&prefix.folder, &link).unwrap();
    delete(&link).unwrap();
    assert!(link.is_symlink());
    assert_eq!(std::fs::read_dir(&prefix.folder).unwrap().count(), 0);
}
