//! Items found across libraries.
use super::super::super::workshop_manifest as manifest;
use super::super::*;

fn install(root: &Path, id: u64, manifest_id: u64) {
    std::fs::create_dir_all(manifest::workshop_content_dir(root, 480, id)).unwrap();
    let item = manifest::InstalledWorkshopItem {
        published_file_id: id,
        manifest_id,
        size: 1,
        time_updated: 2,
    };
    manifest::upsert_installed_item(&manifest::workshop_manifest_path(root, 480), 480, item)
        .unwrap();
}

#[test]
fn finds_items_beside_the_game() {
    let (ours, game) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let roots = [ours.path().to_path_buf(), game.path().to_path_buf()];
    assert!(installed_copies(&roots, 480, 42).unwrap().is_empty());
    install(game.path(), 42, 9);
    let state = best_copy(&installed_copies(&roots, 480, 42).unwrap(), Some(9));
    assert!(state.installed && !state.needs_update);
    assert!(Path::new(&state.folder).starts_with(game.path()));
}

#[test]
fn prefers_the_current_copy() {
    let (ours, game) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let roots = [ours.path().to_path_buf(), game.path().to_path_buf()];
    install(ours.path(), 42, 8);
    install(game.path(), 42, 9);
    let found = installed_copies(&roots, 480, 42).unwrap();
    let state = best_copy(&found, Some(9));
    assert!(!state.needs_update && Path::new(&state.folder).starts_with(game.path()));
    // Both outdated: ours, with update.
    let state = best_copy(&found, Some(10));
    assert!(state.needs_update && Path::new(&state.folder).starts_with(ours.path()));
    assert!(!best_copy(&found, None).needs_update);
}

#[test]
fn same_library_counts_once() {
    let ours = tempfile::tempdir().unwrap();
    install(ours.path(), 42, 8);
    let roots = [ours.path().to_path_buf(), ours.path().to_path_buf()];
    assert_eq!(installed_copies(&roots, 480, 42).unwrap().len(), 1);
}
