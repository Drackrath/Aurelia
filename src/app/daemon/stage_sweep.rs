//! Drop stages no update still needs.
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app::commands::authed_client;
use aurelia::library::install::InstallGuard;

/// Time between sweeps.
const SWEEP_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// Time between Steam run checks.
const STEAM_POLL: Duration = Duration::from_secs(60);

/// Sweep now, then on each Steam exit, when it flushes game records, and periodically.
pub(super) async fn sweep_loop() {
    let mut was_running = steam_running().await;
    sweep().await;
    let mut swept = Instant::now();
    loop {
        tokio::time::sleep(STEAM_POLL).await;
        let running = steam_running().await;
        let exited = was_running && !running;
        was_running = running;
        if exited || swept.elapsed() >= SWEEP_EVERY {
            sweep().await;
            swept = Instant::now();
        }
    }
}

/// Failed checks count as running.
async fn steam_running() -> bool {
    tokio::task::spawn_blocking(aurelia::steam_client::SteamClient::steam_is_running)
        .await
        .unwrap_or(true)
}

/// Drop backlog entries Steam finished itself, in any library.
pub(super) async fn forget_steam_finished() {
    use aurelia::library::backlog;
    let Ok(entries) = backlog::load() else {
        return;
    };
    let roots = aurelia::library::all_library_roots().await;
    for entry in entries {
        let records = aurelia::steam_client::steam_records(
            &backlog::manifest_path(&entry),
            entry.app_id,
            &roots,
        );
        let finished = records.iter().any(|record| {
            let raw = std::fs::read_to_string(record).unwrap_or_default();
            backlog::steam_finished(&entry, &aurelia::core::acf::parse_app_manifest(&raw))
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
async fn sweep() {
    forget_steam_finished().await;
    let roots = aurelia::library::all_library_roots().await;
    let stages = tokio::task::spawn_blocking(move || aurelia::steam_client::find_stages(&roots))
        .await
        .unwrap_or_default();
    if stages.is_empty() {
        return;
    }
    // Unknown pins or backlog: keep all.
    let Ok(cfg) = aurelia::core::config::load_launcher_config().await else {
        return;
    };
    let Ok(backlog) = aurelia::library::backlog::load() else {
        return;
    };
    // Offline still drops installed builds.
    let client = authed_client().await.ok();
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
        aurelia::steam_client::drop_stage_if_unneeded(client.as_ref(), &stage).await;
    }
}
