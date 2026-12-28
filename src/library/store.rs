//! Store lookups: prices, media, wishlists.

use crate::core::config::{info_cache_ttl, load_info_cache};
use crate::core::error::{ErrorKind, TypedError, classify};
use crate::core::locale::{normalize_country, resolve_steam_country, resolve_steam_language};
use crate::core::time::unix_to_ymd;
use crate::steam_client::{SteamClient, StoreAppInfo, StorePurchaseOption, WishlistEntry};
use anyhow::Result;
use std::time::Duration;

/// Spacing between per-region StoreBrowse calls.
const REGION_SPACING: Duration = Duration::from_millis(150);

/// One region's quote for an app.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PriceQuote {
    pub country: String,
    pub available: bool,
    pub is_free: bool,
    pub price: Option<String>,
    pub price_cents: Option<i64>,
    pub original_price: Option<String>,
    pub original_price_cents: Option<i64>,
    pub discount_pct: i32,
    pub discount_end: Option<u64>,
    pub discount_end_date: Option<String>,
    pub purchase_options: Vec<StorePurchaseOption>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl PriceQuote {
    fn from_info(info: &StoreAppInfo) -> Self {
        Self {
            country: info.country.clone(),
            available: !info.region_locked && (info.is_free || info.price.is_some()),
            is_free: info.is_free,
            price: info.price.clone(),
            price_cents: info.price_cents,
            original_price: info.original_price.clone(),
            original_price_cents: info.original_price_cents,
            discount_pct: info.discount_pct,
            discount_end: info.discount_end,
            discount_end_date: info.discount_end.map(|t| unix_to_ymd(t as i64)),
            purchase_options: info.purchase_options.clone(),
            error: None,
        }
    }

    fn unavailable(country: &str, error: Option<String>) -> Self {
        Self {
            country: country.to_string(),
            available: false,
            is_free: false,
            price: None,
            price_cents: None,
            original_price: None,
            original_price_cents: None,
            discount_pct: 0,
            discount_end: None,
            discount_end_date: None,
            purchase_options: Vec::new(),
            error,
        }
    }
}

/// Country codes, normalised and de-duplicated.
///
/// Each string may hold several, separated by commas.
pub fn parse_regions(compare: &[String]) -> Result<Vec<String>> {
    let mut regions: Vec<String> = Vec::new();
    for raw in compare.iter().flat_map(|s| s.split(',')) {
        if raw.trim().is_empty() {
            continue;
        }
        let cc = normalize_country(raw).ok_or_else(|| {
            TypedError::new(
                ErrorKind::InvalidInput,
                format!("invalid country code `{raw}` — use two-letter ISO codes like US,DE,JP"),
            )
        })?;
        if !regions.contains(&cc) {
            regions.push(cc);
        }
    }
    Ok(regions)
}

/// An app's price in several countries.
#[derive(Debug, Clone)]
pub struct Prices {
    pub name: String,
    /// One per region, in request order.
    pub quotes: Vec<PriceQuote>,
}

/// Look up an app's price in each region.
///
/// A region that fails gets a quote with `error` set.
pub async fn prices(
    client: &SteamClient,
    app_id: u32,
    lang: &str,
    regions: &[String],
) -> Result<Prices> {
    let mut name: Option<String> = None;
    let mut quotes = Vec::with_capacity(regions.len());
    for (i, region) in regions.iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(REGION_SPACING).await;
        }
        let quote = match client.fetch_store_apps(&[app_id], lang, region).await {
            Ok(apps) => match apps.into_iter().find(|a| a.app_id == app_id) {
                Some(info) => {
                    if name.is_none() && !info.name.is_empty() {
                        name = Some(info.name.clone());
                    }
                    PriceQuote::from_info(&info)
                }
                None => PriceQuote::unavailable(region, None),
            },
            Err(e) => PriceQuote::unavailable(region, Some(format!("{e:#}"))),
        };
        quotes.push(quote);
    }

    let Some(name) = name else {
        return Err(TypedError::new(
            ErrorKind::NotFound,
            format!("no store information available for app {app_id}"),
        )
        .into());
    };
    Ok(Prices { name, quotes })
}

/// Every asset URL with its kind.
pub fn asset_urls(info: &StoreAppInfo) -> Vec<(&'static str, String)> {
    let mut entries: Vec<(&'static str, String)> = Vec::new();
    let a = &info.assets;
    for (kind, url) in [
        ("header", &a.header),
        ("capsule", &a.capsule),
        ("hero", &a.hero),
        ("background", &a.background),
        ("logo", &a.logo),
    ] {
        if let Some(u) = url {
            entries.push((kind, u.clone()));
        }
    }
    entries.extend(info.screenshots.iter().map(|u| ("screenshot", u.clone())));
    for t in &info.trailers {
        if let Some(u) = &t.thumbnail {
            entries.push(("trailer_thumb", u.clone()));
        }
        if let Some(u) = &t.url {
            entries.push(("trailer", u.clone()));
        }
    }
    entries
}

/// Store record with artwork, screenshots and trailers.
///
/// `client` is only awaited if the cache can't answer.
pub async fn app_media(
    client: impl Future<Output = Result<SteamClient>>,
    app_id: u32,
) -> Result<StoreAppInfo> {
    let lang = resolve_steam_language(None).await;
    let country = resolve_steam_country(None).await?;
    if let Some(cached) = load_info_cache(app_id, &lang, &country, info_cache_ttl()).await
        && (!cached.details.screenshots.is_empty() || !cached.details.tags.is_empty())
    {
        return Ok(cached.details);
    }
    let client = client.await?;
    client
        .fetch_store_apps(&[app_id], &lang, &country)
        .await?
        .into_iter()
        .find(|a| a.app_id == app_id)
        .ok_or_else(|| {
            TypedError::new(
                ErrorKind::NotFound,
                format!("no store information available for app {app_id}"),
            )
            .into()
        })
}

/// HTTP status of each URL; `None` on errors.
pub async fn probe_urls(urls: &[String]) -> Vec<Option<u16>> {
    let Ok(client) = crate::core::net::http_client(Duration::from_secs(15)) else {
        return vec![None; urls.len()];
    };
    let mut statuses = vec![None; urls.len()];
    let indices: Vec<usize> = (0..urls.len()).collect();
    for chunk in indices.chunks(8) {
        let mut set = tokio::task::JoinSet::new();
        for &i in chunk {
            let client = client.clone();
            let url = urls[i].clone();
            set.spawn(async move {
                let status = crate::core::net::send_with_retry(&client, client.head(&url))
                    .await
                    .ok()
                    .map(|r| r.status().as_u16());
                (i, status)
            });
        }
        while let Some(Ok((i, status))) = set.join_next().await {
            statuses[i] = status;
        }
    }
    statuses
}

/// Store records of `ids`, in that order.
pub async fn store_records(
    client: &crate::steam_client::SteamClient,
    ids: &[u32],
    lang: &str,
    country: &str,
) -> Result<Vec<StoreAppInfo>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut records = client.fetch_store_apps(ids, lang, country).await?;
    let position = |id: u32| ids.iter().position(|&x| x == id).unwrap_or(usize::MAX);
    records.sort_by_key(|r| position(r.app_id));
    Ok(records)
}

/// A user's wishlist, by rank.
///
/// Steam shows only friends' wishlists. An empty one of someone else is an
/// error, since Steam does not say why.
pub async fn wishlist(client: &SteamClient, steam_id: u64) -> Result<Vec<WishlistEntry>> {
    let is_own = client.steam_id() == Some(steam_id);
    // Steam only serves friends' wishlists over the CM.
    let entries = client.wishlist(steam_id).await.map_err(|e| {
        if classify(&e).kind == ErrorKind::AccessDenied {
            TypedError::new(
                ErrorKind::PrivacyRestricted,
                format!("Steam does not expose the wishlist of {steam_id} to you (only friends' wishlists are readable)"),
            )
            .into()
        } else {
            e
        }
    })?;
    if entries.is_empty() && !is_own {
        return Err(TypedError::new(
            ErrorKind::PrivacyRestricted,
            format!("no wishlist items for {steam_id}: the wishlist may be private, friends-only, or empty"),
        )
        .into());
    }
    Ok(entries)
}
