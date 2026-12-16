use super::super::profile::equipped_item;
use steam_vent_proto::steammessages_player_steamclient::ProfileItem;

#[test]
fn equipped_item_urls() {
    // Steam sends an all-empty item, id 0, for an empty slot.
    assert!(equipped_item(&ProfileItem::new()).is_none());
    let mut i = ProfileItem::new();
    i.set_communityitemid(1);
    i.set_image_large("items/1091500/a.jpg".into());
    i.set_equipped_flags(1);
    let item = equipped_item(&i).unwrap();
    assert_eq!(
        item.image_large.as_deref(),
        Some("https://shared.fastly.steamstatic.com/community_assets/images/items/1091500/a.jpg")
    );
    assert_eq!(item.image_small, None);
    assert_eq!(item.equipped_flags, 1);
}
