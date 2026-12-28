//! `info` command handlers.

use crate::app::output::table::Table;
use aurelia::web::steam_urls;

use crate::app::commands::common::*;

use anyhow::{Context, Result, bail};
use aurelia::core::config::info_cache_ttl;
use aurelia::core::config::load_info_cache;
use aurelia::core::config::save_info_cache;
use aurelia::steam_client::{SteamClient, StoreAppInfo};
use std::path::PathBuf;

/// DLC app ids with optional names.
type DlcList = Vec<(u32, Option<String>)>;

pub(crate) async fn cmd_set_dlc(
    app_ids: &[u32],
    enable: bool,
    restart_steam: bool,
    json: bool,
) -> Result<()> {
    let client = restored_client().await?.with_steam_restart(restart_steam);
    let verb = if enable { "enable" } else { "disable" };

    // Held across every DLC, so Steam, if one stops it, restarts once at the end.
    let batch = client.lease_steam_files(&[]).await?;
    let mut bases = Vec::with_capacity(app_ids.len());
    let mut failed = Vec::new();
    for &app_id in app_ids {
        match client.dlc_base_manifest(app_id).await {
            Ok((base, manifest)) => bases.push((app_id, base, manifest)),
            Err(error) => failed.push(format!("{app_id}: {error:#}")),
        }
    }
    // Leased together, so play can't start Steam between two edits.
    let manifests: Vec<_> = bases
        .iter()
        .map(|(.., manifest)| manifest.as_path())
        .collect();
    let lease = client.lease_steam_files(&manifests).await?;
    for (app_id, _, manifest) in &bases {
        if let Err(error) = SteamClient::set_dlc_enabled(&lease, manifest, *app_id, enable) {
            failed.push(format!("{app_id}: {error:#}"));
        }
    }
    drop(lease);
    drop(batch);
    let steam_restarted = client.steam_restarted()?;
    if !failed.is_empty() {
        bail!("failed to {verb} DLC {}", failed.join("; "));
    }

    let action = if enable { "enabled" } else { "disabled" };
    if json {
        // First id keeps the old shape.
        let (first, first_base) = bases.first().map(|&(id, base, _)| (id, base)).unzip();
        print_json(&serde_json::json!({
            "app_id": first,
            "base_app_id": first_base,
            "app_ids": bases.iter().map(|(id, ..)| id).collect::<Vec<_>>(),
            "status": action,
            "steam_restarted": steam_restarted,
            "steam_restart_required": false,
        }));
        return Ok(());
    }

    for (app_id, base, _) in &bases {
        cli_println!("DLC {app_id} {action} for base game {base}.");
    }
    if enable {
        cli_println!(
            "(Toggles the flag only — run `aurelia install <dlc>` if the content isn't downloaded.)"
        );
    }
    Ok(())
}

pub(crate) async fn cmd_branches(app_id: u32, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let branches = client
        .fetch_branches(app_id)
        .await
        .with_context(|| format!("failed to fetch branches for app {app_id}"))?;
    if json {
        print_json(&serde_json::json!({ "app_id": app_id, "branches": branches }));
        return Ok(());
    }
    if branches.is_empty() {
        cli_println!("No branches reported.");
    } else {
        for b in branches {
            cli_println!("{b}");
        }
    }
    Ok(())
}

pub(crate) async fn cmd_set_branch(
    app_id: u32,
    branch: String,
    restart_steam: bool,
    json: bool,
) -> Result<()> {
    let client = authed_client().await?.with_steam_restart(restart_steam);
    client
        .update_app_branch(app_id, &branch)
        .await
        .with_context(|| format!("failed to switch app {app_id} to branch {branch}"))?;
    client.steam_restarted()?;
    if json {
        print_json(&serde_json::json!({ "app_id": app_id, "branch": branch, "status": "set" }));
    } else {
        cli_println!(
            "App {app_id} set to branch '{branch}'. Run `aurelia update {app_id}` to apply."
        );
    }
    Ok(())
}

/// `--extended` data: CM fields plus web requirements.
#[derive(Debug, Clone, Default)]
pub(crate) struct ExtendedInfo {
    pub genres: Vec<String>,
    pub categories: Vec<String>,
    pub metacritic: Option<i64>,
    pub metacritic_url: Option<String>,
    pub website: Option<String>,
    pub drm_notice: Option<String>,
    pub requirements_minimum: Vec<String>,
    pub requirements_recommended: Vec<String>,
}

pub(crate) async fn cmd_info(
    app_ids: Vec<u32>,
    extended: bool,
    no_cache: bool,
    lang: Option<String>,
    country: Option<String>,
    json: bool,
) -> Result<()> {
    // Resolve the store-text language once: explicit --lang > `config language` >
    // English. Threaded into the StoreBrowse fetch, the `--extended` storefront
    // fetch, and the per-language cache key.
    let lang = resolve_steam_language(lang).await;
    // Country selects the price region and cache key.
    let country = resolve_steam_country(country).await?;
    // The CM-sourced metadata (StoreBrowse + the DLC list) is effectively static
    // for hours, and drivers like Heroic call `info` repeatedly. Serve it from a
    // short-TTL disk cache so a repeat call avoids the Steam CM logon and the
    // StoreBrowse/PICS round-trips entirely. `--no-cache` forces a fresh fetch.
    let ttl = if no_cache {
        std::time::Duration::ZERO
    } else {
        info_cache_ttl()
    };
    let single = app_ids.len() == 1;

    // Partition the requested ids into cache hits and misses. Every miss is then
    // fetched over a *single* Steam logon with one batched StoreBrowse call, so
    // `info 1 2 3` costs one logon — not the three a caller spends running `info 1`,
    // `info 2`, `info 3` separately.
    let mut base: std::collections::HashMap<u32, (StoreAppInfo, DlcList)> =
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
    let session = if !misses.is_empty() || extended {
        Some(authed_client().await?)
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
                    return Err(aurelia::core::error::TypedError::new(
                        aurelia::core::error::ErrorKind::NotFound,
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
    if extended {
        let client = session.as_ref().expect("session created for --extended");
        let category_names = client
            .store_category_names(&lang)
            .await
            .unwrap_or_else(|e| {
                tracing::warn!("category names unavailable: {e:#}");
                Default::default()
            });
        let http = aurelia::core::net::steam_web_client().ok();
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
                        .filter_map(|&g| aurelia::steam_client::genres_table::genre_name(g))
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
                match aurelia::web::store::fetch_requirements(http, id, &lang, &country).await {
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

    // --- Render in the order the ids were requested ---
    if json {
        let items: Vec<serde_json::Value> = app_ids
            .iter()
            .filter_map(|id| {
                base.get(id)
                    .map(|(details, dlc)| info_json_value(details, dlc, extended_by_id.get(id)))
            })
            .collect();
        // One id keeps the original single-object shape (backward compatible);
        // several ids produce an array.
        if single {
            match items.into_iter().next() {
                Some(v) => print_json(&v),
                None => bail!("no store information available for app {}", app_ids[0]),
            }
        } else {
            print_json(&serde_json::Value::Array(items));
        }
        return Ok(());
    }

    let mut first = true;
    for id in &app_ids {
        let Some((details, dlc)) = base.get(id) else {
            continue;
        };
        if !first {
            cli_println!("\n{}", "─".repeat(60));
        }
        first = false;
        print_info_human(details, dlc, extended_by_id.get(id));
    }
    Ok(())
}

/// Build the `--json` object for one app from its CM metadata, DLC list and
/// optional `--extended` storefront data.
pub(crate) fn info_json_value(
    details: &StoreAppInfo,
    dlc: &[(u32, Option<String>)],
    extended_info: Option<&ExtendedInfo>,
) -> serde_json::Value {
    let mut value = serde_json::json!({
        "app_id": details.app_id,
        "name": details.name,
        "type": details.app_type,
        "is_free": details.is_free,
        "early_access": details.is_early_access,
        "description": details.short_description,
        "full_description": details.full_description,
        "developers": details.developers,
        "publishers": details.publishers,
        "franchises": details.franchises,
        "release_date": details.release_date,
        "coming_soon": details.coming_soon,
        "price": details.price,
        "discount_pct": details.discount_pct,
        "country": details.country,
        "price_cents": details.price_cents,
        "original_price": details.original_price,
        "original_price_cents": details.original_price_cents,
        "discount_end": details.discount_end,
        "discount_end_date": details.discount_end.map(|t| aurelia::core::time::unix_to_ymd(t as i64)),
        "region_locked": details.region_locked,
        "purchase_options": details.purchase_options,
        "tags": details.tags,
        "rating": details.rating,
        "links": details.links,
        "screenshots": details.screenshots,
        "trailers": details.trailers,
        "platforms": details.platforms,
        "reviews": details.review_summary,
        "store_url": steam_urls::store_url(details.app_id),
        "assets": {
            "header": details.assets.header,
            "capsule": details.assets.capsule,
            "hero": details.assets.hero,
            "background": details.assets.background,
            "logo": details.assets.logo,
        },
        "dlc": dlc.iter().map(|(id, name)| serde_json::json!({"app_id": id, "name": name})).collect::<Vec<_>>(),
    });
    if let Some(web) = extended_info {
        // `tags` kept for older consumers; now CM-sourced.
        let tag_names: Vec<&str> = details
            .tags
            .iter()
            .filter_map(|t| t.name.as_deref())
            .collect();
        value["extended"] = serde_json::json!({
            "genres": web.genres,
            "categories": web.categories,
            "tags": tag_names,
            "metacritic": web.metacritic,
            "metacritic_url": web.metacritic_url,
            "website": web.website,
            "drm_notice": web.drm_notice,
            "requirements": {
                "minimum": web.requirements_minimum,
                "recommended": web.requirements_recommended,
            },
        });
    }
    value
}

/// Render the human-readable `info` block for one app to stdout.
pub(crate) fn print_info_human(
    details: &StoreAppInfo,
    dlc: &[(u32, Option<String>)],
    extended_info: Option<&ExtendedInfo>,
) {
    // --- Header ---
    let ea = if details.is_early_access {
        " [Early Access]"
    } else {
        ""
    };
    cli_println!("{}  (app {}){ea}", details.name, details.app_id);
    if !details.app_type.is_empty() {
        cli_println!("Type       : {}", details.app_type);
    }
    if !details.developers.is_empty() {
        cli_println!("Developers : {}", details.developers.join(", "));
    }
    if !details.publishers.is_empty() {
        cli_println!("Publishers : {}", details.publishers.join(", "));
    }
    if !details.franchises.is_empty() {
        cli_println!("Franchises : {}", details.franchises.join(", "));
    }
    if let Some(date) = &details.release_date {
        let suffix = if details.coming_soon {
            " (coming soon)"
        } else {
            ""
        };
        cli_println!("Released   : {date}{suffix}");
    }
    if let Some(price) = &details.price {
        let discount = if details.discount_pct > 0 {
            let mut note = format!(" (-{}%", details.discount_pct);
            if let Some(orig) = &details.original_price {
                note.push_str(&format!(", was {orig}"));
            }
            if let Some(end) = details.discount_end {
                note.push_str(&format!(
                    ", until {}",
                    aurelia::core::time::unix_to_ymd(end as i64)
                ));
            }
            note.push(')');
            note
        } else {
            String::new()
        };
        let region = if details.country.is_empty() {
            String::new()
        } else {
            format!("  [{}]", details.country)
        };
        cli_println!("Price      : {price}{discount}{region}");
    }
    if details.region_locked {
        cli_println!("Region     : not sold in {}", details.country);
    }
    if !details.platforms.is_empty() {
        cli_println!("Platforms  : {}", details.platforms.join(", "));
    }
    if let Some(reviews) = &details.review_summary {
        cli_println!("Reviews    : {reviews}");
    }
    let tag_names: Vec<&str> = details
        .tags
        .iter()
        .filter_map(|t| t.name.as_deref())
        .take(20)
        .collect();
    if !tag_names.is_empty() {
        cli_println!("Tags       : {}", tag_names.join(", "));
    }
    if let Some(rating) = &details.rating {
        let descriptors = if rating.descriptors.is_empty() {
            String::new()
        } else {
            format!(" ({})", rating.descriptors.join(", "))
        };
        cli_println!(
            "Rating     : {} {}{descriptors}",
            rating.system.to_uppercase(),
            rating.rating.to_uppercase()
        );
    }
    if let Some(web) = extended_info {
        if let Some(score) = web.metacritic {
            cli_println!("Metacritic : {score}");
        }
        if let Some(site) = &web.website {
            cli_println!("Website    : {site}");
        }
    }

    // --- Description ---
    if !details.short_description.is_empty() {
        cli_println!("\nDescription:");
        for line in wrap_text(&details.short_description, 88) {
            cli_println!("  {line}");
        }
    }

    // --- Extended: genres / categories / requirements ---
    if let Some(web) = extended_info {
        if !web.genres.is_empty() {
            cli_println!("Genres    : {}", web.genres.join(", "));
        }
        if !web.categories.is_empty() {
            cli_println!("Categories: {}", web.categories.join(", "));
        }
        if let Some(notice) = &web.drm_notice {
            cli_println!("DRM       : {notice}");
        }
        if !web.requirements_minimum.is_empty() {
            cli_println!("\nMinimum requirements:");
            for line in &web.requirements_minimum {
                cli_println!("  {line}");
            }
        }
        if !web.requirements_recommended.is_empty() {
            cli_println!("\nRecommended requirements:");
            for line in &web.requirements_recommended {
                cli_println!("  {line}");
            }
        }
    }

    // --- Artwork ---
    let a = &details.assets;
    if a.header.is_some() || a.capsule.is_some() || a.background.is_some() {
        cli_println!("\nArtwork:");
        if let Some(u) = &a.header {
            cli_println!("  header    : {u}");
        }
        if let Some(u) = &a.capsule {
            cli_println!("  capsule   : {u}");
        }
        if let Some(u) = &a.hero {
            cli_println!("  hero      : {u}");
        }
        if let Some(u) = &a.background {
            cli_println!("  background: {u}");
        }
        if let Some(u) = &a.logo {
            cli_println!("  logo      : {u}");
        }
    }

    // --- DLC ---
    if !dlc.is_empty() {
        cli_println!("\nDLC ({}):", dlc.len());
        let mut table = Table::new().right("AppId").left("Name");
        for (id, name) in dlc {
            let name = name
                .clone()
                .unwrap_or_else(|| "(name unavailable)".to_string());
            table.row([id.to_string(), name]);
        }
        table.print();
    }
}

/// Resolve DLC names via a single batched `StoreBrowse.GetItems` call (over the
/// Steam CM connection — no storefront API), returning `(app_id, name)` pairs
/// sorted by app id. A `None` name means the store didn't return that id.
pub(crate) async fn resolve_dlc_names_via_store(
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

/// No named store item: retired.
pub(crate) fn dlc_is_retired(store: Option<&StoreAppInfo>) -> bool {
    store.is_none_or(|i| i.name.trim().is_empty())
}

/// Store header, else flat CDN path.
pub(crate) fn dlc_image(store: Option<&StoreAppInfo>, id: u32) -> String {
    store
        .and_then(|i| i.assets.header.clone())
        .unwrap_or_else(|| steam_urls::header_url(id))
}

/// Store small capsule, else CDN.
pub(crate) fn dlc_fallback_image(store: Option<&StoreAppInfo>, id: u32) -> String {
    store
        .and_then(|i| i.assets.small_capsule.clone())
        .unwrap_or_else(|| steam_urls::small_capsule_url(id))
}

/// Listed unless retired and untouched.
pub(crate) fn dlc_is_listed(
    retired: bool,
    state: Option<&aurelia::core::models::DlcState>,
    all: bool,
) -> bool {
    all || !retired || state.is_some_and(|s| s.owned || s.installed || s.disabled)
}

pub(crate) async fn cmd_dlc(app_id: u32, all: bool, no_cache: bool, json: bool) -> Result<()> {
    use aurelia::core::config::{
        DLC_OWNED_BACKOFF_SECS, DlcRefresh, load_dlc_cache, load_launcher_config, save_dlc_cache,
    };
    use aurelia::core::error::{ErrorKind, TypedError, classify};
    let country = resolve_steam_country(None).await?;
    let lang = resolve_steam_language(None).await;
    let now = aurelia::core::time::now_unix();
    let cached = if no_cache {
        None
    } else {
        load_dlc_cache(app_id, &lang, &country).await
    };
    // Cache times from `config dlc-cache`.
    let config = load_launcher_config().await.unwrap_or_default();
    let (list_ttl, owned_ttl) = (config.dlc_list_cache_secs, config.dlc_owned_cache_secs);
    // Ownership is per account.
    let account = aurelia::core::config::load_session()
        .await
        .ok()
        .and_then(|s| s.steam_id);
    // Daemon knows the live licence list.
    let licences = account.and_then(aurelia::steam_client::licence_list::current_fingerprint);
    let cached = cached.map(|mut c| {
        c.bind_account(account);
        c.bind_licences(licences);
        c
    });
    let need = cached.as_ref().map_or(
        DlcRefresh {
            list: true,
            owned: true,
        },
        |c| c.refresh_needed(now, list_ttl, owned_ttl),
    );
    let mut record = cached.unwrap_or_else(|| aurelia::core::config::CachedDlcList {
        steam_id: account,
        ..Default::default()
    });
    // Throttled: keep old ownership, ask later.
    let paused = need.owned && record.ownership_paused(now);
    if paused {
        let wait = record.retry_after.saturating_sub(now);
        if record.owned_at == 0 {
            return Err(TypedError::new(
                ErrorKind::RateLimited,
                format!("Steam throttled DLC ownership checks; retry in {wait} s"),
            )
            .with_retry_after(Some(std::time::Duration::from_secs(wait)))
            .into());
        }
        tracing::warn!("Steam throttled DLC ownership checks; showing ownership from the cache");
    }
    let check_owned = need.owned && !paused;
    // Fresh cache: no logon at all.
    let steam = if need.list || check_owned {
        authed_client().await?
    } else {
        SteamClient::new()?
    };

    // Store data failed: retirement is unknown.
    let mut store_ok = true;
    if need.list {
        // Ids from PICS, data from StoreBrowse.
        let ids = steam
            .get_extended_app_info(app_id)
            .await
            .with_context(|| format!("failed to read the DLC list of app {app_id}"))?
            .dlcs;
        record.store = steam
            .fetch_store_apps(&ids, &lang, &country)
            .await
            .unwrap_or_else(|e| {
                tracing::warn!("could not fetch DLC store records: {e:#}");
                store_ok = false;
                Vec::new()
            });
        record.dlc_ids = ids;
        record.fetched_at = now;
    }
    if check_owned {
        match steam.owned_among(app_id, &record.dlc_ids).await {
            Ok(owned) => {
                record.owned = owned.into_iter().collect();
                record.owned_at = now;
                record.retry_after = 0;
                record.licence_fingerprint =
                    account.and_then(aurelia::steam_client::licence_list::current_fingerprint);
            }
            Err(e) => {
                let kind = classify(&e).kind;
                if matches!(
                    kind,
                    ErrorKind::RateLimited | ErrorKind::NetworkTimeout | ErrorKind::Offline
                ) {
                    // Remember the pause for later calls.
                    record.retry_after = now + DLC_OWNED_BACKOFF_SECS;
                    if store_ok
                        && let Err(save) = save_dlc_cache(app_id, &lang, &country, &record).await
                    {
                        tracing::warn!("could not write the DLC cache: {save:#}");
                    }
                }
                return Err(e.context(format!("failed to resolve DLC status for app {app_id}")));
            }
        }
    }
    if (need.list || check_owned)
        && store_ok
        && let Err(e) = save_dlc_cache(app_id, &lang, &country, &record).await
    {
        tracing::warn!("could not write the DLC cache: {e:#}");
    }

    let dlc_ids = record.dlc_ids.clone();
    let owned: std::collections::HashSet<u32> = record.owned.iter().copied().collect();
    let store: std::collections::HashMap<u32, StoreAppInfo> =
        record.store.into_iter().map(|i| (i.app_id, i)).collect();
    // Installed/disabled: always fresh, local only.
    let states = steam
        .dlc_states_with_owned(app_id, &dlc_ids, &owned)
        .await
        .with_context(|| format!("failed to resolve DLC status for app {app_id}"))?;
    let mut dlc: Vec<(u32, Option<String>)> = dlc_ids
        .iter()
        .map(|&id| {
            (
                id,
                store
                    .get(&id)
                    .map(|i| i.name.clone())
                    .filter(|s| !s.is_empty()),
            )
        })
        .collect();
    dlc.sort_by_key(|(id, _)| *id);
    let state_by_id: std::collections::HashMap<u32, &aurelia::core::models::DlcState> =
        states.iter().map(|s| (s.app_id, s)).collect();
    let retired = |id: &u32| store_ok && dlc_is_retired(store.get(id));
    dlc.retain(|(id, _)| dlc_is_listed(retired(id), state_by_id.get(id).copied(), all));

    if json {
        let value = serde_json::json!({
            "app_id": app_id,
            "dlc": dlc.iter().map(|(id, name)| {
                let s = state_by_id.get(id);
                serde_json::json!({
                    "app_id": id,
                    "name": name,
                    "owned": s.map(|s| s.owned),
                    "installed": s.map(|s| s.installed),
                    "disabled": s.map(|s| s.disabled),
                    "price": store.get(id).and_then(|i| i.price.clone()),
                    "discount_pct": store.get(id).map(|i| i.discount_pct),
                    "discount_end_date": store
                        .get(id)
                        .and_then(|i| i.discount_end)
                        .map(|t| aurelia::core::time::unix_to_ymd(t as i64)),
                    "release_date": store.get(id).and_then(|i| i.release_date.clone()),
                    "reviews": store.get(id).and_then(|i| i.review_summary.clone()),
                    "image_url": dlc_image(store.get(id), *id),
                    "image_fallback_url": dlc_fallback_image(store.get(id), *id),
                    "store_url": steam_urls::store_url(*id),
                    "retired": store_ok.then(|| retired(id)),
                    "type": store
                        .get(id)
                        .map(|i| i.app_type.clone())
                        .filter(|t| !t.is_empty()),
                })
            }).collect::<Vec<_>>(),
        });
        print_json(&value);
        return Ok(());
    }

    if dlc.is_empty() {
        cli_println!("No DLC for app {app_id}.");
        return Ok(());
    }
    let mut table = Table::new()
        .right("AppId")
        .left("Owned")
        .left("Status")
        .left("Price")
        .left("Name");
    for (id, name) in &dlc {
        let mut name = name
            .clone()
            .unwrap_or_else(|| "(name unavailable)".to_string());
        if retired(id) {
            name.push_str(" (retired)");
        }
        let price = store
            .get(id)
            .map(|i| {
                let p = i.price.clone().unwrap_or_else(|| "-".to_string());
                if i.discount_pct > 0 {
                    format!("{p} (-{}%)", i.discount_pct)
                } else {
                    p
                }
            })
            .unwrap_or_else(|| "-".to_string());
        let s = state_by_id.get(id);
        let owned = match s.map(|s| s.owned) {
            Some(true) => "yes",
            Some(false) => "no",
            None => "?",
        };
        // Installed/disabled describe the local content state of an owned DLC.
        let status = match s {
            Some(s) if !s.installed => "not-installed",
            Some(s) if s.disabled => "disabled",
            Some(_) => "enabled",
            None => "?",
        };
        table.row([
            id.to_string(),
            owned.to_string(),
            status.to_string(),
            price,
            name,
        ]);
    }
    table.print();
    Ok(())
}

pub(crate) async fn cmd_drm(app_id: u32, json: bool) -> Result<()> {
    use aurelia::steam_client::EncryptedTicketOutcome;

    let client = authed_client().await?;
    let country = resolve_steam_country(None).await?;
    let name = client
        .fetch_store_apps(&[app_id], "english", &country)
        .await
        .ok()
        .and_then(|apps| apps.into_iter().find(|a| a.app_id == app_id))
        .map(|a| a.name)
        .filter(|n| !n.is_empty());

    let ownership = client.get_app_ticket(app_id).await;
    let encrypted = client.request_encrypted_app_ticket(app_id).await;

    if json {
        let (enc_status, enc_bytes, enc_eresult) = match &encrypted {
            Ok(EncryptedTicketOutcome::Issued(t)) => ("issued", Some(t.len()), None),
            Ok(EncryptedTicketOutcome::Refused(r)) => ("refused", None, Some(*r)),
            Err(_) => ("error", None, None),
        };
        print_json(&serde_json::json!({
            "app_id": app_id,
            "name": name,
            "owned": ownership.is_ok(),
            "ownership_ticket_bytes": ownership.as_ref().ok().map(|t| t.len()),
            "ownership_error": ownership.as_ref().err().map(|e| format!("{e:#}")),
            "encrypted_ticket": {
                "status": enc_status,
                "bytes": enc_bytes,
                "eresult": enc_eresult,
                "error": encrypted.as_ref().err().map(|e| format!("{e:#}")),
            },
        }));
        return Ok(());
    }

    let title = name.unwrap_or_else(|| format!("app {app_id}"));
    cli_println!("DRM verification for {title} ({app_id})");
    match &ownership {
        Ok(t) => cli_println!(
            "  ownership ticket:     issued ({} bytes) — account holds a license",
            t.len()
        ),
        Err(e) => cli_println!("  ownership ticket:     not issued — {e:#}"),
    }
    match &encrypted {
        Ok(EncryptedTicketOutcome::Issued(t)) => {
            cli_println!("  encrypted app ticket: issued ({} bytes)", t.len());
        }
        Ok(EncryptedTicketOutcome::Refused(2)) => cli_println!(
            "  encrypted app ticket: refused (eresult 2) — the app likely has no encrypted-ticket key configured"
        ),
        Ok(EncryptedTicketOutcome::Refused(25)) => cli_println!(
            "  encrypted app ticket: refused (eresult 25) — rate limited, retry in a minute"
        ),
        Ok(EncryptedTicketOutcome::Refused(r)) => {
            cli_println!("  encrypted app ticket: refused (eresult {r})");
        }
        Err(e) => cli_println!("  encrypted app ticket: error — {e:#}"),
    }
    Ok(())
}

pub(crate) async fn cmd_achievements(app_id: u32, lang: Option<String>, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let lang = resolve_steam_language(lang).await;
    let achievements = client
        .fetch_achievements(app_id, &lang)
        .await
        .with_context(|| format!("failed to fetch achievements for app {app_id}"))?;
    let unlocked = achievements.iter().filter(|a| a.unlocked).count();

    if json {
        let arr: Vec<_> = achievements
            .iter()
            .map(|a| {
                serde_json::json!({
                    "achievement_id": a.api_name,
                    "achievement_key": a.api_name,
                    "name": a.name,
                    "description": a.description,
                    "visible": !a.hidden,
                    "image_url_unlocked": a.icon_unlocked,
                    "image_url_locked": a.icon_locked,
                    "rarity": a.global_percent,
                    "unlocked": a.unlocked,
                    "unlock_time": a.unlock_time,
                    "date_unlocked": a.unlock_time.map(|t| format_unix_timestamp(u64::from(t))),
                })
            })
            .collect();
        print_json(&serde_json::json!({
            "app_id": app_id,
            "unlocked": unlocked,
            "total": achievements.len(),
            "achievements": arr,
        }));
        return Ok(());
    }

    if achievements.is_empty() {
        cli_println!("No achievements for app {app_id}.");
        return Ok(());
    }
    let mut table = Table::new()
        .left("Done")
        .right("Rarity")
        .left("Unlocked")
        .left("Name");
    for a in &achievements {
        let mark = if a.unlocked { "✓" } else { " " };
        let when = a
            .unlock_time
            .map(|t| format_unix_timestamp(u64::from(t)))
            .unwrap_or_else(|| "-".to_string());
        let name = if a.hidden && !a.unlocked {
            format!("{} (hidden)", a.name)
        } else {
            a.name.clone()
        };
        table.row([
            mark.to_string(),
            format!("{:.1}%", a.global_percent),
            when,
            name,
        ]);
    }
    table.print();
    cli_println!("\n{unlocked}/{} unlocked.", achievements.len());
    Ok(())
}

pub(crate) async fn cmd_depots(app_id: u32, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let depots = client
        .get_depot_list(app_id)
        .await
        .with_context(|| format!("failed to load depots for app {app_id}"))?;

    if json {
        let arr: Vec<_> = depots
            .iter()
            .map(|d| {
                serde_json::json!({
                    "id": d.id,
                    "name": d.name,
                    "size": d.size,
                    "file_count": d.file_count,
                    "config": d.config,
                    "is_owned": d.is_owned,
                })
            })
            .collect();
        print_json(&serde_json::json!({ "app_id": app_id, "depots": arr }));
        return Ok(());
    }

    if depots.is_empty() {
        cli_println!("No depots reported.");
        return Ok(());
    }
    let mut table = Table::new().right("Depot").right("Bytes").left("Name");
    for d in &depots {
        table.row([d.id.to_string(), d.size.to_string(), d.name.clone()]);
    }
    table.print();
    Ok(())
}

/// `launch-options --json` payload.
pub(crate) fn launch_options_json(
    app_id: u32,
    options: &[aurelia::steam_client::LaunchOptionInfo],
    installed: impl Fn(&aurelia::steam_client::LaunchOptionInfo) -> bool,
) -> serde_json::Value {
    let arr: Vec<_> = options
        .iter()
        .map(|o| {
            serde_json::json!({
                "id": o.id,
                "description": o.description,
                "executable": o.executable,
                "arguments": o.arguments,
                "working_dir": o.working_dir,
                "oslist": o.oslist,
                "osarch": o.osarch,
                "type": o.launch_type,
                "installed": installed(o),
            })
        })
        .collect();
    serde_json::json!({ "app_id": app_id, "launch_options": arr })
}

pub(crate) async fn cmd_launch_options(app_id: u32, json: bool) -> Result<()> {
    let mut client = authed_client().await?;
    let mut options = client
        .fetch_launch_options(app_id)
        .await
        .with_context(|| format!("failed to load launch options for app {app_id}"))?;

    // Unowned apps still list options.
    let game = find_game(&mut client, app_id).await.ok();
    let config = aurelia::core::config::load_launcher_config().await?;
    if let Some(game) = game
        .as_ref()
        .filter(|_| config.hide_uninstalled_launch_options)
    {
        aurelia::steam_client::hide_uninstalled_launch_options(&mut options, game);
    }

    if json {
        print_json(&launch_options_json(app_id, &options, |o| {
            game.as_ref().is_some_and(|g| {
                aurelia::steam_client::launch_executable_installed(g, &o.executable)
            })
        }));
        return Ok(());
    }

    if options.is_empty() {
        cli_println!("No launch options for app {app_id}.");
        return Ok(());
    }
    let mut table = Table::new()
        .right("Id")
        .left("Os")
        .left("Name")
        .left("Command");
    for o in &options {
        let os = if o.oslist.is_empty() {
            "any"
        } else {
            &o.oslist
        };
        let desc = if o.description.is_empty() {
            &o.executable
        } else {
            &o.description
        };
        let cmd = format!("{} {}", o.executable, o.arguments);
        table.row([
            o.id.to_string(),
            os.to_string(),
            desc.to_string(),
            cmd.trim().to_string(),
        ]);
    }
    table.print();
    Ok(())
}

pub(crate) async fn cmd_image(
    app_id: u32,
    output: Option<PathBuf>,
    force: bool,
    json: bool,
) -> Result<()> {
    let cache_dir = aurelia::core::config::opensteam_image_cache_dir()?;
    tokio::fs::create_dir_all(&cache_dir)
        .await
        .with_context(|| format!("failed creating {}", cache_dir.display()))?;
    let cache_path = cache_dir.join(format!("{app_id}_library.jpg"));

    if force || tokio::fs::metadata(&cache_path).await.is_err() {
        // Steam CDN artwork variants, tried in order of preference.
        let candidates = [
            format!(
                "https://cdn.akamai.steamstatic.com/steam/apps/{app_id}/library_600x900_2x.jpg"
            ),
            format!("https://cdn.akamai.steamstatic.com/steam/apps/{app_id}/header.jpg"),
            format!("https://steamcdn-a.akamaihd.net/steam/apps/{app_id}/library_capsule_2x.jpg"),
        ];

        let mut downloaded = false;
        for url in candidates {
            match reqwest::get(&url).await {
                Ok(resp) if resp.status().is_success() => {
                    let bytes = resp.bytes().await.context("failed reading image bytes")?;
                    tokio::fs::write(&cache_path, &bytes)
                        .await
                        .with_context(|| format!("failed writing {}", cache_path.display()))?;
                    downloaded = true;
                    break;
                }
                _ => continue,
            }
        }

        if !downloaded {
            bail!("no artwork found on the Steam CDN for app {app_id}");
        }
    }

    let final_path = match output {
        Some(out) => {
            tokio::fs::copy(&cache_path, &out)
                .await
                .with_context(|| format!("failed writing {}", out.display()))?;
            out
        }
        None => cache_path,
    };
    if json {
        print_json(&serde_json::json!({
            "app_id": app_id,
            "path": final_path.display().to_string(),
        }));
    } else {
        cli_println!("{}", final_path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
