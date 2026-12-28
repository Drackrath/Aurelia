//! Stop, pause, list, forget and uninstall.

use super::*;
use crate::app::output::table::Table;
use aurelia::library::install::{self, StopOutcome};

/// `aurelia install stop <app_id>`: signal a running install (tracked in this
/// process's registry) to abort. The download loops poll `abort_signal`.
pub(crate) async fn cmd_install_stop(app_id: u32, json: bool) -> Result<()> {
    signal_install(app_id, false, json)
}

/// `aurelia install pause <app_id>`: stop, but stay `paused`.
pub(crate) async fn cmd_install_pause(app_id: u32, json: bool) -> Result<()> {
    signal_install(app_id, true, json)
}

/// Stop or pause a running or queued install.
pub(super) fn signal_install(app_id: u32, pause: bool, json: bool) -> Result<()> {
    match install::stop(app_id, pause)? {
        StopOutcome::Signalled => {}
        // Not running: just relabelled its entry.
        StopOutcome::Relabelled(target) => {
            if json {
                print_result_line(serde_json::json!({
                    "app_id": app_id,
                    "state": target.as_str(),
                }));
            } else {
                cli_println!(
                    "App {app_id} is not downloading; marked {} in the backlog.",
                    target.as_str()
                );
            }
            return Ok(());
        }
        StopOutcome::NotFound => {
            if json {
                print_json(&serde_json::json!({
                    "event": "not_found",
                    "app_id": app_id,
                }));
            } else {
                cli_eprintln!(
                    "no active install for app {app_id} (is the daemon running, and is an install in progress?)"
                );
            }
            return Ok(());
        }
    }

    if json {
        if pause {
            print_json(&serde_json::json!({
                "event": "pausing",
                "app_id": app_id,
            }));
        } else {
            print_json(&serde_json::json!({
                "event": "stopping",
                "app_id": app_id,
            }));
        }
    } else if pause {
        cli_println!("Pausing install of app {app_id} ...");
    } else {
        cli_println!("Stopping install of app {app_id} ...");
    }
    Ok(())
}

/// `aurelia install list`: running installs, then the backlog.
pub(crate) async fn cmd_install_list(json: bool) -> Result<()> {
    let rows = install::list()?;

    if json {
        let arr: Vec<_> = rows
            .iter()
            .map(|r| {
                let mut v = serde_json::json!({
                    "app_id": r.app_id,
                    "name": r.name,
                    "downloaded_bytes": r.downloaded_bytes,
                    "total_bytes": r.total_bytes,
                    "percent": percent_of(r.downloaded_bytes, r.total_bytes),
                    "status": r.status,
                    "is_downloading": r.is_downloading,
                    "state": r.state,
                });
                if let Some(e) = &r.entry {
                    v["platform"] = e.platform.clone().into();
                    v["library"] = e.library.clone().into();
                    v["error_type"] = e.error_type.clone().into();
                    v["added_at"] = e.added_at.into();
                    v["updated_at"] = e.updated_at.into();
                }
                v
            })
            .collect();
        print_json(&serde_json::Value::Array(arr));
        return Ok(());
    }

    if rows.is_empty() {
        cli_println!("No installs in progress or in the backlog.");
        return Ok(());
    }

    let mut table = Table::new()
        .right("AppId")
        .left("State")
        .right("Progress")
        .right("Percent")
        .left("Name");
    for r in &rows {
        let progress = format!(
            "{} / {}",
            human_bytes(r.downloaded_bytes),
            human_bytes(r.total_bytes)
        );
        let label = match (r.name.is_empty(), r.status.is_empty()) {
            (false, true) => r.name.clone(),
            (true, _) => r.status.clone(),
            (false, false) if r.state == "running" => r.name.clone(),
            (false, false) => format!("{} ({})", r.name, r.status),
        };
        table.row([
            r.app_id.to_string(),
            r.state.to_string(),
            progress,
            format!("{:.1}%", percent_of(r.downloaded_bytes, r.total_bytes)),
            label,
        ]);
    }
    table.print();
    Ok(())
}

/// `aurelia install forget <app_id> [--delete-files]`.
pub(crate) async fn cmd_install_forget(app_id: u32, delete_files: bool, json: bool) -> Result<()> {
    let install::Forgotten {
        deleted,
        stage_dropped,
    } = install::forget(app_id, delete_files)?;
    if json {
        print_result_line(serde_json::json!({
            "app_id": app_id,
            "status": "forgotten",
            "deleted": deleted.as_ref().map(|d| d.to_string_lossy().into_owned()),
            "stage_dropped": stage_dropped,
        }));
    } else {
        cli_println!("Removed app {app_id} from the install backlog.");
        if let Some(dir) = deleted {
            cli_println!("Deleted {}", dir.display());
        }
        if stage_dropped {
            cli_println!("Steam already installed this build; dropped Aurelia's staged copy.");
        }
    }
    Ok(())
}

pub(crate) async fn cmd_uninstall(app_id: u32, delete_prefix: bool, json: bool) -> Result<()> {
    let client = authed_client().await?;
    client
        .uninstall_game(app_id, delete_prefix)
        .await
        .with_context(|| match backlog::get(app_id) {
            // An unfinished install has no record until it finishes.
            Ok(Some(_)) => format!(
                "failed to uninstall app {app_id}; remove its unfinished install with \
                 `aurelia install forget {app_id} --delete-files`"
            ),
            _ => format!("failed to uninstall app {app_id}"),
        })?;
    if json {
        print_json(&serde_json::json!({
            "app_id": app_id,
            "uninstalled": true,
            "deleted_prefix": delete_prefix,
        }));
    } else {
        cli_println!("Uninstalled app {app_id}.");
    }
    Ok(())
}
