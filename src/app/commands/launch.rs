//! `launch` command handlers.

use crate::app::output::table::Table;
use aurelia::compat::proc_admin;

use crate::app::commands::common::*;

use crate::app::cli::SteamModeArg;
use anyhow::{Context, Result, bail};
use aurelia::core::config::load_launcher_config;
use aurelia::core::config::load_user_configs;
use aurelia::launch::play::{self, OnPlayEvent, PlayEvent, PlayRequest, SteamMode};
use aurelia::launch::shaders::replays::ReplayGuard;
use aurelia::steam_client::SteamClient;
use std::sync::Arc;

impl From<SteamModeArg> for SteamMode {
    fn from(value: SteamModeArg) -> Self {
        match value {
            SteamModeArg::Wine => Self::Wine,
            SteamModeArg::Host => Self::Host,
            SteamModeArg::None => Self::None,
        }
    }
}

/// Prints play events as text or JSON.
fn play_reporter(json: bool, app_id: u32) -> OnPlayEvent {
    let shaders = shader_reporter(json, app_id, true);
    let runtime = runtime_reporter(json);
    let printer = std::sync::Mutex::new(ProgressPrinter::new(json));
    Arc::new(move |event| match event {
        PlayEvent::Shaders(event) => shaders(event),
        PlayEvent::Runtime(event) => runtime(event),
        PlayEvent::Install(event) => printer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .event(event),
        PlayEvent::Status(message) if json => {
            eprint_json_line(&serde_json::json!({ "event": "message", "message": message }));
        }
        PlayEvent::Status(message) => cli_println!("{message}"),
        // Drivers list it as a download.
        PlayEvent::PlatformInstall { platform, state } => {
            if json {
                eprint_json_line(&serde_json::json!({
                    "event": "platform_install",
                    "state": state,
                    "app_id": app_id,
                    "platform": platform.as_str(),
                }));
            }
        }
        PlayEvent::Warning(warning) if json => tracing::warn!(appid = app_id, "{warning}"),
        PlayEvent::Warning(warning) => cli_println!("⚠ {warning}"),
        _ if json => {}
        PlayEvent::InWineSteam { name, own_library } => {
            if own_library {
                cli_println!(
                    "⚠ {name} lives in the Steam-Wine client's own library — launching it \
                     through the in-Wine Steam (Wine). Aurelia's Proton/DXVK settings and \
                     session tracking don't apply to this launch."
                );
            }
            cli_println!("Launching {name} via the in-Wine Steam ...");
        }
        PlayEvent::UpdateStarted { name, required } => {
            let kind = if required {
                "Required update"
            } else {
                "Update available"
            };
            cli_println!("{kind} for {name} — installing ...");
        }
        PlayEvent::SteamWanted {
            host_steam,
            message,
        } => {
            let mark = if host_steam { "Steam:" } else { "⚠" };
            cli_println!("{mark} {message}");
        }
        PlayEvent::Launching { name, steam_forced } => {
            cli_println!("Launching {name} ...");
            if let Some(reason) = steam_forced {
                cli_println!("⚠ Steam is required for this game ({reason}); starting it anyway.");
            }
        }
        PlayEvent::Target { proton } => match proton {
            Some(p) => cli_println!("Platform: Windows via Proton ({p})"),
            None if cfg!(target_os = "windows") => cli_println!("Platform: Windows (native)"),
            None if cfg!(target_os = "macos") => cli_println!("Platform: native macOS"),
            None => cli_println!("Platform: native Linux"),
        },
    })
}

/// Install a just-pinned build if Steam swapped it.
pub(crate) async fn install_pinned_now(app_id: u32, json: bool) -> Result<bool> {
    if play::pinned_platform(app_id).await?.is_none() {
        return Ok(false);
    }
    let mut client = authed_client().await?;
    play::install_pinned(&mut client, app_id, &play_reporter(json, app_id)).await
}

/// `aurelia play <app_id>`.
pub(crate) async fn cmd_play(mut request: PlayRequest, json: bool) -> Result<()> {
    let app_id = request.app_id;
    // Fail before logging on.
    play::check_request(&mut request).await?;
    let mut client = authed_client().await?;
    let done = play::play(&mut client, request, play_reporter(json, app_id)).await?;
    if !json {
        cli_println!("Finished playing {}.", done.name);
        return Ok(());
    }
    let mut result = serde_json::json!({
        "app_id": app_id,
        "name": done.name,
        "status": "finished",
    });
    if done.in_wine_steam {
        result["runtime"] = "in-wine-steam".into();
    }
    if let Some(reason) = done.steam_forced {
        result["steam_forced"] = reason.into();
    }
    print_json(&result);
    Ok(())
}

/// `aurelia shaders <app_id> --skip`.
pub(crate) fn cmd_shaders_skip(app_id: u32, json: bool) -> Result<()> {
    aurelia::launch::shaders::replays::skip_replay(app_id)?;
    if json {
        print_result_line(serde_json::json!({ "app_id": app_id, "status": "skipped" }));
    } else {
        cli_println!("Skipped processing Vulkan shaders for app {app_id}.");
    }
    Ok(())
}

/// macOS has no host-Steam bridge.
fn mac_launch_target(id: &str) -> bool {
    id != "windows-host"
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

#[cfg(test)]
mod tests;
