use super::super::*;

#[test]
fn achievement_icon_urls() {
    assert_eq!(achievement_icon_url(440, ""), "");
    assert_eq!(
        achievement_icon_url(440, "abc123.jpg"),
        "https://shared.steamstatic.com/community_assets/images/apps/440/abc123.jpg"
    );
    // An already-absolute URL is passed through unchanged.
    assert_eq!(
        achievement_icon_url(440, "https://example.com/i.png"),
        "https://example.com/i.png"
    );
}

#[test]
fn joins_user_state_on_internal_key() {
    use steam_vent_proto::steammessages_player_steamclient::{
        CPlayer_GetUserAchievements_Response, EAchievementProgressType,
        cplayer_get_game_achievements_response as def,
        cplayer_get_user_achievements_response as usr,
    };
    let mut defs = CPlayer_GetGameAchievements_Response::new();
    for (key, name) in [(0x0100, "A"), (0x0101, "B"), (0x0102, "C")] {
        let mut a = def::Achievement::new();
        a.set_internal_key(key);
        a.set_internal_name(name.into());
        defs.achievements.push(a);
    }
    defs.achievements[1]
        .set_progress_type(EAchievementProgressType::k_EAchievementProgressType_Int);
    defs.achievements[1].set_max_progress_int(100);
    defs.achievements[2].set_groupid(1);
    defs.achievements[2].set_archived(true);
    for (id, dlc) in [(0, 0), (1, 632360)] {
        let mut g = def::Group::new();
        g.set_groupid(id);
        g.set_dlcappid(dlc);
        defs.groups.push(g);
    }

    let mut user = CPlayer_GetUserAchievements_Response::new();
    let mut a = usr::Achievement::new();
    a.set_internal_key(0x0100);
    a.set_unlocked(true);
    a.set_unlock_time(1_700_000_000);
    user.achievements.push(a);
    let mut b = usr::Achievement::new();
    b.set_internal_key(0x0101);
    b.set_progress_int(45);
    user.achievements.push(b);
    let mut g = usr::Group::new();
    g.set_groupid(0);
    g.set_completed_achievements(1);
    user.groups.push(g);

    let got = game_achievements_from(440, &defs, &user);
    let [a, b, c] = &got.achievements[..] else {
        panic!()
    };
    assert!(a.unlocked);
    assert_eq!(a.unlock_time, Some(1_700_000_000));
    assert!(!b.unlocked);
    assert_eq!(b.unlock_time, None);
    assert_eq!(
        b.progress,
        Some(AchievementProgress::Int {
            current: 45,
            min: 0,
            max: 100
        })
    );
    assert!(!c.unlocked);
    assert!(c.archived);
    assert_eq!(c.groupid, 1);

    let [base, dlc] = &got.groups[..] else {
        panic!()
    };
    assert_eq!((base.dlcappid, base.completed, base.owned), (None, 1, true));
    assert_eq!((dlc.dlcappid, dlc.owned), (Some(632360), false));
}
