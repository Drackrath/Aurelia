//! The account's library: owned, installed, shared.

use crate::core::config::{load_library_cache, load_library_cache_for};
use crate::core::error::{ErrorKind, TypedError};
use crate::core::models::{LibraryGame, OwnedGame};
use crate::library::{build_game_library, scan_installed_app, scan_installed_app_info};
use crate::session::account_steam_id;
use crate::steam_client::{SharedApp, SteamClient};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;

/// Build the merged owned + installed library.
pub async fn load_library(client: &mut SteamClient) -> Vec<LibraryGame> {
    load_library_for(client, None).await
}

/// [`load_library`]; with `app`, the install scan only needs that app.
async fn load_library_for(client: &mut SteamClient, app: Option<u32>) -> Vec<LibraryGame> {
    let cached = load_library_cache().await.unwrap_or_default();
    let owned = if client.is_authenticated() {
        tracing::info!("Fetching owned games from Steam ...");
        match client.fetch_owned_games().await {
            Ok(games) => {
                tracing::info!("Fetched {} owned games", games.len());
                games
            }
            Err(e) => {
                tracing::warn!("Could not fetch owned games ({e:#}); using cached library");
                // Foreign or unknown cache owns nothing.
                load_library_cache_for(account_steam_id(client).await).await
            }
        }
    } else if !cached.is_empty() {
        cached
    } else {
        // Not logged in to Aurelia (and nothing cached). The Steam client is
        // almost always already signed in on Linux and keeps the whole library
        // on disk, so fall back to reading its caches. This makes `list` show
        // the full library instead of only locally-installed games.
        crate::library::local_library::discover_local_owned_games().await
    };
    let installed = match app {
        Some(app_id) => scan_installed_app(app_id).await,
        None => scan_installed_app_info().await,
    }
    .unwrap_or_default();
    build_game_library(owned, installed, client.steam_id()).games
}

/// Owned apps and app types from the licence list.
pub async fn load_licensed_library(
    client: &mut SteamClient,
) -> Result<(Vec<LibraryGame>, HashMap<u32, String>)> {
    if !client.is_authenticated() || client.is_offline() {
        bail!("the licence list needs an authenticated, online session");
    }
    tracing::info!("Reading the licence list from Steam ...");
    let apps = client.fetch_licensed_apps().await?;
    tracing::info!("Licence list grants {} apps", apps.len());
    let types: HashMap<u32, String> = apps
        .iter()
        .filter_map(|a| a.app_type.clone().map(|t| (a.app_id, t)))
        .collect();
    let (own, borrowed): (Vec<_>, Vec<_>) =
        apps.into_iter().partition(|a| a.lender_steamid.is_none());
    let owned = own
        .into_iter()
        .map(|a| OwnedGame {
            app_id: a.app_id,
            name: a.name.unwrap_or_else(|| format!("App {}", a.app_id)),
            playtime_forever_minutes: 0,
            last_played: None,
            local_manifest_ids: HashMap::new(),
            update_available: false,
        })
        .collect();
    let installed = scan_installed_app_info().await.unwrap_or_default();
    let mut games = build_game_library(owned, installed, client.steam_id()).games;
    merge_family_shared(
        &mut games,
        borrowed
            .into_iter()
            .map(|a| SharedApp {
                app_id: a.app_id,
                name: a.name.unwrap_or_else(|| format!("App {}", a.app_id)),
                owner_steamid: a.lender_steamid,
                last_played: None,
            })
            .collect(),
    );
    Ok((games, types))
}

/// Merge Family-Shared apps into the library. Apps already present (e.g. installed,
/// or surfaced via another path) are flagged as family-shared if not owned; apps not
/// yet present are added as non-installed family-shared entries.
pub fn merge_family_shared(games: &mut Vec<LibraryGame>, shared: Vec<SharedApp>) {
    for app in shared {
        if crate::library::is_ignored_steam_app(app.app_id, &app.name) {
            continue;
        }
        if let Some(existing) = games.iter_mut().find(|g| g.app_id == app.app_id) {
            if !existing.is_owned {
                existing.is_family_shared = true;
            }
            existing.last_played = existing.last_played.or(app.last_played);
            // An installed copy takes its name from the local appmanifest
            if existing.name.starts_with("App ") && !app.name.starts_with("App ") {
                existing.name = app.name;
            }
            continue;
        }
        games.push(LibraryGame {
            app_id: app.app_id,
            name: app.name,
            playtime_forever_minutes: None,
            last_played: app.last_played,
            is_installed: false,
            install_path: None,
            local_manifest_ids: Default::default(),
            update_available: false,
            steam_config_mismatch: false,
            update_queued: false,
            active_branch: "public".to_string(),
            is_owned: false,
            is_family_shared: true,
            online_required: None,
            platform: None,
            from_windows_steam: false,
            size_on_disk: None,
        });
    }
}

pub async fn find_game(client: &mut SteamClient, app_id: u32) -> Result<LibraryGame> {
    load_library_for(client, Some(app_id))
        .await
        .into_iter()
        .find(|g| g.app_id == app_id)
        .ok_or_else(|| {
            TypedError::new(
                ErrorKind::NotFound,
                format!("app {app_id} is not in your library"),
            )
            .into()
        })
}

/// How the account may play a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Licence {
    Owned,
    FamilyShared,
    /// Ticket issued; family status unknown.
    Licensed,
}

/// Steam's word on a licence, gaki's order.
pub async fn decide_licence<F, T>(
    owned: bool,
    offline: bool,
    app_id: u32,
    family: F,
    ticket: T,
) -> Option<Licence>
where
    F: std::future::Future<Output = Result<Vec<u32>>>,
    T: std::future::Future<Output = Result<()>>,
{
    if owned {
        return Some(Licence::Owned);
    }
    if offline {
        return None;
    }
    let family_known = match family.await {
        Ok(apps) if apps.contains(&app_id) => return Some(Licence::FamilyShared),
        Ok(_) => true,
        Err(e) => {
            tracing::warn!("family sharing lookup failed: {e:#}");
            false
        }
    };
    // Covers never-played free-to-play titles.
    match ticket.await {
        Ok(()) if family_known => Some(Licence::Owned),
        Ok(()) => Some(Licence::Licensed),
        Err(e) => {
            tracing::info!(appid = app_id, "no ownership ticket: {e:#}");
            None
        }
    }
}

/// Refuse games this account can't play.
pub async fn require_licence(client: &SteamClient, game: &mut LibraryGame) -> Result<()> {
    let app_id = game.app_id;
    let family = async {
        Ok(client
            .fetch_family_shared_apps()
            .await?
            .into_iter()
            .map(|a| a.app_id)
            .collect())
    };
    let ticket = async {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            client.get_app_ticket(app_id),
        )
        .await
        .context("ownership ticket request timed out")??;
        Ok(())
    };
    match decide_licence(game.is_owned, client.is_offline(), app_id, family, ticket).await {
        Some(Licence::Owned) => {
            game.is_owned = true;
            game.is_family_shared = false;
            Ok(())
        }
        Some(Licence::FamilyShared) => {
            game.is_family_shared = true;
            Ok(())
        }
        // Keep the LastOwner-based flag.
        Some(Licence::Licensed) => Ok(()),
        None => Err(TypedError::new(
            ErrorKind::AccessDenied,
            format!(
                "this Steam account has no licence for {} (app {app_id}), \
                 neither owned nor shared through Steam Family",
                game.name
            ),
        )
        .into()),
    }
}

/// Why the installed game wants Steam.
pub async fn steam_wanted(game: &LibraryGame) -> Option<&'static str> {
    let dir = std::path::PathBuf::from(game.install_path.clone()?);
    tokio::task::spawn_blocking(move || crate::steam_client::steam_wanted_reason(&dir))
        .await
        .ok()
        .flatten()
}

/// Steam by default: wanted and installed.
pub async fn steam_by_default(game: &LibraryGame) -> Option<&'static str> {
    let reason = steam_wanted(game).await?;
    crate::core::steam_host::host_steam_client_path().map(|_| reason)
}

#[cfg(test)]
mod tests;

/// What a want-Steam reason means.
pub fn steam_wanted_text(reason: &str) -> &'static str {
    match reason {
        "steamstub" => "SteamStub DRM",
        _ => "the Steamworks API",
    }
}
