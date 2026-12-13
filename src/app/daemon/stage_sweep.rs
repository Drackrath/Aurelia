//! Drop stages no update still needs.
use std::sync::Arc;
use std::time::Duration;

use crate::app::commands::{InstallGuard, authed_client};

/// Time between sweeps.
const SWEEP_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// Sweep now, then periodically.
pub(super) async fn sweep_loop() {
    loop {
        sweep().await;
        tokio::time::sleep(SWEEP_EVERY).await;
    }
}

/// One pass over every library's stages.
async fn sweep() {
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
