//! Store details of apps, cached.

use crate::core::config::{info_cache_ttl, load_info_cache, save_info_cache};
use crate::core::locale::{resolve_steam_country, resolve_steam_language};
use crate::steam_client::{SteamClient, StoreAppInfo};
use anyhow::{Context, Result};

/// DLC app ids with optional names.
pub type DlcNames = Vec<(u32, Option<String>)>;

/// What [`app_details`] should fetch.
#[derive(Debug, Clone, Default)]
pub struct InfoRequest {
    pub app_ids: Vec<u32>,
    /// Also fetch [`ExtendedInfo`].
    pub extended: bool,
    pub no_cache: bool,
    /// Steam language name; defaults to the config.
    pub language: Option<String>,
    /// Two-letter price country; defaults to the config.
    pub country: Option<String>,
}

/// One app's store page.
#[derive(Debug, Clone)]
pub struct AppDetails {
    pub store: StoreAppInfo,
    pub dlc: DlcNames,
    pub extended: Option<ExtendedInfo>,
}

/// `--extended` data: CM fields plus web requirements.
#[derive(Debug, Clone, Default)]
pub struct ExtendedInfo {
    pub genres: Vec<String>,
    pub categories: Vec<String>,
    pub metacritic: Option<i64>,
    pub metacritic_url: Option<String>,
    pub website: Option<String>,
    pub drm_notice: Option<String>,
    pub requirements_minimum: Vec<String>,
    pub requirements_recommended: Vec<String>,
}

/// Details of each app, in request order.
///
/// `client` is only awaited if the cache can't answer. Apps the store does
/// not know are skipped; a single unknown app is an error.
pub async fn app_details(
    client: impl Future<Output = Result<SteamClient>>,
    request: InfoRequest,
) -> Result<Vec<AppDetails>> {
    let app_ids = request.app_ids;
    // Resolve the store-text language once: explicit --lang > `config language` >
    // English. Threaded into the StoreBrowse fetch, the `--extended` storefront
    // fetch, and the per-language cache key.
    let lang = resolve_steam_language(request.language).await;
    // Country selects the price region and cache key.
    let country = resolve_steam_country(request.country).await?;
    // The CM-sourced metadata (StoreBrowse + the DLC list) is effectively static
    // for hours, and drivers like Heroic call `info` repeatedly. Serve it from a
    // short-TTL disk cache so a repeat call avoids the Steam CM logon and the
    // StoreBrowse/PICS round-trips entirely. `--no-cache` forces a fresh fetch.
    let ttl = if request.no_cache {
        std::time::Duration::ZERO
    } else {
        info_cache_ttl()
    };
    let single = app_ids.len() == 1;

    // Partition the requested ids into cache hits and misses. Every miss is then
    // fetched over a *single* Steam logon with one batched StoreBrowse call, so
    // `info 1 2 3` costs one logon — not the three a caller spends running `info 1`,
    // `info 2`, `info 3` separately.
    let mut base: std::collections::HashMap<u32, (StoreAppInfo, DlcNames)> =
        std::collections::HashMap::new();
    let mut misses: Vec<u32> = Vec::new();
    for &id in &app_ids {
        match load_info_cache(id, &lang, &country, ttl).await {
            Some(cached) => {
                base.insert(id, (cached.details, cached.dlc));
            }
            None => misses.push(id),
        }
    }

    // One logon for misses and --extended alike.
    let session = if !misses.is_empty() || request.extended {
        Some(client.await?)
    } else {
        None
    };

    if !misses.is_empty() {
        // Metadata comes from the StoreBrowse service over the Steam CM connection
        // (no HTTPS storefront API), so a session is needed here.
        let client = session.as_ref().expect("session created for misses");
        let store = client
            .fetch_store_apps(&misses, &lang, &country)
            .await
            .context("failed to fetch store information")?;
        for &id in &misses {
            let Some(details) = store.iter().find(|i| i.app_id == id).cloned() else {
                // A single-id caller expects a hard error for an unknown app; in a
                // batch we skip it (with a warning) so one delisted id doesn't sink
                // the rest.
                if single {
                    return Err(crate::core::error::TypedError::new(
                        crate::core::error::ErrorKind::NotFound,
                        format!("no store information available for app {id}"),
                    )
                    .into());
                }
                tracing::warn!("no store information available for app {id}; skipping");
                continue;
            };

            // The DLC id list isn't part of StoreBrowse's per-item data; read it
            // from PICS appinfo (`common.dlc`), then resolve the DLC names in a
            // single batched StoreBrowse call.
            let dlc_ids = client
                .get_extended_app_info(id)
                .await
                .map(|e| e.dlcs)
                .unwrap_or_default();
            let dlc = resolve_dlc_names_via_store(client, &dlc_ids, &lang, &country).await;

            // Best-effort cache write — a failure here must not fail the command.
            if let Err(e) = save_info_cache(id, &lang, &country, &details, &dlc).await {
                tracing::warn!("could not cache info for app {id}: {e:#}");
            }
            base.insert(id, (details, dlc));
        }
    }

    // Extended: PICS + CM, requirements from web.
    let mut extended_by_id: std::collections::HashMap<u32, ExtendedInfo> =
        std::collections::HashMap::new();
    if request.extended {
        let client = session.as_ref().expect("session created for --extended");
        let category_names = client
            .store_category_names(&lang)
            .await
            .unwrap_or_else(|e| {
                tracing::warn!("category names unavailable: {e:#}");
                Default::default()
            });
        let http = crate::core::net::steam_web_client().ok();
        for &id in &app_ids {
            if !base.contains_key(&id) {
                continue;
            }
            let mut ext = ExtendedInfo::default();
            match client.get_extended_app_info(id).await {
                Ok(pics) => {
                    ext.metacritic = pics.metacritic_score;
                    ext.metacritic_url = pics.metacritic_url;
                    ext.website = pics.homepage;
                    ext.genres = pics
                        .genre_ids
                        .iter()
                        .filter_map(|&g| crate::steam_client::genres_table::genre_name(g))
                        .map(String::from)
                        .collect();
                    ext.categories = pics
                        .category_ids
                        .iter()
                        .filter_map(|c| category_names.get(c).cloned())
                        .collect();
                }
                Err(e) => tracing::warn!("appinfo unavailable for app {id}: {e:#}"),
            }
            if let Some(http) = &http {
                match crate::web::store::fetch_requirements(http, id, &lang, &country).await {
                    Ok(Some(req)) => {
                        ext.drm_notice = req.drm_notice;
                        ext.requirements_minimum = req.minimum;
                        ext.requirements_recommended = req.recommended;
                    }
                    Ok(None) => {}
                    Err(e) => tracing::warn!("requirements unavailable for app {id}: {e:#}"),
                }
            }
            extended_by_id.insert(id, ext);
        }
    }

    Ok(app_ids
        .iter()
        .filter_map(|id| {
            let (store, dlc) = base.get(id)?.clone();
            Some(AppDetails {
                store,
                dlc,
                extended: extended_by_id.get(id).cloned(),
            })
        })
        .collect())
}

/// Resolve DLC names via a single batched `StoreBrowse.GetItems` call (over the
/// Steam CM connection — no storefront API), returning `(app_id, name)` pairs
/// sorted by app id. A `None` name means the store didn't return that id.
pub async fn resolve_dlc_names_via_store(
    client: &SteamClient,
    dlc_ids: &[u32],
    language: &str,
    country: &str,
) -> Vec<(u32, Option<String>)> {
    if dlc_ids.is_empty() {
        return Vec::new();
    }
    let name_by_id: std::collections::HashMap<u32, String> = client
        .fetch_store_apps(dlc_ids, language, country)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|i| (i.app_id, i.name))
        .collect();

    let mut dlc: Vec<(u32, Option<String>)> = dlc_ids
        .iter()
        .map(|&id| (id, name_by_id.get(&id).cloned().filter(|s| !s.is_empty())))
        .collect();
    dlc.sort_by_key(|(id, _)| *id);
    dlc
}
