use super::super::*;
use in_place::InPlace;
use std::sync::RwLock;
use steam_files::tests::hold::lease_on;

fn manifest(dir: &Path, flags: u32) -> PathBuf {
    let path = dir.join("appmanifest_10.acf");
    std::fs::write(
        &path,
        format!("\"AppState\"\n{{\n\t\"appid\"\t\t\"10\"\n\t\"StateFlags\"\t\t\"{flags}\"\n}}\n"),
    )
    .unwrap();
    path
}

fn flags(path: &Path) -> Option<u32> {
    let raw = std::fs::read_to_string(path).unwrap();
    crate::core::acf::parse_app_manifest(&raw).state_flags
}

fn progress() -> Arc<RwLock<crate::core::models::DownloadState>> {
    Arc::default()
}

#[test]
fn an_update_that_wrote_nothing_leaves_no_mark() {
    let dir = tempfile::tempdir().unwrap();
    let path = manifest(dir.path(), 4);
    let mut update = InPlace::new(lease_on(&[&path]), &path, Vec::new());
    // Marked only once it starts.
    assert_eq!(flags(&path), Some(4));
    update.begin(&progress()).unwrap();
    assert_eq!(flags(&path), Some(6));
    drop(update);
    assert_eq!(flags(&path), Some(4));
}

#[test]
fn an_update_that_wrote_keeps_the_mark() {
    let dir = tempfile::tempdir().unwrap();
    let path = manifest(dir.path(), 4);
    let state = progress();
    let mut update = InPlace::new(lease_on(&[&path]), &path, Vec::new());
    update.begin(&state).unwrap();
    state.write().unwrap().downloaded_bytes = 1;
    drop(update);
    assert_eq!(flags(&path), Some(6));
}

#[test]
fn a_finished_update_clears_its_mark() {
    let dir = tempfile::tempdir().unwrap();
    let path = manifest(dir.path(), 4);
    let state = progress();
    let mut update = InPlace::new(lease_on(&[&path]), &path, Vec::new());
    update.begin(&state).unwrap();
    state.write().unwrap().downloaded_bytes = 1;
    // A DLC finish writes no flags.
    let _lease = update.finish(dir.path()).unwrap();
    assert_eq!(flags(&path), Some(4));
}

#[test]
fn steams_own_mark_stays() {
    let dir = tempfile::tempdir().unwrap();
    let path = manifest(dir.path(), 6);
    let mut update = InPlace::new(lease_on(&[&path]), &path, Vec::new());
    update.begin(&progress()).unwrap();
    let _lease = update.finish(dir.path()).unwrap();
    assert_eq!(flags(&path), Some(6));
}
