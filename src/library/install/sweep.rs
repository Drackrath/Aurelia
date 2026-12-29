//! Drop stages no update still needs.

use super::InstallGuard;
use crate::steam_client::SteamClient;
use anyhow::Result;
use std::sync::Arc;

/// Drop backlog entries Steam finished itself, in any library.
pub async fn forget_steam_finished() {
    use crate::library::backlog;
    let Ok(entries) = backlog::load() else {
        return;
    };
    let roots = crate::library::all_library_roots().await;
    for entry in entries {
        let records = crate::steam_client::steam_records(
            &backlog::manifest_path(&entry),
            entry.app_id,
            &roots,
        );
        let finished = records.iter().any(|record| {
            let raw = std::fs::read_to_string(record).unwrap_or_default();
            backlog::steam_finished(&entry, &crate::core::acf::parse_app_manifest(&raw))
        });
        if !finished {
            continue;
        }
        // A running install owns its entry.
        let Ok(_guard) = InstallGuard::register(entry.app_id, Arc::default()) else {
            continue;
        };
        if backlog::remove(entry.app_id).is_err() {
            continue;
        }
        tracing::info!(
            "Steam installed {} itself; dropped it from the install backlog",
            entry.app_id
        );
        // Aurelia's partial copy, when Steam installed into another library.
        if let Some(dir) = backlog::deletable_dir(&entry)
            && dir.exists()
        {
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => tracing::info!("removed Aurelia's partial copy {}", dir.display()),
                Err(e) => tracing::warn!("could not remove {}: {e}", dir.display()),
            }
        }
    }
}

/// One pass over every library's stages.
///
/// `client` is only awaited if a stage exists. Without a session, only
/// stages of already installed builds are dropped.
pub async fn sweep_stages(client: impl Future<Output = Result<SteamClient>>) {
    forget_steam_finished().await;
    let roots = crate::library::all_library_roots().await;
    let stages = tokio::task::spawn_blocking(move || crate::steam_client::find_stages(&roots))
        .await
        .unwrap_or_default();
    if stages.is_empty() {
        return;
    }
    // Unknown pins or backlog: keep all.
    let Ok(cfg) = crate::core::config::load_launcher_config().await else {
        return;
    };
    let Ok(backlog) = crate::library::backlog::load() else {
        return;
    };
    // Offline still drops installed builds.
    let client = client.await.ok();
    for stage in stages {
        let app_id = stage.app_id;
        let pinned = cfg.game_configs.get(&app_id).is_some_and(|g| g.pinned);
        if pinned || backlog.iter().any(|e| e.app_id == app_id) {
            continue;
        }
        // Claimed: no install starts meanwhile.
        let Ok(_guard) = InstallGuard::register(app_id, Arc::default()) else {
            continue;
        };
        crate::steam_client::drop_stage_if_unneeded(client.as_ref(), &stage).await;
    }
}
