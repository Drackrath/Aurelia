//! Store item to app-info mapping.

use super::*;
use crate::core::time::unix_to_ymd;
use steam_vent_proto::steammessages_storebrowse_steamclient::store_item::trailers::AdaptiveTrailer;

/// Human-facing store metadata for an app, sourced from the `StoreBrowse.GetItems`
/// service method over the Steam CM connection (no HTTPS storefront API). This is
/// the protocol-native replacement for the fields Aurelia previously scraped from
/// `store.steampowered.com/api/appdetails`.
///
/// Note: a few storefront-only fields have no equivalent in this protocol and are
/// intentionally absent — system requirements, Metacritic score, and
/// name-resolved store tags/genres/categories (StoreBrowse returns only numeric
/// ids for those, which would need a separate localized tag dictionary).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct StoreAppInfo {
    pub app_id: u32,
    pub name: String,
    pub app_type: String,
    pub is_free: bool,
    pub is_early_access: bool,
    pub short_description: String,
    pub full_description: String,
    pub developers: Vec<String>,
    pub publishers: Vec<String>,
    pub franchises: Vec<String>,
    pub release_date: Option<String>,
    pub coming_soon: bool,
    pub price: Option<String>,
    pub discount_pct: i32,
    pub platforms: Vec<String>,
    pub review_summary: Option<String>,
    /// Artwork URLs (header/cover/hero/background/logo).
    pub assets: StoreAppAssets,
    /// Country the prices were quoted for.
    #[serde(default)]
    pub country: String,
    /// Final price in minor units.
    #[serde(default)]
    pub price_cents: Option<i64>,
    /// Pre-discount price, formatted.
    #[serde(default)]
    pub original_price: Option<String>,
    /// Pre-discount price in minor units.
    #[serde(default)]
    pub original_price_cents: Option<i64>,
    /// Unix time the active discount ends.
    #[serde(default)]
    pub discount_end: Option<u64>,
    /// Store refuses sale in this country.
    #[serde(default)]
    pub region_locked: bool,
    /// Every package and bundle the store offers.
    #[serde(default)]
    pub purchase_options: Vec<StorePurchaseOption>,
    /// Store tags, heaviest first.
    #[serde(default)]
    pub tags: Vec<StoreTag>,
    /// Age rating from the store, if any.
    #[serde(default)]
    pub rating: Option<StoreRating>,
    /// Official social links.
    #[serde(default)]
    pub links: Vec<StoreLink>,
    /// Screenshot URLs, all-ages first.
    #[serde(default)]
    pub screenshots: Vec<String>,
    /// Trailers, highlights first.
    #[serde(default)]
    pub trailers: Vec<StoreTrailer>,
    #[serde(default)]
    pub store_url_slug: String,
    /// Unix time it leaves early access.
    #[serde(default)]
    pub early_access_end: Option<u64>,
    #[serde(default)]
    pub early_access_end_style: u32,
    #[serde(default)]
    pub steam_deck_compat: u32,
    #[serde(default)]
    pub steam_os_compat: u32,
    #[serde(default)]
    pub steam_frame_compat: u32,
    #[serde(default)]
    pub steam_machine_compat: u32,
}

/// Precision of `early_access_end`.
pub mod early_access_end_style {
    pub const DAY: u32 = 1;
    pub const MONTH: u32 = 2;
    pub const QUARTER: u32 = 3;
    pub const YEAR: u32 = 4;
}

/// `ESteamDeckCompatibilityCategory` values (Deck, Frame, Machine).
pub mod deck_compat {
    pub const UNKNOWN: u32 = 0;
    pub const UNSUPPORTED: u32 = 1;
    pub const PLAYABLE: u32 = 2;
    pub const VERIFIED: u32 = 3;
}

/// `ESteamOSCompatibilityCategory` values.
pub mod steam_os_compat {
    pub const UNKNOWN: u32 = 0;
    pub const UNSUPPORTED: u32 = 1;
    pub const COMPATIBLE: u32 = 2;
}

/// A store tag with its per-app weight.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct StoreTag {
    pub id: u32,
    pub name: Option<String>,
    pub weight: u32,
}

/// Age rating (e.g. PEGI, ESRB).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct StoreRating {
    pub system: String,
    pub rating: String,
    pub descriptors: Vec<String>,
    pub required_age: i32,
}

/// An official link (youtube, discord, …).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct StoreLink {
    pub kind: String,
    pub url: String,
}

/// A store trailer; `url` streams HLS.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct StoreTrailer {
    pub name: String,
    pub movie_id: Option<u64>,
    pub url: Option<String>,
    pub thumbnail: Option<String>,
}

/// A package or bundle for an app.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct StorePurchaseOption {
    /// `package` or `bundle`.
    pub kind: String,
    pub id: u32,
    pub name: String,
    pub price: Option<String>,
    pub price_cents: Option<i64>,
    pub original_price: Option<String>,
    pub discount_pct: i32,
    /// Extra saving from bundling, if a bundle.
    pub bundle_discount_pct: i32,
    pub included_games: u32,
    pub discount_end: Option<u64>,
    /// Lowest price of the last 30 days.
    #[serde(default)]
    pub lowest_recent_price: Option<String>,
    #[serde(default)]
    pub lowest_recent_price_cents: Option<i64>,
    #[serde(default)]
    pub combined_discount_pct: i32,
    /// Free to add, not a 100% discount.
    #[serde(default)]
    pub is_free_license: bool,
}

pub(super) fn purchase_option_summary(
    p: &steam_vent_proto::steammessages_storebrowse_steamclient::store_item::PurchaseOption,
) -> StorePurchaseOption {
    let (kind, id) = if p.bundleid() > 0 {
        ("bundle", p.bundleid())
    } else {
        ("package", p.packageid())
    };
    let nonempty = |s: &str| (!s.is_empty()).then(|| s.to_string());
    StorePurchaseOption {
        kind: kind.to_string(),
        id: id.max(0) as u32,
        name: p.purchase_option_name().to_string(),
        price: nonempty(p.formatted_final_price()),
        price_cents: (p.final_price_in_cents() > 0).then(|| p.final_price_in_cents()),
        original_price: nonempty(p.formatted_original_price())
            .filter(|_| p.original_price_in_cents() > p.final_price_in_cents()),
        discount_pct: p.discount_pct(),
        bundle_discount_pct: p.bundle_discount_pct(),
        included_games: p.included_game_count().max(0) as u32,
        discount_end: p
            .active_discounts
            .iter()
            .map(|d| d.discount_end_date())
            .max()
            .filter(|&t| t > 0)
            .map(u64::from),
        lowest_recent_price: nonempty(p.formatted_lowest_recent_price()),
        lowest_recent_price_cents: (p.lowest_recent_price_in_cents() > 0)
            .then(|| p.lowest_recent_price_in_cents()),
        combined_discount_pct: p.combined_discount_pct(),
        is_free_license: p.is_free_license(),
    }
}

/// Artwork URLs for a store app. Built from the StoreBrowse `assets` block when
/// present, falling back to Steam's conventional per-appid CDN paths so a caller
/// (e.g. Heroic) always has usable URLs instead of guessing them itself.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StoreAppAssets {
    /// Wide store header / capsule (`header.jpg`).
    pub header: Option<String>,
    /// Portrait library cover (`library_600x900`).
    pub capsule: Option<String>,
    /// Small store capsule (`capsule_231x87`).
    #[serde(default)]
    pub small_capsule: Option<String>,
    /// Main store capsule (`capsule_616x353`).
    #[serde(default)]
    pub main_capsule: Option<String>,
    /// Portrait store capsule (`hero_capsule`).
    #[serde(default)]
    pub hero_capsule: Option<String>,
    /// `hero_capsule` at 2x. `None`: no hashed 2x.
    #[serde(default)]
    pub hero_capsule_2x: Option<String>,
    /// Wide library hero background.
    pub hero: Option<String>,
    /// Store-page background.
    pub background: Option<String>,
    /// Transparent game logo (`logo.png`). Not in StoreBrowse — always the
    /// conventional CDN URL.
    pub logo: Option<String>,
}

/// Collect the non-empty display names from a list of `CreatorHomeLink`s
/// (developers / publishers / franchises in a `StoreItem.basic_info`).
pub(super) fn creator_names(
    creators: &[steam_vent_proto::steammessages_storebrowse_steamclient::store_item::basic_info::CreatorHomeLink],
) -> Vec<String> {
    creators
        .iter()
        .map(|c| c.name().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Map a `StoreBrowse` `StoreItem` protobuf into our display-oriented
/// [`StoreAppInfo`]. Defensive throughout: every nested message is optional, so
/// missing data yields empty fields rather than failing.
pub(super) fn store_item_to_app_info(item: &StoreItem, country: &str) -> StoreAppInfo {
    let basic = item.basic_info.as_ref();

    let release = item.release.as_ref();
    let release_date = release.and_then(|r| {
        let custom = r.custom_release_date_message();
        if !custom.is_empty() {
            Some(custom.to_string())
        } else if r.steam_release_date() > 0 {
            Some(unix_to_ymd(r.steam_release_date() as i64))
        } else {
            None
        }
    });

    let platforms = item
        .platforms
        .as_ref()
        .map(|p| {
            let mut v = Vec::new();
            if p.windows() {
                v.push("Windows".to_string());
            }
            if p.mac() {
                v.push("macOS".to_string());
            }
            if p.steamos_linux() {
                v.push("Linux".to_string());
            }
            v
        })
        .unwrap_or_default();
    let compat = |f: fn(&_) -> u32| item.platforms.as_ref().map(f).unwrap_or_default();

    let option = item.best_purchase_option.as_ref();
    let (price, discount_pct) = match option {
        _ if item.is_free() => (Some("Free".to_string()), 0),
        Some(p) if !p.formatted_final_price().is_empty() => (
            Some(p.formatted_final_price().to_string()),
            p.discount_pct(),
        ),
        _ => (None, 0),
    };
    let priced = option.filter(|_| !item.is_free() && price.is_some());
    let price_cents = priced.map(|p| p.final_price_in_cents());
    let original_price_cents = priced
        .map(|p| p.original_price_in_cents())
        .filter(|&c| c > 0 && Some(c) != price_cents);
    let original_price = priced
        .map(|p| p.formatted_original_price().to_string())
        .filter(|s| !s.is_empty() && original_price_cents.is_some());
    let discount_end = priced
        .and_then(|p| {
            p.active_discounts
                .iter()
                .map(|d| d.discount_end_date())
                .max()
        })
        .filter(|&t| t > 0)
        .map(u64::from);

    let review_summary = item
        .reviews
        .as_ref()
        .and_then(|r| r.summary_filtered.as_ref())
        .and_then(|s| {
            let label = s.review_score_label();
            if label.is_empty() {
                None
            } else {
                Some(format!(
                    "{} ({}% positive, {} reviews)",
                    label,
                    s.percent_positive(),
                    s.review_count()
                ))
            }
        });

    StoreAppInfo {
        app_id: item.appid(),
        name: item.name().to_string(),
        app_type: store_app_type_label(item.type_()),
        is_free: item.is_free(),
        is_early_access: item.is_early_access(),
        short_description: basic
            .map(|b| b.short_description().to_string())
            .unwrap_or_default(),
        full_description: crate::web::store::strip_bbcode(item.full_description_bbcode()),
        developers: basic
            .map(|b| creator_names(&b.developers))
            .unwrap_or_default(),
        publishers: basic
            .map(|b| creator_names(&b.publishers))
            .unwrap_or_default(),
        franchises: basic
            .map(|b| creator_names(&b.franchises))
            .unwrap_or_default(),
        release_date,
        coming_soon: release.map(|r| r.is_coming_soon()).unwrap_or(false),
        price,
        discount_pct,
        platforms,
        review_summary,
        assets: store_assets(item),
        country: country.to_string(),
        price_cents,
        original_price,
        original_price_cents,
        discount_end,
        region_locked: item.unvailable_for_country_restriction(),
        purchase_options: item
            .purchase_options
            .iter()
            .map(purchase_option_summary)
            .collect(),
        tags: store_tags(item),
        rating: store_rating(item),
        links: store_links(item),
        screenshots: store_screenshots(item),
        trailers: store_trailers(item),
        store_url_slug: item.store_url_slug().to_string(),
        early_access_end: release
            .map(|r| r.release_from_early_access_date())
            .filter(|&t| t > 0)
            .map(u64::from),
        early_access_end_style: release
            .map(|r| r.release_from_early_access_style())
            .unwrap_or_default(),
        steam_deck_compat: compat(|p| p.steam_deck_compat_category() as u32),
        steam_os_compat: compat(|p| p.steam_os_compat_category() as u32),
        steam_frame_compat: compat(|p| p.steam_frame_compat_category() as u32),
        steam_machine_compat: compat(|p| p.steam_machine_compat_category() as u32),
    }
}

/// Tags sorted by weight, names unresolved.
pub(super) fn store_tags(item: &StoreItem) -> Vec<StoreTag> {
    let mut tags: Vec<StoreTag> = item
        .tags
        .iter()
        .filter(|t| t.tagid() != 0)
        .map(|t| StoreTag {
            id: t.tagid(),
            name: None,
            weight: t.weight(),
        })
        .collect();
    tags.sort_by(|a, b| b.weight.cmp(&a.weight).then(a.id.cmp(&b.id)));
    tags
}

pub(super) fn store_rating(item: &StoreItem) -> Option<StoreRating> {
    let r = item.game_rating.as_ref()?;
    if r.rating().is_empty() && r.type_().is_empty() {
        return None;
    }
    // Board name parsed from the image path.
    let system = if r.type_().is_empty() {
        r.image_url()
            .split("game_ratings/")
            .nth(1)
            .and_then(|rest| rest.split('/').next())
            .unwrap_or("")
            .to_string()
    } else {
        r.type_().to_string()
    };
    Some(StoreRating {
        system,
        rating: r.rating().to_string(),
        descriptors: r.descriptors.clone(),
        required_age: r.required_age(),
    })
}

pub(super) fn store_links(item: &StoreItem) -> Vec<StoreLink> {
    use steam_vent_proto::steammessages_storebrowse_steamclient::EStoreLinkType as L;
    item.links
        .iter()
        .filter(|l| !l.url().is_empty())
        .map(|l| {
            let kind = match l.link_type.and_then(|t| t.enum_value().ok()) {
                Some(L::k_EStoreLinkType_YouTube) => "youtube",
                Some(L::k_EStoreLinkType_Facebook) => "facebook",
                Some(L::k_EStoreLinkType_Twitter) => "twitter",
                Some(L::k_EStoreLinkType_Twitch) => "twitch",
                Some(L::k_EStoreLinkType_Discord) => "discord",
                _ => "other",
            };
            StoreLink {
                kind: kind.to_string(),
                url: l.url().to_string(),
            }
        })
        .collect()
}

/// Expand `${FILENAME}` in a StoreBrowse URL template.
pub(super) fn asset_url(fmt: &str, filename: &str) -> Option<String> {
    if fmt.is_empty() || filename.is_empty() {
        return None;
    }
    let path = fmt.replace("${FILENAME}", filename);
    Some(if path.starts_with("http") {
        path
    } else {
        format!("https://shared.steamstatic.com/store_item_assets/{path}")
    })
}

pub(super) fn store_screenshots(item: &StoreItem) -> Vec<String> {
    let fmt = item
        .assets
        .as_ref()
        .map(|a| a.asset_url_format())
        .unwrap_or("");
    let Some(shots) = item.screenshots.as_ref() else {
        return Vec::new();
    };
    shots
        .all_ages_screenshots
        .iter()
        .chain(shots.mature_content_screenshots.iter())
        .filter_map(|s| screenshot_url(fmt, s.filename()))
        .collect()
}

/// Screenshot filenames may already be full paths.
pub(super) fn screenshot_url(fmt: &str, filename: &str) -> Option<String> {
    if filename.starts_with("steam/") {
        return Some(format!(
            "https://shared.steamstatic.com/store_item_assets/{filename}"
        ));
    }
    asset_url(fmt, filename)
}

/// Best-supported stream; HLS before DASH.
fn trailer_stream(streams: &[AdaptiveTrailer]) -> Option<String> {
    let named = |name: &str| streams.iter().find(|s| s.encoding() == name);
    let best = named("hls_h264")
        .or_else(|| named("dash_h264"))
        .or_else(|| streams.first())?;
    let path = best.cdn_path();
    (!path.is_empty()).then(|| format!("https://video.steamstatic.com/store_trailers/{path}"))
}

pub(super) fn store_trailers(item: &StoreItem) -> Vec<StoreTrailer> {
    let Some(trailers) = item.trailers.as_ref() else {
        return Vec::new();
    };
    trailers
        .highlights
        .iter()
        .chain(trailers.other_trailers.iter())
        .map(|t| {
            // Thumbnail path is `<movie id>/<hash>/movie_600x337.jpg`.
            let movie_id = t
                .screenshot_medium()
                .split('/')
                .next()
                .and_then(|s| s.parse::<u64>().ok());
            StoreTrailer {
                name: t.trailer_name().to_string(),
                movie_id,
                url: trailer_stream(&t.adaptive_trailers),
                thumbnail: asset_url(t.trailer_url_format(), t.screenshot_medium()),
            }
        })
        .collect()
}

/// Resolve a `StoreItem`'s artwork URLs. Each is built from the StoreBrowse
/// `assets` block (`asset_url_format` with the asset filename substituted for
/// `${FILENAME}`) when available. Without that block, Steam's conventional
/// per-appid CDN paths are used; with it, art it leaves out is `None`, because
/// those paths return 404 for newer apps on every CDN host.
pub(super) fn store_assets(item: &StoreItem) -> StoreAppAssets {
    let appid = item.appid();
    let assets = item.assets.as_ref();
    let fmt = assets.map(|a| a.asset_url_format()).unwrap_or("");

    let from_fmt = |filename: &str| -> Option<String> {
        if filename.is_empty() || fmt.is_empty() {
            return None;
        }
        let path = fmt.replace("${FILENAME}", filename);
        if path.starts_with("http") {
            Some(path)
        } else {
            Some(format!(
                "https://shared.steamstatic.com/store_item_assets/{path}"
            ))
        }
    };
    let cdn =
        |file: &str| format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{appid}/{file}");
    let pick = |native: Option<String>, fallback: &str| {
        native.or_else(|| fmt.is_empty().then(|| cdn(fallback)))
    };

    StoreAppAssets {
        header: pick(assets.and_then(|a| from_fmt(a.header())), "header.jpg"),
        small_capsule: pick(
            assets.and_then(|a| from_fmt(a.small_capsule())),
            "capsule_231x87.jpg",
        ),
        capsule: pick(
            assets.and_then(|a| {
                from_fmt(a.library_capsule_2x()).or_else(|| from_fmt(a.library_capsule()))
            }),
            "library_600x900_2x.jpg",
        ),
        main_capsule: pick(
            assets.and_then(|a| from_fmt(a.main_capsule())),
            "capsule_616x353.jpg",
        ),
        hero_capsule: pick(
            assets.and_then(|a| from_fmt(a.hero_capsule())),
            "hero_capsule.jpg",
        ),
        hero_capsule_2x: assets.and_then(|a| from_fmt(a.hero_capsule_2x())),
        hero: pick(
            assets
                .and_then(|a| from_fmt(a.library_hero_2x()).or_else(|| from_fmt(a.library_hero()))),
            "library_hero.jpg",
        ),
        // Often unlisted, yet still served.
        background: assets
            .and_then(|a| from_fmt(a.page_background()))
            .or_else(|| Some(cdn("page_bg_generated_v6b.jpg"))),
        // StoreBrowse has no logo field; use the conventional CDN URL.
        logo: Some(cdn("logo.png")),
    }
}

/// Store art and app type.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoreArt {
    /// `None`: no hashed art.
    pub assets: Option<StoreAppAssets>,
    /// `None`: store sent no type.
    pub app_type: Option<String>,
    /// Raw store status fields.
    pub status: StoreStatus,
}

/// Store status, sent with every item.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct StoreStatus {
    /// Steam `EResult`; 1 is OK.
    pub success: u32,
    pub visible: bool,
    pub region_restricted: bool,
    pub unlisted: bool,
    /// 0 when the store dropped it.
    pub appid: u32,
    pub name: String,
    pub store_url_path: String,
    pub is_free: bool,
    pub is_free_temporarily: bool,
    pub is_early_access: bool,
    pub included_appids: Vec<u32>,
    pub content_descriptor_ids: Vec<i32>,
    pub supported_player_category_ids: Vec<u32>,
    pub feature_category_ids: Vec<u32>,
    pub controller_category_ids: Vec<u32>,
    pub best_purchase: Option<StorePurchase>,
}

/// Cheapest way to buy it.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct StorePurchase {
    pub package_id: i32,
    pub bundle_id: i32,
    pub name: String,
    pub final_price_cents: i64,
    pub original_price_cents: i64,
    pub formatted_final_price: String,
    pub discount_pct: i32,
}

impl StoreStatus {
    /// Store entry gone entirely.
    pub fn is_removed(&self) -> bool {
        self.success == 15 && self.appid == 0 && self.name.trim().is_empty()
    }

    /// Hidden, but not removed.
    pub fn is_delisted(&self) -> bool {
        !self.visible && !self.is_removed()
    }

    /// "Removed", "Delisted", else `None`.
    pub fn availability_label(&self) -> Option<&'static str> {
        if self.is_removed() {
            Some("Removed")
        } else if self.is_delisted() {
            Some("Delisted")
        } else {
            None
        }
    }
}

/// Status fields of an item.
pub(super) fn store_status(item: &StoreItem) -> StoreStatus {
    let categories = item.categories.as_ref();
    let cats = |f: fn(&_) -> &Vec<u32>| categories.map(f).cloned().unwrap_or_default();
    StoreStatus {
        success: item.success(),
        visible: item.visible(),
        region_restricted: item.unvailable_for_country_restriction(),
        unlisted: item.unlisted(),
        appid: item.appid(),
        name: item.name().to_string(),
        store_url_path: item.store_url_path().to_string(),
        is_free: item.is_free(),
        is_free_temporarily: item.is_free_temporarily(),
        is_early_access: item.is_early_access(),
        included_appids: item.included_appids.clone(),
        content_descriptor_ids: item
            .content_descriptorids
            .iter()
            .map(|d| d.value())
            .collect(),
        supported_player_category_ids: cats(|c| &c.supported_player_categoryids),
        feature_category_ids: cats(|c| &c.feature_categoryids),
        controller_category_ids: cats(|c| &c.controller_categoryids),
        best_purchase: item.best_purchase_option.as_ref().map(|p| StorePurchase {
            package_id: p.packageid(),
            bundle_id: p.bundleid(),
            name: p.purchase_option_name().to_string(),
            final_price_cents: p.final_price_in_cents(),
            original_price_cents: p.original_price_in_cents(),
            formatted_final_price: p.formatted_final_price().to_string(),
            discount_pct: p.discount_pct(),
        }),
    }
}

/// Art and type of an item.
pub(super) fn store_art(item: &StoreItem) -> StoreArt {
    StoreArt {
        // Hashed paths only exist here.
        assets: item
            .assets
            .as_ref()
            .is_some_and(|a| !a.asset_url_format().is_empty())
            .then(|| store_assets(item)),
        // Unset reads as Game; skip it.
        app_type: item
            .type_
            .is_some()
            .then(|| store_app_type_label(item.type_())),
        status: store_status(item),
    }
}

/// Human-readable label for a `StoreBrowse` app type.
pub(super) fn store_app_type_label(t: EStoreAppType) -> String {
    match t {
        EStoreAppType::k_EStoreAppType_Game => "Game",
        EStoreAppType::k_EStoreAppType_Demo => "Demo",
        EStoreAppType::k_EStoreAppType_Mod => "Mod",
        EStoreAppType::k_EStoreAppType_Movie => "Movie",
        EStoreAppType::k_EStoreAppType_DLC => "DLC",
        EStoreAppType::k_EStoreAppType_Guide => "Guide",
        EStoreAppType::k_EStoreAppType_Software => "Software",
        EStoreAppType::k_EStoreAppType_Video => "Video",
        EStoreAppType::k_EStoreAppType_Series => "Series",
        EStoreAppType::k_EStoreAppType_Episode => "Episode",
        EStoreAppType::k_EStoreAppType_Hardware => "Hardware",
        EStoreAppType::k_EStoreAppType_Music => "Soundtrack",
        EStoreAppType::k_EStoreAppType_Beta => "Beta",
        EStoreAppType::k_EStoreAppType_Tool => "Tool",
        EStoreAppType::k_EStoreAppType_Advertising => "Advertising",
    }
    .to_string()
}

#[cfg(test)]
mod tests;
