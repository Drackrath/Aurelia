//! Verify, update, switch language, find updates.

use super::*;

/// Check an install's files, repairing them.
pub async fn verify(client: &SteamClient, app_id: u32, on_event: OnEvent<'_>) -> Result<()> {
    let (mut guard, state) = InstallGuard::begin(app_id)?;
    let rx = client
        .verify_game(app_id, state)
        .await
        .with_context(|| format!("failed to verify app {app_id}"))?;
    let done = drive(rx, on_event).await;
    guard.finish();
    done.map(drop)
}

/// Fail if `app_id` is pinned.
pub async fn refuse_pinned(app_id: u32) -> Result<()> {
    let (pinned, _) = crate::core::config::game_pin_state(app_id).await;
    if pinned {
        bail!("app {app_id} is pinned — run `aurelia unpin {app_id}` first (or pass --force)");
    }
    Ok(())
}

/// Update to the branch's current build.
///
/// Ignores pins; [`refuse_pinned`] checks them.
pub async fn update(client: &SteamClient, app_id: u32, on_event: OnEvent<'_>) -> Result<()> {
    let (mut guard, state) = InstallGuard::begin(app_id)?;
    let rx = client
        .update_game(app_id, state)
        .await
        .with_context(|| format!("failed to update app {app_id}"))?;
    let done = drive(rx, on_event).await;
    guard.finish();
    done?;
    client.steam_restarted().map(drop)
}

/// Swap a game's language depots.
pub async fn set_language(
    client: &SteamClient,
    app_id: u32,
    language: &str,
    on_event: OnEvent<'_>,
) -> Result<()> {
    let (mut guard, state) = InstallGuard::begin(app_id)?;
    let rx = client
        .set_game_language(app_id, language, state)
        .await
        .with_context(|| format!("failed to switch app {app_id} to {language}"))?;
    let done = drive(rx, on_event).await;
    guard.finish();
    done?;
    client.steam_restarted().map(drop)
}

/// Installed games by update state, each sorted by name.
#[derive(Debug, Clone, Default)]
pub struct UpdateReport {
    /// Installed games checked.
    pub checked: usize,
    pub updates: Vec<LibraryGame>,
    /// Held at a build on purpose.
    pub pinned: Vec<LibraryGame>,
    /// Steam wants other depots, not a newer build.
    pub steam_config_mismatch: Vec<LibraryGame>,
}

/// Compare every installed game with Steam's builds.
pub async fn check_updates(client: &mut SteamClient) -> Result<UpdateReport> {
    if client.is_offline() {
        bail!("offline — connect to Steam to check for updates");
    }
    let mut games = crate::library::account::load_library(client).await;
    games.retain(|g| g.is_installed);
    if games.is_empty() {
        return Ok(UpdateReport::default());
    }
    tracing::info!("Checking {} installed game(s) for updates ...", games.len());
    client.check_for_updates(&mut games).await?;
    let config = load_launcher_config().await?;
    let is_pinned = |g: &LibraryGame| config.game_configs.get(&g.app_id).is_some_and(|c| c.pinned);
    Ok(update_report(games, is_pinned))
}

/// Sort checked games into a report.
pub(super) fn update_report(
    mut games: Vec<LibraryGame>,
    is_pinned: impl Fn(&LibraryGame) -> bool,
) -> UpdateReport {
    games.sort_by_key(|g| g.name.to_lowercase());
    let pick = |keep: &dyn Fn(&LibraryGame) -> bool| {
        games
            .iter()
            .filter(|g| keep(g))
            .cloned()
            .collect::<Vec<_>>()
    };
    UpdateReport {
        checked: games.len(),
        updates: pick(&|g| g.update_available && !is_pinned(g)),
        pinned: pick(&|g| is_pinned(g)),
        steam_config_mismatch: pick(&|g| g.steam_config_mismatch),
    }
}
