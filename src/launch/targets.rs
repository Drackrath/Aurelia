//! Ways a game can be launched.

use crate::core::config::{load_launcher_config, load_user_configs};
use crate::library::account::{find_game, require_licence, steam_by_default};
use crate::steam_client::{LaunchOptionInfo, LaunchTargetChoice, SteamClient};
use anyhow::{Context, Result, bail};

/// One of a game's launch entries.
#[derive(Debug, Clone)]
pub struct LaunchOption {
    pub info: LaunchOptionInfo,
    /// Its executable is on disk.
    pub installed: bool,
}

/// A game's launch entries; works unowned too.
///
/// `hide_uninstalled_launch_options` in the config drops missing ones.
pub async fn launch_options(client: &mut SteamClient, app_id: u32) -> Result<Vec<LaunchOption>> {
    let mut options = client
        .fetch_launch_options(app_id)
        .await
        .with_context(|| format!("failed to load launch options for app {app_id}"))?;
    // Unowned apps still list options.
    let game = find_game(client, app_id).await.ok();
    let config = load_launcher_config().await?;
    if let Some(game) = game
        .as_ref()
        .filter(|_| config.hide_uninstalled_launch_options)
    {
        crate::steam_client::hide_uninstalled_launch_options(&mut options, game);
    }
    Ok(options
        .into_iter()
        .map(|info| LaunchOption {
            installed: game.as_ref().is_some_and(|g| {
                crate::steam_client::launch_executable_installed(g, &info.executable)
            }),
            info,
        })
        .collect())
}

/// An installed game's launch targets.
#[derive(Debug, Clone)]
pub struct LaunchTargets {
    pub name: String,
    pub targets: Vec<LaunchTargetChoice>,
}

/// Platforms and Steam modes `play` offers for a game.
///
/// `steam` asks for the choices of a launch with Steam.
pub async fn launch_targets(
    client: &mut SteamClient,
    app_id: u32,
    steam: bool,
) -> Result<LaunchTargets> {
    let mut game = find_game(client, app_id).await?;
    if !game.is_installed {
        bail!("{} is not installed", game.name);
    }
    // Same ownership answer as `play`.
    require_licence(client, &mut game).await?;
    let (options, installed) = client
        .get_product_info(&game)
        .await
        .with_context(|| format!("failed to load launch options for app {app_id}"))?;

    // Mirror `cmd_play` default resolution.
    let launcher_config = load_launcher_config().await?;
    let game_cfg = launcher_config.game_configs.get(&app_id);
    let platform_preference = game_cfg.and_then(|c| c.platform_preference.as_deref());
    let prefer_windows = cfg!(target_os = "windows")
        || platform_preference == Some("windows")
        || game_cfg.is_some_and(|c| c.forced_proton_version.is_some());
    let prefer_native = platform_preference == Some("linux") && !cfg!(target_os = "windows");
    let default_entry = crate::steam_client::select_launch_entry(
        &options,
        &game,
        installed,
        prefer_windows,
        prefer_native,
    )
    .map(|e| e.target);

    let user_configs = load_user_configs().await?;
    let steam = steam
        || crate::steam_client::forced_steam_reason(&game).is_some()
        || steam_by_default(&game).await.is_some();
    let (default_mode, _) = crate::launch::runners::wine_tkg::steam_mode::resolve_steam_mode_for(
        user_configs.get(&app_id),
        &launcher_config,
        steam,
    );
    // Plain `play` on macOS uses Steam-Wine.
    let default_mode = if cfg!(target_os = "macos") {
        crate::launch::runners::wine_tkg::steam_mode::SteamMode::InWineSteam
    } else {
        default_mode
    };
    let mut targets = crate::steam_client::launch_targets(
        &options,
        &game,
        crate::core::steam_host::get_master_steam_config()
            .steam_exe
            .is_some(),
        crate::core::steam_host::host_steam_client_path().is_some(),
        steam,
        default_entry,
        default_mode,
    );
    if !crate::core::runner::PROTON_SUPPORTED {
        targets.retain(|t| t.platform != "linux");
    }
    if !crate::core::runner::STEAM_WINE_SUPPORTED {
        targets.retain(|t| t.id != "windows-wine");
    }
    if cfg!(target_os = "macos") {
        targets.retain(|t| mac_launch_target(t.id));
    }
    if !targets.iter().any(|t| t.default)
        && let Some(first) = targets.iter_mut().find(|t| t.available)
    {
        first.default = true;
    }
    Ok(LaunchTargets {
        name: game.name,
        targets,
    })
}

/// macOS has no host-Steam bridge.
fn mac_launch_target(id: &str) -> bool {
    id != "windows-host"
}

#[cfg(test)]
mod tests;
