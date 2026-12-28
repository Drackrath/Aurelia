//! Drop stages no update still needs.
use std::time::{Duration, Instant};

use crate::host::shared_authed_client;
use crate::library::install::sweep_stages;

/// Time between sweeps.
const SWEEP_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// Time between Steam run checks.
const STEAM_POLL: Duration = Duration::from_secs(60);

/// Sweep now, then on each Steam exit, when it flushes game records, and periodically.
pub async fn sweep_loop() {
    let mut was_running = steam_running().await;
    sweep_stages(shared_authed_client()).await;
    let mut swept = Instant::now();
    loop {
        tokio::time::sleep(STEAM_POLL).await;
        let running = steam_running().await;
        let exited = was_running && !running;
        was_running = running;
        if exited || swept.elapsed() >= SWEEP_EVERY {
            sweep_stages(shared_authed_client()).await;
            swept = Instant::now();
        }
    }
}

/// Failed checks count as running.
async fn steam_running() -> bool {
    tokio::task::spawn_blocking(crate::steam_client::SteamClient::steam_is_running)
        .await
        .unwrap_or(true)
}
