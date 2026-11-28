//! Move, relink and import installs.

use super::*;

pub(crate) async fn cmd_move(
    app_id: u32,
    library: PathBuf,
    restart_steam: bool,
    unify: Option<UnifyArg>,
    json: bool,
) -> Result<()> {
    use aurelia::library::relocate::plan::PrefixDirChange;

    let client = authed_client().await?;

    // Every check runs before Steam stops.
    let plan = client
        .plan_move(app_id, library.clone(), unify.map(Into::into))
        .await
        .with_context(|| format!("cannot move app {app_id}"))?;
    let warnings = plan.warnings.clone();
    let prefix_path = plan.prefix_path.clone();
    let prefix_dir = plan.prefix_dir.clone();
    let (links_copied, links_skipped) = (plan.links_copied, plan.links_skipped);
    let kept_destination = plan.discard_source.is_some();
    let unified = if kept_destination {
        Some("destination")
    } else if !plan.set_aside.is_empty() {
        Some("source")
    } else {
        None
    };
    if !json {
        for warning in &warnings {
            cli_eprintln!("Warning: {warning}");
        }
    }

    // Steam rewrites appmanifests and libraryfolders.vdf on exit, so it must not be
    // running while we move things.
    let managed = steam_guard_stop(restart_steam, json)?;
    with_steam_stopped(managed, json, async {
        let rx = client
            .move_install(plan)
            .await
            .with_context(|| format!("failed to start moving app {app_id}"))?;
        drive_progress(rx, json)
            .await
            .with_context(|| format!("failed to move app {app_id}"))?;

        // Launch must find the prefix.
        if prefix_dir != PrefixDirChange::Keep {
            let mut cfg = load_launcher_config().await?;
            let entry = cfg.game_configs.entry(app_id).or_default();
            entry.prefix_dir = match prefix_dir {
                PrefixDirChange::Set(dir) => Some(dir),
                _ => None,
            };
            if *entry == Default::default() {
                cfg.game_configs.remove(&app_id);
            }
            cfg.save()
                .await
                .context("moved, but failed saving the prefix location")?;
        }
        Ok(())
    })
    .await?;

    if json {
        print_json(&serde_json::json!({
            "app_id": app_id,
            "status": "moved",
            "unified": unified,
            "library": library.to_string_lossy(),
            "steam_restarted": managed,
            "prefix_path": prefix_path.map(|p| p.to_string_lossy().into_owned()),
            "links_copied": links_copied,
            "links_skipped": links_skipped,
            "warnings": warnings,
        }));
    } else {
        if kept_destination {
            cli_println!(
                "Kept app {app_id} in {} and deleted the other copy.",
                library.display()
            );
        } else {
            cli_println!("Moved app {app_id} to {}.", library.display());
        }
    }
    Ok(())
}

/// Status and verb a relocate reports.
pub(super) struct RelocateLabels<'a> {
    /// JSON `status`, e.g. `relinked`.
    pub status: &'static str,
    /// Error-message verb, e.g. `relink`.
    pub verb: &'static str,
    /// Success line from the install path.
    pub human: Box<dyn FnOnce(&std::path::Path) -> String + Send + 'a>,
}

/// Steam-guarded relink/import shared body.
///
/// `plan` runs before Steam stops.
pub(super) async fn steam_guarded_relocate<P>(
    app_id: u32,
    library: PathBuf,
    restart_steam: bool,
    json: bool,
    labels: RelocateLabels<'_>,
    plan: impl AsyncFnOnce(&SteamClient, PathBuf) -> Result<P>,
    apply: impl AsyncFnOnce(&SteamClient, P) -> Result<std::path::PathBuf>,
) -> Result<()> {
    let RelocateLabels {
        status,
        verb,
        human,
    } = labels;
    let client = authed_client().await?;
    let planned = plan(&client, library.clone())
        .await
        .with_context(|| format!("cannot {verb} app {app_id}"))?;
    let managed = steam_guard_stop(restart_steam, json)?;
    let path = with_steam_stopped(managed, json, async {
        apply(&client, planned)
            .await
            .with_context(|| format!("failed to {verb} app {app_id}"))
    })
    .await?;

    if json {
        print_json(&serde_json::json!({
            "app_id": app_id,
            "status": status,
            "library": library.to_string_lossy(),
            "install_path": path.to_string_lossy(),
            "steam_restarted": managed,
        }));
    } else {
        cli_println!("{}", human(&path));
    }
    Ok(())
}

pub(crate) async fn cmd_relink(
    app_id: u32,
    library: PathBuf,
    restart_steam: bool,
    json: bool,
) -> Result<()> {
    let human = |_: &std::path::Path| format!("Relinked app {app_id} to {}.", library.display());
    steam_guarded_relocate(
        app_id,
        library.clone(),
        restart_steam,
        json,
        RelocateLabels {
            status: "relinked",
            verb: "relink",
            human: Box::new(human),
        },
        async |client, lib| client.plan_relink(app_id, lib).await,
        async |client, plan| client.relink_install(plan).await,
    )
    .await
}

pub(crate) async fn cmd_import(
    app_id: u32,
    library: PathBuf,
    platform: Option<PlatformArg>,
    restart_steam: bool,
    json: bool,
) -> Result<()> {
    // Default to the OS we're running on for the depot/platform match.
    let platform: DepotPlatform = platform.map_or_else(DepotPlatform::host, Into::into);
    let human = |path: &std::path::Path| format!("Imported app {app_id} from {}.", path.display());
    steam_guarded_relocate(
        app_id,
        library,
        restart_steam,
        json,
        RelocateLabels {
            status: "imported",
            verb: "import",
            human: Box::new(human),
        },
        async |client, lib| client.plan_import(app_id, lib, platform).await,
        async |client, plan| client.import_install(plan).await,
    )
    .await
}
