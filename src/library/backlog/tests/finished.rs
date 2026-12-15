use super::super::*;
use super::store::entry;
use crate::core::acf::AppManifest;

fn manifest(flags: u32, last_updated: u64) -> AppManifest {
    AppManifest {
        state_flags: Some(flags),
        last_updated,
        ..Default::default()
    }
}

#[test]
fn steam_installing_after_the_entry_finishes_it() {
    let e = entry(1, BacklogState::Interrupted);
    assert!(steam_finished(&e, &manifest(4, 2)));
    // Installed before the entry last changed: an earlier build.
    assert!(!steam_finished(&e, &manifest(4, 1)));
    // Steam's own download or update still pending.
    assert!(!steam_finished(&e, &manifest(1028, 2)));
    assert!(!steam_finished(&e, &manifest(6, 2)));
    // No appmanifest yet.
    assert!(!steam_finished(&e, &AppManifest::default()));
}

#[test]
fn a_base_game_install_never_finishes_a_dlc() {
    let mut e = entry(1, BacklogState::Paused);
    e.is_dlc = true;
    assert!(!steam_finished(&e, &manifest(4, 2)));
}

#[test]
fn updating_an_older_copy_finishes_nothing() {
    let mut e = entry(1, BacklogState::Paused);
    e.new_install = false;
    assert!(!steam_finished(&e, &manifest(4, 2)));
}

#[test]
fn entries_from_older_versions_are_never_finished() {
    let mut json = serde_json::to_value(entry(1, BacklogState::Paused)).unwrap();
    json.as_object_mut().unwrap().remove("new_install");
    let e: BacklogEntry = serde_json::from_value(json).unwrap();
    assert!(!steam_finished(&e, &manifest(4, 2)));
}

#[test]
fn only_a_complete_install_counts_as_installed() {
    let dir = tempfile::tempdir().unwrap();
    let record = |name: &str, flags: u32| {
        let path = dir.path().join(name);
        let raw = format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"1\"\n\t\"StateFlags\"\t\t\"{flags}\"\n}}\n"
        );
        std::fs::write(&path, raw).unwrap();
        path
    };
    let missing = dir.path().join("missing.acf");
    // Steam's unfinished download of it.
    let partial = record("partial.acf", 1026);
    assert!(!installed_in(&[missing.clone(), partial.clone()]));
    // Installed, with an update due.
    let updating = record("updating.acf", 6);
    assert!(installed_in(&[missing, partial, updating]));
}
