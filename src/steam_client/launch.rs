//! `SteamClient` methods: play/launch, update/verify, download driver.
//!
//! Shares the parent's imports via `use super::*`.
use super::in_place::{UpdateTarget, prepare_update};
use super::stage::{Stage, SteamTakeover, steam_downloading};
use super::*;
use crate::core::acf;

/// Called with the resolved launch target.
pub type TargetCallback = dyn Fn(Option<&str>) + Send + Sync;

/// Called with each cloud sync result, before and after the game.
pub type CloudSyncFn =
    Arc<dyn Fn(SyncDirection, Result<&SyncOutcome, &anyhow::Error>) + Send + Sync>;

/// Launch switches for one `play`.
#[derive(Clone, Default)]
pub struct LaunchFlags {
    pub force_windows: bool,
    pub force_native_engine: bool,
    pub force_umu: bool,
    /// External umu and its variables.
    pub umu: crate::compat::umu::UmuRequest,
    pub launch_script_override: Option<PathBuf>,
    pub disable_launch_script: bool,
    pub steam_enabled: bool,
    pub prefer_native_target: bool,
    pub shaders: crate::launch::shaders::ShaderLaunch,
    /// Runtime install and use.
    pub on_runtime: Option<crate::launch::linux_runtime::RuntimeEventFn>,
    pub on_cloud: Option<CloudSyncFn>,
}

/// Pick the launch entry to run.
///
/// Only one platform's depot is installed, so a launch entry is only usable if its
/// executable is actually on disk. A game commonly advertises Windows, macOS and
/// Linux entries; picking one by order alone can select a build that was never
/// installed. After a platform switch, files from the previous platform may also
/// still be on disk, so "executable exists" alone is not enough either — prefer
/// the entry matching the *installed* platform, then any entry whose executable
/// exists, then the declared order. `installed` is the platform of the installed
/// depots, when known.
///
/// With `prefer_windows_target` (a native Windows launch or an explicit/configured
/// Proton runner), the Windows entry wins whenever its executable is installed —
/// but a Proton request can't override which depot is actually on disk, so a
/// native-Linux-only install still runs its native build.
pub fn select_launch_entry(
    launch_options: &[LaunchInfo],
    app: &LibraryGame,
    installed: Option<DepotPlatform>,
    prefer_windows_target: bool,
    prefer_native_target: bool,
) -> Option<LaunchInfo> {
    let on_disk = |rel: &str| on_disk_path(app, rel);
    pick_launch_entry(
        launch_options,
        installed,
        prefer_windows_target,
        prefer_native_target,
        &on_disk,
    )
    .map(|mut entry| {
        if let Some(exe) = on_disk(&entry.executable) {
            entry.executable = exe;
        }
        if let Some(wd) = entry
            .workingdir
            .as_deref()
            .filter(|wd| !wd.is_empty())
            .and_then(on_disk)
        {
            entry.workingdir = Some(wd);
        }
        entry
    })
}

/// Find a launch entry by id.
pub fn find_launch_option<'a>(options: &'a [LaunchInfo], id: &str) -> Result<&'a LaunchInfo> {
    options.iter().find(|o| o.id == id).ok_or_else(|| {
        let known: Vec<&str> = options.iter().map(|o| o.id.as_str()).collect();
        anyhow!(
            "launch option {id} can't be started: it doesn't exist or doesn't run on this OS (available: {})",
            known.join(", ")
        )
    })
}

/// Reject entries conflicting with explicit flags.
///
/// `required` names the demanded target and source.
pub fn check_launch_option_target(
    entry: &LaunchInfo,
    required: Option<(LaunchTarget, &str)>,
) -> Result<()> {
    let Some((target, source)) = required else {
        return Ok(());
    };
    if entry.target != target {
        let build = |t: LaunchTarget| match t {
            LaunchTarget::NativeLinux => "native Linux",
            LaunchTarget::WindowsProton => "Windows",
            LaunchTarget::NativeMacos => "native macOS",
        };
        bail!(
            "launch option {} starts the {} build, but {source} requires the {} build",
            entry.id,
            build(entry.target),
            build(target)
        );
    }
    Ok(())
}

/// Is this launch executable on disk?
pub fn launch_executable_installed(app: &LibraryGame, executable: &str) -> bool {
    app.is_installed && !executable.is_empty() && on_disk_path(app, executable).is_some()
}

/// Drop entries an installed game lacks.
pub fn hide_uninstalled_launch_options(options: &mut Vec<LaunchOptionInfo>, app: &LibraryGame) {
    if app.is_installed {
        options.retain(|o| launch_executable_installed(app, &o.executable));
    }
}

/// Require the entry's executable on disk.
pub(super) fn require_launch_option_installed(entry: &LaunchInfo, app: &LibraryGame) -> Result<()> {
    if !launch_executable_installed(app, &entry.executable) {
        bail!(
            "launch option {} needs {:?}, which isn't installed; see `aurelia launch-targets {}`",
            entry.id,
            entry.executable,
            app.app_id
        );
    }
    Ok(())
}

/// Fail unless a Windows build exists.
pub fn require_windows_build(options: &[LaunchInfo], app: &LibraryGame) -> Result<()> {
    let found = options.iter().any(|o| {
        o.target == LaunchTarget::WindowsProton && launch_executable_installed(app, &o.executable)
    });
    if found {
        return Ok(());
    }
    Err(build_not_installed(app.app_id, DepotPlatform::Windows))
}

/// Typed error for a missing build.
pub fn build_not_installed(app_id: u32, platform: DepotPlatform) -> anyhow::Error {
    let name = match platform {
        DepotPlatform::Windows => "Windows",
        DepotPlatform::Linux => "Linux",
        DepotPlatform::Macos => "macOS",
    };
    anyhow!(crate::core::error::TypedError::new(
        crate::core::error::ErrorKind::BuildNotInstalled,
        format!(
            "{name} build not installed; run aurelia install {app_id} --platform {}",
            platform.as_str()
        ),
    ))
}

/// State of a game's pinned build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinnedBuild {
    /// Installed and launchable.
    Ready,
    /// Another platform's depots are installed.
    Swapped,
    /// Not on disk.
    Missing,
}

/// Check the build `config game --platform` pins.
///
/// The manifest's depots outrank leftover executables.
pub fn pinned_build_state(
    options: &[LaunchInfo],
    app: &LibraryGame,
    installed: Option<DepotPlatform>,
    wanted: DepotPlatform,
) -> PinnedBuild {
    if installed.is_some_and(|platform| platform != wanted) {
        return PinnedBuild::Swapped;
    }
    let target = LaunchTarget::from(wanted);
    let on_disk = options
        .iter()
        .any(|o| o.target == target && launch_executable_installed(app, &o.executable));
    if on_disk {
        PinnedBuild::Ready
    } else {
        PinnedBuild::Missing
    }
}

/// On-disk spelling of `rel`, ignoring case.
///
/// Windows manifests ignore path case.
fn on_disk_path(app: &LibraryGame, rel: &str) -> Option<String> {
    let dir = std::path::Path::new(app.install_path.as_deref()?);
    // URLs have no file to find.
    if super::types::is_launch_url(rel) {
        return dir.is_dir().then(|| rel.to_string());
    }
    let found = crate::core::paths::resolve_path_ignore_case(dir, rel)?;
    let found = found
        .strip_prefix(dir)
        .map(|p| p.to_path_buf())
        .unwrap_or(found);
    Some(found.to_string_lossy().into_owned())
}

/// Is `target`'s executable installed?
fn target_installed(
    launch_options: &[LaunchInfo],
    app: &LibraryGame,
    target: LaunchTarget,
) -> bool {
    launch_options.iter().any(|o| {
        o.target == target && !o.executable.is_empty() && on_disk_path(app, &o.executable).is_some()
    })
}

/// One build plus Steam mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchTargetChoice {
    /// Stable id, e.g. `windows-host`.
    pub id: &'static str,
    /// `linux`, `macos` or `windows`.
    pub platform: &'static str,
    /// `wine`, `host` or `none`.
    pub steam_mode: &'static str,
    /// `aurelia play` flags selecting it.
    pub flags: Vec<String>,
    /// Launchable right now.
    pub available: bool,
    /// `build`, `steam-wine` or `host-steam`.
    pub missing: Option<&'static str>,
    /// What plain `play` picks.
    pub default: bool,
}

/// List every build/Steam combination the game offers.
///
/// `default_entry` and `default_mode` mirror `play`.
pub fn launch_targets(
    launch_options: &[LaunchInfo],
    app: &LibraryGame,
    runtime_installed: bool,
    host_installed: bool,
    steam_flag: bool,
    default_entry: Option<LaunchTarget>,
    default_mode: crate::launch::runners::wine_tkg::steam_mode::SteamMode,
) -> Vec<LaunchTargetChoice> {
    use crate::launch::runners::wine_tkg::steam_mode::SteamMode;
    // id, Steam mode, mode flags, missing Steam install, picked by plain `play`.
    type Row = (
        &'static str,
        &'static str,
        &'static [&'static str],
        Option<&'static str>,
        bool,
    );
    let host_missing = (!host_installed).then_some("host-steam");
    // `--steam-mode` is documented for Windows builds, so native builds start host Steam
    // with `--steam`. Their plain row comes first, so the fallback default below launches
    // without Steam.
    let builds: [(LaunchTarget, &[&str], &[Row]); 3] = [
        (
            LaunchTarget::NativeLinux,
            &["--platform", "linux"],
            &[
                ("linux", "none", &[], None, !steam_flag),
                ("linux-host", "host", &["--steam"], host_missing, steam_flag),
            ],
        ),
        // There is no `--platform macos`, so plain `play` selects the Mac build.
        (
            LaunchTarget::NativeMacos,
            &[],
            &[
                ("macos", "none", &[], None, !steam_flag),
                ("macos-host", "host", &["--steam"], host_missing, steam_flag),
            ],
        ),
        (
            LaunchTarget::WindowsProton,
            &["--platform", "windows"],
            &[
                (
                    "windows-wine",
                    "wine",
                    &["--steam-mode", "wine"],
                    (!runtime_installed).then_some("steam-wine"),
                    default_mode == SteamMode::InWineSteam,
                ),
                (
                    "windows-host",
                    "host",
                    &["--steam-mode", "host"],
                    host_missing,
                    default_mode == SteamMode::HostBridge,
                ),
                (
                    "windows-standalone",
                    "none",
                    &["--steam-mode", "none"],
                    None,
                    default_mode == SteamMode::Standalone,
                ),
            ],
        ),
    ];

    let mut targets = Vec::new();
    for (target, platform_flags, rows) in builds {
        if !launch_options.iter().any(|o| o.target == target) {
            continue;
        }
        let installed = target_installed(launch_options, app, target);
        for &(id, steam_mode, mode_flags, steam_missing, picked) in rows {
            // Missing build outranks missing Steam.
            let missing = if installed {
                steam_missing
            } else {
                Some("build")
            };
            targets.push(LaunchTargetChoice {
                id,
                platform: target.platform().as_str(),
                steam_mode,
                flags: platform_flags
                    .iter()
                    .chain(mode_flags)
                    .map(|s| s.to_string())
                    .collect(),
                available: missing.is_none(),
                missing,
                default: picked && missing.is_none() && default_entry == Some(target),
            });
        }
    }

    // Fallback default: first available.
    if !targets.iter().any(|t| t.default)
        && let Some(first) = targets.iter_mut().find(|t| t.available)
    {
        first.default = true;
    }
    targets
}

fn pick_launch_entry(
    launch_options: &[LaunchInfo],
    installed: Option<DepotPlatform>,
    prefer_windows_target: bool,
    prefer_native_target: bool,
    on_disk: &dyn Fn(&str) -> Option<String>,
) -> Option<LaunchInfo> {
    let exe_exists =
        |o: &LaunchInfo| -> bool { !o.executable.is_empty() && on_disk(&o.executable).is_some() };
    let installed_target = installed.map(LaunchTarget::from);

    // Explicit per-game preference beats the manifest.
    if prefer_native_target
        && let Some(entry) = launch_options
            .iter()
            .find(|o| o.target == LaunchTarget::NativeLinux && exe_exists(o))
    {
        return Some(entry.clone());
    }

    if prefer_windows_target {
        launch_options
            .iter()
            .find(|o| o.target == LaunchTarget::WindowsProton && exe_exists(o))
            .or_else(|| {
                launch_options
                    .iter()
                    .find(|o| installed_target.is_some_and(|t| o.target == t) && exe_exists(o))
            })
            .or_else(|| launch_options.iter().find(|o| exe_exists(o)))
            .or_else(|| {
                launch_options
                    .iter()
                    .find(|o| o.target == LaunchTarget::WindowsProton)
            })
            .or_else(|| launch_options.first())
            .cloned()
    } else {
        launch_options
            .iter()
            .find(|o| installed_target.is_some_and(|t| o.target == t) && exe_exists(o))
            .or_else(|| launch_options.iter().find(|o| exe_exists(o)))
            .or_else(|| launch_options.first())
            .cloned()
    }
}

/// Why a launch must use Steam, if forced.
///
/// A borrowed licence is only authorised by a running Steam client.
pub fn forced_steam_reason(app: &LibraryGame) -> Option<&'static str> {
    if app.is_family_shared {
        Some("family-shared")
    } else if !app.is_owned {
        Some("licence-unconfirmed")
    } else {
        None
    }
}

impl SteamClient {
    pub async fn play_game(
        &mut self,
        app: &LibraryGame,
        proton_path: Option<&str>,
        user_config: Option<&crate::core::models::UserAppConfig>,
        launch_option: Option<&str>,
        on_target_resolved: Option<&TargetCallback>,
        flags: LaunchFlags,
    ) -> Result<LaunchInfo> {
        let LaunchFlags {
            force_windows,
            force_native_engine,
            force_umu,
            umu,
            launch_script_override,
            disable_launch_script,
            steam_enabled,
            prefer_native_target,
            shaders,
            on_runtime,
            on_cloud,
        } = flags;
        let steam_flag = steam_enabled;
        let mut steam_enabled = crate::launch::stand_in_guard::wants_valve_steam(
            steam_enabled,
            forced_steam_reason(app).is_none(),
            false,
        );

        // Reject bad entries before starting Steam.
        let (launch_options, installed, category_ids) =
            self.get_product_info_and_categories(app).await?;
        let launch_options = match launch_option {
            Some(id) => {
                let entry = find_launch_option(&launch_options, id)?;
                require_launch_option_installed(entry, app)?;
                vec![entry.clone()]
            }
            None => launch_options,
        };

        let mut launcher_config = load_launcher_config().await?;
        // Auto picks per launch.
        let choice = crate::launch::stand_in_auto::apply(
            &mut launcher_config,
            crate::core::steam_host::is_steam_running,
            crate::launch::stand_in_auto::installed,
        );
        if let Some(note) = choice.note() {
            tracing::warn!("{note}");
        }
        let prefer_windows_target = force_windows || proton_path.is_some();
        let launch_info = select_launch_entry(
            &launch_options,
            app,
            installed,
            prefer_windows_target,
            prefer_native_target,
        )
        .ok_or_else(|| anyhow!("no launch options"))?;

        // Proton/Wine only exists on Linux. On Windows, a Windows game runs natively, so
        // run its executable directly instead of routing through the Proton pipeline.
        let native_windows = force_windows
            || (cfg!(target_os = "windows") && launch_info.target == LaunchTarget::WindowsProton);
        // macOS: Wine launches only.
        let windows_build = launch_info.target == LaunchTarget::WindowsProton && !native_windows;
        let stand_in_supported =
            crate::launch::stand_in_dll::target_supported(cfg!(target_os = "macos"), windows_build);
        if launcher_config.aureliaworks
            && asks_for_valve_steam(user_config, &launcher_config, steam_flag, windows_build)
        {
            launcher_config.aureliaworks = false;
        }
        if stand_in_supported {
            guard_stand_in(
                app,
                &mut launcher_config,
                category_ids.as_deref(),
                force_native_engine,
            )?;
        }
        // Stand-in replaces every Steam client.
        let stand_in = stand_in_supported
            && crate::launch::stand_in_guard::stand_in_applies(
                &launcher_config,
                app.app_id,
                force_native_engine,
            );
        if !stand_in_supported
            && crate::launch::stand_in_guard::stand_in_applies(
                &launcher_config,
                app.app_id,
                force_native_engine,
            )
        {
            tracing::warn!("stand-in: native macOS games run without it");
            launcher_config.aureliaworks = false;
        }
        if stand_in && steam_enabled {
            tracing::warn!("{}", crate::launch::stand_in_guard::REPLACES_STEAM_NOTE);
        }
        if stand_in
            && let Some(warning) =
                crate::launch::stand_in_guard::switched_off_warning(&launcher_config)
        {
            tracing::warn!("{warning}");
        }
        steam_enabled =
            crate::launch::stand_in_guard::wants_valve_steam(steam_enabled, true, stand_in);

        // No ticket: refuse, don't hang.
        let skip_check = user_config.is_some_and(|c| c.skip_ticket_check);
        if stand_in
            && launcher_config.aureliaworks_ticket_check
            && !skip_check
            && !self.is_offline()
        {
            super::ticket_check::check_ticket(self, app.app_id, &app.name).await?;
        } else if stand_in && !self.is_offline() {
            // Say which switch skipped it.
            let why = if skip_check {
                "--no-ticket-check"
            } else {
                "aurelia config aureliaworks --ticket-check off"
            };
            tracing::warn!(appid = app.app_id, "stand-in: ticket check skipped ({why})");
        }

        // With Steam integration the game talks to the host Steam client; start it
        // silently and wait for it to sign in so Steamworks/Family-Sharing can
        // initialise. Best-effort.
        if steam_enabled {
            tokio::task::spawn_blocking(super::steam_files::start_steam_for_play).await??;
        }
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if steam_enabled {
            SteamClient::ensure_host_steam_ready(std::time::Duration::from_secs(30)).await;
        }
        #[cfg(target_os = "linux")]
        if steam_enabled {
            // Avoid racing a cold client.
            let timeout = std::time::Duration::from_secs(30);
            if crate::core::steam_host::wait_for_steam_logged_on(timeout).await {
                tracing::info!("host Steam logged on; proceeding with launch");
            } else {
                tracing::warn!(
                    "host Steam not logged on within {}s; launching anyway (Steamworks auth may fail)",
                    timeout.as_secs()
                );
            }
        }

        match launch_info.target {
            _ if native_windows => {
                tracing::info!(
                    app_id = app.app_id,
                    "resolved launch platform: Windows (native)"
                );
            }
            LaunchTarget::NativeLinux => {
                tracing::info!(
                    app_id = app.app_id,
                    "resolved launch platform: native Linux"
                );
            }
            LaunchTarget::NativeMacos => {
                tracing::info!(
                    app_id = app.app_id,
                    "resolved launch platform: native macOS"
                );
            }
            LaunchTarget::WindowsProton => {
                tracing::info!(
                    app_id = app.app_id,
                    proton = proton_path.unwrap_or(&launcher_config.proton_version),
                    "resolved launch platform: Windows via Proton"
                );
            }
        }

        // None = native (Linux, macOS, or Windows without Proton); Some = the Proton runner.
        if let Some(cb) = on_target_resolved {
            cb(match launch_info.target {
                LaunchTarget::WindowsProton if !native_windows => {
                    Some(proton_path.unwrap_or(&launcher_config.proton_version))
                }
                _ => None,
            });
        }

        let chosen_proton_path = if native_windows {
            None
        } else {
            match launch_info.target {
                LaunchTarget::NativeLinux | LaunchTarget::NativeMacos => None,
                LaunchTarget::WindowsProton => {
                    proton_path.or(Some(launcher_config.proton_version.as_str()))
                }
            }
        };

        if chosen_proton_path.is_some() && launcher_config.anticheat_auto_install {
            self.ensure_anticheat_runtimes(app).await;
        }

        if launcher_config.linux_runtime_auto_install && !native_windows {
            let game_runner = launcher_config
                .game_configs
                .get(&app.app_id)
                .map(|g| g.runner)
                .unwrap_or_default();
            let need = super::linux_runtime::RuntimeNeed {
                app,
                target: launch_info.target,
                proton: chosen_proton_path,
                config: &launcher_config,
                user_config,
                steam_enabled,
                own_container: force_umu
                    || umu.is_set()
                    || game_runner == crate::core::config::GameRunner::Umu,
                luxtorpeda: force_native_engine
                    || (launcher_config.luxtorpeda_enabled
                        && game_runner == crate::core::config::GameRunner::Luxtorpeda),
            };
            if let Some(runtime) = super::linux_runtime::needed_runtime(&need).await {
                self.ensure_linux_runtime(runtime, on_runtime.as_ref())
                    .await;
            }
        }

        let cloud_enabled = launcher_config.cloud_sync_enabled(app.app_id) && !self.is_offline();
        let mut cloud_client = None;
        let mut cloud_resolver = None;
        let mut cloud_specs: Vec<crate::library::cloud_sync::UfsSaveSpec> = Vec::new();

        if cloud_enabled {
            let client = CloudClient::new(self.require_connection_owned()?);
            let remote_root = default_cloud_root(client.steam_id(), app.app_id)?.join("remote");
            // UFS rules and overrides; best-effort.
            let ufs = self.fetch_ufs_config(app.app_id).await.unwrap_or_default();
            let target_os = if native_windows {
                "windows"
            } else {
                launch_info.target.platform().as_str()
            };
            // `%Win*%` cloud roots point inside the game's Proton prefix; without it
            // every Auto-Cloud save of a Windows game would be silently skipped.
            // Native builds have no prefix.
            let wine_prefix = chosen_proton_path.map(|proton| {
                use crate::launch::runners::wine_tkg::save_prefix;
                let request = save_prefix::SavePrefixRequest {
                    config: &launcher_config,
                    app_id: app.app_id,
                    install_path: app.install_path.as_deref().map(std::path::Path::new),
                    user_config,
                    proton,
                    steam_enabled,
                    umu: force_umu
                        || umu.is_set()
                        || crate::compat::umu::pinned(&launcher_config, app.app_id),
                    umu_env: &umu.env,
                };
                let prefix = save_prefix::launch_save_prefix(&request);
                let own = save_prefix::is_stand_in_prefix(&request, &prefix);
                (prefix, own)
            });
            let stand_in_prefix = wine_prefix.as_ref().is_some_and(|(_, own)| *own);
            let wine_prefix = wine_prefix.map(|(prefix, _)| prefix);
            let resolver =
                CloudPathResolver::new(remote_root, app.install_path.as_ref().map(PathBuf::from))
                    .with_wine_prefix(wine_prefix)
                    .with_stand_in_prefix(stand_in_prefix)
                    .with_root_overrides(&ufs.root_overrides, target_os)
                    .with_steam_id(client.steam_id())
                    .with_remote_uploads(super::remote_storage::stand_in_cloud_writes(
                        &launcher_config,
                    ));
            tracing::info!(appid = app.app_id, "Syncing Cloud...");
            // Conflict-safe: a divergent save is left untouched (never clobbered),
            // so the user can resolve it via `cloud sync` / the Heroic chooser. The
            // game launches with whatever is currently on disk.
            let down = client.sync_down(app.app_id, &resolver).await;
            if let Some(report) = &on_cloud {
                report(SyncDirection::Down, down.as_ref());
            }
            match down {
                Ok(outcome) => {
                    if outcome.has_conflicts() {
                        tracing::warn!(
                            appid = app.app_id,
                            "{} Cloud save(s) diverged from local — left untouched; resolve with `aurelia cloud sync`",
                            outcome.conflicts.len()
                        );
                    }
                    // Never let this pass unremarked: the game is about to start
                    // with saves missing that the user believes were synced.
                    if outcome.has_skips() {
                        tracing::warn!(
                            appid = app.app_id,
                            "{} Cloud save(s) could not be placed on disk (unmapped root token(s): {}) — the game may start without them; see `aurelia cloud sync {}`",
                            outcome.skipped.len(),
                            outcome
                                .skipped_tokens()
                                .iter()
                                .map(|t| format!("%{t}%"))
                                .collect::<Vec<_>>()
                                .join(", "),
                            app.app_id
                        );
                    }
                    // The worst case for the player: enough files arrived that the
                    // game starts, but not the ones holding their progress.
                    if outcome.has_failures() {
                        tracing::error!(
                            appid = app.app_id,
                            "{} Cloud save(s) FAILED to download — the save set on disk is incomplete and the game may show no progress. Run `aurelia cloud sync {} --down` before playing. First error: {}",
                            outcome.failed.len(),
                            app.app_id,
                            outcome.failed.first().map_or("", |f| f.error.as_str())
                        );
                    }
                }
                Err(e) => tracing::error!(
                    appid = app.app_id,
                    "Cloud sync-down failed, launching anyway — saves may be missing or incomplete: {e:#}"
                ),
            }
            // Lets sync_up discover new local saves.
            cloud_client = Some(client);
            cloud_resolver = Some(resolver);
            cloud_specs = ufs.savefiles;
        }

        let steam_exit_sync = crate::core::steam_host::SteamExitSync::before_launch(app.app_id);
        let (mut child, stand_in_log, stand_in_dll) = if native_windows {
            (
                self.spawn_windows_native(app, &launch_info, user_config)
                    .await?,
                None,
                None,
            )
        } else {
            let spawned = self
                .spawn_game_process(
                    app,
                    &launch_info,
                    chosen_proton_path,
                    &launcher_config,
                    user_config,
                    LaunchFlags {
                        force_windows,
                        force_native_engine,
                        force_umu,
                        umu,
                        launch_script_override,
                        disable_launch_script,
                        steam_enabled,
                        prefer_native_target,
                        shaders,
                        on_runtime,
                        on_cloud: None,
                    },
                )
                .await?;
            (spawned.child.into(), spawned.log, spawned.dll)
        };

        // Record the launch so a separate `aurelia stop <app_id>` invocation can
        // find and terminate the process while we block on `wait()` below.
        let wineprefix = if native_windows {
            None
        } else {
            let user_configs = crate::core::config::load_user_configs().await?;
            let pfx = crate::core::paths::steam_wineprefix_for_game(
                &launcher_config,
                app.app_id,
                &user_configs,
                app.install_path.as_deref().map(std::path::Path::new),
            );
            // Only record a per-game (compatdata) prefix — sweeping the shared
            // master prefix on stop would also kill the Steam client inside it.
            let own = launcher_config.prefix_dir(app.app_id).is_some()
                || pfx.to_string_lossy().contains("compatdata");
            own.then_some(pfx)
        };
        let record = crate::compat::running::RunningGame::new(
            app.app_id,
            app.name.clone(),
            child.id(),
            wineprefix,
        )
        .with_stand_in(stand_in);
        if let Err(e) = crate::compat::running::record_launch(&record) {
            tracing::warn!(appid = app.app_id, "could not record running game: {e:#}");
        }
        if stand_in {
            crate::compat::running::capture_launch_namespace(app.app_id, child.id());
        }

        // On the blocking pool: `Child::wait` blocks its thread for the game's whole
        // run, and on a runtime worker that starves the tasks tied to it. In the
        // daemon that froze the shared Steam connection and every other forwarded
        // command (`running`, `stop`) until the game exited.
        let wait_result = tokio::task::spawn_blocking(move || child.wait())
            .await
            .context("game wait task failed")?
            .context("failed waiting for game process exit");
        // Wrappers exit while the game lives on; wait for the app's processes.
        loop {
            let survivors = crate::compat::running::processes_for_app(app.app_id);
            let Some(&pid) = survivors.first() else { break };
            let mut record = record.clone();
            record.set_pid(pid);
            let _ = crate::compat::running::update_launch(&record);
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        crate::compat::running::clear(app.app_id);
        if let Some(dll) = stand_in_dll {
            dll.finish().await;
        }
        report_stand_in_log(
            stand_in_log.as_deref(),
            app.is_family_shared || !app.is_owned,
        );
        wait_result?;

        if cloud_enabled
            && let (Some(client), Some(resolver)) = (cloud_client.as_ref(), cloud_resolver.as_ref())
        {
            steam_exit_sync.wait().await;
            // The game has already run and exited, so a cloud-upload failure must not
            // be surfaced as a launch failure. Log it and continue (this mirrors the
            // best-effort sync_down before launch).
            let up = client.sync_up(app.app_id, resolver, &cloud_specs).await;
            if let Some(report) = &on_cloud {
                report(SyncDirection::Up, up.as_ref());
            }
            match up {
                Ok(outcome) if outcome.has_conflicts() => tracing::warn!(
                    appid = app.app_id,
                    "{} Cloud save(s) diverged on upload — left untouched; resolve with `aurelia cloud sync`",
                    outcome.conflicts.len()
                ),
                Ok(_) => tracing::info!(appid = app.app_id, "Upload Complete"),
                Err(e) => {
                    tracing::warn!(
                        appid = app.app_id,
                        "Cloud upload failed (continuing): {e:#}"
                    )
                }
            }
        }

        Ok(launch_info)
    }

    pub async fn update_game(
        &self,
        appid: u32,
        shared_state: Arc<std::sync::RwLock<crate::core::models::DownloadState>>,
    ) -> Result<Receiver<DownloadProgress>> {
        self.start_manifest_download(appid, false, shared_state)
            .await
    }

    pub async fn verify_game(
        &self,
        appid: u32,
        shared_state: Arc<std::sync::RwLock<crate::core::models::DownloadState>>,
    ) -> Result<Receiver<DownloadProgress>> {
        self.start_manifest_download(appid, true, shared_state)
            .await
    }

    pub(crate) async fn start_manifest_download(
        &self,
        appid: u32,
        verify_mode: bool,
        shared_state: Arc<std::sync::RwLock<crate::core::models::DownloadState>>,
    ) -> Result<Receiver<DownloadProgress>> {
        let manifest_path = self.appmanifest_path(appid).await?;
        // Only `install` creates a game; this changes one that exists.
        if !manifest_path.exists() {
            return Err(anyhow!(crate::core::error::TypedError::new(
                crate::core::error::ErrorKind::NotFound,
                format!(
                    "app {appid} is not installed — install it with `aurelia install {appid}`, \
                     or `aurelia import {appid} <library>` if its files are already on disk"
                ),
            )));
        }
        let connection = self.require_connection_owned()?;
        let install_root = self.install_root_for_app(appid).await?;
        let (tx, rx) = tokio::sync::mpsc::channel(128);

        let (local_manifests, active_branch) = self
            .local_manifest_info_for_appid(appid)
            .await
            .unwrap_or_else(|_| (HashMap::new(), "public".to_string()));

        // Steam's StateUpdateRequired flag.
        let raw_manifest = std::fs::read_to_string(&manifest_path).ok();
        let update_pending = raw_manifest
            .as_deref()
            .is_some_and(|raw| acf::parse_app_manifest(raw).update_pending());
        let dlc_depots = raw_manifest
            .as_deref()
            .map(super::manifests::installed_dlc_depots)
            .unwrap_or_default();

        let client_clone = self.clone();
        let shared_state_clone = shared_state.clone();
        // The name Steam already recorded for this copy.
        let recorded_name = std::fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|raw| acf::parse_app_manifest(&raw).display_name())
            .filter(|n| !n.starts_with("App "));
        let game_name = match recorded_name {
            Some(name) => name,
            None => self.resolve_install_game_name(appid).await,
        };
        super::stage::refuse_while_steam_downloads(&manifest_path, &game_name)?;
        // Steam may have caught up meanwhile.
        if !verify_mode {
            super::stage::drop_stage_if_steam_installed(&manifest_path);
        }
        tokio::task::spawn(async move {
            // `on_manifest` fills the total per-depot.
            if let Ok(mut state) = shared_state_clone.write() {
                state.begin(
                    appid,
                    game_name.clone(),
                    0,
                    format!("Preparing operation for {}...", game_name),
                );
            }

            emit_queued(
                &tx,
                if verify_mode {
                    "verifying installed chunks"
                } else {
                    "resolving latest manifest"
                },
            )
            .await;

            let (mut selections, resolved) = if verify_mode && local_manifests.is_empty() {
                (Vec::new(), None)
            } else {
                let selected = (!local_manifests.is_empty()).then_some(&local_manifests);
                let mut resolved = match depots::fetch(&connection, appid, selected).await {
                    Ok(resolved) => resolved,
                    Err(error) => {
                        emit_failed_err(&tx, "depot metadata", &error).await;
                        if let Ok(mut state) = shared_state_clone.write() {
                            state.finish("Operation failed or paused");
                        }
                        return;
                    }
                };
                // A DLC's own depots are only in its own appinfo.
                let own: HashSet<u32> = dlc_depots
                    .iter()
                    .filter(|(depot, _)| !resolved.rows.contains_key(&depot.to_string()))
                    .map(|(_, &dlc)| dlc)
                    .collect();
                for dlc in own {
                    match depots::fetch(&connection, dlc, selected).await {
                        Ok(dlc_resolved) => resolved.extend(dlc_resolved),
                        Err(error) => tracing::warn!("Skipping DLC {dlc} depots: {error:#}"),
                    }
                }
                let mut selections =
                    resolved.download_selections(&local_manifests, &active_branch, verify_mode);
                depots::mark_dlc_optional(&mut selections, &dlc_depots);
                (selections, Some(resolved))
            };

            if selections.is_empty() {
                // In verify mode the selections come from the local appmanifest's
                // `InstalledDepots`. Empty means the app isn't fully installed (e.g.
                // only staged/partially downloaded), which is otherwise reported with
                // a confusing "no manifest/depot available" — spell it out instead.
                let message = if verify_mode {
                    format!(
                        "app {appid} has no installed depots to verify — it is not fully \
                         installed (its appmanifest lists no completed depots, e.g. a \
                         staged or partial download). Run `aurelia install {appid}` to \
                         complete the installation."
                    )
                } else {
                    format!(
                        "no manifest/depot available for app {appid} (no downloadable \
                         depot was resolved for the active branch)"
                    )
                };
                emit_failed(&tx, message).await;
                return;
            };

            // Same depots: Steam wants another set.
            if !verify_mode
                && update_pending
                && depots::selections_match_installed(&selections, &local_manifests)
            {
                let err = anyhow!(crate::core::error::TypedError::new(
                    crate::core::error::ErrorKind::SteamConfigMismatch,
                    format!(
                        "Steam wants a different depot configuration for app {appid}; \
                         the installed depots are already current, so there is nothing to \
                         update. The appmanifest was left unchanged."
                    ),
                ));
                emit_failed_err(&tx, "update", &err).await;
                if let Ok(mut state) = shared_state_clone.write() {
                    state.finish("Nothing to update");
                }
                return;
            }

            // An update stages while Steam runs, or overwrites the install per
            // config. Verify repairs in place and leaves the record alone.
            let (stage, mut in_place) = match &resolved {
                Some(resolved) if !verify_mode => match prepare_update(
                    &client_clone,
                    &manifest_path,
                    appid,
                    &install_root,
                    &game_name,
                    &mut selections,
                    resolved,
                )
                .await
                {
                    Ok(UpdateTarget::Staged(stage)) => (Some(*stage), None),
                    Ok(UpdateTarget::InPlace(in_place)) => (None, Some(in_place)),
                    Err(err) => {
                        emit_failed_err(&tx, "staging the update", &err).await;
                        if let Ok(mut state) = shared_state_clone.write() {
                            state.finish("Operation failed or paused");
                        }
                        return;
                    }
                },
                _ => (None, None),
            };

            // Hosts first: fail before reporter spawns.
            let Some(hosts) = fetch_content_hosts(&client_clone, &tx, appid).await else {
                if let Ok(mut state) = shared_state_clone.write() {
                    state.finish("Operation failed or paused");
                }
                return;
            };

            if let Some(in_place) = &mut in_place
                && let Err(err) = in_place.begin(&shared_state_clone)
            {
                if let Ok(mut state) = shared_state_clone.write() {
                    state.finish("Operation failed or paused");
                }
                emit_failed_err(&tx, "update", &err).await;
                return;
            }

            // Periodically forward the live byte counters over the channel.
            spawn_progress_reporter(
                tx.clone(),
                shared_state_clone.clone(),
                if verify_mode {
                    DownloadProgressState::Verifying
                } else {
                    DownloadProgressState::Downloading
                },
            );

            let ctx = DepotLoopCtx {
                client: &client_clone,
                connection: &connection,
                tx: &tx,
                shared_state: &shared_state_clone,
            };
            // Zero grand total: per-depot accumulation.
            let opts = DepotLoopOpts {
                verify_mode,
                grand_total_bytes: 0,
                depot_sizes: HashMap::new(),
                trusted_files: Arc::default(),
                only_files: stage.as_ref().map(|stage| Arc::clone(&stage.changed)),
                quiet_abort: Arc::default(),
                manifests: stage.as_ref().map(|stage| &stage.manifests),
            };
            let dest = stage.as_ref().map_or(&install_root, |stage| &stage.dir);
            let (downloaded, takeover) = run_depot_loop_watched(
                &ctx,
                appid,
                selections,
                dest,
                &hosts,
                &opts,
                || match &stage {
                    Some(stage) => stage.steam_takeover(),
                    None => steam_downloading(&manifest_path).then_some(SteamTakeover::Downloading),
                },
            )
            .await;
            // Checked again: Steam closes next.
            let takeover = match &stage {
                Some(stage) if takeover.is_none() && downloaded.is_some() => stage.steam_takeover(),
                _ => takeover,
            };
            if let Some(takeover) = takeover {
                steam_took_over(stage, takeover, &game_name, &tx, &shared_state_clone).await;
                return;
            }
            let Some(successful_depots) = downloaded else {
                if let Ok(mut state) = shared_state_clone.write() {
                    state.finish("Operation failed or paused");
                }
                return;
            };

            if let Ok(mut state) = shared_state_clone.write() {
                state.is_downloading = false;
                state.status_text = "Operation complete".to_string();
            }

            if stage.is_none() && in_place.is_none() {
                emit_completed(&tx, "verify completed").await;
                return;
            }
            let installdir = install_root
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| sanitize_install_dir(&game_name));
            // Record the current build so Steam sees the install as up to date.
            let build_id =
                SteamClient::remote_buildid_static(&connection, appid, &active_branch).await;

            let (lease, stage) = match (stage, in_place) {
                (Some(stage), _) => {
                    if stage.current(build_id.as_deref()) {
                        let _ = tokio::task::spawn_blocking(move || stage.discard()).await;
                        emit_completed(&tx, "update completed").await;
                        return;
                    }
                    // Steam closes only now, to apply the update.
                    let what = format!("The update of {game_name}");
                    match stage.apply(&client_clone, &what, &successful_depots).await {
                        Ok(lease) => (lease, Some(stage)),
                        Err(err) => {
                            emit_failed_err(&tx, "update", &err).await;
                            return;
                        }
                    }
                }
                (None, Some(in_place)) => match in_place.finish(&install_root) {
                    Ok(lease) => (lease, None),
                    Err(err) => {
                        emit_failed_err(&tx, "update", &err).await;
                        return;
                    }
                },
                (None, None) => return,
            };
            let spec = AppManifestSpec {
                appid,
                game_name: &game_name,
                installdir: &installdir,
                installed_depots: successful_depots,
                buildid: build_id.as_deref(),
                fully_installed: true,
                pin_updates: false,
                language: None,
                platform_override: crate::steam_client::PlatformOverride::Keep,
                owner: client_clone.steam_id(),
            };
            if let Err(err) = lease.rewrite(&manifest_path, |old| {
                Ok(super::manifests::render_appmanifest(old, spec))
            }) {
                tracing::warn!("failed writing appmanifest for {appid}: {err:#}");
            }
            match stage {
                Some(stage) => stage.finish(lease).await,
                None => lease.finish(),
            }
            emit_completed(&tx, "update completed").await;
        });

        Ok(rx)
    }
}

/// An explicit Steam mode picks Valve's client.
pub(super) fn asks_for_valve_steam(
    user_config: Option<&crate::core::models::UserAppConfig>,
    config: &crate::core::config::LauncherConfig,
    steam_flag: bool,
    windows_build: bool,
) -> bool {
    use crate::core::models::SteamWinePolicy;
    use crate::launch::runners::wine_tkg::steam_mode::{SteamMode, resolve_steam_mode_for};
    let Some(user) = user_config else {
        return false;
    };
    // Steamworks games set `steam_flag` themselves.
    if user.steam_wine_policy != SteamWinePolicy::Enabled && !user.wants_host_steam {
        return false;
    }
    match resolve_steam_mode_for(user_config, config, steam_flag).0 {
        // Native games never run in Wine.
        SteamMode::InWineSteam => windows_build,
        SteamMode::HostBridge => true,
        SteamMode::Standalone => false,
    }
}

/// Refuse protected games in stand-in mode.
fn guard_stand_in(
    app: &LibraryGame,
    config: &mut crate::core::config::LauncherConfig,
    category_ids: Option<&[u32]>,
    force_native_engine: bool,
) -> Result<()> {
    use crate::launch::stand_in_guard::{self as guard, Verdict};
    if !guard::stand_in_applies(config, app.app_id, force_native_engine) {
        return Ok(());
    }
    let anticheats = app
        .install_path
        .as_deref()
        .map(|p| crate::compat::anticheat::detect(Path::new(p)))
        .unwrap_or_default();
    let found = guard::protections(category_ids, &anticheats);
    match guard::evaluate(app.app_id, found, config) {
        Verdict::Clear => Ok(()),
        Verdict::Allowed(found) => {
            tracing::warn!("{}", guard::allowed_warning(app.app_id, &app.name, &found));
            Ok(())
        }
        // Auto: normal launch instead.
        Verdict::Refused(found) if config.aureliaworks_auto => {
            config.aureliaworks = false;
            let labels = guard::labels(&found);
            let note =
                crate::launch::stand_in_auto::refused_fallback_note(app.app_id, &app.name, &labels);
            tracing::warn!("{note}");
            Ok(())
        }
        Verdict::Refused(found) => Err(crate::core::error::TypedError::new(
            crate::core::error::ErrorKind::AccessDenied,
            guard::refusal_message(app.app_id, &app.name, &found),
        )
        .into()),
    }
}

/// Surface the stand-in log summary.
fn report_stand_in_log(log: Option<&Path>, borrowed: bool) {
    #[cfg(target_os = "linux")]
    if let Some(log) = log {
        for line in crate::launch::steamworks_overlay::summarize_log_file(log, borrowed) {
            tracing::warn!("{line}");
        }
    }
    #[cfg(not(target_os = "linux"))]
    if let Some(log) = log {
        tracing::info!("stand-in log: {}", log.display());
    }
    #[cfg(not(target_os = "linux"))]
    let _ = borrowed;
}

/// Report Steam's takeover; downloads keep stage.
async fn steam_took_over(
    stage: Option<Stage>,
    takeover: SteamTakeover,
    game_name: &str,
    tx: &tokio::sync::mpsc::Sender<DownloadProgress>,
    shared_state: &Arc<std::sync::RwLock<crate::core::models::DownloadState>>,
) {
    tracing::info!("Steam took over {game_name} ({takeover:?})");
    if let Ok(mut state) = shared_state.write() {
        state.finish("Stopped for Steam");
    }
    if takeover != SteamTakeover::Downloading
        && let Some(stage) = stage
    {
        let _ = tokio::task::spawn_blocking(move || stage.discard()).await;
    }
    match takeover {
        SteamTakeover::Downloading => {
            let err = super::stage::steam_downloading_error(
                game_name,
                "Aurelia stopped its own download and keeps what it has",
            );
            emit_failed_err(tx, "update", &err).await;
        }
        SteamTakeover::Installed => {
            emit_completed(tx, "update completed: Steam installed the same build").await;
        }
        SteamTakeover::InstalledOther => {
            emit_failed(
                tx,
                format!(
                    "Steam updated {game_name} to another build while Aurelia was \
                     downloading; Aurelia dropped its download and changed nothing. \
                     Run the update again if it still needs one"
                ),
            )
            .await;
        }
    }
}
