//! `runtimes` command handlers.

use crate::app::commands::common::*;
use crate::app::output::table::Table;

use anyhow::{Context, Result, bail};
use aurelia::core::config::load_launcher_config;
use aurelia::core::models::{DepotPlatform, DownloadState};
use aurelia::steam_client::InstallOptions;
use std::sync::{Arc, RwLock};

/// `proton list`: show installable runtimes and what's installed.
pub(crate) async fn cmd_proton_list(installed_only: bool, json: bool) -> Result<()> {
    let cfg = load_launcher_config().await?;
    let installed =
        aurelia::compat::proton::list_installed(std::path::Path::new(&cfg.steam_library_path));
    let default = cfg.proton_version;
    let is_installed = |name: &str| installed.iter().any(|i| i.name.eq_ignore_ascii_case(name));
    if !json && !aurelia::core::runner::PROTON_SUPPORTED {
        cli_eprintln!(
            "Note: {}",
            aurelia::core::runner::linux_only_msg("Proton/Wine")
        );
    }

    if installed_only {
        if json {
            print_json(&serde_json::json!({ "default": default, "installed": installed }));
            return Ok(());
        }
        if installed.is_empty() {
            cli_println!("No Proton/Wine runtimes installed.");
            return Ok(());
        }
        let mut table = Table::new().left("Name").left("Location").left("Default");
        for i in &installed {
            let star = if i.name == default { "*" } else { "" };
            table.row([i.name.clone(), i.location.to_string(), star.to_string()]);
        }
        table.print();
        return Ok(());
    }

    let available = aurelia::compat::proton::list_available()
        .await
        .unwrap_or_default();
    if json {
        print_json(&serde_json::json!({
            "default": default,
            "installed": installed,
            "available": available,
        }));
        return Ok(());
    }

    let mut table = Table::new()
        .left("Source")
        .left("Name")
        .right("Size")
        .left("Status");
    for pkg in &available {
        let size = if pkg.size > 0 {
            human_bytes(pkg.size)
        } else {
            "-".to_string()
        };
        let mut status = String::new();
        if is_installed(&pkg.name) {
            status.push_str("installed");
        }
        if pkg.name == default {
            status.push_str(" *default");
        }
        table.row([
            pkg.label.to_string(),
            pkg.name.clone(),
            size,
            status.trim().to_string(),
        ]);
    }
    // Surface any installed runtime not present in the available list (e.g. an old GE
    // build no longer in recent releases) so the user still sees everything on disk.
    for i in &installed {
        if !available
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(&i.name))
        {
            let star = if i.name == default { " *default" } else { "" };
            table.row([
                "(local)".to_string(),
                i.name.clone(),
                "-".to_string(),
                format!("installed{star}"),
            ]);
        }
    }
    table.print();
    cli_println!("\nInstall with `aurelia proton install <NAME>`.");
    warn_dangling_mappings();
    Ok(())
}

/// Steam root's mappings with a suggestion.
fn tool_mapping_report() -> Option<(Vec<aurelia::compat::mapping::ToolMapping>, String)> {
    let root = aurelia::core::config::detect_steam_path()?;
    let mappings = aurelia::compat::mapping::steam_tool_mappings(&root);
    let suggestion =
        aurelia::compat::mapping::suggest_tool(&aurelia::compat::mapping::installed_tools(&root));
    Some((mappings, suggestion))
}

/// Label for a mapping's app id.
fn mapping_target(app_id: u64) -> String {
    if app_id == 0 {
        "default (all other titles)".to_string()
    } else {
        format!("app {app_id}")
    }
}

/// Print dangling mappings to stderr.
fn warn_dangling_mappings() {
    let Some((mappings, suggestion)) = tool_mapping_report() else {
        return;
    };
    let dangling: Vec<_> = mappings.iter().filter(|m| !m.known).collect();
    if dangling.is_empty() {
        return;
    }
    cli_eprintln!(
        "\nWarning: Steam maps {} game(s) to compatibility tools that aren't installed:",
        dangling.len()
    );
    for m in &dangling {
        cli_eprintln!("  {:<28} -> {}", mapping_target(m.app_id), m.tool);
    }
    cli_eprintln!(
        "Steam can't run those through Proton. Pick another tool in Steam (for example \
         {suggestion}); see `aurelia proton mappings`."
    );
}

/// `proton mappings`: list tool mappings.
pub(crate) async fn cmd_proton_mappings(json: bool) -> Result<()> {
    let Some((mappings, suggestion)) = tool_mapping_report() else {
        bail!("no Steam installation found");
    };
    let dangling = mappings.iter().filter(|m| !m.known).count();
    if json {
        print_json(&serde_json::json!({
            "mappings": mappings,
            "dangling": dangling,
            "suggestion": suggestion,
        }));
        return Ok(());
    }
    if mappings.is_empty() {
        cli_println!("Steam has no compatibility tool mappings.");
        return Ok(());
    }
    let mut table = Table::new().left("Target").left("Tool").left("Status");
    for m in &mappings {
        let status = if m.known { "ok" } else { "missing" };
        table.row([mapping_target(m.app_id), m.tool.clone(), status.to_string()]);
    }
    table.print();
    if dangling > 0 {
        cli_println!(
            "\n{dangling} mapping(s) name a tool that isn't installed. Steam then has no \
             Proton for those games and may flag them \"Update Required\" on every start. \
             Re-point them in Steam (Settings > Compatibility, or the game's Properties), \
             for example to {suggestion}."
        );
    }
    Ok(())
}

/// `proton install`: download/install a runtime and make it the global default.
pub(crate) async fn cmd_proton_install(
    version: String,
    restart_steam: bool,
    json: bool,
) -> Result<()> {
    // Before resolving: no download is useful where the runtime can't run.
    if !aurelia::core::runner::PROTON_SUPPORTED {
        bail!(
            "{} Nothing to install.",
            aurelia::core::runner::linux_only_msg("Proton/Wine")
        );
    }
    let pkg = aurelia::compat::proton::resolve_package(&version).await?;

    match &pkg.source {
        aurelia::compat::proton::ProtonSource::Valve { app_id } => {
            let app_id = *app_id;
            if !json {
                cli_println!("Installing {} via Steam (app {app_id}) ...", pkg.name);
            }
            let client = authed_client().await?.with_steam_restart(restart_steam);
            let state = Arc::new(RwLock::new(DownloadState::default()));
            let rx = client
                .install_game(
                    app_id,
                    DepotPlatform::Linux,
                    InstallOptions::default(),
                    state,
                )
                .await
                .with_context(|| format!("failed to start installing {}", pkg.name))?;
            drive_progress(rx, json).await?;
            client.steam_restarted()?;
        }
        aurelia::compat::proton::ProtonSource::Github { .. } => {
            if !json {
                cli_println!("Downloading {} ({}) ...", pkg.name, pkg.label);
            }
            let mut on_progress = byte_progress_printer(json);
            let path =
                aurelia::compat::proton::install_github_package(&pkg, &mut on_progress).await?;
            if !json {
                cli_println!("\n  Extracted to {}", path.display());
            }
        }
    }

    // The freshly installed runtime becomes the global default ("last downloaded").
    let mut cfg = load_launcher_config().await?;
    cfg.proton_version = pkg.name.clone();
    cfg.save()
        .await
        .context("failed saving the default Proton version")?;

    if json {
        print_json(&serde_json::json!({
            "name": pkg.name,
            "status": "installed",
            "default": true,
        }));
    } else {
        cli_println!("Installed {} and set it as the global default.", pkg.name);
    }
    Ok(())
}

/// `proton anticheat`: install one runtime.
pub(crate) async fn cmd_proton_anticheat(
    kind: aurelia::compat::anticheat::AntiCheat,
    restart_steam: bool,
    json: bool,
) -> Result<()> {
    if !aurelia::core::runner::PROTON_SUPPORTED {
        bail!(
            "{} Nothing to install.",
            aurelia::core::runner::linux_only_msg("Proton anti-cheat runtimes")
        );
    }
    let app_id = kind.runtime_app_id();
    let installed = aurelia::compat::anticheat::installed_runtimes().await;
    let already = installed.contains_key(&app_id);
    if !already {
        if !json {
            cli_println!(
                "Installing {} via Steam (app {app_id}) ...",
                kind.runtime_name()
            );
        }
        let client = authed_client().await?.with_steam_restart(restart_steam);
        let state = Arc::new(RwLock::new(DownloadState::default()));
        let rx = client
            .install_game(
                app_id,
                DepotPlatform::Linux,
                InstallOptions::default(),
                state,
            )
            .await
            .with_context(|| format!("failed to start installing {}", kind.runtime_name()))?;
        drive_progress(rx, json).await?;
        client.steam_restarted()?;
    }
    let path = aurelia::compat::anticheat::installed_runtimes()
        .await
        .remove(&app_id)
        .with_context(|| format!("{} finished but was not found on disk", kind.runtime_name()))?;
    let status = if already {
        "already_installed"
    } else {
        "installed"
    };
    if json {
        print_json(&serde_json::json!({
            "name": kind.runtime_name(),
            "app_id": app_id,
            "env": kind.env_var(),
            "path": path,
            "status": status,
        }));
    } else {
        let verb = if already {
            "Already installed"
        } else {
            "Installed"
        };
        cli_println!("{verb}: {} at {}", kind.runtime_name(), path.display());
        cli_println!("Proton launches set {} automatically.", kind.env_var());
    }
    Ok(())
}

/// `proton uninstall`: delete an installed custom (GE) runtime.
pub(crate) async fn cmd_proton_uninstall(version: String, json: bool) -> Result<()> {
    aurelia::compat::proton::remove(&version)
        .with_context(|| format!("failed to uninstall {version}"))?;

    // If it was the global default, the default now points at something gone; warn.
    let cfg = load_launcher_config().await?;
    let was_default = cfg.proton_version.eq_ignore_ascii_case(&version);

    if json {
        print_json(&serde_json::json!({
            "name": version,
            "status": "uninstalled",
            "was_default": was_default,
        }));
    } else {
        cli_println!("Uninstalled {version}.");
        if was_default {
            cli_eprintln!(
                "Note: {version} was the global default — set a new one with \
                 `aurelia proton default <NAME>`."
            );
        }
    }
    Ok(())
}

/// `proton default`: set the global default Proton/Wine version.
pub(crate) async fn cmd_proton_default(version: String, json: bool) -> Result<()> {
    let mut cfg = load_launcher_config().await?;
    let installed =
        aurelia::compat::proton::list_installed(std::path::Path::new(&cfg.steam_library_path));
    let present = installed
        .iter()
        .any(|i| i.name.eq_ignore_ascii_case(&version));

    cfg.proton_version = version.clone();
    cfg.save()
        .await
        .context("failed saving the default Proton version")?;

    if json {
        print_json(&serde_json::json!({
            "default": version,
            "installed_present": present,
        }));
    } else {
        cli_println!("Global default Proton set to {version}.");
        if !aurelia::core::runner::PROTON_SUPPORTED {
            cli_eprintln!(
                "Note: {}",
                aurelia::core::runner::linux_only_msg("Proton/Wine")
            );
        } else if !present {
            cli_eprintln!(
                "Note: '{version}' is not installed — run `aurelia proton install {version}`."
            );
        }
    }
    Ok(())
}

/// Config, refusing when the platform can't host the runtime or the runner is unset.
async fn steam_runtime_config(gerund: &str) -> Result<aurelia::core::config::LauncherConfig> {
    // A corrupt config is reported first; then the platform, since no runner
    // choice makes this work off Linux.
    let config = load_launcher_config().await?;
    aurelia::core::runner::ensure_steam_runtime_supported()?;
    if config.steam_runtime_runner.as_os_str().is_empty() {
        bail!(
            "{}",
            aurelia::core::runner::steam_runtime_runner_unset_msg(gerund)
        );
    }
    Ok(config)
}

/// `steam-runtime install`: install Steam into the master Windows prefix.
pub(crate) async fn cmd_steam_runtime_install(reinstall: bool, json: bool) -> Result<()> {
    // Pre-check here (before install_master_steam downloads SteamSetup.exe) so an
    // unconfigured runner fails fast with an actionable message and no wasted work.
    let config = steam_runtime_config("installing").await?;
    // `--reinstall`: wipe the old (possibly corrupted) prefix first, then install fresh.
    if reinstall {
        if !json {
            cli_println!("Removing the existing Windows Steam runtime ...");
        }
        aurelia::launch::uninstall_master_steam().await?;
    }
    aurelia::launch::install_master_steam(&config).await?;
    // install_master_steam now waits for SteamSetup.exe and verifies steam.exe exists
    // before returning, so reaching this point means the install genuinely landed.
    let steam_cfg = aurelia::core::steam_host::get_master_steam_config();
    if json {
        print_json(&serde_json::json!({
            "status": if reinstall { "reinstalled" } else { "installed" },
            "steam_exe": steam_cfg.steam_exe,
        }));
    } else {
        let verb = if reinstall {
            "reinstalled"
        } else {
            "installed"
        };
        cli_println!("Master Steam runtime {verb}; Steam client started.");
        if let Some(exe) = &steam_cfg.steam_exe {
            cli_println!("steam.exe path    : {}", exe.display());
        }
    }
    Ok(())
}

/// `steam-runtime uninstall`: remove the master Windows Steam prefix entirely.
pub(crate) async fn cmd_steam_runtime_uninstall(json: bool) -> Result<()> {
    let steam_cfg = aurelia::core::steam_host::get_master_steam_config();
    let existed = steam_cfg.root_dir.exists();
    aurelia::launch::uninstall_master_steam().await?;
    if json {
        print_json(&serde_json::json!({
            "status": if existed { "uninstalled" } else { "not_installed" },
            "removed_path": steam_cfg.root_dir,
        }));
    } else if existed {
        cli_println!(
            "Removed the master Windows Steam runtime ({}).",
            steam_cfg.root_dir.display()
        );
        cli_println!("Reinstall with `aurelia steam-runtime install`.");
    } else {
        cli_println!("No master Windows Steam runtime was installed — nothing to remove.");
    }
    Ok(())
}

/// `steam-runtime repair`: back up the master prefix and reinstall.
pub(crate) async fn cmd_steam_runtime_repair(json: bool) -> Result<()> {
    let config = steam_runtime_config("repairing").await?;
    aurelia::launch::repair_master_steam(&config).await?;
    let steam_cfg = aurelia::core::steam_host::get_master_steam_config();
    if json {
        print_json(&serde_json::json!({
            "status": "repaired",
            "steam_exe": steam_cfg.steam_exe,
        }));
    } else {
        cli_println!("Master Steam runtime repaired (backed up old prefix, reinstalled).");
    }
    Ok(())
}

/// `steam-runtime login`: (re-)start the in-Wine Steam client interactively so the
/// user can sign in again (expired session, or switching accounts) without a reinstall.
pub(crate) async fn cmd_steam_runtime_login(json: bool) -> Result<()> {
    let config = steam_runtime_config("signing in").await?;
    aurelia::launch::relogin_master_steam(&config).await?;
    let steam_cfg = aurelia::core::steam_host::get_master_steam_config();
    if json {
        print_json(&serde_json::json!({
            "status": "started",
            "wine_prefix": steam_cfg.wine_prefix,
        }));
    } else {
        cli_println!("Started the Windows Steam client for the master runtime.");
        cli_println!("Sign in (username/password + Steam Guard) in the Steam window that appears.");
        cli_println!("The login is saved in the master prefix and reused by `play --steam`.");
        cli_println!("You can close Steam once it shows you as signed in.");
    }
    Ok(())
}

/// `steam-runtime stop`: kill the in-Wine Steam client running in the master prefix.
pub(crate) async fn cmd_steam_runtime_stop(json: bool) -> Result<()> {
    let was_running = aurelia::launch::stop_master_steam();
    if json {
        print_json(&serde_json::json!({
            "status": if was_running { "stopped" } else { "not_running" },
        }));
    } else if was_running {
        cli_println!("Stopped the Windows Steam client running in the master prefix.");
    } else {
        cli_println!("No Windows Steam client is running in the master prefix.");
    }
    Ok(())
}

/// `steam-runtime status`: report the resolved master prefix and configuration.
pub(crate) async fn cmd_steam_runtime_status(json: bool) -> Result<()> {
    let config = load_launcher_config().await?;
    let steam_cfg = aurelia::core::steam_host::get_master_steam_config();
    let steam_exe_present = steam_cfg.steam_exe.is_some();
    let runner = config.steam_runtime_runner.to_string_lossy().to_string();
    let runner_configured = !runner.is_empty();
    let running =
        aurelia::steam_client::SteamClient::is_steam_running_in_prefix(&steam_cfg.wine_prefix);
    let logged_in = running && aurelia::core::steam_host::master_steam_is_logged_on();
    let saved_login = aurelia::core::steam_host::master_steam_has_saved_login();

    if json {
        print_json(&serde_json::json!({
            "root_dir": steam_cfg.root_dir,
            "wine_prefix": steam_cfg.wine_prefix,
            "layout_kind": steam_cfg.layout_kind,
            "steam_exe": steam_cfg.steam_exe,
            "steam_exe_present": steam_exe_present,
            "logged_in": logged_in,
            "saved_login": saved_login,
            "running": running,
            "steam_runtime_runner": runner_configured.then_some(runner.clone()),
            "steam_runtime_runner_configured": runner_configured,
            "supported": aurelia::core::runner::STEAM_RUNTIME_SUPPORTED,
        }));
    } else {
        if !aurelia::core::runner::STEAM_RUNTIME_SUPPORTED {
            cli_println!(
                "Supported here    : no — {}",
                aurelia::core::runner::steam_runtime_unsupported_msg()
            );
        }
        cli_println!("Master Steam root : {}", steam_cfg.root_dir.display());
        cli_println!("Wine prefix       : {}", steam_cfg.wine_prefix.display());
        cli_println!("Layout kind       : {}", steam_cfg.layout_kind);
        cli_println!(
            "steam.exe present : {}",
            if steam_exe_present { "yes" } else { "no" }
        );
        cli_println!(
            "Logged in         : {}",
            if logged_in { "yes" } else { "no" }
        );
        cli_println!(
            "Saved login       : {}",
            if saved_login { "yes" } else { "no" }
        );
        cli_println!("Steam running     : {}", if running { "yes" } else { "no" });
        if let Some(exe) = &steam_cfg.steam_exe {
            cli_println!("steam.exe path    : {}", exe.display());
        }
        cli_println!(
            "Runtime runner    : {}",
            if runner_configured {
                runner.as_str()
            } else {
                "(unset)"
            }
        );
    }
    Ok(())
}
