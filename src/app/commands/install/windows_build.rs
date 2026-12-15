//! Keep Steam on the installed build.

use super::*;
use aurelia::compat::mapping::{self, MappingWrite};
use aurelia::steam_client::PlatformOverride;

/// Steam Play change still to write.
pub(super) enum PendingMapping {
    /// Force a tool for Windows builds.
    Add { root: PathBuf, tool: String },
    /// Drop a forced Windows tool.
    Remove { root: PathBuf, tool: String },
}

impl PendingMapping {
    /// The file [`apply_mapping`] writes.
    pub(super) fn config_vdf(&self) -> PathBuf {
        let (Self::Add { root, .. } | Self::Remove { root, .. }) = self;
        root.join("config").join("config.vdf")
    }

    /// Fail, saying what Steam would `swap`, if a lease on the change would.
    fn check(&self, client: &SteamClient, swap: &str) -> Result<()> {
        client.check_steam_files(&[&self.config_vdf()], swap)
    }
}

/// What [`apply_mapping`] changed.
#[derive(Default)]
pub(super) struct AppliedMapping {
    pub(super) added: Option<String>,
    pub(super) removed: Option<String>,
}

/// Whether Steam would swap to Linux.
pub(super) fn steam_prefers_linux(
    host: DepotPlatform,
    platform: DepotPlatform,
    platforms: &[DepotPlatform],
    is_dlc: bool,
) -> bool {
    host == DepotPlatform::Linux
        && !is_dlc
        && platform == DepotPlatform::Windows
        && platforms.contains(&DepotPlatform::Linux)
}

/// Whether a native install has a Windows twin.
pub(super) fn native_with_windows_twin(
    host: DepotPlatform,
    platform: DepotPlatform,
    platforms: &[DepotPlatform],
    is_dlc: bool,
) -> bool {
    host == DepotPlatform::Linux
        && !is_dlc
        && platform == DepotPlatform::Linux
        && platforms.contains(&DepotPlatform::Windows)
}

/// Plan keeping Steam on `platform`.
pub(super) fn plan_build(
    client: &SteamClient,
    app_id: u32,
    platform: DepotPlatform,
    available: &[DepotPlatform],
    is_dlc: bool,
) -> Result<(PlatformOverride, Option<PendingMapping>)> {
    // Steam swaps dual-platform builds on start.
    let host = DepotPlatform::host();
    Ok(if steam_prefers_linux(host, platform, available, is_dlc) {
        (
            PlatformOverride::WindowsOnLinux,
            plan_mapping(client, app_id)?,
        )
    } else if native_with_windows_twin(host, platform, available, is_dlc) {
        (PlatformOverride::Clear, plan_unmapping(client, app_id)?)
    } else {
        (PlatformOverride::Keep, None)
    })
}

/// Steam root with a config.vdf.
fn steam_config_root() -> Option<PathBuf> {
    aurelia::core::config::detect_steam_path()
        .filter(|root| root.join("config").join("config.vdf").is_file())
}

/// The app's current tool, if any.
fn mapped_tool(root: &std::path::Path, app_id: u32) -> Option<String> {
    mapping::steam_tool_mappings(root)
        .into_iter()
        .find(|m| m.app_id == u64::from(app_id))
        .map(|m| m.tool)
}

/// Plan mapping. Refuses now, before any download, if Steam would undo it.
fn plan_mapping(client: &SteamClient, app_id: u32) -> Result<Option<PendingMapping>> {
    let Some(root) = steam_config_root() else {
        return Ok(None);
    };
    if mapped_tool(&root, app_id).is_some() {
        return Ok(None);
    }
    let tool = mapping::suggest_tool(&mapping::installed_tools(&root));
    let pending = PendingMapping::Add { root, tool };
    pending.check(
        client,
        &format!(
            "Steam is running and would swap app {app_id}'s Windows build for its Linux build"
        ),
    )?;
    Ok(Some(pending))
}

/// Plan unmapping. Refuses now, before any download, if Steam would undo it.
fn plan_unmapping(client: &SteamClient, app_id: u32) -> Result<Option<PendingMapping>> {
    let Some(root) = steam_config_root() else {
        return Ok(None);
    };
    let Some(tool) = mapped_tool(&root, app_id) else {
        return Ok(None);
    };
    if !mapping::runs_windows_builds(&tool, &mapping::installed_tool_platforms(&root)) {
        return Ok(None);
    }
    let swap = format!(
        "Steam is running and would swap app {app_id}'s native build for its Windows build, \
         as Steam Play tool {tool} is forced for it"
    );
    let pending = PendingMapping::Remove { root, tool };
    pending.check(client, &swap)?;
    Ok(Some(pending))
}

/// Write the change; failures only warn.
pub(super) fn apply_mapping(pending: &PendingMapping, app_id: u32, json: bool) -> AppliedMapping {
    let warn = |err: anyhow::Error| {
        tracing::warn!("Steam Play tool not updated for {app_id}: {err:#}");
        if !json {
            cli_eprintln!(
                "⚠ Could not update the Steam Play tool for {app_id} ({err:#}); Steam may \
                 switch it to the other build."
            );
        }
    };
    let mut applied = AppliedMapping::default();
    match pending {
        PendingMapping::Add { root, tool } => match mapping::ensure_app_mapping(root, app_id, tool)
        {
            Ok(MappingWrite::Added) => {
                if !json {
                    cli_println!(
                        "Set Steam Play tool {tool} for {app_id} so Steam keeps the Windows build."
                    );
                }
                applied.added = Some(tool.clone());
            }
            Ok(MappingWrite::Existing(_)) => {}
            Err(err) => warn(err),
        },
        PendingMapping::Remove { root, tool } => {
            match mapping::remove_app_mapping_file(root, app_id) {
                Ok(true) => {
                    if !json {
                        cli_println!(
                            "Removed Steam Play tool {tool} from {app_id} so Steam keeps the \
                             native build."
                        );
                    }
                    applied.removed = Some(tool.clone());
                }
                Ok(false) => {}
                Err(err) => warn(err),
            }
        }
    }
    applied
}
