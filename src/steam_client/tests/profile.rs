use super::super::profile::equipped_item;
use steam_vent_proto::steammessages_player_steamclient::ProfileItem;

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
