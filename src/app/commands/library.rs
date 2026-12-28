//! `library` command handlers.

use crate::app::output::table::Table;

use crate::app::commands::common::*;
use aurelia::library::art::{library_app_type, library_art, resolve_library_art};
use aurelia::library::platform::detect_installed_platform;
use aurelia::web::steam_urls;

use anyhow::{Context, Result, bail};

/// `aurelia list` options.
pub(crate) struct ListArgs {
    pub installed: bool,
    pub search: Option<String>,
    pub collection: Option<String>,
    pub online: bool,
    pub check_updates: bool,
    pub license: bool,
    pub filter: Option<String>,
}

/// Parsed `--filter` type rules.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct TypeFilter {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

impl TypeFilter {
    /// Parse `"A;-B"`; `None` if empty.
    pub(crate) fn parse(spec: &str) -> Option<Self> {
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
    pub(crate) fn keeps(&self, labels: &[&str]) -> bool {
        let hit = |names: &[String]| {
            labels
                .iter()
                .any(|l| names.iter().any(|n| n.eq_ignore_ascii_case(l)))
        };
        (self.include.is_empty() || hit(&self.include)) && !hit(&self.exclude)
    }
}

pub(crate) async fn cmd_list(args: ListArgs, json: bool) -> Result<()> {
    let ListArgs {
        installed,
        search,
        collection,
        online,
        check_updates,
        license,
        filter,
    } = args;
    let type_filter = filter.as_deref().and_then(TypeFilter::parse);
    let show_pics_type = license;
    let mut client = restored_client().await?;
    let (mut games, licence_types) = if license {
        load_licensed_library(&mut client).await?
    } else {
        (
            load_library(&mut client).await,
            std::collections::HashMap::new(),
        )
    };
    // Availability label, licence, then store.
    let app_type = |g: &aurelia::core::models::LibraryGame,
                    art: Option<&aurelia::core::config::CachedArt>| {
        art.and_then(|c| c.availability_label())
            .map(ToString::to_string)
            .or_else(|| licence_types.get(&g.app_id).cloned())
            .or_else(|| library_app_type(g, art))
    };

    // Load the local collections store (best-effort; ignore if none). Only static
    // collections contribute here — dynamic (filter-based) collections have no
    // explicit membership list, so their members can't be resolved offline.
    let collections_store = aurelia::library::collections::CollectionsStore::load().ok();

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

    if installed {
        games.retain(|g| g.is_installed);
    }
    if let Some(needle) = search.as_deref().map(str::to_ascii_lowercase) {
        games.retain(|g| g.name.to_ascii_lowercase().contains(&needle));
    }
    // Filter to a single collection's members when requested. Resolved against
    // the local store (static collections only); an unknown name/id is an error.
    if let Some(name) = collection.as_deref() {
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
    if online {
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
                "--online needs an authenticated, online session; ONLINE column will be unknown"
            );
        }
    }

    // Resolve `update_available` only when requested: it reads each installed
    // game's appmanifest and fetches its remote depot manifests, too costly for a
    // plain `list`. `check_for_updates` compares local vs remote manifests and is
    // ownership-agnostic, so Family-Shared games (which won't launch when stale)
    // are flagged just like owned ones.
    if check_updates {
        if client.is_authenticated() && !client.is_offline() {
            tracing::info!("Checking {} game(s) for updates ...", games.len());
            if let Err(e) = client.check_for_updates(&mut games).await {
                tracing::warn!("could not check for updates: {e:#}");
            }
        } else {
            tracing::warn!(
                "--check-updates needs an authenticated, online session; update status will be unknown"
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
    let art = resolve_library_art(&client, &games).await;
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
    if json {
        let enriched: Vec<serde_json::Value> = games
            .iter()
            .map(|g| {
                let mut v = serde_json::to_value(g).unwrap_or_default();
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("assets".into(), library_art(g.app_id, art.get(&g.app_id)));
                    obj.insert(
                        "type".into(),
                        serde_json::json!(app_type(g, art.get(&g.app_id))),
                    );
                    if license {
                        obj.insert(
                            "pics_type".into(),
                            serde_json::json!(licence_types.get(&g.app_id)),
                        );
                    }
                    obj.insert(
                        "store_url".into(),
                        serde_json::json!(steam_urls::store_url(g.app_id)),
                    );
                    obj.insert(
                        "collections".into(),
                        serde_json::json!(game_collections(g.app_id)),
                    );
                }
                v
            })
            .collect();
        print_json(&enriched);
        return Ok(());
    }

    if games.is_empty() {
        cli_println!("No games match.");
        return Ok(());
    }

    let mut table = Table::new()
        .right("AppId")
        .left("Status")
        .left("License")
        .left("Type");
    if show_pics_type {
        table = table.left("PICSType");
    }
    if online {
        table = table.left("Online");
    }
    let mut table = table.left("Collections").left("Name");
    for g in &games {
        let status = if g.is_installed {
            if g.update_available {
                "update"
            } else if g.steam_config_mismatch {
                "mismatch"
            } else {
                "installed"
            }
        } else {
            "-"
        };
        let license = if g.is_owned {
            "owned"
        } else if g.is_family_shared {
            "family-shared"
        } else {
            "unlicensed"
        };
        let mut branch = branch_suffix(g);
        // Flag games whose only local copy lives in the Steam-Wine client's own
        // library (installed via the in-Wine Steam, e.g. Family-Shared titles) — they
        // launch through the in-Wine Steam rather than Aurelia's Proton pipeline.
        if g.from_windows_steam {
            branch.push_str(" [wine]");
        }
        let kind = app_type(g, art.get(&g.app_id)).unwrap_or_else(|| "-".to_string());
        let cols = game_collections(g.app_id);
        let cols = if cols.is_empty() {
            "-".to_string()
        } else {
            cols.join(", ")
        };
        let mut row = vec![
            g.app_id.to_string(),
            status.to_string(),
            license.to_string(),
            kind,
        ];
        if show_pics_type {
            row.push(
                licence_types
                    .get(&g.app_id)
                    .cloned()
                    .unwrap_or_else(|| "-".to_string()),
            );
        }
        if online {
            let online_col = match g.online_required {
                Some(true) => "yes",
                Some(false) => "no",
                None => "?",
            };
            row.push(online_col.to_string());
        }
        row.push(cols);
        row.push(format!("{}{}", g.name, branch));
        table.row(row);
    }
    table.print();

    let shared = games.iter().filter(|g| g.is_family_shared).count();
    if shared > 0 {
        cli_println!(
            "\n{} game(s), {} via Family Sharing (not licensed to this account).",
            games.len(),
            shared
        );
    } else {
        cli_println!("\n{} game(s).", games.len());
    }
    Ok(())
}

pub(crate) async fn cmd_account(json: bool) -> Result<()> {
    let client = authed_client().await?;
    let mut data = client.get_account_data().await;
    // Resolve the public persona
    data.persona_name = client.own_persona_name().await;
    // Only the daemon has one.
    let daemon_logon_id =
        crate::app::daemon::in_daemon().then(aurelia::steam_client::connection::logon_id);

    if json {
        let value = serde_json::json!({
            "daemon_logon_id": daemon_logon_id,
            "steam_id": data.steam_id,
            "account_name": data.account_name,
            "persona_name": data.persona_name,
            "country": data.country,
            "email": data.email,
            "email_validated": data.email_validated,
            "authed_machines": data.authed_machines,
            "flags": data.flags,
            "vac_bans": data.vac_bans,
            "vac_banned_apps": data.vac_banned_apps,
        });
        print_json(&value);
        return Ok(());
    }

    if let Some(id) = daemon_logon_id {
        cli_println!("DaemonLogonID: {id}");
    }
    cli_println!("Account : {}", data.account_name);
    if let Some(persona) = &data.persona_name {
        cli_println!("Persona : {persona}");
    }
    cli_println!("SteamID : {}", data.steam_id);
    cli_println!("Country : {}", data.country);
    cli_println!(
        "Email   : {} ({})",
        data.email,
        if data.email_validated {
            "validated"
        } else {
            "unvalidated"
        }
    );
    cli_println!("Devices : {}", data.authed_machines);
    cli_println!("VAC bans: {}", data.vac_bans);
    Ok(())
}

/// List the Steam library folders available to install into, with the free
/// space on each, one per line (or a JSON `{ "libraries": [{path, free_bytes}] }`
/// object with `--json`).
pub(crate) async fn cmd_libraries(json: bool) -> Result<()> {
    let libraries: Vec<(String, Option<u64>)> = aurelia::library::install_library_roots()
        .await
        .into_iter()
        .map(|root| {
            let free = aurelia::core::fsutil::available_space(&root);
            (root.to_string_lossy().to_string(), free)
        })
        .collect();

    if json {
        let entries: Vec<serde_json::Value> = libraries
            .iter()
            .map(|(path, free)| serde_json::json!({ "path": path, "free_bytes": free }))
            .collect();
        print_json(&serde_json::json!({ "libraries": entries }));
    } else if libraries.is_empty() {
        cli_println!("No Steam library folders found.");
    } else {
        for (path, free) in &libraries {
            match free {
                Some(bytes) => cli_println!("{path}  ({} free)", human_bytes(*bytes)),
                None => cli_println!("{path}"),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
