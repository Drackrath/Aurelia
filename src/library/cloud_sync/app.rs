//! One app's save sync, start to finish.

use super::{CloudPathResolver, ConflictPolicy, SyncDirection, SyncOutcome, default_cloud_root};
use crate::launch::runners::wine_tkg::save_prefix;
use crate::steam_client::SteamClient;
use anyhow::{Context, Result};
use std::path::PathBuf;

/// What [`sync_app`] should sync.
#[derive(Debug, Clone)]
pub struct SyncRequest {
    pub app_id: u32,
    /// Classic file folder; `None` uses Steam's.
    pub remote_root: Option<PathBuf>,
    pub direction: SyncDirection,
    /// Side that wins a conflict.
    pub policy: ConflictPolicy,
}

impl SyncRequest {
    /// Both directions; conflicts only reported.
    pub fn new(app_id: u32) -> Self {
        Self {
            app_id,
            remote_root: None,
            direction: SyncDirection::Both,
            policy: ConflictPolicy::Detect,
        }
    }
}

/// Result of [`sync_app`].
#[derive(Debug, Clone)]
pub struct AppSync {
    pub remote_root: PathBuf,
    /// Wine prefix the saves belong to.
    pub wine_prefix: PathBuf,
    pub outcome: SyncOutcome,
}

/// Sync an app's Cloud saves where `play` reads them.
pub async fn sync_app(client: &mut SteamClient, request: SyncRequest) -> Result<AppSync> {
    let app_id = request.app_id;
    let cloud = client.cloud_client()?;

    // Classic (token-less) remote-storage files live under `<appid>/remote`; Auto-Cloud
    // files resolve to real OS paths via their `%RootToken%` prefix. `--path` overrides
    // only the classic base. `%GameInstall%` needs the game's install directory.
    let remote_root = match request.remote_root {
        Some(p) => p,
        None => default_cloud_root(cloud.steam_id(), app_id)
            .context("could not resolve the local cloud save directory")?
            .join("remote"),
    };
    let (_, install_path) = client.is_game_available(app_id).await;
    // A Windows game under Proton writes its saves inside the wine prefix, so the
    // `%Win*%` roots in its cloud filenames only resolve with the prefix in hand.
    let mut launcher_config = crate::core::config::LauncherConfig::load().await?;
    // Auto: same choice a launch makes.
    crate::launch::stand_in_auto::apply(
        &mut launcher_config,
        crate::core::steam_host::is_steam_running,
        crate::launch::stand_in_auto::installed,
    );
    // Guard too, like play_game.
    if launcher_config.aureliaworks {
        use crate::launch::stand_in_guard as guard;
        // Guessing could sync the wrong prefix.
        let categories = client
            .fetch_category_ids(app_id)
            .await
            .context("could not tell which Wine prefix holds the saves")?;
        let anticheats = install_path
            .as_deref()
            .map(|p| crate::compat::anticheat::detect(std::path::Path::new(p)))
            .unwrap_or_default();
        let found = guard::protections(categories.as_deref(), &anticheats);
        if guard::apply_to_config(&mut launcher_config, app_id, found) {
            tracing::info!(
                app_id,
                "anti-cheat game: Cloud uses the non-stand-in prefix"
            );
        }
    }
    let user_configs = crate::core::config::load_user_configs().await?;
    // Must be the prefix the game *runs* in, not the WINEPREFIX the launcher sets:
    // under Proton those differ, and syncing to the wrong one silently leaves the
    // game with no saves.
    let install_dir = install_path.as_deref().map(std::path::Path::new);
    let game = crate::library::account::find_game(client, app_id)
        .await
        .ok();
    let steam_forced = game
        .as_ref()
        .is_some_and(|game| crate::steam_client::forced_steam_reason(game).is_some());
    // No Proton prefix: assume `--steam`.
    let steam_enabled = steam_forced
        || !crate::core::paths::proton_compat_prefix(&launcher_config, app_id, install_dir)
            .join("drive_c")
            .is_dir();
    let prefix_request = save_prefix::SavePrefixRequest {
        config: &launcher_config,
        app_id,
        install_path: install_dir,
        user_config: user_configs.get(&app_id),
        proton: &launcher_config.proton_version,
        steam_enabled,
        umu: crate::compat::umu::pinned(&launcher_config, app_id),
        umu_env: &[],
    };
    let wine_prefix = save_prefix::launch_save_prefix(&prefix_request);
    let stand_in_prefix = save_prefix::is_stand_in_prefix(&prefix_request, &wine_prefix);
    // UFS rules and per-OS overrides.
    let ufs = client.fetch_ufs_config(app_id).await.unwrap_or_default();
    let target_os = launch_os(client, game.as_ref(), &launcher_config).await;
    let resolver = CloudPathResolver::new(remote_root.clone(), install_path.map(PathBuf::from))
        .with_wine_prefix((target_os == "windows").then(|| wine_prefix.clone()))
        .with_stand_in_prefix(stand_in_prefix)
        .with_root_overrides(&ufs.root_overrides, target_os)
        .with_steam_id(cloud.steam_id());

    // Rules reveal brand-new local saves.
    let outcome = cloud
        .sync(
            app_id,
            &resolver,
            &ufs.savefiles,
            request.direction,
            request.policy,
        )
        .await
        .with_context(|| format!("cloud sync failed for app {app_id}"))?;
    Ok(AppSync {
        remote_root,
        wine_prefix,
        outcome,
    })
}

/// Launch OS like `play`; default Windows.
async fn launch_os(
    client: &mut SteamClient,
    game: Option<&crate::core::models::LibraryGame>,
    launcher_config: &crate::core::config::LauncherConfig,
) -> &'static str {
    if cfg!(target_os = "windows") {
        return "windows";
    }
    let Some(game) = game else {
        return "windows";
    };
    let Ok((options, installed)) = client.get_product_info(game).await else {
        return "windows";
    };
    let game_cfg = launcher_config.game_configs.get(&game.app_id);
    let platform = game_cfg.and_then(|c| c.platform_preference.as_deref());
    let prefer_windows =
        platform == Some("windows") || game_cfg.is_some_and(|c| c.forced_proton_version.is_some());
    let prefer_native = platform == Some("linux");
    crate::steam_client::select_launch_entry(
        &options,
        game,
        installed,
        prefer_windows,
        prefer_native,
    )
    .map_or("windows", |e| e.target.platform().as_str())
}
