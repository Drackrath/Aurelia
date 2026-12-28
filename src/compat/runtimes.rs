//! Install and pick Proton, anti-cheat and Steam-Wine runtimes.

use super::anticheat::{AntiCheat, installed_runtimes};
use super::mapping::{ToolMapping, installed_tools, steam_tool_mappings, suggest_tool};
use super::proton::{self, ProtonPackage, ProtonSource};
use crate::core::config::{LauncherConfig, load_launcher_config, update_launcher_config};
use crate::core::models::{DepotPlatform, DownloadState};
use crate::core::runner;
use crate::core::steam_host::{self, MasterSteamConfig};
use crate::library::install::{OnEvent, drive};
use crate::steam_client::{InstallOptions, SteamClient};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

/// The package named `version`, ready to install.
///
/// Fails where Proton can't run.
pub async fn find_proton(version: &str) -> Result<ProtonPackage> {
    if !runner::PROTON_SUPPORTED {
        bail!(
            "{} Nothing to install.",
            runner::linux_only_msg("Proton/Wine")
        );
    }
    proton::resolve_package(version).await
}

/// Download a runtime and make it the global default.
///
/// `client` is only awaited for Valve's own builds. `on_event` reports those;
/// `on_bytes` gets the bytes done and the total of the others. Returns the
/// folder of the latter.
pub async fn install_proton(
    client: impl Future<Output = Result<SteamClient>>,
    pkg: &ProtonPackage,
    on_event: OnEvent<'_>,
    on_bytes: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<Option<PathBuf>> {
    let path = match &pkg.source {
        ProtonSource::Valve { app_id } => {
            install_tool(&client.await?, *app_id, &pkg.name, on_event).await?;
            None
        }
        ProtonSource::Github { .. } => Some(proton::install_github_package(pkg, on_bytes).await?),
    };
    // The newest download becomes the default.
    set_default_proton(&pkg.name).await?;
    Ok(path)
}

/// Install one of Steam's Linux tools.
async fn install_tool(
    client: &SteamClient,
    app_id: u32,
    name: &str,
    on_event: OnEvent<'_>,
) -> Result<()> {
    let state = Arc::new(RwLock::new(DownloadState::default()));
    let rx = client
        .install_game(
            app_id,
            DepotPlatform::Linux,
            InstallOptions::default(),
            state,
        )
        .await
        .with_context(|| format!("failed to start installing {name}"))?;
    drive(rx, on_event).await?;
    client.steam_restarted()?;
    Ok(())
}

/// Set the global default; returns whether it is installed.
pub async fn set_default_proton(version: &str) -> Result<bool> {
    let config = update_launcher_config(|c| c.proton_version = version.to_string())
        .await
        .context("failed saving the default Proton version")?;
    Ok(
        proton::list_installed(Path::new(&config.steam_library_path))
            .iter()
            .any(|i| i.name.eq_ignore_ascii_case(version)),
    )
}

/// Delete a custom runtime; returns whether it was the default.
pub async fn uninstall_proton(version: &str) -> Result<bool> {
    proton::remove(version).with_context(|| format!("failed to uninstall {version}"))?;
    let config = load_launcher_config().await?;
    Ok(config.proton_version.eq_ignore_ascii_case(version))
}

/// Folder of an installed anti-cheat runtime.
///
/// Fails where Proton can't run.
pub async fn anticheat_path(kind: AntiCheat) -> Result<Option<PathBuf>> {
    if !runner::PROTON_SUPPORTED {
        bail!(
            "{} Nothing to install.",
            runner::linux_only_msg("Proton anti-cheat runtimes")
        );
    }
    Ok(installed_runtimes(&[kind])
        .await
        .remove(&kind.runtime_app_id()))
}

/// Install an anti-cheat runtime; returns its folder.
pub async fn install_anticheat(
    client: &SteamClient,
    kind: AntiCheat,
    on_event: OnEvent<'_>,
) -> Result<PathBuf> {
    install_tool(client, kind.runtime_app_id(), kind.runtime_name(), on_event).await?;
    anticheat_path(kind)
        .await?
        .with_context(|| format!("{} finished but was not found on disk", kind.runtime_name()))
}

/// Steam's compatibility tool mappings.
#[derive(Debug, Clone)]
pub struct MappingReport {
    pub mappings: Vec<ToolMapping>,
    /// Installed tool to use for missing ones.
    pub suggestion: String,
}

/// Read Steam's mappings; `None` without Steam.
pub fn tool_mappings() -> Option<MappingReport> {
    let root = crate::core::config::detect_steam_path()?;
    Some(MappingReport {
        mappings: steam_tool_mappings(&root),
        suggestion: suggest_tool(&installed_tools(&root)),
    })
}

/// Config, if Steam-Wine can run here.
///
/// `gerund` completes the error: "installing", "repairing".
pub async fn steam_wine_config(gerund: &str) -> Result<LauncherConfig> {
    // Reports a corrupt config first.
    let config = load_launcher_config().await?;
    runner::ensure_steam_wine_supported()?;
    if config.steam_wine_runner.as_os_str().is_empty() {
        bail!("{}", runner::steam_wine_runner_unset_msg(gerund));
    }
    Ok(config)
}

/// State of the Steam-Wine client.
#[derive(Debug, Clone)]
pub struct SteamWineStatus {
    pub config: MasterSteamConfig,
    /// Configured Wine runner.
    pub runner: Option<String>,
    pub running: bool,
    pub logged_in: bool,
    pub saved_login: bool,
}

/// Look at the Steam-Wine client; starts nothing.
pub async fn steam_wine_status() -> Result<SteamWineStatus> {
    let launcher = load_launcher_config().await?;
    let config = steam_host::get_master_steam_config();
    let runner = launcher.steam_wine_runner.to_string_lossy().to_string();
    let running = SteamClient::is_steam_running_in_prefix(&config.wine_prefix);
    Ok(SteamWineStatus {
        config,
        runner: (!runner.is_empty()).then_some(runner),
        running,
        logged_in: running && steam_host::master_steam_is_logged_on(),
        saved_login: steam_host::master_steam_has_saved_login(),
    })
}
