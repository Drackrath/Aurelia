use super::super::*;

#[test]
fn family_share_merge_keeps_owned_last_played() {
    let shared = |last_played| SharedApp {
        app_id: 570,
        name: "Dota 2".to_string(),
        owner_steamid: None,
        last_played,
    };
    let mut games = Vec::new();
    merge_family_shared(&mut games, vec![shared(Some(100))]);
    assert_eq!(games[0].last_played, Some(100));

    games[0].last_played = Some(200);
    merge_family_shared(&mut games, vec![shared(Some(100))]);
    assert_eq!(games[0].last_played, Some(200));

    games[0].last_played = None;
    merge_family_shared(&mut games, vec![shared(Some(100))]);
    assert_eq!(games[0].last_played, Some(100));
}
