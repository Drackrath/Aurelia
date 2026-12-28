//! Install, dry run, resume and backlog.

use super::*;
use aurelia::library::install::{self, InstallOutcome, InstallRequest};
use aurelia::steam_client::DlcSelection;

/// `aurelia install <app>` options.
pub(crate) struct InstallCommand {
    pub(crate) app_id: u32,
    pub(crate) platform: Option<PlatformArg>,
    pub(crate) restart_steam: bool,
    pub(crate) dry_run: bool,
    pub(crate) library: Option<String>,
    /// Explicit `--language`, unvalidated.
    pub(crate) language: Option<String>,
    pub(crate) steam_deck: bool,
    pub(crate) dlcs: DlcSelection,
}

pub(crate) async fn cmd_install(command: InstallCommand, json: bool) -> Result<()> {
    let InstallCommand {
        app_id,
        platform,
        restart_steam,
        dry_run,
        library,
        language,
        steam_deck,
        dlcs,
    } = command;
    let platform = platform.map(Into::into);
    // `--dry-run` reports the size estimate and stops — it never touches Steam or
    // downloads anything.
    if dry_run {
        let mut client = authed_client().await?;
        return cmd_install_dry_run(&mut client, app_id, platform, &dlcs, json).await;
    }
    let request = InstallRequest {
        app_id,
        platform,
        restart_steam,
        library,
        on_disk: 0,
        auto_attempts: 0,
        language,
        steam_deck,
        dlcs,
        state: Arc::default(),
    };
    let mut client = authed_client().await?.with_steam_restart(restart_steam);
    let mut printer = ProgressPrinter::new(json);
    let done = install::install(&mut client, request, &mut |e| printer.event(e)).await?;
    if json {
        print_result_line(installed_json(&done));
    }
    Ok(())
}

/// The `install --json` result object.
pub(crate) fn installed_json(done: &InstallOutcome) -> serde_json::Value {
    serde_json::json!({
        "app_id": done.app_id,
        "status": "installed",
        "dlc": done.dlc,
        "steam_restart_required": false,
        "steam_restarted": done.steam_restarted,
        "compat_tool": done.compat_tool,
        "compat_tool_removed": done.compat_tool_removed,
    })
}

/// Report the estimated download/disk size for installing `app_id` without
/// installing anything (mirrors Nile's `install --info --json`).
pub(crate) async fn cmd_install_dry_run(
    client: &mut SteamClient,
    app_id: u32,
    platform: Option<DepotPlatform>,
    dlcs: &DlcSelection,
    json: bool,
) -> Result<()> {
    let install::Preview {
        platform,
        preview,
        dlc_names: names,
    } = install::preview(client, app_id, platform, dlcs).await?;
    let est = &preview.estimate;

    let platform_str = platform.as_str();
    if json {
        print_json(&dry_run_json(app_id, platform_str, &preview, &names));
    } else {
        cli_println!("Install estimate for app {app_id} ({platform_str}):");
        cli_println!("  Download size: {}", human_bytes(est.download_size));
        cli_println!("  Disk size    : {}", human_bytes(est.disk_size));
        cli_println!("  Depots       : {}", est.depot_count);
        cli_println!("  Languages    : {}", preview.languages.join(", "));
        if let Some(lang) = &preview.default_language {
            cli_println!("  Default      : {lang}");
        }
        if let Some(lang) = &preview.installed_language {
            cli_println!("  Installed    : {lang}");
        }
        if !preview.dlcs.is_empty() {
            cli_println!("  DLCs         :");
            for dlc in &preview.dlcs {
                let mark = if dlc.selected { "x" } else { " " };
                let owned = match dlc.owned {
                    Some(true) => "",
                    Some(false) => " (not owned)",
                    None => " (ownership unknown)",
                };
                let name = names.get(&dlc.app_id).map_or("", String::as_str);
                cli_println!(
                    "    [{mark}] {:>8}  {:>10}  {name}{owned}",
                    dlc.app_id,
                    human_bytes(dlc.download_size)
                );
            }
        }
    }
    Ok(())
}

/// The `install --dry-run --json` object.
pub(crate) fn dry_run_json(
    app_id: u32,
    platform: &str,
    preview: &aurelia::steam_client::InstallPreview,
    names: &std::collections::HashMap<u32, String>,
) -> serde_json::Value {
    let est = &preview.estimate;
    serde_json::json!({
        "app_id": app_id,
        "platform": platform,
        "download_size": est.download_size,
        "disk_size": est.disk_size,
        "depot_count": est.depot_count,
        "base": {
            "download_size": preview.base.download_size,
            "disk_size": preview.base.disk_size,
        },
        "dlcs": preview.dlcs.iter().map(|d| serde_json::json!({
            "app_id": d.app_id,
            "name": names.get(&d.app_id),
            "download_size": d.download_size,
            "disk_size": d.disk_size,
            "owned": d.owned,
            "selected": d.selected,
        })).collect::<Vec<_>>(),
        "languages": preview.languages,
        "default_language": preview.default_language,
        "installed_language": preview.installed_language,
    })
}

/// `aurelia install resume <app_id>|--all`.
pub(crate) async fn cmd_install_resume(
    app_id: Option<u32>,
    all: bool,
    restart_steam: bool,
    json: bool,
) -> Result<()> {
    let entries = backlog::load()?;
    let ids: Vec<u32> = if all {
        entries.iter().map(|e| e.app_id).collect()
    } else {
        let id = app_id.unwrap_or_default();
        if !entries.iter().any(|e| e.app_id == id) {
            return Err(TypedError::new(
                ErrorKind::NotFound,
                format!("app {id} is not in the install backlog (see `aurelia install list`)"),
            )
            .into());
        }
        vec![id]
    };
    if ids.is_empty() {
        if !json {
            cli_println!("The install backlog is empty.");
        }
        return Ok(());
    }
    resume_entries(&ids, false, restart_steam, json).await
}

/// Resume `ids` one after another.
///
/// `auto` counts attempts; manual resets them.
pub(crate) async fn resume_entries(
    ids: &[u32],
    auto: bool,
    restart_steam: bool,
    json: bool,
) -> Result<()> {
    let mut failures: Vec<(u32, anyhow::Error)> = Vec::new();
    for &app_id in ids {
        let mut printer = ProgressPrinter::new(json);
        let client = authed_client();
        let result = install::resume(client, app_id, auto, restart_steam, &mut |e| {
            printer.event(e)
        })
        .await;
        if json && let Ok(Some(done)) = &result {
            print_result_line(installed_json(done));
        }
        if let Err(e) = result {
            if ids.len() == 1 {
                return Err(e);
            }
            // Report it and keep going.
            let kind = classify(&e).kind;
            if json {
                print_result_line(serde_json::json!({
                    "app_id": app_id,
                    "ok": false,
                    "type": kind,
                    "error": format!("{e:#}"),
                }));
            } else {
                cli_eprintln!("App {app_id}: {e:#}");
            }
            failures.push((app_id, e));
        }
    }
    let Some((_, last)) = failures.last() else {
        return Ok(());
    };
    let kind = classify(last).kind;
    let summary = anyhow::anyhow!(TypedError::new(
        kind,
        format!("{} of {} resumes did not finish", failures.len(), ids.len()),
    ));
    if json {
        // Each failure printed its own line.
        return Err(anyhow::anyhow!(aurelia::core::error::Reported(summary)));
    }
    Err(summary)
}
