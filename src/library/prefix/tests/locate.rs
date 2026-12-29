use super::super::*;
use tempfile::tempdir;

fn config(library: &Path) -> LauncherConfig {
    LauncherConfig {
        steam_library_path: library.to_string_lossy().into_owned(),
        ..Default::default()
    }
}

fn set_prefix(config: &mut LauncherConfig, app_id: u32, dir: &Path) {
    config.game_configs.entry(app_id).or_default().prefix_dir = Some(dir.to_path_buf());
}

#[test]
fn own_prefix_is_the_compatdata_folder() {
    let tmp = tempdir().unwrap();
    let folder = tmp.path().join("steamapps/compatdata/570");
    std::fs::create_dir_all(folder.join("pfx/drive_c")).unwrap();
    let found = locate_with(&config(tmp.path()), None, 570, false);
    assert_eq!(found.folder, folder);
    assert_eq!(found.wine_prefix, folder.join("pfx"));
    assert!(found.exists && !found.custom && !found.shared);
}

#[test]
fn custom_folder_lists_its_other_games() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("both");
    std::fs::create_dir_all(dir.join("pfx/drive_c")).unwrap();
    let mut cfg = config(tmp.path());
    set_prefix(&mut cfg, 570, &dir);
    set_prefix(&mut cfg, 440, &dir);
    set_prefix(&mut cfg, 730, &tmp.path().join("other"));
    let found = locate_with(&cfg, None, 570, false);
    assert_eq!(found.folder, dir);
    assert!(found.custom && !found.shared);
    assert_eq!(found.also_used_by, [440]);
}

#[test]
fn custom_folder_at_the_shared_prefix_is_shared() {
    let tmp = tempdir().unwrap();
    let master = crate::core::steam_host::get_master_steam_config().root_dir;
    let mut cfg = config(tmp.path());
    // The prefix, and a parent of it.
    for dir in [master.as_path(), master.parent().unwrap()] {
        set_prefix(&mut cfg, 570, dir);
        assert!(locate_with(&cfg, None, 570, false).shared, "{dir:?}");
    }
}

/// macOS temp folders are links.
#[cfg(unix)]
#[test]
fn missing_folders_resolve_through_links() {
    let tmp = tempdir().unwrap();
    let target = tmp.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert_eq!(real(&link.join("a/b")), real(&target).join("a/b"));
}
