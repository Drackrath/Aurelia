//! `info` command handlers.

use crate::app::output::table::Table;
use aurelia::web::steam_urls;

use crate::app::commands::common::*;

use anyhow::{Context, Result};
use aurelia::launch::targets::LaunchOption;
use aurelia::library::app_info::{ExtendedInfo, InfoRequest, app_details};
use aurelia::library::dlc::{self, DlcRequest, DlcToggled};
use aurelia::steam_client::StoreAppInfo;
use std::path::PathBuf;

pub(crate) async fn cmd_set_dlc(
    app_ids: &[u32],
    enable: bool,
    restart_steam: bool,
    json: bool,
) -> Result<()> {
    let client = restored_client().await?.with_steam_restart(restart_steam);
    let DlcToggled {
        changed,
        steam_restarted,
    } = dlc::set_dlc_enabled(&client, app_ids, enable).await?;

    let action = if enable { "enabled" } else { "disabled" };
    if json {
        // First id keeps the old shape.
        let (first, first_base) = changed.first().copied().unzip();
        print_json(&serde_json::json!({
            "app_id": first,
            "base_app_id": first_base,
            "app_ids": changed.iter().map(|(id, _)| id).collect::<Vec<_>>(),
            "status": action,
            "steam_restarted": steam_restarted,
            "steam_restart_required": false,
        }));
        return Ok(());
    }

    for (app_id, base) in &changed {
        cli_println!("DLC {app_id} {action} for base game {base}.");
    }
    if enable {
        cli_println!(
            "(Toggles the flag only — run `aurelia install <dlc>` if the content isn't downloaded.)"
        );
    }
    Ok(())
}

pub(crate) async fn cmd_branches(app_id: u32, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let branches = client
        .fetch_branches(app_id)
        .await
        .with_context(|| format!("failed to fetch branches for app {app_id}"))?;
    if json {
        print_json(&serde_json::json!({ "app_id": app_id, "branches": branches }));
        return Ok(());
    }
    if branches.is_empty() {
        cli_println!("No branches reported.");
    } else {
        for b in branches {
            cli_println!("{b}");
        }
    }
    Ok(())
}

pub(crate) async fn cmd_set_branch(
    app_id: u32,
    branch: String,
    restart_steam: bool,
    json: bool,
) -> Result<()> {
    let client = authed_client().await?.with_steam_restart(restart_steam);
    client
        .update_app_branch(app_id, &branch)
        .await
        .with_context(|| format!("failed to switch app {app_id} to branch {branch}"))?;
    client.steam_restarted()?;
    if json {
        print_json(&serde_json::json!({ "app_id": app_id, "branch": branch, "status": "set" }));
    } else {
        cli_println!(
            "App {app_id} set to branch '{branch}'. Run `aurelia update {app_id}` to apply."
        );
    }
    Ok(())
}

pub(crate) async fn cmd_info(request: InfoRequest, json: bool) -> Result<()> {
    let single = request.app_ids.len() == 1;
    let apps = app_details(authed_client(), request).await?;
    if json {
        let items: Vec<serde_json::Value> = apps
            .iter()
            .map(|a| info_json_value(&a.store, &a.dlc, a.extended.as_ref()))
            .collect();
        // One id keeps the object shape.
        match items.as_slice() {
            [only] if single => print_json(only),
            _ => print_json(&serde_json::Value::Array(items)),
        }
        return Ok(());
    }
    for (i, app) in apps.iter().enumerate() {
        if i > 0 {
            cli_println!("\n{}", "─".repeat(60));
        }
        print_info_human(&app.store, &app.dlc, app.extended.as_ref());
    }
    Ok(())
}

/// Build the `--json` object for one app from its CM metadata, DLC list and
/// optional `--extended` storefront data.
pub(crate) fn info_json_value(
    details: &StoreAppInfo,
    dlc: &[(u32, Option<String>)],
    extended_info: Option<&ExtendedInfo>,
) -> serde_json::Value {
    let mut value = serde_json::json!({
        "app_id": details.app_id,
        "name": details.name,
        "type": details.app_type,
        "is_free": details.is_free,
        "early_access": details.is_early_access,
        "description": details.short_description,
        "full_description": details.full_description,
        "developers": details.developers,
        "publishers": details.publishers,
        "franchises": details.franchises,
        "release_date": details.release_date,
        "coming_soon": details.coming_soon,
        "price": details.price,
        "discount_pct": details.discount_pct,
        "country": details.country,
        "price_cents": details.price_cents,
        "original_price": details.original_price,
        "original_price_cents": details.original_price_cents,
        "discount_end": details.discount_end,
        "discount_end_date": details.discount_end.map(|t| aurelia::core::time::unix_to_ymd(t as i64)),
        "region_locked": details.region_locked,
        "purchase_options": details.purchase_options,
        "tags": details.tags,
        "rating": details.rating,
        "links": details.links,
        "screenshots": details.screenshots,
        "trailers": details.trailers,
        "platforms": details.platforms,
        "reviews": details.review_summary,
        "store_url": steam_urls::store_url(details.app_id),
        "assets": {
            "header": details.assets.header,
            "capsule": details.assets.capsule,
            "hero": details.assets.hero,
            "background": details.assets.background,
            "logo": details.assets.logo,
        },
        "dlc": dlc.iter().map(|(id, name)| serde_json::json!({"app_id": id, "name": name})).collect::<Vec<_>>(),
    });
    if let Some(web) = extended_info {
        // `tags` kept for older consumers; now CM-sourced.
        let tag_names: Vec<&str> = details
            .tags
            .iter()
            .filter_map(|t| t.name.as_deref())
            .collect();
        value["extended"] = serde_json::json!({
            "genres": web.genres,
            "categories": web.categories,
            "tags": tag_names,
            "metacritic": web.metacritic,
            "metacritic_url": web.metacritic_url,
            "website": web.website,
            "drm_notice": web.drm_notice,
            "requirements": {
                "minimum": web.requirements_minimum,
                "recommended": web.requirements_recommended,
            },
        });
    }
    value
}

/// Render the human-readable `info` block for one app to stdout.
pub(crate) fn print_info_human(
    details: &StoreAppInfo,
    dlc: &[(u32, Option<String>)],
    extended_info: Option<&ExtendedInfo>,
) {
    // --- Header ---
    let ea = if details.is_early_access {
        " [Early Access]"
    } else {
        ""
    };
    cli_println!("{}  (app {}){ea}", details.name, details.app_id);
    if !details.app_type.is_empty() {
        cli_println!("Type       : {}", details.app_type);
    }
    if !details.developers.is_empty() {
        cli_println!("Developers : {}", details.developers.join(", "));
    }
    if !details.publishers.is_empty() {
        cli_println!("Publishers : {}", details.publishers.join(", "));
    }
    if !details.franchises.is_empty() {
        cli_println!("Franchises : {}", details.franchises.join(", "));
    }
    if let Some(date) = &details.release_date {
        let suffix = if details.coming_soon {
            " (coming soon)"
        } else {
            ""
        };
        cli_println!("Released   : {date}{suffix}");
    }
    if let Some(price) = &details.price {
        let discount = if details.discount_pct > 0 {
            let mut note = format!(" (-{}%", details.discount_pct);
            if let Some(orig) = &details.original_price {
                note.push_str(&format!(", was {orig}"));
            }
            if let Some(end) = details.discount_end {
                note.push_str(&format!(
                    ", until {}",
                    aurelia::core::time::unix_to_ymd(end as i64)
                ));
            }
            note.push(')');
            note
        } else {
            String::new()
        };
        let region = if details.country.is_empty() {
            String::new()
        } else {
            format!("  [{}]", details.country)
        };
        cli_println!("Price      : {price}{discount}{region}");
    }
    if details.region_locked {
        cli_println!("Region     : not sold in {}", details.country);
    }
    if !details.platforms.is_empty() {
        cli_println!("Platforms  : {}", details.platforms.join(", "));
    }
    if let Some(reviews) = &details.review_summary {
        cli_println!("Reviews    : {reviews}");
    }
    let tag_names: Vec<&str> = details
        .tags
        .iter()
        .filter_map(|t| t.name.as_deref())
        .take(20)
        .collect();
    if !tag_names.is_empty() {
        cli_println!("Tags       : {}", tag_names.join(", "));
    }
    if let Some(rating) = &details.rating {
        let descriptors = if rating.descriptors.is_empty() {
            String::new()
        } else {
            format!(" ({})", rating.descriptors.join(", "))
        };
        cli_println!(
            "Rating     : {} {}{descriptors}",
            rating.system.to_uppercase(),
            rating.rating.to_uppercase()
        );
    }
    if let Some(web) = extended_info {
        if let Some(score) = web.metacritic {
            cli_println!("Metacritic : {score}");
        }
        if let Some(site) = &web.website {
            cli_println!("Website    : {site}");
        }
    }

    // --- Description ---
    if !details.short_description.is_empty() {
        cli_println!("\nDescription:");
        for line in wrap_text(&details.short_description, 88) {
            cli_println!("  {line}");
        }
    }

    // --- Extended: genres / categories / requirements ---
    if let Some(web) = extended_info {
        if !web.genres.is_empty() {
            cli_println!("Genres    : {}", web.genres.join(", "));
        }
        if !web.categories.is_empty() {
            cli_println!("Categories: {}", web.categories.join(", "));
        }
        if let Some(notice) = &web.drm_notice {
            cli_println!("DRM       : {notice}");
        }
        if !web.requirements_minimum.is_empty() {
            cli_println!("\nMinimum requirements:");
            for line in &web.requirements_minimum {
                cli_println!("  {line}");
            }
        }
        if !web.requirements_recommended.is_empty() {
            cli_println!("\nRecommended requirements:");
            for line in &web.requirements_recommended {
                cli_println!("  {line}");
            }
        }
    }

    // --- Artwork ---
    let a = &details.assets;
    if a.header.is_some() || a.capsule.is_some() || a.background.is_some() {
        cli_println!("\nArtwork:");
        if let Some(u) = &a.header {
            cli_println!("  header    : {u}");
        }
        if let Some(u) = &a.capsule {
            cli_println!("  capsule   : {u}");
        }
        if let Some(u) = &a.hero {
            cli_println!("  hero      : {u}");
        }
        if let Some(u) = &a.background {
            cli_println!("  background: {u}");
        }
        if let Some(u) = &a.logo {
            cli_println!("  logo      : {u}");
        }
    }

    // --- DLC ---
    if !dlc.is_empty() {
        cli_println!("\nDLC ({}):", dlc.len());
        let mut table = Table::new().right("AppId").left("Name");
        for (id, name) in dlc {
            let name = name
                .clone()
                .unwrap_or_else(|| "(name unavailable)".to_string());
            table.row([id.to_string(), name]);
        }
        table.print();
    }
}

pub(crate) async fn cmd_dlc(app_id: u32, all: bool, no_cache: bool, json: bool) -> Result<()> {
    let request = DlcRequest {
        app_id,
        all,
        no_cache,
    };
    let dlc = dlc::list_dlc(authed_client(), request).await?;

    if json {
        let value = serde_json::json!({
            "app_id": app_id,
            "dlc": dlc.iter().map(|d| {
                let (s, store) = (d.state.as_ref(), d.store.as_ref());
                serde_json::json!({
                    "app_id": d.app_id,
                    "name": d.name(),
                    "owned": s.map(|s| s.owned),
                    "installed": s.map(|s| s.installed),
                    "disabled": s.map(|s| s.disabled),
                    "price": store.and_then(|i| i.price.clone()),
                    "discount_pct": store.map(|i| i.discount_pct),
                    "discount_end_date": store
                        .and_then(|i| i.discount_end)
                        .map(|t| aurelia::core::time::unix_to_ymd(t as i64)),
                    "release_date": store.and_then(|i| i.release_date.clone()),
                    "reviews": store.and_then(|i| i.review_summary.clone()),
                    "image_url": d.image_url(),
                    "image_fallback_url": d.fallback_image_url(),
                    "store_url": steam_urls::store_url(d.app_id),
                    "retired": d.retired,
                    "type": store.map(|i| i.app_type.clone()).filter(|t| !t.is_empty()),
                })
            }).collect::<Vec<_>>(),
        });
        print_json(&value);
        return Ok(());
    }

    if dlc.is_empty() {
        cli_println!("No DLC for app {app_id}.");
        return Ok(());
    }
    let mut table = Table::new()
        .right("AppId")
        .left("Owned")
        .left("Status")
        .left("Price")
        .left("Name");
    for d in &dlc {
        let mut name = d.name().unwrap_or("(name unavailable)").to_string();
        if d.retired == Some(true) {
            name.push_str(" (retired)");
        }
        let price = d
            .store
            .as_ref()
            .map(|i| {
                let p = i.price.clone().unwrap_or_else(|| "-".to_string());
                if i.discount_pct > 0 {
                    format!("{p} (-{}%)", i.discount_pct)
                } else {
                    p
                }
            })
            .unwrap_or_else(|| "-".to_string());
        let s = d.state.as_ref();
        let owned = match s.map(|s| s.owned) {
            Some(true) => "yes",
            Some(false) => "no",
            None => "?",
        };
        // Installed/disabled describe the local content state of an owned DLC.
        let status = match s {
            Some(s) if !s.installed => "not-installed",
            Some(s) if s.disabled => "disabled",
            Some(_) => "enabled",
            None => "?",
        };
        table.row([
            d.app_id.to_string(),
            owned.to_string(),
            status.to_string(),
            price,
            name,
        ]);
    }
    table.print();
    Ok(())
}

pub(crate) async fn cmd_drm(app_id: u32, json: bool) -> Result<()> {
    use aurelia::steam_client::EncryptedTicketOutcome;

    let client = authed_client().await?;
    let country = resolve_steam_country(None).await?;
    let name = client
        .fetch_store_apps(&[app_id], "english", &country)
        .await
        .ok()
        .and_then(|apps| apps.into_iter().find(|a| a.app_id == app_id))
        .map(|a| a.name)
        .filter(|n| !n.is_empty());

    let ownership = client.get_app_ticket(app_id).await;
    let encrypted = client.request_encrypted_app_ticket(app_id).await;

    if json {
        let (enc_status, enc_bytes, enc_eresult) = match &encrypted {
            Ok(EncryptedTicketOutcome::Issued(t)) => ("issued", Some(t.len()), None),
            Ok(EncryptedTicketOutcome::Refused(r)) => ("refused", None, Some(*r)),
            Err(_) => ("error", None, None),
        };
        print_json(&serde_json::json!({
            "app_id": app_id,
            "name": name,
            "owned": ownership.is_ok(),
            "ownership_ticket_bytes": ownership.as_ref().ok().map(|t| t.len()),
            "ownership_error": ownership.as_ref().err().map(|e| format!("{e:#}")),
            "encrypted_ticket": {
                "status": enc_status,
                "bytes": enc_bytes,
                "eresult": enc_eresult,
                "error": encrypted.as_ref().err().map(|e| format!("{e:#}")),
            },
        }));
        return Ok(());
    }

    let title = name.unwrap_or_else(|| format!("app {app_id}"));
    cli_println!("DRM verification for {title} ({app_id})");
    match &ownership {
        Ok(t) => cli_println!(
            "  ownership ticket:     issued ({} bytes) — account holds a license",
            t.len()
        ),
        Err(e) => cli_println!("  ownership ticket:     not issued — {e:#}"),
    }
    match &encrypted {
        Ok(EncryptedTicketOutcome::Issued(t)) => {
            cli_println!("  encrypted app ticket: issued ({} bytes)", t.len());
        }
        Ok(EncryptedTicketOutcome::Refused(2)) => cli_println!(
            "  encrypted app ticket: refused (eresult 2) — the app likely has no encrypted-ticket key configured"
        ),
        Ok(EncryptedTicketOutcome::Refused(25)) => cli_println!(
            "  encrypted app ticket: refused (eresult 25) — rate limited, retry in a minute"
        ),
        Ok(EncryptedTicketOutcome::Refused(r)) => {
            cli_println!("  encrypted app ticket: refused (eresult {r})");
        }
        Err(e) => cli_println!("  encrypted app ticket: error — {e:#}"),
    }
    Ok(())
}

pub(crate) async fn cmd_achievements(
    app_id: u32,
    user: Option<String>,
    lang: Option<String>,
    json: bool,
) -> Result<()> {
    let client = authed_client().await?;
    let steam_id = match user {
        Some(u) => Some(resolve_user_ident(&client, &u).await?),
        None => None,
    };
    let lang = resolve_steam_language(lang).await;
    let result = client
        .fetch_achievements(app_id, &lang, steam_id)
        .await
        .with_context(|| format!("failed to fetch achievements for app {app_id}"))?;
    let achievements = &result.achievements;
    let total = achievements.iter().filter(|a| !a.archived).count();
    let unlocked = achievements
        .iter()
        .filter(|a| a.unlocked && !a.archived)
        .count();

    if json {
        let arr: Vec<_> = achievements
            .iter()
            .map(|a| {
                serde_json::json!({
                    "achievement_id": a.api_name,
                    "achievement_key": a.api_name,
                    "name": a.name,
                    "description": a.description,
                    "visible": !a.hidden,
                    "image_url_unlocked": a.icon_unlocked,
                    "image_url_locked": a.icon_locked,
                    "rarity": a.global_percent,
                    "unlocked": a.unlocked,
                    "unlock_time": a.unlock_time,
                    "date_unlocked": a.unlock_time.map(|t| format_unix_timestamp(u64::from(t))),
                    "group_id": a.groupid,
                    "archived": a.archived,
                    "progress": a.progress,
                })
            })
            .collect();
        print_json(&serde_json::json!({
            "app_id": app_id,
            "unlocked": unlocked,
            "total": total,
            "achievements": arr,
            "groups": result.groups,
        }));
        return Ok(());
    }

    if achievements.is_empty() {
        cli_println!("No achievements for app {app_id}.");
        return Ok(());
    }
    let mut table = Table::new()
        .left("Done")
        .right("Rarity")
        .left("Unlocked")
        .left("Name");
    for a in achievements {
        let mark = if a.unlocked { "✓" } else { " " };
        let when = a
            .unlock_time
            .map(|t| format_unix_timestamp(u64::from(t)))
            .unwrap_or_else(|| "-".to_string());
        let name = if a.hidden && !a.unlocked {
            format!("{} (hidden)", a.name)
        } else {
            a.name.clone()
        };
        table.row([
            mark.to_string(),
            format!("{:.1}%", a.global_percent),
            when,
            name,
        ]);
    }
    table.print();
    cli_println!("\n{unlocked}/{total} unlocked.");
    Ok(())
}

pub(crate) async fn cmd_depots(app_id: u32, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let depots = client
        .get_depot_list(app_id)
        .await
        .with_context(|| format!("failed to load depots for app {app_id}"))?;

    if json {
        let arr: Vec<_> = depots
            .iter()
            .map(|d| {
                serde_json::json!({
                    "id": d.id,
                    "name": d.name,
                    "size": d.size,
                    "file_count": d.file_count,
                    "config": d.config,
                    "is_owned": d.is_owned,
                })
            })
            .collect();
        print_json(&serde_json::json!({ "app_id": app_id, "depots": arr }));
        return Ok(());
    }

    if depots.is_empty() {
        cli_println!("No depots reported.");
        return Ok(());
    }
    let mut table = Table::new().right("Depot").right("Bytes").left("Name");
    for d in &depots {
        table.row([d.id.to_string(), d.size.to_string(), d.name.clone()]);
    }
    table.print();
    Ok(())
}

/// `launch-options --json` payload.
pub(crate) fn launch_options_json(app_id: u32, options: &[LaunchOption]) -> serde_json::Value {
    let arr: Vec<_> = options
        .iter()
        .map(|LaunchOption { info: o, installed }| {
            serde_json::json!({
                "id": o.id,
                "description": o.description,
                "executable": o.executable,
                "arguments": o.arguments,
                "working_dir": o.working_dir,
                "oslist": o.oslist,
                "osarch": o.osarch,
                "type": o.launch_type,
                "installed": installed,
            })
        })
        .collect();
    serde_json::json!({ "app_id": app_id, "launch_options": arr })
}

pub(crate) async fn cmd_launch_options(app_id: u32, json: bool) -> Result<()> {
    let mut client = authed_client().await?;
    let options = aurelia::launch::targets::launch_options(&mut client, app_id).await?;

    if json {
        print_json(&launch_options_json(app_id, &options));
        return Ok(());
    }

    if options.is_empty() {
        cli_println!("No launch options for app {app_id}.");
        return Ok(());
    }
    let mut table = Table::new()
        .right("Id")
        .left("Os")
        .left("Name")
        .left("Command");
    for LaunchOption { info: o, .. } in &options {
        let os = if o.oslist.is_empty() {
            "any"
        } else {
            &o.oslist
        };
        let desc = if o.description.is_empty() {
            &o.executable
        } else {
            &o.description
        };
        let cmd = format!("{} {}", o.executable, o.arguments);
        table.row([
            o.id.to_string(),
            os.to_string(),
            desc.to_string(),
            cmd.trim().to_string(),
        ]);
    }
    table.print();
    Ok(())
}

pub(crate) async fn cmd_image(
    app_id: u32,
    output: Option<PathBuf>,
    force: bool,
    json: bool,
) -> Result<()> {
    let cache_path = aurelia::library::art::library_image(app_id, force).await?;
    let final_path = match output {
        Some(out) => {
            tokio::fs::copy(&cache_path, &out)
                .await
                .with_context(|| format!("failed writing {}", out.display()))?;
            out
        }
        None => cache_path,
    };
    if json {
        print_json(&serde_json::json!({
            "app_id": app_id,
            "path": final_path.display().to_string(),
        }));
    } else {
        cli_println!("{}", final_path.display());
    }
    Ok(())
}
