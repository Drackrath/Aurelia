//! Move, relink and import installs.

use super::*;
use aurelia::library::relocate::plan::Unify;

pub(crate) async fn cmd_move(
    app_id: u32,
    library: PathBuf,
    restart_steam: bool,
    unify: Option<UnifyArg>,
    json: bool,
) -> Result<()> {
    use aurelia::library::relocate::game::{MoveRequest, move_game};

    let client = authed_client().await?.with_steam_restart(restart_steam);
    let request = MoveRequest {
        app_id,
        library: library.clone(),
        unify: unify.map(Into::into),
    };
    let mut printer = ProgressPrinter::new(json);
    let moved = move_game(&client, request, &mut |e| printer.event(e)).await?;
    let kept_destination = moved.unified == Some(Unify::Destination);
    let unified = moved.unified.map(|kept| match kept {
        Unify::Destination => "destination",
        Unify::Source => "source",
    });

    if json {
        print_json(&serde_json::json!({
            "app_id": app_id,
            "status": "moved",
            "unified": unified,
            "library": library.to_string_lossy(),
            "steam_restarted": moved.steam_restarted,
            "prefix_path": moved.prefix_path.map(|p| p.to_string_lossy().into_owned()),
            "links_copied": moved.links_copied,
            "links_skipped": moved.links_skipped,
            "warnings": moved.warnings,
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

/// Relink and import's shared body. `plan` checks before `apply` leases any
/// Steam file.
pub(super) async fn relocate_with<P>(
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
    let client = authed_client().await?.with_steam_restart(restart_steam);
    let planned = plan(&client, library.clone())
        .await
        .with_context(|| format!("cannot {verb} app {app_id}"))?;
    let path = apply(&client, planned)
        .await
        .with_context(|| format!("failed to {verb} app {app_id}"))?;
    let steam_restarted = client.steam_restarted()?;

    if json {
        print_json(&serde_json::json!({
            "app_id": app_id,
            "status": status,
            "library": library.to_string_lossy(),
            "install_path": path.to_string_lossy(),
            "steam_restarted": steam_restarted,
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
    relocate_with(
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
    relocate_with(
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
