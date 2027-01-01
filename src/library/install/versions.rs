//! Downgrade to, and pin, chosen manifests.

use super::*;

/// Depots and manifests to install.
#[derive(Debug, Clone, Default)]
pub struct DowngradeRequest {
    pub app_id: u32,
    /// Depot to manifest.
    pub manifests: HashMap<u32, u64>,
    /// `None` keeps the installed build's platform.
    pub platform: Option<DepotPlatform>,
    /// Branch recorded for the build.
    pub branch: Option<String>,
    /// `None` keeps the current library.
    pub library: Option<String>,
    pub verify: bool,
    /// Hold it there against updates.
    pub pin: bool,
}

/// What a downgrade did.
#[derive(Debug, Clone)]
pub struct DowngradeOutcome {
    pub platform: DepotPlatform,
    pub compat_tool: Option<String>,
    pub compat_tool_removed: Option<String>,
}

/// Install specific, usually older, manifests.
pub async fn downgrade(
    client: &mut SteamClient,
    request: DowngradeRequest,
    on_event: OnEvent<'_>,
) -> Result<DowngradeOutcome> {
    let DowngradeRequest {
        app_id,
        manifests,
        platform,
        branch,
        library,
        verify,
        pin,
    } = request;
    if manifests.is_empty() {
        return Err(TypedError::new(ErrorKind::InvalidInput, "no manifests to install").into());
    }
    // Pinned depots ignore the platform.
    let (available, cached_vdf) = client
        .get_available_platforms(app_id)
        .await
        .context("failed to detect available platforms")?;
    let depots: Vec<u32> = manifests.keys().copied().collect();
    let installed = client.installed_platform(app_id, &cached_vdf).await;
    let platform = downgrade_platform(
        platform,
        installed,
        &available,
        &SteamClient::depot_platforms(&cached_vdf, &depots),
        DepotPlatform::host(),
    )?;
    let library = match library {
        Some(library) => library,
        None => client
            .install_library_root(app_id)
            .await?
            .to_string_lossy()
            .into_owned(),
    };

    // Same build: Steam may stay open.
    let same_build = installed == Some(platform) && appmanifest(&library, app_id).exists();
    let (platform_override, mapping) = if same_build {
        (PlatformOverride::Keep, None)
    } else {
        let is_dlc = client.resolve_dlc_parent(app_id).await.is_some();
        windows_build::plan_build(client, app_id, platform, &available, is_dlc)?
    };

    on_event(InstallEvent::Message(format!(
        "Downgrading app {app_id} — pinning {} depot(s):",
        manifests.len()
    )));
    let mut pairs: Vec<(&u32, &u64)> = manifests.iter().collect();
    pairs.sort();
    for (d, m) in pairs {
        on_event(InstallEvent::Message(format!(
            "  depot {d} -> manifest {m}"
        )));
    }
    if let Some(installed) = installed.filter(|&p| p != platform) {
        on_event(InstallEvent::Message(format!(
            "Switching it from the {} build to the {} build.",
            installed.as_str(),
            platform.as_str()
        )));
    }

    let (mut guard, state) = InstallGuard::begin(app_id)?;
    // Steam swaps builds until recorded.
    let mapping_lease = match &mapping {
        Some(pending) => Some(client.lease_steam_files(&[&pending.config_vdf()]).await?),
        None => None,
    };
    let applied = mapping
        .as_ref()
        .map(|pending| windows_build::apply_mapping(pending, app_id, &mut *on_event))
        .unwrap_or_default();
    let rx = client
        .install_game(
            app_id,
            platform,
            InstallOptions {
                cached_vdf: Some(cached_vdf),
                library_override: Some(library),
                manifest_overrides: Some(manifests.clone()),
                branch,
                platform_override,
                ..Default::default()
            },
            state,
        )
        .await
        .with_context(|| format!("failed to start downgrade for app {app_id}"))?;
    let done = drive(rx, &mut *on_event).await;
    guard.finish();
    done?;

    // Checks the manifests just written, not the current build.
    if verify {
        on_event(InstallEvent::Message("Verifying ...".to_string()));
        let rx = client
            .verify_game(app_id, Arc::default())
            .await
            .with_context(|| format!("failed to verify app {app_id}"))?;
        drive(rx, &mut *on_event).await?;
    }

    if pin {
        crate::core::config::set_game_pin(app_id, manifests)
            .await
            .with_context(|| {
                format!("downgrade succeeded but failed to record the pin for app {app_id}")
            })?;
    }
    drop(mapping_lease);
    client.steam_restarted()?;
    Ok(DowngradeOutcome {
        platform,
        compat_tool: applied.added,
        compat_tool_removed: applied.removed,
    })
}

/// Hold an install at its current manifests.
///
/// Needs no login. Returns the pinned manifests.
pub async fn pin_installed(app_id: u32) -> Result<HashMap<u32, u64>> {
    let manifests = SteamClient::new()?
        .installed_depot_manifests(app_id)
        .await
        .with_context(|| format!("failed reading installed manifests for app {app_id}"))?;
    if manifests.is_empty() {
        bail!("app {app_id} has no installed depots to pin (is it installed?)");
    }
    crate::core::config::set_game_pin(app_id, manifests.clone()).await?;
    Ok(manifests)
}
