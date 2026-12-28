//! Load, change and save settings.

use super::{
    GameConfig, LauncherConfig, load_launcher_config, load_user_configs, save_launcher_config,
    save_user_configs,
};
use crate::core::models::UserAppConfig;
use anyhow::{Context, Result};
use std::collections::HashMap;

/// Change and save the launcher config; returns the new one.
pub async fn update_launcher_config(
    change: impl FnOnce(&mut LauncherConfig),
) -> Result<LauncherConfig> {
    let mut config = load_launcher_config().await?;
    change(&mut config);
    save_launcher_config(&config).await?;
    Ok(config)
}

/// Change a game's [`GameConfig`]; returns the new one.
///
/// Saves only real changes. A default entry is removed.
pub async fn update_game_config(
    app_id: u32,
    change: impl FnOnce(&mut GameConfig),
) -> Result<GameConfig> {
    let mut config = load_launcher_config().await?;
    if edit_entry(&mut config.game_configs, app_id, change) {
        config.save().await.context("failed saving game config")?;
    }
    Ok(config.game_configs.remove(&app_id).unwrap_or_default())
}

/// Change a game's [`UserAppConfig`]; returns the new one.
///
/// Saves only real changes. A default entry is removed.
pub async fn update_user_config(
    app_id: u32,
    change: impl FnOnce(&mut UserAppConfig),
) -> Result<UserAppConfig> {
    let mut configs = load_user_configs().await?;
    if edit_entry(&mut configs, app_id, change) {
        save_user_configs(&configs)
            .await
            .context("failed saving per-game config")?;
    }
    Ok(configs.remove(&app_id).unwrap_or_default())
}

/// Reset every game's settings, in both stores.
pub async fn clear_game_settings() -> Result<()> {
    let mut config = load_launcher_config().await?;
    let mut user_configs = load_user_configs().await?;
    config.game_configs.clear();
    user_configs.clear();
    config.save().await.context("failed saving game config")?;
    save_user_configs(&user_configs)
        .await
        .context("failed saving per-game config")
}

/// Edit one entry; report real changes.
fn edit_entry<T: Clone + Default + PartialEq>(
    store: &mut HashMap<u32, T>,
    app_id: u32,
    change: impl FnOnce(&mut T),
) -> bool {
    let before = store.get(&app_id).cloned();
    change(store.entry(app_id).or_default());
    settle_entry(store, app_id, before)
}

/// Drop all-default entries; report real changes.
pub(super) fn settle_entry<T: Default + PartialEq>(
    store: &mut std::collections::HashMap<u32, T>,
    app_id: u32,
    before: Option<T>,
) -> bool {
    if store.get(&app_id).is_some_and(|e| *e == T::default()) {
        store.remove(&app_id);
    }
    store.get(&app_id) != before.as_ref()
}
