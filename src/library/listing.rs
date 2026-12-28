//! The library as `list` shows it.

use crate::core::config::CachedArt;
use crate::core::models::LibraryGame;
use crate::library::account::{load_library, load_licensed_library, merge_family_shared};
use crate::library::art::{library_app_type, resolve_library_art};
use crate::library::collections::CollectionsStore;
use crate::library::platform::detect_installed_platform;
use crate::steam_client::SteamClient;
use anyhow::{Context, Result, bail};

/// What [`list_games`] should return; the default is everything.
#[derive(Debug, Clone, Default)]
pub struct ListRequest {
    pub installed: bool,
    /// Part of the name, any case.
    pub search: Option<String>,
    /// Static collection, by name or id.
    pub collection: Option<String>,
    /// Fill `online_required`; one request per game.
    pub online_required: bool,
    /// Fill `update_available`.
    pub check_updates: bool,
    /// Read the licence list instead.
    pub licensed: bool,
    /// Type rules, see [`TypeFilter::parse`].
    pub filter: Option<String>,
}

/// One game of the list.
#[derive(Debug, Clone)]
pub struct ListedGame {
    pub game: LibraryGame,
    /// "Game", "DLC", "Delisted" and so on.
    pub app_type: Option<String>,
    /// App type in the licence list.
    pub licence_type: Option<String>,
    /// Names of its static collections.
    pub collections: Vec<String>,
    pub art: Option<CachedArt>,
}

/// Parsed `--filter` type rules.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TypeFilter {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

impl TypeFilter {
    /// Parse `"A;-B"`; `None` if empty.
    pub fn parse(spec: &str) -> Option<Self> {
        let mut filter = Self::default();
        for token in spec.split(';').map(str::trim).filter(|t| !t.is_empty()) {
            match token.strip_prefix('-') {
                Some(name) if !name.trim().is_empty() => {
                    filter.exclude.push(name.trim().to_ascii_lowercase());
                }
                Some(_) => {}
                None => filter.include.push(token.to_ascii_lowercase()),
            }
        }
        (filter.include.len() + filter.exclude.len() > 0).then_some(filter)
    }

    /// Whether a row with these labels stays.
    pub fn keeps(&self, labels: &[&str]) -> bool {
        let hit = |names: &[String]| {
            labels
                .iter()
                .any(|l| names.iter().any(|n| n.eq_ignore_ascii_case(l)))
        };
        (self.include.is_empty() || hit(&self.include)) && !hit(&self.exclude)
    }
}

/// The account's games, sorted by name.
///
/// Without a session, games come from Steam's local files.
pub async fn list_games(client: &mut SteamClient, request: ListRequest) -> Result<Vec<ListedGame>> {
    let type_filter = request.filter.as_deref().and_then(TypeFilter::parse);
    let (mut games, licence_types) = if request.licensed {
        load_licensed_library(client).await?
    } else {
        (
            load_library(client, None).await,
            std::collections::HashMap::new(),
        )
    };
    // Availability label, licence, then store.
    let app_type = |g: &crate::core::models::LibraryGame,
                    art: Option<&crate::core::config::CachedArt>| {
        art.and_then(|c| c.availability_label())
            .map(ToString::to_string)
            .or_else(|| licence_types.get(&g.app_id).cloned())
            .or_else(|| library_app_type(g, art))
    };

    // Load the local collections store (best-effort; ignore if none). Only static
    // collections contribute here — dynamic (filter-based) collections have no
    // explicit membership list, so their members can't be resolved offline.
    let collections_store = CollectionsStore::load().ok();

    // Include Family-Shared games that aren't installed (and which we don't own),
    // such as titles only available through a family member's library.
    if client.is_authenticated() {
        tracing::info!("Fetching Family Sharing library from Steam ...");
        match client.fetch_family_shared_apps().await {
            Ok(shared) => {
                tracing::info!("Fetched {} Family-Shared apps", shared.len());
                merge_family_shared(&mut games, shared);
            }
            Err(e) => tracing::warn!("could not fetch family shared apps: {e:#}"),
        }
    }

    if request.installed {
        games.retain(|g| g.is_installed);
    }
    if let Some(needle) = request.search.as_deref().map(str::to_ascii_lowercase) {
        games.retain(|g| g.name.to_ascii_lowercase().contains(&needle));
    }
    // Filter to a single collection's members when requested. Resolved against
    // the local store (static collections only); an unknown name/id is an error.
    if let Some(name) = request.collection.as_deref() {
        let store = collections_store
            .as_ref()
            .context("no collections found — run `aurelia collections pull` first")?;
        let col = store.resolve(name)?;
        if col.is_dynamic() {
            bail!(
                "'{}' is a dynamic (filter-based) collection; its membership is computed by \
                 Steam and can't be resolved offline",
                col.name
            );
        }
        let members: std::collections::HashSet<u32> = col.added.iter().copied().collect();
        let removed: std::collections::HashSet<u32> = col.removed.iter().copied().collect();
        games.retain(|g| members.contains(&g.app_id) && !removed.contains(&g.app_id));
    }
    games.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });

    // Precompute each game's static-collection membership names for display.
    let game_collections = |app_id: u32| -> Vec<String> {
        collections_store
            .as_ref()
            .map(|s| {
                s.collections
                    .iter()
                    .filter(|c| !c.deleted && !c.is_dynamic() && c.contains(app_id))
                    .map(|c| c.name.clone())
                    .collect()
            })
            .unwrap_or_default()
    };

    // Resolve the "online required" status only when requested: it needs a PICS
    // appinfo fetch per game, which is too costly to do on every `list`.
    if request.online_required {
        if client.is_authenticated() && !client.is_offline() {
            tracing::info!(
                "Resolving online-required status for {} game(s) ...",
                games.len()
            );
            for g in &mut games {
                match client.fetch_online_required(g.app_id).await {
                    Ok(required) => g.online_required = Some(required),
                    Err(e) => {
                        tracing::warn!(
                            "could not determine online-required for {}: {e:#}",
                            g.app_id
                        );
                    }
                }
            }
        } else {
            tracing::warn!(
                "online_required needs an authenticated, online session; ONLINE column will be unknown"
            );
        }
    }

    // Resolve `update_available` only when requested: it reads each installed
    // game's appmanifest and fetches its remote depot manifests, too costly for a
    // plain `list`. `check_for_updates` compares local vs remote manifests and is
    // ownership-agnostic, so Family-Shared games (which won't launch when stale)
    // are flagged just like owned ones.
    if request.check_updates {
        if client.is_authenticated() && !client.is_offline() {
            tracing::info!("Checking {} game(s) for updates ...", games.len());
            if let Err(e) = client.check_for_updates(&mut games).await {
                tracing::warn!("could not check for updates: {e:#}");
            }
        } else {
            tracing::warn!(
                "check_updates needs an authenticated, online session; update status will be unknown"
            );
        }
    }

    // Record each installed game's depot platform so a driver (e.g. Heroic) can
    // tell native-Linux games from Windows-via-Proton ones. Only installed games
    // have files to inspect; the scan early-exits on the first `.exe`.
    for g in &mut games {
        if g.is_installed
            && let Some(path) = g.install_path.as_deref()
        {
            g.platform = detect_installed_platform(path);
        }
    }

    // Art cache also carries app types.
    let art = resolve_library_art(client, &games).await;
    // Filter sees every label, not just shown.
    if let Some(f) = &type_filter {
        games.retain(|g| {
            let cached = art.get(&g.app_id);
            let labels = [
                cached
                    .and_then(|c| c.availability_label())
                    .map(str::to_string),
                licence_types.get(&g.app_id).cloned(),
                library_app_type(g, cached),
            ];
            let labels: Vec<&str> = labels.iter().flatten().map(String::as_str).collect();
            f.keeps(&labels)
        });
    }
    Ok(games
        .into_iter()
        .map(|game| {
            let art = art.get(&game.app_id).cloned();
            ListedGame {
                app_type: app_type(&game, art.as_ref()),
                licence_type: licence_types.get(&game.app_id).cloned(),
                collections: game_collections(game.app_id),
                art,
                game,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests;
