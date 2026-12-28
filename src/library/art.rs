//! Library artwork and app types, cached.

use crate::core::config::{
    ART_CACHE_TTL_SECS, ART_CACHE_VERSION, CachedArt, load_art_cache, save_art_cache,
};
use crate::core::locale::resolve_steam_country;
use crate::core::models::LibraryGame;
use crate::steam_client::SteamClient;
use crate::web::steam_urls;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::PathBuf;

/// Apps whose art needs fetching.
pub fn art_to_fetch(ids: &[u32], cache: &HashMap<u32, CachedArt>, now: u64) -> Vec<u32> {
    ids.iter()
        .copied()
        .filter(|id| {
            cache
                .get(id)
                .is_none_or(|c| c.is_stale(now, ART_CACHE_TTL_SECS))
        })
        .collect()
}

/// Hashed art URLs, else flat.
pub fn library_art(app_id: u32, cached: Option<&CachedArt>) -> serde_json::Value {
    let store = cached.and_then(|c| c.assets.as_ref());
    let pick = |url: Option<&String>, flat: String| url.cloned().unwrap_or(flat);
    serde_json::json!({
        "header": pick(store.and_then(|a| a.header.as_ref()), steam_urls::header_url(app_id)),
        "capsule": pick(store.and_then(|a| a.capsule.as_ref()), steam_urls::capsule_url(app_id)),
        "hero": pick(store.and_then(|a| a.hero.as_ref()), steam_urls::hero_url(app_id)),
        // StoreBrowse has no logo field.
        "logo": steam_urls::logo_url(app_id),
    })
}

/// Removed/Delisted, store type, else `music/`.
pub fn library_app_type(game: &LibraryGame, cached: Option<&CachedArt>) -> Option<String> {
    if let Some(label) = cached.and_then(|c| c.availability_label()) {
        return Some(label.to_string());
    }
    cached.and_then(|c| c.app_type.clone()).or_else(|| {
        game.install_path
            .as_deref()
            .map(std::path::Path::new)
            .is_some_and(crate::library::is_music_install)
            .then(|| "Soundtrack".to_string())
    })
}

/// Cached art, fetching missing apps once.
pub async fn resolve_library_art(
    client: &SteamClient,
    games: &[LibraryGame],
) -> HashMap<u32, CachedArt> {
    let mut cache = load_art_cache().await;
    let now = crate::core::time::now_unix();
    let ids: Vec<u32> = games.iter().map(|g| g.app_id).collect();
    let missing = art_to_fetch(&ids, &cache, now);
    if missing.is_empty() || !client.is_authenticated() || client.is_offline() {
        return cache;
    }
    let country = resolve_steam_country(None)
        .await
        .unwrap_or_else(|_| "US".to_string());
    match client.fetch_store_art(&missing, &country).await {
        Ok(mut found) => {
            for id in missing {
                let art = found.remove(&id);
                cache.insert(
                    id,
                    CachedArt {
                        fetched_at: now,
                        assets: art.as_ref().and_then(|a| a.assets.clone()),
                        app_type: art.as_ref().and_then(|a| a.app_type.clone()),
                        status: art.map(|a| a.status),
                        version: ART_CACHE_VERSION,
                    },
                );
            }
            if let Err(e) = save_art_cache(&cache).await {
                tracing::warn!("could not write the art cache: {e:#}");
            }
        }
        Err(e) => tracing::warn!("could not fetch library art: {e:#}"),
    }
    cache
}

/// Library image file of an app, downloaded once.
///
/// `force` downloads it again.
pub async fn library_image(app_id: u32, force: bool) -> Result<PathBuf> {
    let cache_dir = crate::core::config::opensteam_image_cache_dir()?;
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
    Ok(cache_path)
}

#[cfg(test)]
mod tests;
