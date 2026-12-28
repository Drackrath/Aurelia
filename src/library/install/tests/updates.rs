use super::super::update::update_report;
use crate::core::models::LibraryGame;

fn game(app_id: u32, name: &str, update: bool, mismatch: bool) -> LibraryGame {
    serde_json::from_value(serde_json::json!({
        "app_id": app_id, "name": name, "playtime_forever_minutes": null,
        "is_installed": true, "install_path": null, "local_manifest_ids": {},
        "update_available": update, "steam_config_mismatch": mismatch,
        "update_queued": false, "active_branch": "public",
        "is_owned": true, "is_family_shared": false,
    }))
    .unwrap()
}

#[test]
fn pinned_games_are_never_updates() {
    let games = vec![
        game(1, "Zeta", true, false),
        game(2, "alpha", true, false),
        game(3, "Pinned", true, false),
        game(4, "Mismatch", false, true),
    ];
    let report = update_report(games, |g| g.app_id == 3);
    let ids = |games: &[LibraryGame]| games.iter().map(|g| g.app_id).collect::<Vec<_>>();
    assert_eq!(report.checked, 4);
    assert_eq!(ids(&report.updates), [2, 1]);
    assert_eq!(ids(&report.pinned), [3]);
    assert_eq!(ids(&report.steam_config_mismatch), [4]);
}
