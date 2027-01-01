use super::super::*;

#[test]
fn store_app_type_labels() {
    assert_eq!(
        store_app_type_label(EStoreAppType::k_EStoreAppType_Game),
        "Game"
    );
    assert_eq!(
        store_app_type_label(EStoreAppType::k_EStoreAppType_DLC),
        "DLC"
    );
    assert_eq!(
        store_app_type_label(EStoreAppType::k_EStoreAppType_Music),
        "Soundtrack"
    );
}

#[test]
fn store_item_fields_map() {
    use steam_vent_proto::enums::ESteamDeckCompatibilityCategory;
    use steam_vent_proto::steammessages_storebrowse_steamclient::store_item::{
        Platforms, PurchaseOption, ReleaseInfo,
    };
    let mut item = StoreItem::new();
    item.set_store_url_slug("Portal_2".to_string());
    let mut release = ReleaseInfo::new();
    release.set_release_from_early_access_date(1827648000);
    release.set_release_from_early_access_style(early_access_end_style::QUARTER);
    item.release = MessageField::some(release);
    let mut platforms = Platforms::new();
    platforms.set_steam_deck_compat_category(
        ESteamDeckCompatibilityCategory::k_ESteamDeckCompatibilityCategory_Verified,
    );
    item.platforms = MessageField::some(platforms);
    let mut option = PurchaseOption::new();
    option.set_formatted_lowest_recent_price("1,93€".to_string());
    option.set_lowest_recent_price_in_cents(193);
    option.set_combined_discount_pct(85);
    option.set_is_free_license(true);
    item.purchase_options.push(option);

    let info = store_item_to_app_info(&item, "SE");
    assert_eq!(info.store_url_slug, "Portal_2");
    assert_eq!(info.steam_deck_compat, deck_compat::VERIFIED);
    assert_eq!(info.steam_os_compat, steam_os_compat::UNKNOWN);
    assert_eq!(info.early_access_end, Some(1827648000));
    assert_eq!(info.early_access_end_style, early_access_end_style::QUARTER);
    let option = &info.purchase_options[0];
    assert_eq!(option.lowest_recent_price.as_deref(), Some("1,93€"));
    assert_eq!(option.lowest_recent_price_cents, Some(193));
    assert_eq!(option.combined_discount_pct, 85);
    assert!(option.is_free_license);
}

fn item_with_assets(fmt: &str, header: &str, small: &str) -> StoreItem {
    use steam_vent_proto::steammessages_storebrowse_steamclient::store_item::Assets;
    let mut assets = Assets::new();
    assets.set_asset_url_format(fmt.to_string());
    assets.set_header(header.to_string());
    assets.set_small_capsule(small.to_string());
    let mut item = StoreItem::new();
    item.set_appid(3655690);
    item.assets = MessageField::some(assets);
    item
}

#[test]
fn hashed_asset_paths_win_over_flat_cdn() {
    let item = item_with_assets(
        "steam/apps/3655690/${FILENAME}?t=1788321529",
        "8ecd71d85e597e7616e5b36e697c0c018fb65f5e/header.jpg",
        "c6fd066656060ea1d8bd540873beb90762dafdc9/capsule_231x87.jpg",
    );
    let assets = store_assets(&item);
    assert_eq!(
        assets.header.as_deref(),
        Some(
            "https://shared.steamstatic.com/store_item_assets/steam/apps/3655690/8ecd71d85e597e7616e5b36e697c0c018fb65f5e/header.jpg?t=1788321529"
        )
    );
    assert_eq!(
        assets.small_capsule.as_deref(),
        Some(
            "https://shared.steamstatic.com/store_item_assets/steam/apps/3655690/c6fd066656060ea1d8bd540873beb90762dafdc9/capsule_231x87.jpg?t=1788321529"
        )
    );
}

#[test]
fn store_capsules_from_the_assets_block() {
    let mut item = item_with_assets("steam/apps/440/${FILENAME}", "", "");
    let assets = item.assets.as_mut().unwrap();
    assets.set_main_capsule("a1/capsule_616x353.jpg".to_string());
    assets.set_hero_capsule("b2/hero_capsule.jpg".to_string());
    let assets = store_assets(&item);
    let base = "https://shared.steamstatic.com/store_item_assets/steam/apps/440";
    assert_eq!(
        assets.main_capsule,
        Some(format!("{base}/a1/capsule_616x353.jpg"))
    );
    assert_eq!(
        assets.hero_capsule,
        Some(format!("{base}/b2/hero_capsule.jpg"))
    );
    assert_eq!(assets.hero_capsule_2x, None);
    item.assets
        .as_mut()
        .unwrap()
        .set_hero_capsule_2x("c3/hero_capsule_2x.jpg".to_string());
    assert_eq!(
        store_assets(&item).hero_capsule_2x,
        Some(format!("{base}/c3/hero_capsule_2x.jpg"))
    );
}

#[test]
fn missing_assets_fall_back_to_flat_cdn() {
    let mut item = StoreItem::new();
    item.set_appid(10);
    let assets = store_assets(&item);
    assert_eq!(
        assets.small_capsule.as_deref(),
        Some("https://cdn.cloudflare.steamstatic.com/steam/apps/10/capsule_231x87.jpg")
    );
    assert_eq!(
        assets.main_capsule.as_deref(),
        Some("https://cdn.cloudflare.steamstatic.com/steam/apps/10/capsule_616x353.jpg")
    );
    assert_eq!(
        assets.hero_capsule.as_deref(),
        Some("https://cdn.cloudflare.steamstatic.com/steam/apps/10/hero_capsule.jpg")
    );
    assert_eq!(assets.hero_capsule_2x, None);
}

#[test]
fn art_the_assets_block_omits_is_none() {
    let item = item_with_assets("steam/apps/3655690/${FILENAME}", "a1/header.jpg", "");
    let assets = store_assets(&item);
    assert!(assets.header.is_some());
    assert_eq!(assets.small_capsule, None);
    assert_eq!(assets.capsule, None);
    assert_eq!(assets.main_capsule, None);
    assert_eq!(assets.hero_capsule, None);
    assert_eq!(assets.hero, None);
    assert_eq!(
        assets.background.as_deref(),
        Some("https://cdn.cloudflare.steamstatic.com/steam/apps/3655690/page_bg_generated_v6b.jpg")
    );
}

#[test]
fn library_art_falls_back_to_1x() {
    let mut item = item_with_assets("steam/apps/440/${FILENAME}", "", "");
    let block = item.assets.as_mut().unwrap();
    block.set_library_capsule("portrait.png".to_string());
    block.set_library_hero("library_hero.jpg".to_string());
    let base = "https://shared.steamstatic.com/store_item_assets/steam/apps/440";
    let assets = store_assets(&item);
    assert_eq!(assets.capsule, Some(format!("{base}/portrait.png")));
    assert_eq!(assets.hero, Some(format!("{base}/library_hero.jpg")));

    let block = item.assets.as_mut().unwrap();
    block.set_library_capsule_2x("c/library_capsule_2x.jpg".to_string());
    block.set_library_hero_2x("h/library_hero_2x.jpg".to_string());
    let assets = store_assets(&item);
    assert_eq!(
        assets.capsule,
        Some(format!("{base}/c/library_capsule_2x.jpg"))
    );
    assert_eq!(assets.hero, Some(format!("{base}/h/library_hero_2x.jpg")));
}

#[test]
fn store_art_reads_music_type_and_hashed_assets() {
    let mut item = item_with_assets(
        "steam/apps/2387900/${FILENAME}",
        "abc/header.jpg",
        "abc/capsule_231x87.jpg",
    );
    item.set_type(EStoreAppType::k_EStoreAppType_Music);
    let art = store_art(&item);
    assert_eq!(art.app_type.as_deref(), Some("Soundtrack"));
    assert!(art.assets.is_some());
}

#[test]
fn store_art_without_type_or_format_stays_empty() {
    let mut item = StoreItem::new();
    item.set_appid(10);
    let art = store_art(&item);
    // Unset type is not Game.
    assert_eq!(art.app_type, None);
    assert_eq!(art.assets, None);
}

#[test]
fn store_art_captures_status_fields() {
    let mut item = StoreItem::new();
    item.set_id(353130);
    item.set_appid(353130);
    item.set_success(1);
    item.set_visible(true);
    item.set_unlisted(true);
    item.set_name("Time of Dragons".to_string());
    item.set_store_url_path("app/353130/Time_of_Dragons".to_string());
    let status = store_art(&item).status;
    assert!(status.unlisted && status.visible);
    assert_eq!(status.success, 1);
    assert_eq!(status.store_url_path, "app/353130/Time_of_Dragons");
    assert_eq!(status.best_purchase, None);
    assert!(!status.is_delisted());
}

#[test]
fn removed_item_reads_as_removed() {
    // Firefall: id echoed, appid zero.
    let mut item = StoreItem::new();
    item.set_id(227700);
    item.set_success(15);
    let status = store_art(&item).status;
    assert_eq!(status.appid, 0);
    assert_eq!(status.availability_label(), Some("Removed"));
}
