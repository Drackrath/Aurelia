//! Prefix a Windows launch keeps saves in.

use super::{SteamLayout, forced_version};
use crate::core::config::LauncherConfig;
use crate::core::models::UserAppConfig;
use crate::core::runner::{RunnerKind, classify_runner, derive_runner_root, resolve_runner_opt};
use std::path::{Path, PathBuf};

/// Launch facts that decide the prefix.
pub struct SavePrefixRequest<'a> {
    pub config: &'a LauncherConfig,
    pub app_id: u32,
    pub install_path: Option<&'a Path>,
    pub user_config: Option<&'a UserAppConfig>,
    /// Runner; a forced version wins.
    pub proton: &'a str,
    pub steam_enabled: bool,
    /// Whether umu wraps the launch.
    pub umu: bool,
    /// User umu variables.
    pub umu_env: &'a [(String, String)],
}

/// Prefix the launched game will use.
///
/// Correct before the first launch too.
pub fn launch_save_prefix(request: &SavePrefixRequest<'_>) -> PathBuf {
    let mut layout = SteamLayout::resolve(
        request.config,
        request.app_id,
        request.install_path,
        request.user_config,
        request.steam_enabled,
    );
    let proton = forced_version(request.config, request.app_id).unwrap_or(request.proton);
    // A refused launch syncs nowhere new.
    if let Err(e) = layout.apply_stand_in(
        request.config,
        request.user_config,
        Some(proton),
        request.umu,
    ) {
        tracing::debug!("stand-in prefix unresolved: {e}");
    }
    if request.umu {
        return umu_prefix(&layout, request.umu_env);
    }
    let kind = resolve_runner_opt(proton, &layout.library_root)
        .map_or(RunnerKind::Unknown, |runner| {
            classify_runner(&derive_runner_root(&runner))
        });
    runner_prefix(&layout, kind)
}

/// Whether only stand-in launches use `prefix`.
pub fn is_stand_in_prefix(request: &SavePrefixRequest<'_>, prefix: &std::path::Path) -> bool {
    if !request.config.aureliaworks {
        return false;
    }
    let mut plain = request.config.clone();
    plain.aureliaworks = false;
    let usual = launch_save_prefix(&SavePrefixRequest {
        config: &plain,
        ..*request
    });
    usual != prefix
}

/// umu runs inside `WINEPREFIX` itself.
fn umu_prefix(layout: &SteamLayout, umu_env: &[(String, String)]) -> PathBuf {
    umu_env
        .iter()
        .rev()
        .find(|(key, _)| key == "WINEPREFIX")
        .map_or_else(
            || layout.game_prefix.clone(),
            |(_, value)| PathBuf::from(value),
        )
}

/// Prefix a direct runner launch uses.
pub(super) fn runner_prefix(layout: &SteamLayout, kind: RunnerKind) -> PathBuf {
    let proton_prefix = layout.compat_data_path.join("pfx");
    match kind {
        RunnerKind::Proton => proton_prefix,
        RunnerKind::WineTkg | RunnerKind::PlainWine => layout.game_prefix.clone(),
        // Unknown runner: trust the disk.
        RunnerKind::Unknown if proton_prefix.join("drive_c").is_dir() => proton_prefix,
        RunnerKind::Unknown => layout.game_prefix.clone(),
    }
}
