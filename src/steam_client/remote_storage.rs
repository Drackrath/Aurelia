//! Steam Cloud facts for stand-in games.
//!
//! Files live in the `remote` folder.
//! Launch sync moves them to Steam.

use std::path::PathBuf;

use anyhow::Result;

use crate::core::config::LauncherConfig;
use crate::library::cloud_sync::default_cloud_root;

/// What a game may do with Cloud.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteStorageInfo {
    /// Cloud sync on for this account.
    pub enabled: bool,
    /// Game writes allowed (opt-in).
    pub writable: bool,
    /// Local mirror of the app's files.
    pub remote_dir: PathBuf,
}

/// Info for `app_id` under `steam_id`.
pub fn remote_storage_info(
    config: &LauncherConfig,
    steam_id: u64,
    app_id: u32,
) -> Result<RemoteStorageInfo> {
    let remote_dir = default_cloud_root(steam_id, app_id)?.join("remote");
    let enabled = config.enable_cloud_sync;
    Ok(RemoteStorageInfo {
        enabled,
        // Writes need sync and opt-in.
        writable: enabled && config.aureliaworks_cloud_write,
        remote_dir,
    })
}

/// Stand-in games may add Cloud files.
pub fn stand_in_cloud_writes(config: &LauncherConfig) -> bool {
    (config.aureliaworks || config.aureliaworks_auto)
        && config.enable_cloud_sync
        && config.aureliaworks_cloud_write
}

#[cfg(test)]
mod tests;
