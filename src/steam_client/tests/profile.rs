use super::super::profile::{equipped_item, profile_info};
use steam_vent_proto::steammessages_clientserver_friends::CMsgClientFriendProfileInfoResponse;
use steam_vent_proto::steammessages_player_steamclient::ProfileItem;

#[test]
fn profile_info_joins_place_and_drops_empty() {
    let mut r = CMsgClientFriendProfileInfoResponse::new();
    r.set_city_name("Gothenburg".into());
    r.set_country_name("Sweden".into());
    r.set_summary("  ".into());
    let info = profile_info(&r);
    assert_eq!(info.location.as_deref(), Some("Gothenburg, Sweden"));
    assert_eq!(info.summary, None);
    assert_eq!(info.created, None);
}

#[test]
fn equipped_item_urls() {
    // Empty slot: all-empty item, id 0.
    assert!(equipped_item(&ProfileItem::new()).is_none());
    let mut i = ProfileItem::new();
    i.set_communityitemid(1);
    i.set_item_title("Night Sky".into());
    i.set_image_large("items/1091500/a.jpg".into());
    i.set_equipped_flags(1);
    let item = equipped_item(&i).unwrap();
    assert_eq!(
        item.image_large.as_deref(),
        Some("https://shared.fastly.steamstatic.com/community_assets/images/items/1091500/a.jpg")
    );
    assert_eq!(item.image_small, None);
    assert_eq!(item.equipped_flags, 1);
    assert_eq!(item.communityitemid, 1);
    assert_eq!(item.item_title.as_deref(), Some("Night Sky"));
    assert_eq!(item.name, None);
}
