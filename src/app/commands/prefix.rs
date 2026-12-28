//! `prefix` command handlers.

use crate::app::commands::common::*;

use anyhow::Result;
use aurelia::library::prefix::{self, GamePrefix};

/// Fields every `prefix` command reports.
fn prefix_json(found: &GamePrefix) -> serde_json::Value {
    serde_json::json!({
        "app_id": found.app_id,
        "path": found.folder,
        "wine_prefix": found.wine_prefix,
        "exists": found.exists,
        "custom": found.custom,
        "shared": found.shared,
        "also_used_by": found.also_used_by,
    })
}

/// `prefix path`: print the prefix folder.
pub(crate) async fn cmd_prefix_path(app_id: u32, json: bool) -> Result<()> {
    let found = prefix::locate(app_id).await?;
    if json {
        print_json(&prefix_json(&found));
        return Ok(());
    }
    cli_println!("{}", found.folder.display());
    // stderr keeps the path pipeable.
    if !found.exists {
        cli_eprintln!("(does not exist yet; Proton creates it on the first launch)");
    }
    if found.shared {
        cli_eprintln!("(Aurelia's shared Steam prefix, used by other games too)");
    }
    Ok(())
}

/// `prefix open`: use the file manager.
pub(crate) async fn cmd_prefix_open(app_id: u32, json: bool) -> Result<()> {
    let found = prefix::locate(app_id).await?;
    prefix::open(&found)?;
    if json {
        let mut value = prefix_json(&found);
        value["status"] = "opened".into();
        print_json(&value);
    } else {
        cli_println!("Opened {}", found.folder.display());
    }
    Ok(())
}

/// `prefix reset`: delete it after confirmation.
pub(crate) async fn cmd_prefix_reset(
    app_id: u32,
    backup: bool,
    yes: bool,
    json: bool,
) -> Result<()> {
    let found = prefix::locate(app_id).await?;
    // Refuse before asking.
    prefix::check_reset(&found).await?;
    confirm_write("reset the prefix", &reset_prompt(&found, backup), yes, json)?;
    let moved = prefix::reset(&found, backup).await?;
    if json {
        let mut value = prefix_json(&found);
        value["exists"] = found.folder.is_dir().into();
        value["status"] = "reset".into();
        value["backup"] = serde_json::json!(moved);
        print_json(&value);
        return Ok(());
    }
    match moved {
        Some(dir) => cli_println!("Moved the prefix to {}", dir.display()),
        None => cli_println!("Deleted {}", found.folder.display()),
    }
    cli_println!("Proton creates a new prefix on the next launch.");
    Ok(())
}

fn reset_prompt(found: &GamePrefix, backup: bool) -> String {
    let folder = found.folder.display();
    let mut text = if backup {
        format!(
            "This moves the Proton prefix of app {} aside:\n  {folder}\n",
            found.app_id
        )
    } else {
        format!(
            "This deletes the Proton prefix of app {}:\n  {folder}\n\
             Save games inside it that are not in the Steam Cloud are lost \
             (--backup keeps them).\n",
            found.app_id
        )
    };
    if !found.also_used_by.is_empty() {
        let ids: Vec<String> = found.also_used_by.iter().map(u32::to_string).collect();
        text.push_str(&format!("Also used by app {}.\n", ids.join(", ")));
    }
    text.push_str("Continue? [y/N] ");
    text
}
