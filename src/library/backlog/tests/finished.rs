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
