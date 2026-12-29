//! Start a game the way `aurelia play` does.
//!
//! [`SteamClient::play_game`] runs an installed, up-to-date game. [`play`]
//! first checks the licence, installs a pinned build Steam swapped away,
//! updates the game and decides whether it needs Steam.

use crate::core::config::{load_launcher_config, load_user_configs};
use crate::core::error::{ErrorKind, TypedError, classify};
use crate::core::models::{DepotPlatform, LibraryGame, StandInSteamInstall, UserAppConfig};
use crate::launch::linux_runtime::RuntimeEvent;
use crate::launch::shaders::ShaderEvent;
use crate::launch::shaders::replays::ReplayGuard;
use crate::library::account::{find_game, require_licence, steam_wanted, steam_wanted_text};
use crate::library::install::{InstallEvent, InstallGuard, InstallRequest, drive, install};
use crate::steam_client::SteamClient;
use anyhow::{Context, Result, bail};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Simple indicators of unsupported launch option functionality in Aurelia.
pub const LAUNCH_OPT_UNSUPPORTED: [&str; 6] = ["[", "]=", "${", "$(", "[@]", "[*]"];

/// Which Steam client a launch uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteamMode {
    /// The Steam-Wine client.
    Wine,
    /// Bridge to the host Steam client.
    Host,
    /// Standalone, no Steam client.
    None,
}

/// What to launch, and how.
///
/// The default runs the installed build as configured.
#[derive(Debug, Clone, Default)]
pub struct PlayRequest {
    pub app_id: u32,
    /// Run this platform's build.
    pub platform: Option<DepotPlatform>,
    /// Proton or Wine build to run with.
    pub proton: Option<String>,
    /// Windows host only: no Proton layer.
    pub windows: bool,
    /// Linux only: luxtorpeda's native engine.
    pub native_engine: bool,
    /// Linux only: run through umu-launcher.
    pub umu: bool,
    pub umu_request: crate::compat::umu::UmuRequest,
    /// Launch script instead of the game's own.
    pub script: Option<PathBuf>,
    /// Run no launch script.
    pub no_script: bool,
    /// Run with the host Steam client.
    pub steam: bool,
    /// Decides `steam` when set.
    pub steam_mode: Option<SteamMode>,
    /// Stand-in Steam install override.
    pub steam_install: Option<StandInSteamInstall>,
    /// Skip the ticket check once.
    pub no_ticket_check: bool,
    /// Launch option ID.
    pub launch_option: Option<String>,
    /// Appended to the game's arguments.
    pub extra_args: Vec<String>,
    /// Stand-in `GetLaunchCommandLine` text.
    pub launch_command_line: Option<String>,
    /// Don't replay Vulkan shaders first.
    pub skip_shaders: bool,
    /// Wait for the in-Wine Steam's launch.
    pub launch_timeout: Option<Duration>,
    /// Launch the installed build. Family-Shared games update anyway.
    pub no_update: bool,
}

/// What [`play`] reports before and during a launch.
#[derive(Debug, Clone)]
pub enum PlayEvent {
    /// The in-Wine Steam launches it.
    ///
    /// `own_library`: it is installed there, so Aurelia's settings don't apply.
    InWineSteam {
        name: String,
        own_library: bool,
    },
    /// What a slow step is doing.
    Status(String),
    /// Reinstalling the pinned build.
    PlatformInstall {
        platform: DepotPlatform,
        /// `started`, `finished` or `failed`.
        state: &'static str,
    },
    /// Update found; its progress follows.
    UpdateStarted {
        name: String,
        required: bool,
    },
    /// Progress of either install.
    Install(Box<InstallEvent>),
    /// The game uses Steam. Without `host_steam` none is installed.
    SteamWanted {
        host_steam: bool,
        message: String,
    },
    /// Something the user should know.
    Warning(String),
    /// Starting. `steam_forced`: why Steam starts although not asked for.
    Launching {
        name: String,
        steam_forced: Option<&'static str>,
    },
    /// The Proton build used, or native.
    Target {
        proton: Option<String>,
    },
    Shaders(ShaderEvent),
    Runtime(RuntimeEvent),
}

/// Receives [`PlayEvent`]s, from any thread.
pub type OnPlayEvent = Arc<dyn Fn(PlayEvent) + Send + Sync>;

/// A game that ran and exited.
#[derive(Debug, Clone)]
pub struct PlayOutcome {
    pub app_id: u32,
    pub name: String,
    /// Handed to the in-Wine Steam.
    pub in_wine_steam: bool,
    /// Why Steam started although not asked for.
    pub steam_forced: Option<&'static str>,
}

/// Default in-Wine Steam launch wait.
const DEFAULT_LAUNCH_TIMEOUT: Duration = Duration::from_secs(300);

/// Steam mode of a Windows build on macOS.
///
/// Steam in Wine ignores `--proton`.
#[cfg(any(target_os = "macos", test))]
fn mac_steam_mode(mode: Option<SteamMode>, proton: bool) -> Result<SteamMode> {
    match mode {
        Some(SteamMode::Wine) if proton => bail!(
            "--proton can't be combined with `--steam-mode wine` on macOS: the Steam-Wine \
             client runs the game with its own runner; use `--steam-mode none`"
        ),
        None if proton => Ok(SteamMode::None),
        None | Some(SteamMode::Wine) => Ok(SteamMode::Wine),
        Some(SteamMode::None) => Ok(SteamMode::None),
        Some(SteamMode::Host) => bail!(
            "Windows builds on macOS run through the Steam-Wine client or standalone; \
             use `--steam-mode wine` or `--steam-mode none`"
        ),
    }
}

/// Fail before a launch when the Steam-Wine client is not ready.
#[cfg(target_os = "macos")]
async fn ensure_master_steam_wine() -> Result<()> {
    let config = load_launcher_config().await?;
    if config.steam_wine_runner.as_os_str().is_empty() {
        bail!(
            "{}",
            crate::core::runner::steam_wine_runner_unset_msg("launching")
        );
    }
    if crate::core::steam_host::get_master_steam_config()
        .steam_exe
        .is_none()
    {
        bail!("the Steam-Wine client is not installed; run `aurelia steam-wine install` first");
    }
    Ok(())
}

/// Platform pinned by `config game --platform`.
pub async fn pinned_platform(app_id: u32) -> Result<Option<DepotPlatform>> {
    // Steam only swaps builds on Linux.
    if DepotPlatform::host() != DepotPlatform::Linux {
        return Ok(None);
    }
    let config = load_launcher_config().await?;
    let preference = config
        .game_configs
        .get(&app_id)
        .and_then(|c| c.platform_preference.as_deref());
    Ok(match preference {
        Some("linux") => Some(DepotPlatform::Linux),
        Some("windows") => Some(DepotPlatform::Windows),
        _ => None,
    })
}

/// Install a just-pinned build if Steam swapped it.
///
/// Returns whether anything was installed.
pub async fn install_pinned(
    client: &mut SteamClient,
    app_id: u32,
    on_event: &OnPlayEvent,
) -> Result<bool> {
    let Some(wanted) = pinned_platform(app_id).await? else {
        return Ok(false);
    };
    let mut game = find_game(client, app_id).await?;
    if !game.is_installed || game.from_windows_steam {
        return Ok(false);
    }
    if pinned_state(client, &game, wanted).await? != crate::steam_client::PinnedBuild::Swapped {
        return Ok(false);
    }
    ensure_pinned_build(client, &mut game, wanted, false, on_event).await?;
    Ok(true)
}

/// Pinned build state from Steam's metadata.
async fn pinned_state(
    client: &mut SteamClient,
    game: &LibraryGame,
    wanted: DepotPlatform,
) -> Result<crate::steam_client::PinnedBuild> {
    let (options, installed) = client
        .get_product_info(game)
        .await
        .with_context(|| format!("failed to load launch options for app {}", game.app_id))?;
    Ok(crate::steam_client::pinned_build_state(
        &options, game, installed, wanted,
    ))
}

/// Make the pinned build launchable, or fail.
///
/// A build Steam swapped away is installed again.
async fn ensure_pinned_build(
    client: &mut SteamClient,
    game: &mut LibraryGame,
    wanted: DepotPlatform,
    no_update: bool,
    on_event: &OnPlayEvent,
) -> Result<()> {
    use crate::steam_client::{PinnedBuild, build_not_installed};
    let app_id = game.app_id;
    match pinned_state(client, game, wanted).await? {
        PinnedBuild::Ready => return Ok(()),
        PinnedBuild::Swapped if !no_update => {}
        _ => return Err(build_not_installed(app_id, wanted)),
    }

    let message = format!(
        "{} is pinned to its {} build, but another build is installed; installing it ...",
        game.name,
        wanted.as_str()
    );
    let announce = |state| {
        on_event(PlayEvent::PlatformInstall {
            platform: wanted,
            state,
        })
    };
    on_event(PlayEvent::Status(message));
    announce("started");
    // Same library as the current install.
    let library = game
        .install_path
        .as_deref()
        .and_then(|path| {
            crate::core::paths::library_from_install_path(std::path::Path::new(path), app_id)
        })
        .map(|root| root.to_string_lossy().into_owned());
    let request = InstallRequest {
        app_id,
        platform: Some(wanted),
        // Steam would undo the swap otherwise.
        restart_steam: true,
        library,
        on_disk: 0,
        auto_attempts: 0,
        language: None,
        steam_deck: false,
        dlcs: crate::steam_client::DlcSelection::All,
        state: std::sync::Arc::default(),
    };
    let mut installer = client.clone().with_steam_restart(true);
    let installed = install(&mut installer, request, &mut |e| {
        on_event(PlayEvent::Install(Box::new(e)))
    })
    .await;
    announce(if installed.is_ok() {
        "finished"
    } else {
        "failed"
    });
    installed.with_context(|| format!("failed to install the {} build", wanted.as_str()))?;

    *game = find_game(client, app_id).await?;
    match pinned_state(client, game, wanted).await? {
        PinnedBuild::Ready => Ok(()),
        _ => Err(build_not_installed(app_id, wanted)),
    }
}

/// Resolve platform defaults and refuse impossible requests.
///
/// [`play`] does this too; earlier, it needs no login.
pub async fn check_request(request: &mut PlayRequest) -> Result<()> {
    request.umu |= request.umu_request.is_set();
    let linux_target = request.platform == Some(DepotPlatform::Linux);
    if linux_target && request.proton.is_some() {
        bail!("--platform linux runs the native build; it can't be combined with --proton");
    }
    // macOS: Steam in Wine or standalone.
    #[cfg(target_os = "macos")]
    if request.platform == Some(DepotPlatform::Windows) {
        request.steam_mode = Some(mac_steam_mode(
            request.steam_mode,
            request.proton.is_some(),
        )?);
        if request.steam_mode == Some(SteamMode::Wine) {
            ensure_master_steam_wine().await?;
        }
    }
    if request.native_engine && !cfg!(target_os = "linux") {
        bail!("--native-engine (luxtorpeda) is only available on Linux");
    }
    if request.umu && !cfg!(target_os = "linux") {
        bail!("--umu (umu-launcher) is only available on Linux");
    }
    if request.proton.is_some() && !cfg!(any(target_os = "linux", target_os = "macos")) {
        bail!(
            "--proton is only available on Linux and macOS; on Windows games run natively, so omit it"
        );
    }
    if linux_target && !cfg!(target_os = "linux") {
        bail!("--platform linux runs the native Linux build, which only runs on Linux");
    }
    if request.steam_mode == Some(SteamMode::Wine) && !crate::core::runner::STEAM_WINE_SUPPORTED {
        bail!(
            "--steam-mode wine: {}",
            crate::core::runner::steam_wine_unsupported_msg()
        );
    }
    // `--windows` runs the executable directly with no Proton/Wine layer, which
    // can only work on a Windows host. On Linux a Windows PE can't be exec'd
    // natively (it fails with "Permission denied"), so reject it up front and
    // point the user at the default Proton path.
    if request.windows && !cfg!(target_os = "windows") {
        bail!(
            "--windows runs the game with no Proton/Wine layer and only works on a Windows host; \
             on Linux omit it (optionally pass --proton <runner>) to run the game through Proton"
        );
    }
    Ok(())
}

/// Run a game and wait until it exits.
///
/// Checks the licence, installs the pinned build and any update, then
/// launches. Dropping the future does not stop a running game.
pub async fn play(
    client: &mut SteamClient,
    mut request: PlayRequest,
    on_event: OnPlayEvent,
) -> Result<PlayOutcome> {
    check_request(&mut request).await?;
    let PlayRequest {
        app_id,
        platform,
        proton,
        windows,
        native_engine,
        umu,
        umu_request,
        script,
        no_script,
        steam,
        steam_mode,
        steam_install,
        no_ticket_check,
        launch_option,
        extra_args,
        launch_command_line,
        skip_shaders,
        launch_timeout,
        no_update,
    } = request;
    #[cfg(target_os = "macos")]
    let (mut platform, mut steam_mode) = (platform, steam_mode);
    let linux_target = platform == Some(DepotPlatform::Linux);
    // Steam mode decides --steam.
    let steam = match steam_mode {
        Some(SteamMode::Host) => true,
        Some(SteamMode::None) => false,
        _ => steam,
    };
    let launch_timeout = launch_timeout.unwrap_or(DEFAULT_LAUNCH_TIMEOUT);
    let mut game = find_game(client, app_id).await?;

    // A game whose only local copy lives in the Steam-Wine client's own library
    // (installed through the in-Wine Steam itself — the only route for Family-Shared
    // titles Aurelia can't download) can't be run through the Proton pipeline: its
    // Steamworks handshake needs the full context only the running Steam client sets
    // up. Hand it to the in-Wine Steam, exactly as launching it from that Steam's GUI
    // does. Its updates are the in-Wine Steam's responsibility, so skip Aurelia's
    // pre-launch update flow (the game isn't in Aurelia's library to update anyway).
    if game.from_windows_steam {
        return play_in_wine_steam(
            &game,
            true,
            launch_option.is_some(),
            launch_timeout,
            &on_event,
        )
        .await;
    }

    // Steam must confirm the licence.
    require_licence(client, &mut game).await?;

    // Otherwise the spawn fails on the missing directory with a raw OS error.
    if !game.is_installed {
        bail!(
            "{} is not installed — install it with `aurelia install {app_id}`",
            game.name
        );
    }

    // Plain `play`: same choice for Windows builds.
    #[cfg(target_os = "macos")]
    if platform.is_none() {
        let install_path = game.install_path.as_deref().unwrap_or_default();
        if crate::library::platform::detect_installed_platform(install_path).as_deref()
            == Some(DepotPlatform::Windows.as_str())
        {
            steam_mode = Some(mac_steam_mode(steam_mode, proton.is_some())?);
            if steam_mode == Some(SteamMode::Wine) {
                ensure_master_steam_wine().await?;
            }
            platform = Some(DepotPlatform::Windows);
        }
    }

    // macOS: a host-installed Windows build can be handed to the in-Wine Steam
    // client, which provides the Steamworks/DRM context Steam games expect.
    #[cfg(target_os = "macos")]
    if platform == Some(DepotPlatform::Windows) && steam_mode == Some(SteamMode::Wine) {
        let (options, _) = client
            .get_product_info(&game)
            .await
            .with_context(|| format!("failed to load launch options for app {app_id}"))?;
        crate::steam_client::require_windows_build(&options, &game)?;
        return play_in_wine_steam(
            &game,
            false,
            launch_option.is_some(),
            launch_timeout,
            &on_event,
        )
        .await;
    }

    // Reject bad entries before any update.
    if let Some(id) = launch_option.as_deref() {
        use crate::steam_client::LaunchTarget;
        let required = match platform {
            Some(DepotPlatform::Linux) => Some((LaunchTarget::NativeLinux, "--platform linux")),
            Some(DepotPlatform::Windows) => {
                Some((LaunchTarget::WindowsProton, "--platform windows"))
            }
            Some(DepotPlatform::Macos) => None,
            None if proton.is_some() => Some((LaunchTarget::WindowsProton, "--proton")),
            None if cfg!(target_os = "windows") => {
                Some((LaunchTarget::WindowsProton, "a Windows host"))
            }
            None => None,
        };
        let (options, _) = client
            .get_product_info(&game)
            .await
            .with_context(|| format!("failed to load launch options for app {app_id}"))?;
        let entry = crate::steam_client::find_launch_option(&options, id)?;
        crate::steam_client::check_launch_option_target(entry, required)?;
    }
    // No silent fallback to Linux.
    if matches!(platform, Some(DepotPlatform::Windows)) && game.is_installed {
        let (options, _) = client
            .get_product_info(&game)
            .await
            .with_context(|| format!("failed to load launch options for app {app_id}"))?;
        crate::steam_client::require_windows_build(&options, &game)?;
    }

    // `config game --platform`: that build only.
    let pinned = match platform {
        Some(_) => None,
        None => pinned_platform(app_id).await?,
    };
    if let Some(wanted) = pinned {
        ensure_pinned_build(client, &mut game, wanted, no_update, &on_event).await?;
    }

    // Family-Shared games are pinned to the owner's current build — a stale
    // install simply won't launch — so for them the pre-launch update is
    // *required*, not best-effort: any failure aborts the launch (running the old
    // build would just fail cryptically) and `--no-update` is ignored.
    let update_required = game.is_installed && game.is_family_shared;

    // Pull the latest build before launching. For owned games this is best-effort
    // (a failed check/download must not stop the user playing what's installed);
    // for Family-Shared games it is mandatory (see above).
    if game.is_installed && (!no_update || update_required) {
        if let Err(e) = client
            .check_for_updates(std::slice::from_mut(&mut game))
            .await
        {
            if update_required {
                bail!(
                    "could not verify the latest build for Family-Shared game {} ({e:#}); \
                     it must be up to date to launch",
                    game.name
                );
            }
            tracing::warn!("pre-launch update check failed ({e:#}); launching current version");
        }
        if game.update_available {
            match update_before_launch(client, &game, update_required, &on_event).await {
                PreLaunch::Updated => {}
                PreLaunch::SteamOpen if update_required => {
                    return Err(TypedError::new(
                        ErrorKind::SteamRunning,
                        format!(
                            "required update for Family-Shared game {} can't install while \
                             Steam is running; close Steam or run `aurelia update {app_id} -r` \
                             first",
                            game.name
                        ),
                    )
                    .into());
                }
                PreLaunch::SteamOpen => {
                    let warning = format!(
                        "Skipping the update for {} because Steam is running. Close Steam or \
                         run `aurelia update {app_id} -r` to install it.",
                        game.name
                    );
                    on_event(PlayEvent::Warning(warning));
                }
                PreLaunch::Failed(e) if update_required => bail!(
                    "required update for Family-Shared game {} failed ({e:#}); it can't \
                     launch until updated",
                    game.name
                ),
                PreLaunch::Failed(e) => {
                    tracing::warn!("pre-launch update failed ({e:#}); launching current version")
                }
            }
        }
    }

    // Steamworks games default to Steam.
    let wanted = if steam_mode.is_none() && !steam {
        steam_wanted(&game).await
    } else {
        None
    };
    let host_steam = crate::core::steam_host::host_steam_client_path().is_some();
    let steam = steam || (wanted.is_some() && host_steam);
    // The stand-in answers Steamworks itself.
    let wanted = match wanted {
        Some(_) if stand_in_expected().await? => None,
        other => other,
    };
    if let Some(reason) = wanted {
        let what = steam_wanted_text(reason);
        let message = if host_steam {
            format!(
                "{} uses {what}; starting Steam for it (`--steam-mode none` launches without)",
                game.name
            )
        } else {
            format!(
                "{} uses {what} and may need the Steam client, which is not installed",
                game.name
            )
        };
        tracing::info!(appid = app_id, reason, "{message}");
        on_event(PlayEvent::SteamWanted {
            host_steam,
            message,
        });
    }

    // Warn-only headless DRM ownership preflight.
    if !steam && game.is_owned && !game.is_family_shared && !client.is_offline() {
        let probe = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            client.ownership_ticket(app_id),
        )
        .await;
        match probe {
            Ok(Ok(_)) => {
                tracing::info!(appid = app_id, "DRM preflight: ownership ticket issued");
            }
            Ok(Err(e)) => {
                let warning = format!(
                    "Steam issued no ownership ticket for {} ({e:#}). If the game uses \
                     Steam DRM it may not start standalone — try `aurelia play {app_id} --steam`.",
                    game.name
                );
                on_event(PlayEvent::Warning(warning));
            }
            Err(_) => {
                tracing::warn!(appid = app_id, "DRM preflight timed out; launching anyway");
            }
        }
    }

    // Proton/Wine is Linux-only; on Windows we always run the game natively.
    let force_windows = windows || cfg!(target_os = "windows");

    let launcher_config = load_launcher_config().await?;
    let game_cfg = launcher_config.game_configs.get(&app_id);
    let forced_proton = game_cfg
        .and_then(|c| c.forced_proton_version.clone())
        .filter(|_| !linux_target);
    let platform_preference = match platform {
        Some(DepotPlatform::Linux) => Some("linux"),
        Some(DepotPlatform::Windows) => Some("windows"),
        Some(DepotPlatform::Macos) => None,
        None => game_cfg.and_then(|c| c.platform_preference.as_deref()),
    };
    let prefers_windows = platform_preference == Some("windows");
    let prefers_linux = platform_preference == Some("linux") && !force_windows;

    // Resolution order: explicit `--proton` flag → the game's stored version →
    // (when the game targets Windows) the global default. None means run natively.
    let proton_path = proton.or(forced_proton).or_else(|| {
        #[cfg(target_os = "macos")]
        if prefers_windows && !launcher_config.steam_wine_runner.as_os_str().is_empty() {
            return Some(
                launcher_config
                    .steam_wine_runner
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        prefers_windows.then(|| launcher_config.proton_version.clone())
    });

    let user_configs = load_user_configs().await?;
    let mut user_config = user_configs.get(&app_id).cloned();
    if let Some(mode) = steam_mode {
        apply_steam_mode(user_config.get_or_insert_with(Default::default), mode);
    }
    if no_ticket_check {
        user_config
            .get_or_insert_with(Default::default)
            .skip_ticket_check = true;
    }
    if let Some(install) = steam_install {
        user_config
            .get_or_insert_with(Default::default)
            .stand_in_steam_install = Some(install);
    }
    if !extra_args.is_empty() {
        let cfg = user_config.get_or_insert_with(Default::default);
        cfg.extra_args = extra_args;
    }
    if let Some(line) = launch_command_line.filter(|l| !l.is_empty()) {
        let env = crate::launch::LAUNCH_COMMAND_LINE_ENV;
        let cfg = user_config.get_or_insert_with(Default::default);
        cfg.env_variables.insert(env.into(), line);
    } else {
        let cfg = user_config.get_or_insert_with(Default::default);
        if launcher_config.steam_launch_options_fallback && cfg.launch_options.is_empty() {
            let old_store = crate::library::local_library::scan_for_local_launch_options().await?;
            let config = old_store.get(&app_id).cloned().unwrap_or_default();
            if config.steam_launch_options {
                cfg.steam_launch_options = config.steam_launch_options;
                cfg.launch_options = config.launch_options;
            }
        }
        if LAUNCH_OPT_UNSUPPORTED
            .iter()
            .any(|pattern| cfg.launch_options.contains(pattern))
        {
            tracing::warn!(
                "Aurelia cannot parse the launch options provided; launching with default options."
            );
            cfg.launch_options.clear();
        } else if cfg.steam_launch_options {
            tracing::info!("Launching with local Steam launch options...")
        }
    }
    let user_config = user_config.as_ref();

    // Report a silently overridden mode.
    let steam_forced = (!steam)
        .then(|| crate::steam_client::forced_steam_reason(&game))
        .flatten();
    if let Some(reason) = steam_forced {
        tracing::warn!(
            appid = app_id,
            "launching {} with Steam despite the requested mode ({reason})",
            game.name
        );
    }
    on_event(PlayEvent::Launching {
        name: game.name.clone(),
        steam_forced,
    });
    let announce = Arc::clone(&on_event);
    let announce_target = move |proton: Option<&str>| {
        announce(PlayEvent::Target {
            proton: proton.map(str::to_string),
        })
    };
    let (on_shaders, on_runtime) = (Arc::clone(&on_event), Arc::clone(&on_event));
    let (_replay, shader_cancel) = ReplayGuard::register(app_id);
    client
        .play_game(
            &game,
            proton_path.as_deref(),
            user_config,
            launch_option.as_deref(),
            Some(&announce_target),
            crate::steam_client::LaunchFlags {
                force_windows,
                force_native_engine: native_engine,
                force_umu: umu,
                umu: umu_request,
                launch_script_override: script,
                disable_launch_script: no_script,
                steam_enabled: steam,
                prefer_native_target: prefers_linux,
                shaders: crate::launch::shaders::ShaderLaunch {
                    skip: skip_shaders,
                    on_event: Some(Arc::new(move |e| on_shaders(PlayEvent::Shaders(e)))),
                    cancel: shader_cancel,
                },
                on_runtime: Some(Arc::new(move |e| on_runtime(PlayEvent::Runtime(e)))),
                on_cloud: None,
            },
        )
        .await
        .with_context(|| format!("failed to launch {}", game.name))?;
    Ok(PlayOutcome {
        app_id,
        name: game.name,
        in_wine_steam: false,
        steam_forced,
    })
}

/// Hand `game` to the in-Wine Steam.
async fn play_in_wine_steam(
    game: &LibraryGame,
    own_library: bool,
    option_chosen: bool,
    timeout: Duration,
    on_event: &OnPlayEvent,
) -> Result<PlayOutcome> {
    if option_chosen {
        tracing::warn!("in-Wine Steam picks the launch option itself; ignoring --launch-option");
    }
    let launcher_config = load_launcher_config().await?;
    on_event(PlayEvent::InWineSteam {
        name: game.name.clone(),
        own_library,
    });
    let status = |message: &str| on_event(PlayEvent::Status(message.to_string()));
    crate::launch::launch_game_via_master_steam(
        &launcher_config,
        game.app_id,
        std::path::Path::new(game.install_path.as_deref().unwrap_or_default()),
        timeout,
        Some(&status),
    )
    .await
    .with_context(|| format!("failed to launch {} via the in-Wine Steam", game.name))?;
    Ok(PlayOutcome {
        app_id: game.app_id,
        name: game.name.clone(),
        in_wine_steam: true,
        steam_forced: None,
    })
}

/// How `play`'s update went.
enum PreLaunch {
    Updated,
    /// Skipped or refused, as Steam is running.
    SteamOpen,
    Failed(anyhow::Error),
}

/// Install the update `play` found, announcing it only once it has started.
async fn update_before_launch(
    client: &SteamClient,
    game: &LibraryGame,
    required: bool,
    on_event: &OnPlayEvent,
) -> PreLaunch {
    // The update would apply only once Steam closes, after the whole download.
    if SteamClient::steam_is_running() {
        return PreLaunch::SteamOpen;
    }
    let updated = async {
        // Registered, so another task can stop it.
        let (_guard, state) = InstallGuard::begin(game.app_id)?;
        let rx = client.update_game(game.app_id, state).await?;
        on_event(PlayEvent::UpdateStarted {
            name: game.name.clone(),
            required,
        });
        drive(rx, &mut |e| on_event(PlayEvent::Install(Box::new(e))))
            .await
            .map(drop)
    };
    match updated.await {
        Ok(()) => PreLaunch::Updated,
        Err(e) if classify(&e).kind == ErrorKind::SteamRunning => PreLaunch::SteamOpen,
        Err(e) => PreLaunch::Failed(e),
    }
}

/// Force a Steam mode via policy.
fn apply_steam_mode(cfg: &mut UserAppConfig, mode: SteamMode) {
    use crate::core::models::SteamWinePolicy;
    cfg.wants_host_steam = matches!(mode, SteamMode::Host);
    cfg.steam_wine_policy = match mode {
        SteamMode::Wine => SteamWinePolicy::Enabled,
        SteamMode::Host | SteamMode::None => SteamWinePolicy::Disabled,
    };
}

/// Would this launch use the stand-in?
async fn stand_in_expected() -> Result<bool> {
    let mut config = load_launcher_config().await?;
    crate::launch::stand_in_auto::apply(
        &mut config,
        crate::core::steam_host::is_steam_running,
        crate::launch::stand_in_auto::installed,
    );
    Ok(crate::launch::stand_in_guard::os_supported() && config.aureliaworks)
}

#[cfg(test)]
mod tests;
