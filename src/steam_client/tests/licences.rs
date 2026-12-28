use super::super::*;

fn licence_game(is_owned: bool, is_family_shared: bool) -> LibraryGame {
    LibraryGame {
        app_id: 2795000,
        name: "Free Game".to_string(),
        install_path: None,
        is_installed: true,
        playtime_forever_minutes: None,
        last_played: None,
        active_branch: "public".to_string(),
        update_available: false,
        steam_config_mismatch: false,
        update_queued: false,
        local_manifest_ids: HashMap::new(),
        is_owned,
        is_family_shared,
        online_required: None,
        platform: None,
        from_windows_steam: false,
        size_on_disk: None,
    }
}

#[test]
fn steam_is_forced_only_for_borrowed_or_unconfirmed_licences() {
    assert_eq!(forced_steam_reason(&licence_game(true, false)), None);
    assert_eq!(
        forced_steam_reason(&licence_game(false, true)),
        Some("family-shared")
    );
    assert_eq!(
        forced_steam_reason(&licence_game(true, true)),
        Some("family-shared")
    );
    assert_eq!(
        forced_steam_reason(&licence_game(false, false)),
        Some("licence-unconfirmed")
    );
}

#[test]
fn owned_games_request_includes_free_licences() {
    let request = library::owned_games_request(76561198000000001, true);
    assert_eq!(request.steamid(), 76561198000000001);
    assert!(request.include_appinfo());
    assert!(request.include_played_free_games());
    assert!(request.include_free_sub());
    assert!(!request.skip_unvetted_apps());
}

#[test]
fn owned_games_bare_request_skips_appinfo() {
    let request = library::owned_games_request(76561198000000001, false);
    assert!(!request.include_appinfo());
    assert!(!request.skip_unvetted_apps());
}

#[test]
fn hidden_library_is_not_an_empty_one() {
    use crate::core::error::ErrorKind;
    let (own, other) = (76561198000000001, 76561198000000002);
    let hidden = CPlayer_GetOwnedGames_Response::default();
    let err = library::check_library_visible(&hidden, other, own).unwrap_err();
    assert_eq!(err.kind, ErrorKind::PrivacyRestricted);
    assert!(library::check_library_visible(&hidden, own, own).is_ok());

    let empty = CPlayer_GetOwnedGames_Response {
        game_count: Some(0),
        ..Default::default()
    };
    assert!(library::check_library_visible(&empty, other, own).is_ok());
}
