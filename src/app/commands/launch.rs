//! `launch` command handlers.

use crate::app::output::table::Table;
use aurelia::compat::proc_admin;

use crate::app::commands::common::*;
use crate::app::commands::replays::ReplayGuard;

use crate::app::cli::{PlatformArg, StandInInstallArg, SteamModeArg};
use anyhow::{Context, Result, bail};
use aurelia::core::config::load_launcher_config;
use aurelia::core::config::load_user_configs;
use aurelia::core::error::{ErrorKind, TypedError, classify};
use aurelia::core::models::{DepotPlatform, DownloadState, LibraryGame};
use aurelia::steam_client::SteamClient;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

/// Simple indicators of unsupported launch option functionality in Aurelia.
pub(crate) const LAUNCH_OPT_UNSUPPORTED: [&str; 6] = ["[", "]=", "${", "$(", "[@]", "[*]"];

/// One-off `play` target overrides.
pub(crate) struct PlayTarget {
    pub(crate) platform: Option<PlatformArg>,
    pub(crate) steam_mode: Option<SteamModeArg>,
    /// Stand-in Steam install override.
    pub(crate) steam_install: Option<StandInInstallArg>,
    /// Skip the ticket check once.
    pub(crate) no_ticket_check: bool,
    pub(crate) launch_option: Option<String>,
    /// Appended to the game's arguments.
    pub(crate) extra_args: Vec<String>,
    /// Stand-in `GetLaunchCommandLine` text.
    pub(crate) launch_command_line: Option<String>,
}

/// `play` options for start-up waits.
pub(crate) struct PlayWait {
    pub(crate) skip_shaders: bool,
    pub(crate) launch_timeout: Option<u64>,
}

/// Default in-Wine Steam launch wait.
const DEFAULT_LAUNCH_TIMEOUT_SECS: u64 = 300;

/// Steam mode of a Windows build on macOS.
///
/// Steam in Wine ignores `--proton`.
#[cfg(any(target_os = "macos", test))]
fn mac_steam_mode(mode: Option<SteamModeArg>, proton: bool) -> Result<SteamModeArg> {
    match mode {
        Some(SteamModeArg::Wine) if proton => bail!(
            "--proton can't be combined with `--steam-mode wine` on macOS: the Steam-Wine \
             client runs the game with its own runner; use `--steam-mode none`"
        ),
        None if proton => Ok(SteamModeArg::None),
        None | Some(SteamModeArg::Wine) => Ok(SteamModeArg::Wine),
        Some(SteamModeArg::None) => Ok(SteamModeArg::None),
        Some(SteamModeArg::Host) => bail!(
            "Windows builds on macOS run through the Steam-Wine client or standalone; \
             use `--steam-mode wine` or `--steam-mode none`"
        ),
    }
}

/// macOS has no host-Steam bridge.
fn mac_launch_target(id: &str) -> bool {
    id != "windows-host"
}

/// Fail before a launch when the Steam-Wine client is not ready.
#[cfg(target_os = "macos")]
async fn ensure_master_steam_wine() -> Result<()> {
    let config = load_launcher_config().await?;
    if config.steam_wine_runner.as_os_str().is_empty() {
        bail!(
            "{}",
            aurelia::core::runner::steam_wine_runner_unset_msg("launching")
        );
    }
    if aurelia::core::steam_host::get_master_steam_config()
        .steam_exe
        .is_none()
    {
        bail!("the Steam-Wine client is not installed; run `aurelia steam-wine install` first");
    }
    Ok(())
}

/// Prints shader replay progress.
/// Report Steam Linux Runtime events.
fn runtime_reporter(json: bool) -> aurelia::launch::linux_runtime::RuntimeEventFn {
    use aurelia::launch::linux_runtime::RuntimeEvent;
    // Four updates a second at most.
    let last = std::sync::Mutex::new(None::<std::time::Instant>);
    Arc::new(move |event: RuntimeEvent| {
        if let RuntimeEvent::Progress { .. } = event {
            let mut last = last.lock().unwrap_or_else(|p| p.into_inner());
            let now = std::time::Instant::now();
            if last.is_some_and(|t| now.duration_since(t).as_millis() < 250) {
                return;
            }
            *last = Some(now);
        }
        if let RuntimeEvent::Host { reason } = event {
            let text = aurelia::launch::linux_runtime::host_reason_text(reason);
            if json {
                eprint_json_line(&serde_json::json!({
                    "event": "linux_runtime",
                    "state": "host",
                    "reason": reason,
                    "message": text,
                }));
            } else {
                cli_eprintln!(
                    "Running on the host, not in a Steam Linux Runtime container: {text}"
                );
            }
            return;
        }
        let (state, runtime) = match &event {
            RuntimeEvent::Installing(r) => ("installing", *r),
            RuntimeEvent::Progress { runtime, .. } => ("progress", *runtime),
            RuntimeEvent::Installed(r) => ("installed", *r),
            RuntimeEvent::InstallFailed { runtime, .. } => ("install_failed", *runtime),
            RuntimeEvent::Applied(r) => ("applied", *r),
            RuntimeEvent::Host { .. } => return,
        };
        if json {
            let mut value = serde_json::json!({
                "event": "linux_runtime",
                "state": state,
                "runtime": runtime.name(),
                "name": runtime.display_name(),
                "runtime_app_id": runtime.app_id(),
            });
            match &event {
                RuntimeEvent::Progress { done, total, .. } => {
                    value["bytes_downloaded"] = (*done).into();
                    value["total_bytes"] = (*total).into();
                    value["percent"] = percent_of(*done, *total).into();
                }
                RuntimeEvent::InstallFailed { error, .. } => value["error"] = error.clone().into(),
                _ => {}
            }
            eprint_json_line(&value);
            return;
        }
        let name = runtime.display_name();
        match event {
            RuntimeEvent::Installing(_) => cli_eprintln!("Installing {name} ..."),
            RuntimeEvent::Progress { .. } => {}
            RuntimeEvent::Installed(_) => cli_eprintln!("Installed {name}"),
            RuntimeEvent::InstallFailed { error, .. } => {
                cli_eprintln!("Could not install {name}: {error}")
            }
            RuntimeEvent::Applied(_) => cli_eprintln!("Running in {name}"),
            RuntimeEvent::Host { .. } => {}
        }
    })
}

fn shader_reporter(
    json: bool,
    app_id: u32,
    in_play: bool,
) -> aurelia::launch::shaders::ShaderProgressFn {
    use aurelia::launch::shaders::ShaderEvent;
    // Four updates a second at most.
    let last = std::sync::Mutex::new(None::<std::time::Instant>);
    Arc::new(move |event: ShaderEvent| {
        if let ShaderEvent::Progress { .. } = event {
            let mut last = last.lock().unwrap_or_else(|p| p.into_inner());
            let now = std::time::Instant::now();
            if last.is_some_and(|t| now.duration_since(t).as_millis() < 250) {
                return;
            }
            *last = Some(now);
        }
        if json {
            let value = match &event {
                ShaderEvent::Started { databases } => {
                    serde_json::json!({ "event": "shaders", "state": "started", "databases": databases })
                }
                ShaderEvent::Progress { done, total } => serde_json::json!({
                    "event": "shaders", "state": "processing", "done": done, "total": total,
                    "percent": percent_of(*done, *total),
                }),
                ShaderEvent::Finished { done, total } => serde_json::json!({
                    "event": "shaders", "state": "finished", "done": done, "total": total,
                }),
                ShaderEvent::Skipped(reason) => {
                    serde_json::json!({ "event": "shaders", "state": "skipped", "reason": reason })
                }
            };
            eprint_json_line(&value);
            return;
        }
        match event {
            ShaderEvent::Started { databases } => cli_eprintln!(
                "Processing Vulkan shaders ({databases} pipeline cache{}){}",
                if databases == 1 { "" } else { "s" },
                if in_play {
                    format!(" — skip with `aurelia shaders {app_id} --skip`")
                } else {
                    String::new()
                }
            ),
            ShaderEvent::Progress { done, total } => cli_eprint!(
                "\r  Processing Vulkan shaders: {done} / {total} ({:.1}%)   ",
                percent_of(done, total)
            ),
            ShaderEvent::Finished { .. } => cli_eprintln!("\r  Vulkan shaders processed.{:30}", ""),
            // Quiet unless asked.
            ShaderEvent::Skipped(reason) => tracing::info!("shader pre-caching skipped: {reason}"),
        }
    })
}

/// `aurelia shaders <app_id>`: replay on demand.
pub(crate) async fn cmd_shaders(app_id: u32, force: bool, json: bool) -> Result<()> {
    use aurelia::launch::shaders::{self, ShaderEvent};
    if !cfg!(target_os = "linux") {
        bail!("Vulkan shader pre-caching is only needed on Linux");
    }
    let mut client = authed_client().await?;
    let game = find_game(&mut client, app_id).await?;
    let Some(install) = game.install_path.as_deref().filter(|_| game.is_installed) else {
        bail!(
            "{} is not installed — install it with `aurelia install {app_id}`",
            game.name
        );
    };
    let Some(dir) = shaders::shader_cache_dir(std::path::Path::new(install), app_id) else {
        bail!(
            "{} isn't in a Steam library, so it has no shader cache",
            game.name
        );
    };
    let env = shaders::cache_env(&dir)
        .into_iter()
        .map(|(k, v)| (k.to_string(), std::env::var(k).unwrap_or(v)))
        .collect();
    let reporter = shader_reporter(json, app_id, false);
    let (_replay, cancel) = ReplayGuard::register(app_id);
    let outcome = shaders::precache(&dir, &env, force, Some(&reporter), &cancel).await?;
    let (status, done, total, reason) = match &outcome {
        ShaderEvent::Finished { done, total } => ("processed", *done, *total, None),
        ShaderEvent::Skipped(reason) => ("skipped", 0, 0, Some(reason.as_str())),
        _ => ("processed", 0, 0, None),
    };
    if json {
        print_result_line(serde_json::json!({
            "app_id": app_id,
            "status": status,
            "done": done,
            "total": total,
            "reason": reason,
            "cache": dir.to_string_lossy(),
        }));
    } else if cancel.is_cancelled() && reason.is_some() {
        cli_println!("Stopped processing shaders for {}.", game.name);
    } else if let Some(reason) = reason {
        cli_println!("Nothing to do for {}: {reason}.", game.name);
    }
    Ok(())
}

/// Force a Steam mode via policy.
fn apply_steam_mode(cfg: &mut aurelia::core::models::UserAppConfig, mode: SteamModeArg) {
    use aurelia::core::models::SteamWinePolicy;
    cfg.wants_host_steam = matches!(mode, SteamModeArg::Host);
    cfg.steam_wine_policy = match mode {
        SteamModeArg::Wine => SteamWinePolicy::Enabled,
        SteamModeArg::Host | SteamModeArg::None => SteamWinePolicy::Disabled,
    };
}

/// `launch-targets --json` payload.
pub(crate) fn launch_targets_json(
    app_id: u32,
    targets: &[aurelia::steam_client::LaunchTargetChoice],
) -> serde_json::Value {
    let arr: Vec<_> = targets
        .iter()
        .map(|t| {
            serde_json::json!({
                "id": t.id,
                "platform": t.platform,
                "steam_mode": t.steam_mode,
                "flags": t.flags,
                "available": t.available,
                "missing": t.missing,
                "default": t.default,
            })
        })
        .collect();
    serde_json::json!({ "app_id": app_id, "targets": arr })
}

pub(crate) async fn cmd_launch_targets(app_id: u32, steam: bool, json: bool) -> Result<()> {
    let mut client = authed_client().await?;
    let mut game = find_game(&mut client, app_id).await?;
    if !game.is_installed {
        bail!("{} is not installed", game.name);
    }
    // Same ownership answer as `play`.
    require_licence(&client, &mut game).await?;
    let (options, installed) = client
        .get_product_info(&game)
        .await
        .with_context(|| format!("failed to load launch options for app {app_id}"))?;

    // Mirror `cmd_play` default resolution.
    let launcher_config = load_launcher_config().await?;
    let game_cfg = launcher_config.game_configs.get(&app_id);
    let platform_preference = game_cfg.and_then(|c| c.platform_preference.as_deref());
    let prefer_windows = cfg!(target_os = "windows")
        || platform_preference == Some("windows")
        || game_cfg.is_some_and(|c| c.forced_proton_version.is_some());
    let prefer_native = platform_preference == Some("linux") && !cfg!(target_os = "windows");
    let default_entry = aurelia::steam_client::select_launch_entry(
        &options,
        &game,
        installed,
        prefer_windows,
        prefer_native,
    )
    .map(|e| e.target);

    let user_configs = load_user_configs().await?;
    let steam = steam
        || aurelia::steam_client::forced_steam_reason(&game).is_some()
        || steam_by_default(&game).await.is_some();
    let (default_mode, _) = aurelia::launch::runners::wine_tkg::steam_mode::resolve_steam_mode_for(
        user_configs.get(&app_id),
        &launcher_config,
        steam,
    );
    // Plain `play` on macOS uses Steam-Wine.
    let default_mode = if cfg!(target_os = "macos") {
        aurelia::launch::runners::wine_tkg::steam_mode::SteamMode::InWineSteam
    } else {
        default_mode
    };
    let mut targets = aurelia::steam_client::launch_targets(
        &options,
        &game,
        aurelia::core::steam_host::get_master_steam_config()
            .steam_exe
            .is_some(),
        aurelia::core::steam_host::host_steam_client_path().is_some(),
        steam,
        default_entry,
        default_mode,
    );
    if !aurelia::core::runner::PROTON_SUPPORTED {
        targets.retain(|t| t.platform != "linux");
    }
    if !aurelia::core::runner::STEAM_WINE_SUPPORTED {
        targets.retain(|t| t.id != "windows-wine");
    }
    if cfg!(target_os = "macos") {
        targets.retain(|t| mac_launch_target(t.id));
    }
    if !targets.iter().any(|t| t.default)
        && let Some(first) = targets.iter_mut().find(|t| t.available)
    {
        first.default = true;
    }

    if json {
        print_json(&launch_targets_json(app_id, &targets));
        return Ok(());
    }

    if targets.is_empty() {
        cli_println!("{} has no launch entries this OS can run.", game.name);
        return Ok(());
    }
    cli_println!("Launch targets for {} (* = default):", game.name);
    for t in &targets {
        let mark = if t.default { "*" } else { " " };
        match t.missing {
            None if t.flags.is_empty() => {
                cli_println!(" {mark} {:<20} aurelia play {app_id}", t.id)
            }
            None => cli_println!(
                " {mark} {:<20} aurelia play {app_id} {}",
                t.id,
                t.flags.join(" ")
            ),
            Some(missing) => cli_println!(" {mark} {:<20} (needs {missing})", t.id),
        }
    }
    Ok(())
}

/// How `play` runs the game.
pub(crate) struct PlayRun {
    pub proton: Option<String>,
    pub windows: bool,
    pub native_engine: bool,
    pub umu: bool,
    pub umu_request: aurelia::compat::umu::UmuRequest,
    pub script: Option<PathBuf>,
    pub no_script: bool,
    pub steam: bool,
}

/// Platform pinned by `config game --platform`.
async fn pinned_platform(app_id: u32) -> Result<Option<DepotPlatform>> {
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
pub(crate) async fn install_pinned_now(app_id: u32, json: bool) -> Result<bool> {
    let Some(wanted) = pinned_platform(app_id).await? else {
        return Ok(false);
    };
    let mut client = authed_client().await?;
    let mut game = find_game(&mut client, app_id).await?;
    if !game.is_installed || game.from_windows_steam {
        return Ok(false);
    }
    if pinned_state(&mut client, &game, wanted).await?
        != aurelia::steam_client::PinnedBuild::Swapped
    {
        return Ok(false);
    }
    ensure_pinned_build(&mut client, &mut game, wanted, false, json).await?;
    Ok(true)
}

/// Pinned build state from Steam's metadata.
async fn pinned_state(
    client: &mut SteamClient,
    game: &LibraryGame,
    wanted: DepotPlatform,
) -> Result<aurelia::steam_client::PinnedBuild> {
    let (options, installed) = client
        .get_product_info(game)
        .await
        .with_context(|| format!("failed to load launch options for app {}", game.app_id))?;
    Ok(aurelia::steam_client::pinned_build_state(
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
    json: bool,
) -> Result<()> {
    use aurelia::steam_client::{PinnedBuild, build_not_installed};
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
    // Drivers list it as a download.
    let announce = |state: &str| {
        if json {
            eprint_json_line(&serde_json::json!({
                "event": "platform_install",
                "state": state,
                "app_id": app_id,
                "platform": wanted.as_str(),
            }));
        }
    };
    if json {
        eprint_json_line(&serde_json::json!({ "event": "message", "message": message }));
    } else {
        cli_println!("{message}");
    }
    announce("started");
    // Same library as the current install.
    let library = game
        .install_path
        .as_deref()
        .and_then(|path| {
            aurelia::core::paths::library_from_install_path(std::path::Path::new(path), app_id)
        })
        .map(|root| root.to_string_lossy().into_owned());
    let request = crate::app::commands::install::InstallRequest {
        app_id,
        platform: Some(wanted),
        // Steam would undo the swap otherwise.
        restart_steam: true,
        library,
        on_disk: 0,
        auto_attempts: 0,
        language: None,
        steam_deck: false,
        dlcs: aurelia::steam_client::DlcSelection::All,
        state: std::sync::Arc::default(),
    };
    let mut installer = client.clone().with_steam_restart(true);
    let installed =
        crate::app::commands::install::install_with(&mut installer, request, json).await;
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

pub(crate) async fn cmd_play(
    app_id: u32,
    run: PlayRun,
    target: PlayTarget,
    wait: PlayWait,
    no_update: bool,
    json: bool,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    let mut target = target;
    let PlayRun {
        proton,
        windows,
        native_engine,
        umu,
        umu_request,
        script,
        no_script,
        steam,
    } = run;
    let umu = umu || umu_request.is_set();
    let linux_target = matches!(target.platform, Some(PlatformArg::Linux));
    if linux_target && proton.is_some() {
        bail!("--platform linux runs the native build; it can't be combined with --proton");
    }
    // macOS: Steam in Wine or standalone.
    #[cfg(target_os = "macos")]
    if matches!(target.platform, Some(PlatformArg::Windows)) {
        target.steam_mode = Some(mac_steam_mode(target.steam_mode, proton.is_some())?);
        if matches!(target.steam_mode, Some(SteamModeArg::Wine)) {
            ensure_master_steam_wine().await?;
        }
    }
    // Steam mode decides --steam.
    let steam = match target.steam_mode {
        Some(SteamModeArg::Host) => true,
        Some(SteamModeArg::None) => false,
        _ => steam,
    };
    if native_engine && !cfg!(target_os = "linux") {
        anyhow::bail!("--native-engine (luxtorpeda) is only available on Linux");
    }
    if umu && !cfg!(target_os = "linux") {
        anyhow::bail!("--umu (umu-launcher) is only available on Linux");
    }
    if proton.is_some() && !cfg!(any(target_os = "linux", target_os = "macos")) {
        bail!(
            "--proton is only available on Linux and macOS; on Windows games run natively, so omit it"
        );
    }
    if linux_target && !cfg!(target_os = "linux") {
        bail!("--platform linux runs the native Linux build, which only runs on Linux");
    }
    if matches!(target.steam_mode, Some(SteamModeArg::Wine))
        && !aurelia::core::runner::STEAM_WINE_SUPPORTED
    {
        bail!(
            "--steam-mode wine: {}",
            aurelia::core::runner::steam_wine_unsupported_msg()
        );
    }
    // `--windows` runs the executable directly with no Proton/Wine layer, which
    // can only work on a Windows host. On Linux a Windows PE can't be exec'd
    // natively (it fails with "Permission denied"), so reject it up front and
    // point the user at the default Proton path.
    if windows && !cfg!(target_os = "windows") {
        anyhow::bail!(
            "--windows runs the game with no Proton/Wine layer and only works on a Windows host; \
             on Linux omit it (optionally pass --proton <runner>) to run the game through Proton"
        );
    }
    let mut client = authed_client().await?;
    let mut game = find_game(&mut client, app_id).await?;

    // A game whose only local copy lives in the Steam-Wine client's own library
    // (installed through the in-Wine Steam itself — the only route for Family-Shared
    // titles Aurelia can't download) can't be run through the Proton pipeline: its
    // Steamworks handshake needs the full context only the running Steam client sets
    // up. Hand it to the in-Wine Steam, exactly as launching it from that Steam's GUI
    // does. Its updates are the in-Wine Steam's responsibility, so skip Aurelia's
    // pre-launch update flow (the game isn't in Aurelia's library to update anyway).
    if game.from_windows_steam {
        if target.launch_option.is_some() {
            tracing::warn!(
                "in-Wine Steam picks the launch option itself; ignoring --launch-option"
            );
        }
        let launcher_config = load_launcher_config().await?;
        let install_path = game.install_path.clone().unwrap_or_default();
        if !json {
            cli_println!(
                "⚠ {} lives in the Steam-Wine client's own library — launching it \
                 through the in-Wine Steam (Wine). Aurelia's Proton/DXVK settings and \
                 session tracking don't apply to this launch.",
                game.name
            );
            cli_println!("Launching {} via the in-Wine Steam ...", game.name);
        }
        let status = |message: &str| {
            if json {
                eprint_json_line(&serde_json::json!({ "event": "message", "message": message }));
            } else {
                cli_println!("{message}");
            }
        };
        let timeout = wait.launch_timeout.unwrap_or(DEFAULT_LAUNCH_TIMEOUT_SECS);
        aurelia::launch::launch_game_via_master_steam(
            &launcher_config,
            app_id,
            std::path::Path::new(&install_path),
            std::time::Duration::from_secs(timeout),
            Some(&status),
        )
        .await
        .with_context(|| format!("failed to launch {} via the in-Wine Steam", game.name))?;
        if json {
            print_json(&serde_json::json!({
                "app_id": app_id,
                "name": game.name,
                "status": "finished",
                "runtime": "in-wine-steam",
            }));
        } else {
            cli_println!("Finished playing {}.", game.name);
        }
        return Ok(());
    }

    // Steam must confirm the licence.
    require_licence(&client, &mut game).await?;

    // Otherwise the spawn fails on the missing directory with a raw OS error.
    if !game.is_installed {
        bail!(
            "{} is not installed — install it with `aurelia install {app_id}`",
            game.name
        );
    }

    // Plain `play`: same choice for Windows builds.
    #[cfg(target_os = "macos")]
    if target.platform.is_none() {
        let install_path = game.install_path.as_deref().unwrap_or_default();
        if crate::app::commands::library::detect_installed_platform(install_path).as_deref()
            == Some(DepotPlatform::Windows.as_str())
        {
            target.steam_mode = Some(mac_steam_mode(target.steam_mode, proton.is_some())?);
            if matches!(target.steam_mode, Some(SteamModeArg::Wine)) {
                ensure_master_steam_wine().await?;
            }
            target.platform = Some(PlatformArg::Windows);
        }
    }

    // macOS: a host-installed Windows build can be handed to the in-Wine Steam
    // client, which provides the Steamworks/DRM context Steam games expect.
    #[cfg(target_os = "macos")]
    if matches!(target.platform, Some(PlatformArg::Windows))
        && matches!(target.steam_mode, Some(SteamModeArg::Wine))
    {
        if target.launch_option.is_some() {
            tracing::warn!(
                "in-Wine Steam picks the launch option itself; ignoring --launch-option"
            );
        }
        let (options, _) = client
            .get_product_info(&game)
            .await
            .with_context(|| format!("failed to load launch options for app {app_id}"))?;
        aurelia::steam_client::require_windows_build(&options, &game)?;
        let install_path = game.install_path.clone().unwrap_or_default();
        let launcher_config = load_launcher_config().await?;
        if !json {
            cli_println!("Launching {} via the in-Wine Steam ...", game.name);
        }
        let status = |message: &str| {
            if json {
                eprint_json_line(&serde_json::json!({ "event": "message", "message": message }));
            } else {
                cli_println!("{message}");
            }
        };
        let timeout = wait.launch_timeout.unwrap_or(DEFAULT_LAUNCH_TIMEOUT_SECS);
        aurelia::launch::launch_game_via_master_steam(
            &launcher_config,
            app_id,
            std::path::Path::new(&install_path),
            std::time::Duration::from_secs(timeout),
            Some(&status),
        )
        .await
        .with_context(|| format!("failed to launch {} via the in-Wine Steam", game.name))?;
        if json {
            print_json(&serde_json::json!({
                "app_id": app_id,
                "name": game.name,
                "status": "finished",
                "runtime": "in-wine-steam",
            }));
        } else {
            cli_println!("Finished playing {}.", game.name);
        }
        return Ok(());
    }

    // Reject bad entries before any update.
    if let Some(id) = target.launch_option.as_deref() {
        use aurelia::steam_client::LaunchTarget;
        let required = match target.platform {
            Some(PlatformArg::Linux) => Some((LaunchTarget::NativeLinux, "--platform linux")),
            Some(PlatformArg::Windows) => Some((LaunchTarget::WindowsProton, "--platform windows")),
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
        let entry = aurelia::steam_client::find_launch_option(&options, id)?;
        aurelia::steam_client::check_launch_option_target(entry, required)?;
    }
    // No silent fallback to Linux.
    if matches!(target.platform, Some(PlatformArg::Windows)) && game.is_installed {
        let (options, _) = client
            .get_product_info(&game)
            .await
            .with_context(|| format!("failed to load launch options for app {app_id}"))?;
        aurelia::steam_client::require_windows_build(&options, &game)?;
    }

    // `config game --platform`: that build only.
    let pinned = match target.platform {
        Some(_) => None,
        None => pinned_platform(app_id).await?,
    };
    if let Some(wanted) = pinned {
        ensure_pinned_build(&mut client, &mut game, wanted, no_update, json).await?;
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
            match update_before_launch(&client, &game, update_required, json).await {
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
                    if json {
                        tracing::warn!(appid = app_id, "{warning}");
                    } else {
                        cli_println!("⚠ {warning}");
                    }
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
    let wanted = if target.steam_mode.is_none() && !steam {
        steam_wanted(&game).await
    } else {
        None
    };
    let host_steam = aurelia::core::steam_host::host_steam_client_path().is_some();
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
        if !json {
            let mark = if host_steam { "Steam:" } else { "⚠" };
            cli_println!("{mark} {message}");
        }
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
                if json {
                    tracing::warn!(appid = app_id, "{warning}");
                } else {
                    cli_println!("⚠ {warning}");
                }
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
    let platform_preference = match target.platform {
        Some(PlatformArg::Linux) => Some("linux"),
        Some(PlatformArg::Windows) => Some("windows"),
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

    let user_configs = if launcher_config.steam_launch_options_fallback {
        aurelia::library::local_library::scan_for_local_launch_options().await?
    } else {
        load_user_configs().await?
    };
    let mut user_config = user_configs.get(&app_id).cloned();
    if let Some(mode) = target.steam_mode {
        apply_steam_mode(user_config.get_or_insert_with(Default::default), mode);
    }
    if target.no_ticket_check {
        user_config
            .get_or_insert_with(Default::default)
            .skip_ticket_check = true;
    }
    if let Some(install) = target.steam_install {
        user_config
            .get_or_insert_with(Default::default)
            .stand_in_steam_install = Some(install.into());
    }
    if !target.extra_args.is_empty() {
        let cfg = user_config.get_or_insert_with(Default::default);
        cfg.extra_args = target.extra_args;
    }
    if let Some(line) = target.launch_command_line.filter(|l| !l.is_empty()) {
        let env = aurelia::launch::LAUNCH_COMMAND_LINE_ENV;
        let cfg = user_config.get_or_insert_with(Default::default);
        cfg.env_variables.insert(env.into(), line);
    }

    // Report a silently overridden mode.
    let steam_forced = (!steam)
        .then(|| aurelia::steam_client::forced_steam_reason(&game))
        .flatten();
    if let Some(reason) = steam_forced {
        tracing::warn!(
            appid = app_id,
            "launching {} with Steam despite the requested mode ({reason})",
            game.name
        );
    }
    if !json {
        cli_println!("Launching {} ...", game.name);
        if let Some(reason) = steam_forced {
            cli_println!("⚠ Steam is required for this game ({reason}); starting it anyway.");
        }
        let cfg = user_config.get_or_insert_with(Default::default);
        if cfg.steam_launch_options {
            if LAUNCH_OPT_UNSUPPORTED
                .iter()
                .any(|pattern| cfg.launch_options.contains(pattern))
            {
                cli_eprintln!(
                    "Aurelia cannot parse the launch options provided by Steam, skipping..."
                );
                cfg.launch_options.clear();
            } else {
                cli_println!("Launching with local Steam launch options...")
            }
        }
    }
    let announce_target: &(dyn Fn(Option<&str>) + Send + Sync) =
        &|proton: Option<&str>| match proton {
            Some(p) => cli_println!("Platform: Windows via Proton ({p})"),
            None if cfg!(target_os = "windows") => cli_println!("Platform: Windows (native)"),
            None if cfg!(target_os = "macos") => cli_println!("Platform: native macOS"),
            None => cli_println!("Platform: native Linux"),
        };
    let (_replay, shader_cancel) = ReplayGuard::register(app_id);
    client
        .play_game(
            &game,
            proton_path.as_deref(),
            user_config.as_ref(),
            target.launch_option.as_deref(),
            (!json).then_some(&announce_target),
            aurelia::steam_client::LaunchFlags {
                force_windows,
                force_native_engine: native_engine,
                force_umu: umu,
                umu: umu_request,
                launch_script_override: script,
                disable_launch_script: no_script,
                steam_enabled: steam,
                prefer_native_target: prefers_linux,
                shaders: aurelia::launch::shaders::ShaderLaunch {
                    skip: wait.skip_shaders,
                    on_event: Some(shader_reporter(json, app_id, true)),
                    cancel: shader_cancel,
                },
                on_runtime: Some(runtime_reporter(json)),
                on_cloud: None,
            },
        )
        .await
        .with_context(|| format!("failed to launch {}", game.name))?;
    if json {
        let mut result = serde_json::json!({
            "app_id": app_id,
            "name": game.name,
            "status": "finished",
        });
        if let Some(reason) = steam_forced {
            result["steam_forced"] = reason.into();
        }
        print_json(&result);
    } else {
        cli_println!("Finished playing {}.", game.name);
    }
    Ok(())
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
    json: bool,
) -> PreLaunch {
    // The update would apply only once Steam closes, after the whole download.
    if SteamClient::steam_is_running() {
        return PreLaunch::SteamOpen;
    }
    let updated = async {
        let state = Arc::new(RwLock::new(DownloadState::default()));
        // Registered like `aurelia update`: stoppable via `install stop`
        let _guard = InstallGuard::register(game.app_id, Arc::clone(&state))?;
        let rx = client.update_game(game.app_id, state).await?;
        if !json {
            let kind = if required {
                "Required update"
            } else {
                "Update available"
            };
            cli_println!("{kind} for {} — installing ...", game.name);
        }
        drive_progress(rx, json).await
    };
    match updated.await {
        Ok(()) => PreLaunch::Updated,
        Err(e) if classify(&e).kind == ErrorKind::SteamRunning => PreLaunch::SteamOpen,
        Err(e) => PreLaunch::Failed(e),
    }
}

/// `aurelia running`: list the games Aurelia currently has running (stale records
/// whose process has exited are pruned).
pub(crate) fn cmd_running(json: bool) -> Result<()> {
    let running = aurelia::compat::running::list_active();
    if json {
        let arr: Vec<_> = running
            .iter()
            .map(|g| serde_json::json!({ "app_id": g.app_id, "name": g.name, "pid": g.pid }))
            .collect();
        print_json(&serde_json::json!({ "running": arr }));
        return Ok(());
    }
    if running.is_empty() {
        cli_println!("No games are running (none launched via `aurelia play`).");
    } else {
        let mut table = Table::new().right("AppId").right("Pid").left("Name");
        for g in &running {
            table.row([g.app_id.to_string(), g.pid.to_string(), g.name.clone()]);
        }
        table.print();
    }
    Ok(())
}

pub(crate) async fn cmd_stop(app_id: Option<u32>, force: bool, json: bool) -> Result<()> {
    // No app id: report what Aurelia currently tracks as running.
    let Some(app_id) = app_id else {
        return cmd_running(json);
    };

    let stopped = SteamClient::stop_game(app_id, force)
        .with_context(|| format!("failed to stop app {app_id}"))?;
    if json {
        print_json(&serde_json::json!({
            "app_id": stopped.app_id,
            "name": stopped.name,
            "status": "stopped",
            "forced": force,
        }));
    } else {
        let how = if force { " (forced)" } else { "" };
        cli_println!("Stopped {} (app {}){}.", stopped.name, stopped.app_id, how);
    }
    Ok(())
}

/// `aurelia kill`: terminate every running aurelia process (daemon and otherwise),
/// except the current one.
pub(crate) fn cmd_kill(json: bool) -> Result<()> {
    let procs = proc_admin::find_aurelia_processes(crate::app::daemon::is_daemon_argv);
    let pids: Vec<u32> = procs.iter().map(|p| p.pid).collect();
    let killed = proc_admin::kill_pids(&pids);

    if json {
        print_json(&serde_json::json!({ "found": pids.len(), "killed": killed, "pids": pids }));
    } else if pids.is_empty() {
        cli_println!("No other aurelia processes are running.");
    } else {
        cli_println!(
            "Killed {killed} of {} aurelia process(es) (including the daemon).",
            pids.len()
        );
    }
    Ok(())
}

/// `aurelia daemon stop [PID]`: terminate the session daemon(s). With a PID, stop
/// only that daemon (erroring if it isn't a running aurelia daemon).
pub(crate) async fn cmd_daemon_stop(
    pid: Option<u32>,
    force: bool,
    wait: u64,
    json: bool,
) -> Result<()> {
    let running = || -> Vec<u32> {
        proc_admin::find_aurelia_processes(crate::app::daemon::is_daemon_argv)
            .into_iter()
            .filter(|p| p.is_daemon)
            .map(|p| p.pid)
            .collect()
    };
    let daemons = running();

    let targets: Vec<u32> = match pid {
        Some(pid) => {
            if !daemons.contains(&pid) {
                bail!("PID {pid} is not a running aurelia daemon (see `aurelia daemon list`)");
            }
            vec![pid]
        }
        None => daemons,
    };

    // Our own daemon drains; others die.
    let drained = if force || targets.is_empty() {
        None
    } else {
        crate::app::daemon::client::request_drain()
            .await
            .filter(|own| targets.contains(own))
    };
    let to_kill: Vec<u32> = targets
        .iter()
        .copied()
        .filter(|&p| Some(p) != drained)
        .collect();
    let killed = proc_admin::kill_pids(&to_kill);

    let mut draining = Vec::new();
    if let Some(own) = drained {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(wait);
        while running().contains(&own) {
            if std::time::Instant::now() >= deadline {
                draining.push(own);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }
    let stopped = killed + usize::from(drained.is_some() && draining.is_empty());

    if json {
        print_json(&serde_json::json!({
            "killed": stopped,
            "pids": targets,
            "draining": draining,
        }));
    } else if targets.is_empty() {
        cli_println!("No aurelia daemon is running.");
    } else {
        cli_println!("Stopped {stopped} aurelia daemon(s).");
        for pid in &draining {
            cli_println!("Daemon {pid} exits once its downloads pause and moves finish.");
        }
    }
    Ok(())
}

/// `aurelia daemon drain`: daemon-side safe shutdown.
pub(crate) fn cmd_daemon_drain(json: bool) -> Result<()> {
    if !crate::app::daemon::in_daemon() {
        bail!("no aurelia daemon is running for this config dir");
    }
    let status = crate::app::daemon::begin_drain();
    if json {
        print_json(&serde_json::json!({ "draining": status }));
    } else {
        cli_println!(
            "Daemon stopping after {} install(s) and {} move(s).",
            status.installs,
            status.critical
        );
    }
    Ok(())
}

/// `aurelia daemon list`: show running aurelia daemon(s) and their PIDs.
pub(crate) fn cmd_daemon_list(json: bool) -> Result<()> {
    let daemons: Vec<_> = proc_admin::find_aurelia_processes(crate::app::daemon::is_daemon_argv)
        .into_iter()
        .filter(|p| p.is_daemon)
        .collect();

    let log = aurelia::logging::daemon_file::daemon_log_path();
    if json {
        let arr: Vec<_> = daemons
            .iter()
            .map(|d| serde_json::json!({ "pid": d.pid, "command": d.command }))
            .collect();
        print_json(&serde_json::json!({ "daemons": arr, "log": log }));
        return Ok(());
    }

    if daemons.is_empty() {
        cli_println!("No aurelia daemon is running.");
    } else {
        let mut table = Table::new().right("Pid").left("Command");
        for d in &daemons {
            table.row([d.pid.to_string(), d.command.clone()]);
        }
        table.print();
    }
    if let Some(log) = log {
        cli_println!("Daemon log: {}", log.display());
    }
    Ok(())
}

/// Would this launch use the stand-in?
async fn stand_in_expected() -> Result<bool> {
    let mut config = load_launcher_config().await?;
    aurelia::launch::stand_in_auto::apply(
        &mut config,
        aurelia::core::steam_host::is_steam_running,
        aurelia::launch::stand_in_auto::installed,
    );
    Ok(aurelia::launch::stand_in_guard::os_supported() && config.aureliaworks)
}

#[cfg(test)]
mod tests;
