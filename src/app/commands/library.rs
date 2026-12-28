//! `library` command handlers.

use crate::app::output::table::Table;

use crate::app::commands::common::*;
use aurelia::library::art::library_art;
use aurelia::library::listing::{ListRequest, list_games};
use aurelia::web::steam_urls;

use anyhow::Result;

pub(crate) async fn cmd_list(request: ListRequest, json: bool) -> Result<()> {
    let (online, show_pics_type) = (request.online_required, request.licensed);
    let mut client = restored_client().await?;
    let games = list_games(&mut client, request).await?;
    if json {
        let enriched: Vec<serde_json::Value> = games
            .iter()
            .map(|listed| {
                let g = &listed.game;
                let mut v = serde_json::to_value(g).unwrap_or_default();
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("assets".into(), library_art(g.app_id, listed.art.as_ref()));
                    obj.insert("type".into(), serde_json::json!(listed.app_type));
                    if show_pics_type {
                        obj.insert("pics_type".into(), serde_json::json!(listed.licence_type));
                    }
                    obj.insert(
                        "store_url".into(),
                        serde_json::json!(steam_urls::store_url(g.app_id)),
                    );
                    obj.insert("collections".into(), serde_json::json!(listed.collections));
                }
                v
            })
            .collect();
        print_json(&enriched);
        return Ok(());
    }

    if games.is_empty() {
        cli_println!("No games match.");
        return Ok(());
    }

    let mut table = Table::new()
        .right("AppId")
        .left("Status")
        .left("License")
        .left("Type");
    if show_pics_type {
        table = table.left("PICSType");
    }
    if online {
        table = table.left("Online");
    }
    let mut table = table.left("Collections").left("Name");
    for listed in &games {
        let g = &listed.game;
        let status = if g.is_installed {
            if g.update_available {
                "update"
            } else if g.steam_config_mismatch {
                "mismatch"
            } else {
                "installed"
            }
        } else {
            "-"
        };
        let license = if g.is_owned {
            "owned"
        } else if g.is_family_shared {
            "family-shared"
        } else {
            "unlicensed"
        };
        let mut branch = branch_suffix(g);
        // Flag games whose only local copy lives in the Steam-Wine client's own
        // library (installed via the in-Wine Steam, e.g. Family-Shared titles) — they
        // launch through the in-Wine Steam rather than Aurelia's Proton pipeline.
        if g.from_windows_steam {
            branch.push_str(" [wine]");
        }
        let kind = listed.app_type.clone().unwrap_or_else(|| "-".to_string());
        let cols = &listed.collections;
        let cols = if cols.is_empty() {
            "-".to_string()
        } else {
            cols.join(", ")
        };
        let mut row = vec![
            g.app_id.to_string(),
            status.to_string(),
            license.to_string(),
            kind,
        ];
        if show_pics_type {
            row.push(
                listed
                    .licence_type
                    .clone()
                    .unwrap_or_else(|| "-".to_string()),
            );
        }
        if online {
            let online_col = match g.online_required {
                Some(true) => "yes",
                Some(false) => "no",
                None => "?",
            };
            row.push(online_col.to_string());
        }
        row.push(cols);
        row.push(format!("{}{}", g.name, branch));
        table.row(row);
    }
    table.print();

    let shared = games.iter().filter(|l| l.game.is_family_shared).count();
    if shared > 0 {
        cli_println!(
            "\n{} game(s), {} via Family Sharing (not licensed to this account).",
            games.len(),
            shared
        );
    } else {
        cli_println!("\n{} game(s).", games.len());
    }
    Ok(())
}

pub(crate) async fn cmd_account(json: bool) -> Result<()> {
    let client = authed_client().await?;
    let mut data = client.get_account_data().await;
    // Resolve the public persona
    data.persona_name = client.own_persona_name().await;
    // Only the daemon has one.
    let daemon_logon_id =
        crate::app::daemon::in_daemon().then(aurelia::steam_client::connection::logon_id);

    if json {
        let value = serde_json::json!({
            "daemon_logon_id": daemon_logon_id,
            "steam_id": data.steam_id,
            "account_name": data.account_name,
            "persona_name": data.persona_name,
            "country": data.country,
            "email": data.email,
            "email_validated": data.email_validated,
            "authed_machines": data.authed_machines,
            "flags": data.flags,
            "vac_bans": data.vac_bans,
            "vac_banned_apps": data.vac_banned_apps,
        });
        print_json(&value);
        return Ok(());
    }

    if let Some(id) = daemon_logon_id {
        cli_println!("DaemonLogonID: {id}");
    }
    cli_println!("Account : {}", data.account_name);
    if let Some(persona) = &data.persona_name {
        cli_println!("Persona : {persona}");
    }
    cli_println!("SteamID : {}", data.steam_id);
    cli_println!("Country : {}", data.country);
    cli_println!(
        "Email   : {} ({})",
        data.email,
        if data.email_validated {
            "validated"
        } else {
            "unvalidated"
        }
    );
    cli_println!("Devices : {}", data.authed_machines);
    cli_println!("VAC bans: {}", data.vac_bans);
    Ok(())
}

/// List the Steam library folders available to install into, with the free
/// space on each, one per line (or a JSON `{ "libraries": [{path, free_bytes}] }`
/// object with `--json`).
pub(crate) async fn cmd_libraries(json: bool) -> Result<()> {
    let libraries: Vec<(String, Option<u64>)> = aurelia::library::install_library_roots()
        .await
        .into_iter()
        .map(|root| {
            let free = aurelia::core::fsutil::available_space(&root);
            (root.to_string_lossy().to_string(), free)
        })
        .collect();

    if json {
        let entries: Vec<serde_json::Value> = libraries
            .iter()
            .map(|(path, free)| serde_json::json!({ "path": path, "free_bytes": free }))
            .collect();
        print_json(&serde_json::json!({ "libraries": entries }));
    } else if libraries.is_empty() {
        cli_println!("No Steam library folders found.");
    } else {
        for (path, free) in &libraries {
            match free {
                Some(bytes) => cli_println!("{path}  ({} free)", human_bytes(*bytes)),
                None => cli_println!("{path}"),
            }
        }
    }
    Ok(())
}
