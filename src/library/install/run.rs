//! Install, preview and resume.

use super::*;

/// One install, fresh or resumed.
#[derive(Clone, Default)]
pub struct InstallRequest {
    pub app_id: u32,
    pub platform: Option<DepotPlatform>,
    pub restart_steam: bool,
    pub library: Option<String>,
    /// Bytes a resume already has.
    pub on_disk: u64,
    pub auto_attempts: u32,
    /// Explicit `--language`, unvalidated.
    pub language: Option<String>,
    pub steam_deck: bool,
    pub dlcs: DlcSelection,
    /// Progress, readable after the run.
    pub state: Arc<RwLock<DownloadState>>,
}

/// `app_id`'s appmanifest in `library`.
pub fn appmanifest(library: impl AsRef<std::path::Path>, app_id: u32) -> std::path::PathBuf {
    library
        .as_ref()
        .join("steamapps")
        .join(format!("appmanifest_{app_id}.acf"))
}

/// Bytes already installed for `app_id` in `library`.
fn installed_size(library: &str, app_id: u32) -> u64 {
    let steamapps = std::path::Path::new(library).join("steamapps");
    std::fs::read_to_string(appmanifest(library, app_id))
        .ok()
        .and_then(|raw| crate::core::acf::parse_app_manifest(&raw).install_dir)
        .map_or(0, |dir| {
            crate::core::fsutil::dir_size(&steamapps.join("common").join(dir))
        })
}

/// What an install did.
#[derive(Debug, Clone, serde::Serialize)]
pub struct InstallOutcome {
    pub app_id: u32,
    pub dlc: bool,
    /// Steam was closed for it and reopened.
    pub steam_restarted: bool,
    /// Steam Play tool forced for it.
    pub compat_tool: Option<String>,
    /// Steam Play tool no longer forced.
    pub compat_tool_removed: Option<String>,
}

/// Install on `client`, keeping the backlog in step.
pub async fn install(
    client: &mut SteamClient,
    request: InstallRequest,
    on_event: OnEvent<'_>,
) -> Result<InstallOutcome> {
    let InstallRequest {
        app_id,
        platform,
        restart_steam,
        library,
        on_disk,
        auto_attempts,
        language,
        steam_deck,
        dlcs,
        state,
    } = request;

    let dlc_parent = client.resolve_dlc_parent(app_id).await;
    let is_dlc = dlc_parent.is_some();
    check_dlc_selection(client, app_id, is_dlc, &dlcs).await?;

    let (platform, mut cached_vdf, mut platforms) = match platform {
        Some(p) => (p, None, None),
        None => {
            let (platforms, buffer) = client
                .get_available_platforms(app_id)
                .await
                .context("failed to detect available platforms")?;
            let chosen = auto_select_platform(&platforms, DepotPlatform::host());
            on_event(InstallEvent::PlatformSelected(chosen));
            (chosen, Some(buffer), Some(platforms))
        }
    };
    let host = DepotPlatform::host();
    if host == DepotPlatform::Linux && !is_dlc && platforms.is_none() {
        let (found, buffer) = client
            .get_available_platforms(app_id)
            .await
            .context("failed to detect available platforms")?;
        platforms = Some(found);
        cached_vdf = Some(buffer);
    }
    let available = platforms.as_deref().unwrap_or_default();
    let (platform_override, pending_mapping) =
        windows_build::plan_build(client, app_id, platform, available, is_dlc)?;

    // Fail before any download.
    let language = match language {
        Some(_) if is_dlc => {
            return Err(TypedError::new(
                ErrorKind::InvalidInput,
                format!(
                    "--language does not apply to DLC {app_id}; it follows the base game \
                     (use `aurelia set-language` on the base game)"
                ),
            )
            .into());
        }
        Some(wanted) => Some(
            client
                .check_install_language(app_id, platform, &wanted)
                .await?,
        ),
        None => None,
    };

    // A Proton prefix needs symlinks.
    if host == DepotPlatform::Linux && platform == DepotPlatform::Windows && !is_dlc {
        let target = std::path::PathBuf::from(match &library {
            Some(lib) => lib.clone(),
            None => load_launcher_config().await?.steam_library_path,
        });
        if !crate::core::paths::library_supports_symlinks(&target) {
            let main = std::path::PathBuf::from(load_launcher_config().await?.steam_library_path);
            let home = crate::core::paths::prefix_library_root(
                &target,
                &main,
                crate::core::paths::library_supports_symlinks,
            );
            if home == target {
                on_event(InstallEvent::Warning(format!(
                    "{} cannot hold symlinks, and neither can the main library; \
                     a Proton prefix created for this game will not work.",
                    target.display()
                )));
            } else {
                on_event(InstallEvent::Warning(format!(
                    "{} cannot hold symlinks; the game's Proton prefix will live \
                     in the main library ({}).",
                    target.display(),
                    crate::core::paths::compat_data_dir(&home, app_id).display()
                )));
            }
        }
    }

    // Refuse to start if the target drive can't hold the game. A DLC installs
    // into its base game's library, so that drive is the one checked.
    let library_root = match &library {
        Some(lib) => lib.clone(),
        None => load_launcher_config().await?.steam_library_path,
    };
    let (space_root, dlc_installed) = match dlc_parent {
        Some(parent) => match client.dlc_install_target(parent, app_id).await {
            Some((root, installed)) => (Some(root), installed),
            None => (None, false),
        },
        None => (Some(std::path::PathBuf::from(&library_root)), false),
    };
    // The appmanifest the install records into, a DLC's being its base game's.
    let manifest = space_root
        .as_ref()
        .map(|root| appmanifest(root, dlc_parent.unwrap_or(app_id)));
    // An installed DLC's files already count.
    if let Some(space_root) = space_root.filter(|_| !dlc_installed) {
        let est = client
            .estimate_install_size(app_id, platform, &dlcs)
            .await
            .with_context(|| format!("failed to estimate install size for app {app_id}"))?;
        if let Some(free) = crate::core::fsutil::available_space(&space_root) {
            // A resume's partial files, or a reinstall's existing ones, already count.
            // A switch rechecks its real need.
            let present = if is_dlc {
                on_disk
            } else {
                on_disk.max(installed_size(&library_root, app_id))
            };
            if est.disk_size.saturating_sub(present) > free {
                return Err(crate::core::error::TypedError::new(
                    crate::core::error::ErrorKind::DiskFull,
                    format!(
                        "not enough space on {}: needs {} but only {} free",
                        space_root.display(),
                        crate::core::fsutil::human_bytes(est.disk_size),
                        crate::core::fsutil::human_bytes(free)
                    ),
                )
                .into());
            }
        }
    }

    // Share this install's state via a process-global registry so `install stop`
    // / `install list` (served on other daemon connections) can reach it. The
    // guard removes the entry when this function returns (success, error, abort).
    // Verified chunks count themselves; don't seed.
    let mut install_guard = InstallGuard::register(app_id, Arc::clone(&state))?;

    // Unless allowed to stop Steam, an unattended resume with Steam open would
    // re-check every downloaded file only to be refused, so it waits.
    if auto_attempts > 0
        && let Some(manifest) = &manifest
    {
        client.check_steam_files(&[manifest], "Steam is running and would undo this install")?;
    }

    // Over an installed build, a Steam running from the mapping to the end would
    // switch builds. A fresh install gives it nothing to switch, so it maps last.
    let fresh = !is_dlc && manifest.as_ref().is_some_and(|m| !m.exists());
    let (early_mapping, late_mapping) = match pending_mapping {
        Some(pending) if fresh => (None, Some(pending)),
        pending => (pending, None),
    };
    let mapping_lease = match &early_mapping {
        Some(pending) => Some(client.lease_steam_files(&[&pending.config_vdf()]).await?),
        None => None,
    };
    let mut applied = early_mapping
        .as_ref()
        .map(|p| windows_build::apply_mapping(p, app_id, &mut *on_event))
        .unwrap_or_default();

    let prior = backlog::get(app_id);
    let records = crate::steam_client::steam_records(
        &appmanifest(&library_root, app_id),
        app_id,
        &crate::library::all_library_roots().await,
    );
    // Recorded first, so a crash stays resumable.
    let started = crate::core::time::now_unix();
    let mut record = backlog::BacklogEntry {
        app_id,
        name: String::new(),
        state: backlog::BacklogState::Interrupted,
        platform: platform.as_str().to_string(),
        library: library_root.clone(),
        install_dir: None,
        is_dlc,
        new_install: !is_dlc && !backlog::installed_in(&records),
        restart_steam,
        language: language.clone(),
        steam_deck,
        dlcs: dlcs.clone(),
        downloaded_bytes: on_disk,
        total_bytes: 0,
        reason: Some("install did not finish".into()),
        error_type: None,
        auto_attempts,
        added_at: started,
        updated_at: started,
    };
    note_backlog(backlog::upsert(record.clone()));

    let mut outcome = match client
        .install_game(
            app_id,
            platform,
            InstallOptions {
                cached_vdf,
                library_override: Some(library_root.clone()),
                language,
                platform_override,
                steam_deck,
                dlcs,
                ..Default::default()
            },
            Arc::clone(&state),
        )
        .await
    {
        Ok(rx) => {
            // `install_game` resolves and creates the target before returning.
            // Persist it now so a daemon crash still leaves `forget --delete-files`
            // with enough information to safely clean up the partial directory.
            if let Ok(s) = state.read() {
                record.name = s.app_name.clone();
                record.install_dir = s.install_dir.clone();
                record.total_bytes = s.total_bytes;
            }
            note_backlog(backlog::upsert(record.clone()));
            let done = drive(rx, &mut *on_event).await;
            install_guard.finish();
            match done {
                Ok(true) => Ok(()),
                Ok(false) if stop_requested(&state) => Err(anyhow::anyhow!(TypedError::new(
                    ErrorKind::Cancelled,
                    "download stopped"
                ))),
                Ok(false) => bail!("install of app {app_id} ended without a result"),
                Err(err) => Err(err),
            }
        }
        Err(err) => Err(err).with_context(|| format!("failed to start install for app {app_id}")),
    };
    // A refusal before any download changed nothing, so the backlog goes back
    // as it was. One after it keeps the newer entry, so a resume finds it.
    let refused = matches!(&outcome, Err(e) if refused_by_steam(classify(e).kind));
    if refused && let Ok(prior) = prior {
        let Err(e) = outcome else { unreachable!() };
        let (downloaded, total) = state
            .read()
            .map(|s| (s.downloaded_bytes, s.total_bytes))
            .unwrap_or_default();
        match prior {
            _ if downloaded > 0 => {
                record.downloaded_bytes = record.downloaded_bytes.max(downloaded);
                record.total_bytes = total;
                record.reason = Some(format!("{e:#}"));
                record.error_type = error_type(classify(&e).kind);
                note_backlog(backlog::upsert(record));
            }
            prior => restore_backlog(app_id, prior),
        }
        return Err(e);
    }
    if outcome.is_ok()
        && let Some(pending) = &late_mapping
    {
        // Refused, the install stays in the backlog, and its resume maps first.
        match client.lease_steam_files(&[&pending.config_vdf()]).await {
            Ok(_steam_closed) => {
                applied = windows_build::apply_mapping(pending, app_id, &mut *on_event)
            }
            Err(err) => outcome = Err(err),
        }
    }
    finish_backlog(app_id, record, &state, outcome)?;
    drop(mapping_lease);
    let steam_restarted = client.steam_restarted()?;

    Ok(InstallOutcome {
        app_id,
        dlc: is_dlc,
        steam_restarted,
        compat_tool: applied.added,
        compat_tool_removed: applied.removed,
    })
}

/// Validate `--dlcs` against the app.
async fn check_dlc_selection(
    client: &SteamClient,
    app_id: u32,
    is_dlc: bool,
    dlcs: &DlcSelection,
) -> Result<()> {
    if dlcs.is_all() {
        return Ok(());
    }
    if is_dlc {
        return Err(TypedError::new(
            ErrorKind::InvalidInput,
            format!("--dlcs and --skip-dlcs apply to a base game; app {app_id} is a DLC"),
        )
        .into());
    }
    let DlcSelection::Only(ids) = dlcs else {
        return Ok(());
    };
    let known = client
        .get_extended_app_info(app_id)
        .await
        .with_context(|| format!("failed to read the DLC list of app {app_id}"))?
        .dlcs;
    let foreign: Vec<String> = ids
        .iter()
        .filter(|id| !known.contains(id))
        .map(u32::to_string)
        .collect();
    if !foreign.is_empty() {
        return Err(TypedError::new(
            ErrorKind::InvalidInput,
            format!(
                "not a DLC of app {app_id}: {} (see `aurelia dlc {app_id}`)",
                foreign.join(", ")
            ),
        )
        .into());
    }
    Ok(())
}

/// Put back the backlog entry an install replaced before Steam refused it.
fn restore_backlog(app_id: u32, prior: Option<backlog::BacklogEntry>) {
    note_backlog(match prior {
        Some(entry) => backlog::upsert(entry),
        None => backlog::remove(app_id).map(drop),
    });
}

/// Log, never fail on, backlog writes.
pub fn note_backlog<T>(result: Result<T>) {
    if let Err(e) = result {
        tracing::warn!("install backlog not updated: {e:#}");
    }
}

/// Whether pause or stop was asked.
pub fn stop_requested(state: &Arc<RwLock<DownloadState>>) -> bool {
    state
        .read()
        .map(|s| s.abort_signal.load(Ordering::SeqCst))
        .unwrap_or(false)
}

/// `kind` as the backlog records it.
fn error_type(kind: ErrorKind) -> Option<String> {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
}

/// Steam refused or stopped the install.
fn refused_by_steam(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::SteamRunning | ErrorKind::SteamDownloading)
}

/// Only refusals before any download.
pub fn refund_attempt(kind: ErrorKind, downloaded: u64) -> bool {
    refused_by_steam(kind) && downloaded == 0
}

/// Settle the backlog entry from `outcome`.
pub fn finish_backlog(
    app_id: u32,
    mut record: backlog::BacklogEntry,
    state: &Arc<RwLock<DownloadState>>,
    outcome: Result<()>,
) -> Result<()> {
    let Err(err) = outcome else {
        note_backlog(backlog::remove(app_id));
        return Ok(());
    };
    let paused = state.read().map(|s| s.is_paused).unwrap_or(false);
    if let Ok(s) = state.read() {
        record.name = s.app_name.clone();
        record.install_dir = s.install_dir.clone();
        record.downloaded_bytes = record.downloaded_bytes.max(s.downloaded_bytes);
        record.total_bytes = s.total_bytes;
    }
    let kind = classify(&err).kind;
    record.updated_at = crate::core::time::now_unix();
    // Shutdown, not the user: resumable.
    let shutdown = kind == ErrorKind::Cancelled && !paused && crate::core::shutdown::draining();
    let err = if shutdown {
        record.state = backlog::BacklogState::Interrupted;
        record.reason = Some("the aurelia daemon shut down".to_string());
        record.error_type = None;
        err.context(format!(
            "install of app {app_id} interrupted by daemon shutdown; it resumes later"
        ))
    } else if kind == ErrorKind::Cancelled {
        record.reason = None;
        record.error_type = None;
        if paused {
            record.state = backlog::BacklogState::Paused;
            anyhow::anyhow!(TypedError::new(
                ErrorKind::Cancelled,
                format!(
                    "install of app {app_id} paused; continue with `aurelia install resume {app_id}`"
                ),
            ))
        } else {
            record.state = backlog::BacklogState::Aborted;
            err.context(format!(
                "install of app {app_id} stopped; it stays in the backlog"
            ))
        }
    } else {
        record.state = backlog::BacklogState::Interrupted;
        record.reason = Some(format!("{err:#}"));
        record.error_type = error_type(kind);
        err
    };
    note_backlog(backlog::upsert(record));
    Err(err)
}

/// Store names of content DLCs, best-effort.
async fn dlc_names(
    client: &SteamClient,
    dlcs: &[crate::steam_client::DlcPreview],
) -> std::collections::HashMap<u32, String> {
    if dlcs.is_empty() {
        return Default::default();
    }
    let ids: Vec<u32> = dlcs.iter().map(|d| d.app_id).collect();
    let lang = resolve_steam_language(None).await;
    let Ok(country) = resolve_steam_country(None).await else {
        return Default::default();
    };
    match client.fetch_store_apps(&ids, &lang, &country).await {
        Ok(apps) => apps
            .into_iter()
            .filter(|a| !a.name.is_empty())
            .map(|a| (a.app_id, a.name))
            .collect(),
        Err(e) => {
            tracing::warn!("could not fetch DLC names: {e:#}");
            Default::default()
        }
    }
}

/// What an install would do.
#[derive(Debug, Clone)]
pub struct Preview {
    pub platform: DepotPlatform,
    pub preview: crate::steam_client::InstallPreview,
    /// Store names of its DLCs, best-effort.
    pub dlc_names: HashMap<u32, String>,
}

/// Sizes, languages and DLCs, downloading nothing.
pub async fn preview(
    client: &mut SteamClient,
    app_id: u32,
    platform: Option<DepotPlatform>,
    dlcs: &DlcSelection,
) -> Result<Preview> {
    let is_dlc = client.resolve_dlc_parent(app_id).await.is_some();
    check_dlc_selection(client, app_id, is_dlc, dlcs).await?;
    let platform = match platform {
        Some(p) => p,
        None => {
            let (platforms, _) = client
                .get_available_platforms(app_id)
                .await
                .context("failed to detect available platforms")?;
            auto_select_platform(&platforms, DepotPlatform::host())
        }
    };
    let preview = client
        .install_preview(app_id, platform, dlcs)
        .await
        .with_context(|| format!("failed to estimate install size for app {app_id}"))?;
    let dlc_names = dlc_names(client, &preview.dlcs).await;
    Ok(Preview {
        platform,
        preview,
        dlc_names,
    })
}

/// Continue an unfinished install.
///
/// `None` if it left the backlog or already runs. `auto` marks an unattended
/// attempt, which the backlog counts. `client` is awaited once needed.
pub async fn resume<F>(
    client: F,
    app_id: u32,
    auto: bool,
    restart_steam: bool,
    on_event: OnEvent<'_>,
) -> Result<Option<InstallOutcome>>
where
    F: Future<Output = Result<SteamClient>>,
{
    let Some(entry) = backlog::get(app_id)? else {
        return Ok(None);
    };
    if is_active(app_id) {
        return Ok(None);
    }
    on_event(InstallEvent::Resuming(entry.clone()));
    // Counted now, so early failures count.
    let auto_attempts = if auto {
        match backlog::bump_auto_attempts(app_id) {
            Ok(Some(n)) => n,
            Ok(None) => return Ok(None),
            Err(e) => {
                tracing::warn!("install backlog not updated: {e:#}");
                return Ok(None);
            }
        }
    } else {
        0
    };
    let state = Arc::new(RwLock::new(DownloadState::default()));
    let restart_steam = restart_steam || entry.restart_steam;
    let request = InstallRequest {
        app_id,
        platform: Some(DepotPlatform::from_name(&entry.platform).unwrap_or(DepotPlatform::Windows)),
        restart_steam,
        library: Some(entry.library.clone()),
        on_disk: entry.downloaded_bytes,
        auto_attempts,
        // Else the appmanifest keeps the earlier choice.
        language: entry.language.clone(),
        steam_deck: entry.steam_deck,
        dlcs: entry.dlcs.clone(),
        state: Arc::clone(&state),
    };
    let result = async {
        let mut client = client.await?.with_steam_restart(restart_steam);
        install(&mut client, request, on_event).await
    }
    .await;
    let downloaded = state.read().map(|s| s.downloaded_bytes).unwrap_or(0);
    if auto
        && let Err(e) = &result
        && refund_attempt(classify(e).kind, downloaded)
    {
        let kind = classify(e).kind;
        // Its output reaches no one, so `install list` shows why.
        let reason = format!("{e:#} To resume it, run `aurelia install resume {app_id}`.");
        tracing::warn!("App {app_id} was not resumed: {reason}");
        // Steam refused it before it changed anything, so it doesn't count.
        note_backlog(backlog::update(|entries| {
            if let Some(entry) = entries.iter_mut().find(|e| e.app_id == app_id) {
                entry.auto_attempts = entry.auto_attempts.saturating_sub(1);
                entry.reason = Some(reason);
                entry.error_type = error_type(kind);
            }
        }));
    }
    result.map(Some)
}
