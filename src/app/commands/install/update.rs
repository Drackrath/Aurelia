//! Verify, update, language and update checks.

use super::*;
use crate::app::output::table::Table;
use aurelia::library::install;

pub(crate) async fn cmd_verify(app_id: u32, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let mut printer = ProgressPrinter::new(json);
    install::verify(&client, app_id, &mut |e| printer.event(e)).await?;
    report_operation(app_id, "verified", json);
    Ok(())
}

pub(crate) async fn cmd_update(
    app_id: u32,
    force: bool,
    restart_steam: bool,
    json: bool,
) -> Result<()> {
    // A pinned (downgraded) game must not be silently upgraded. `--force` overrides.
    if !force {
        install::refuse_pinned(app_id).await?;
    }

    let client = authed_client().await?.with_steam_restart(restart_steam);
    let mut printer = ProgressPrinter::new(json);
    install::update(&client, app_id, &mut |e| printer.event(e)).await?;
    report_operation(app_id, "updated", json);
    Ok(())
}

/// `set-language`: swap a game's language depots.
pub(crate) async fn cmd_set_language(
    app_id: u32,
    language: String,
    restart_steam: bool,
    json: bool,
) -> Result<()> {
    let client = authed_client().await?.with_steam_restart(restart_steam);
    let mut printer = ProgressPrinter::new(json);
    install::set_language(&client, app_id, &language, &mut |e| printer.event(e)).await?;
    if json {
        print_json(&serde_json::json!({
            "app_id": app_id,
            "language": language.trim().to_ascii_lowercase(),
            "status": "language_set",
        }));
    } else {
        cli_println!("App {app_id} now uses {language}.");
    }
    Ok(())
}

/// `aurelia update` with no app id: list every installed game whose active branch
/// has a newer build available than what's on disk.
pub(crate) async fn cmd_check_updates(json: bool) -> Result<()> {
    let mut client = authed_client().await?;
    let install::UpdateReport {
        checked,
        updates,
        pinned,
        steam_config_mismatch: mismatched,
    } = install::check_updates(&mut client).await?;
    if checked == 0 {
        if json {
            print_json(&serde_json::json!({ "updates": [] }));
        } else {
            cli_println!("No installed games found.");
        }
        return Ok(());
    }

    if json {
        let arr: Vec<_> = updates
            .iter()
            .map(|g| {
                serde_json::json!({
                    "app_id": g.app_id,
                    "name": g.name,
                    "active_branch": g.active_branch,
                })
            })
            .collect();
        let pinned_arr: Vec<_> = pinned
            .iter()
            .map(|g| serde_json::json!({ "app_id": g.app_id, "name": g.name }))
            .collect();
        let mismatch_arr: Vec<_> = mismatched
            .iter()
            .map(|g| serde_json::json!({ "app_id": g.app_id, "name": g.name }))
            .collect();
        print_json(&serde_json::json!({
            "updates": arr,
            "pinned": pinned_arr,
            "steam_config_mismatch": mismatch_arr,
        }));
        return Ok(());
    }

    if updates.is_empty() {
        cli_println!("All installed games are up to date.");
    } else {
        let mut table = Table::new().right("AppId").left("Name");
        for g in &updates {
            table.row([
                g.app_id.to_string(),
                format!("{}{}", g.name, branch_suffix(g)),
            ]);
        }
        table.print();
        cli_println!(
            "\n{} game(s) need an update. Run `aurelia update <app_id>` to install one.",
            updates.len()
        );
    }

    if !mismatched.is_empty() {
        cli_println!(
            "\nSteam wants a different depot set (language or compatibility tool), \
             not a newer build; `aurelia update` can't fix these:"
        );
        let mut table = Table::new().right("AppId").left("Name");
        for g in &mismatched {
            table.row([g.app_id.to_string(), g.name.clone()]);
        }
        table.print();
    }

    if !pinned.is_empty() {
        cli_println!("\nPinned (held at a fixed version; `aurelia unpin <app_id>` to release):");
        let mut table = Table::new().right("AppId").left("Name");
        for g in &pinned {
            table.row([g.app_id.to_string(), g.name.clone()]);
        }
        table.print();
    }
    Ok(())
}
