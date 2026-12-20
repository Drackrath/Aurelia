//! `workshop` command handlers.

use crate::app::cli::*;
use crate::app::commands::common::*;
use crate::app::output::table::Table;

use anyhow::{Context, Result, bail};
use aurelia::core::models::DownloadState;
use aurelia::steam_client::SteamClient;
use aurelia::steam_client::workshop_publish::{ItemChanges, VISIBILITY_PRIVATE, stage};
use std::sync::{Arc, RwLock};

/// Human label for a Workshop entry kind.
pub(crate) fn workshop_kind_label(kind: aurelia::core::models::WorkshopItemKind) -> &'static str {
    match kind {
        aurelia::core::models::WorkshopItemKind::Collection => "collection",
        aurelia::core::models::WorkshopItemKind::Item => "item",
    }
}

/// `workshop browse`: search/browse a game's Workshop to discover items.
pub(crate) async fn cmd_workshop_browse(
    app_id: u32,
    search: Option<String>,
    sort: WorkshopSort,
    count: u32,
    cursor: String,
    tags: Vec<String>,
    json: bool,
) -> Result<()> {
    let client = authed_client().await?;
    let mut page = client
        .query_workshop_files(
            app_id,
            search.as_deref(),
            sort.query_type(),
            &cursor,
            count,
            &tags,
        )
        .await?;
    client.resolve_workshop_creators(&mut page.items).await;

    if json {
        print_json(&serde_json::json!({
            "app_id": app_id,
            "total": page.total,
            "next_cursor": page.next_cursor,
            "items": page.items,
        }));
        return Ok(());
    }

    if page.items.is_empty() {
        cli_println!("No Workshop items found.");
        return Ok(());
    }
    let mut table = Table::new().right("Id").right("Size").left("Title");
    for item in &page.items {
        let size = if item.file_size > 0 {
            human_bytes(item.file_size)
        } else {
            "-".to_string()
        };
        table.row([item.id.to_string(), size, item.title.clone()]);
    }
    table.print();
    cli_println!(
        "\nShowing {} of {} result(s).",
        page.items.len(),
        page.total
    );
    // Offer the next page only when the cursor actually advances.
    if !page.next_cursor.is_empty() && page.next_cursor != cursor {
        cli_println!("Next page: --cursor \"{}\"", page.next_cursor);
    }
    Ok(())
}

/// `workshop info`: show metadata for one or more published files.
pub(crate) async fn cmd_workshop_info(ids: Vec<u64>, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let mut items = client.fetch_published_file_details(&ids).await?;
    client.resolve_workshop_creators(&mut items).await;

    if json {
        print_json(&items);
        return Ok(());
    }
    if items.is_empty() {
        cli_println!("No Workshop items found.");
        return Ok(());
    }
    for item in &items {
        cli_println!("ID      : {}", item.id);
        cli_println!("Title   : {}", item.title);
        cli_println!("App     : {}", item.app_id);
        cli_println!("Type    : {}", workshop_kind_label(item.kind));
        if item.kind == aurelia::core::models::WorkshopItemKind::Collection {
            cli_println!("Items   : {}", item.children.len());
        } else {
            cli_println!("Size    : {}", human_bytes(item.file_size));
            cli_println!("Manifest: {}", item.hcontent_file);
        }
        cli_println!(
            "Updated : {}",
            format_unix_timestamp(item.time_updated.max(0) as u64)
        );
        cli_println!();
    }
    Ok(())
}

/// `workshop list`: the items you're subscribed to for a game.
pub(crate) async fn cmd_workshop_list(app_id: u32, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let ids = client.fetch_subscribed_items(app_id).await?;
    let items = client.fetch_published_file_details(&ids).await?;

    if json {
        print_json(&items);
        return Ok(());
    }
    if items.is_empty() {
        cli_println!("No subscribed Workshop items for app {app_id}.");
        return Ok(());
    }
    let mut table = Table::new().right("Id").right("Size").left("Title");
    for item in &items {
        table.row([
            item.id.to_string(),
            human_bytes(item.file_size),
            item.title.clone(),
        ]);
    }
    table.print();
    cli_println!("\n{} subscribed item(s).", items.len());
    Ok(())
}

/// Expand collection ids to leaf item ids unless `no_recurse`.
pub(crate) async fn workshop_resolve_ids(
    client: &SteamClient,
    ids: Vec<u64>,
    no_recurse: bool,
) -> Result<Vec<u64>> {
    if no_recurse {
        Ok(ids)
    } else {
        client.expand_collections(&ids).await
    }
}

/// Connect, expand collections, resolve metadata.
async fn resolve_workshop_items(
    ids: Vec<u64>,
    no_recurse: bool,
) -> Result<(SteamClient, Vec<aurelia::core::models::WorkshopItem>)> {
    let client = authed_client().await?;
    let leaf_ids = workshop_resolve_ids(&client, ids, no_recurse).await?;
    let items = client.fetch_published_file_details(&leaf_ids).await?;
    Ok((client, items))
}

/// Run `op` per item, reporting progress.
async fn for_each_workshop_item<'a, F, Fut>(
    client: &'a SteamClient,
    items: &'a [aurelia::core::models::WorkshopItem],
    past_tense: &str,
    fail_verb: &str,
    json: bool,
    op: F,
) -> Result<Vec<u64>>
where
    F: Fn(&'a SteamClient, u64, u32) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let mut acted = Vec::new();
    for item in items {
        op(client, item.id, item.app_id)
            .await
            .with_context(|| format!("failed to {fail_verb} Workshop item {}", item.id))?;
        acted.push(item.id);
        if !json {
            cli_println!("{past_tense} Workshop item {} ({}).", item.id, item.title);
        }
    }
    Ok(acted)
}

/// Download one item; drive progress.
async fn install_one_workshop_item(
    client: &SteamClient,
    item: &aurelia::core::models::WorkshopItem,
    json: bool,
) -> Result<()> {
    let state = Arc::new(RwLock::new(DownloadState::default()));
    let rx = client
        .install_workshop_item(item, state)
        .await
        .with_context(|| format!("failed to start install for Workshop item {}", item.id))?;
    drive_progress(rx, json).await
}

/// `workshop install`: download item(s)/collection(s) and register them.
pub(crate) async fn cmd_workshop_install(
    ids: Vec<u64>,
    no_recurse: bool,
    json: bool,
) -> Result<()> {
    let (client, items) = resolve_workshop_items(ids, no_recurse).await?;
    if items.is_empty() {
        bail!("no installable Workshop items resolved");
    }

    for item in &items {
        if !json {
            cli_println!("Installing Workshop item {} ({}) ...", item.id, item.title);
        }
        install_one_workshop_item(&client, item, json).await?;
        if json {
            print_result_line(serde_json::json!({
                "id": item.id,
                "app_id": item.app_id,
                "status": "installed",
            }));
        }
    }
    Ok(())
}

/// `workshop uninstall`: remove installed item(s)/collection(s).
pub(crate) async fn cmd_workshop_uninstall(
    ids: Vec<u64>,
    no_recurse: bool,
    json: bool,
) -> Result<()> {
    // GetDetails resolves each item's owning app id (needed to find its files).
    let (client, items) = resolve_workshop_items(ids, no_recurse).await?;

    let removed = for_each_workshop_item(
        &client,
        &items,
        "Uninstalled",
        "uninstall",
        json,
        |c, id, app| c.uninstall_workshop_item(id, app),
    )
    .await?;
    if json {
        print_json(&serde_json::json!({ "uninstalled": removed }));
    } else if removed.is_empty() {
        cli_println!("Nothing to uninstall.");
    }
    Ok(())
}

/// `workshop subscribe`: subscribe (and optionally install) item(s)/collection(s).
pub(crate) async fn cmd_workshop_subscribe(
    ids: Vec<u64>,
    install: bool,
    no_recurse: bool,
    json: bool,
) -> Result<()> {
    let (client, items) = resolve_workshop_items(ids, no_recurse).await?;

    let subscribed = for_each_workshop_item(
        &client,
        &items,
        "Subscribed to",
        "subscribe to",
        json,
        |c, id, app| c.subscribe_published_file(id, app),
    )
    .await?;

    if install {
        for item in &items {
            if !json {
                cli_println!("Installing Workshop item {} ...", item.id);
            }
            install_one_workshop_item(&client, item, json).await?;
        }
    }

    if json {
        print_json(&serde_json::json!({ "subscribed": subscribed, "installed": install }));
    }
    Ok(())
}

/// `workshop unsubscribe`: unsubscribe from item(s)/collection(s).
pub(crate) async fn cmd_workshop_unsubscribe(
    ids: Vec<u64>,
    no_recurse: bool,
    json: bool,
) -> Result<()> {
    let (client, items) = resolve_workshop_items(ids, no_recurse).await?;

    let unsubscribed = for_each_workshop_item(
        &client,
        &items,
        "Unsubscribed from",
        "unsubscribe from",
        json,
        |c, id, app| c.unsubscribe_published_file(id, app),
    )
    .await?;
    if json {
        print_json(&serde_json::json!({ "unsubscribed": unsubscribed }));
    }
    Ok(())
}

/// `workshop status`: installed vs subscribed (with update detection) for a game.
pub(crate) async fn cmd_workshop_status(app_id: u32, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let installed = client.read_installed_workshop(app_id).await?;
    // Subscriptions and live manifests need the network; treat them as best-effort
    // so `status` still reports the local install set when offline.
    let subscribed = client
        .fetch_subscribed_items(app_id)
        .await
        .unwrap_or_default();

    // Union of installed + subscribed ids, to fetch current manifests for update detection.
    let mut all_ids: Vec<u64> = installed.iter().map(|i| i.id).collect();
    for &s in &subscribed {
        if !all_ids.contains(&s) {
            all_ids.push(s);
        }
    }
    let details = client
        .fetch_published_file_details(&all_ids)
        .await
        .unwrap_or_default();

    // Index details and the installed set once, so resolving each row is a hash
    // lookup rather than a linear scan per id (the loops below run twice over the
    // same data in the JSON and human paths).
    let detail_by_id: std::collections::HashMap<u64, &aurelia::core::models::WorkshopItem> =
        details.iter().map(|d| (d.id, d)).collect();
    let installed_by_id: std::collections::HashMap<u64, &_> =
        installed.iter().map(|i| (i.id, i)).collect();

    // Precompute each row's status once (id, title, installed, subscribed, update),
    // shared by both the JSON and human renderings below.
    struct StatusRow {
        id: u64,
        title: String,
        installed: bool,
        subscribed: bool,
        update: bool,
    }
    let rows: Vec<StatusRow> = all_ids
        .iter()
        .map(|&id| {
            let inst = installed_by_id.get(&id).copied();
            let current_manifest = detail_by_id.get(&id).map(|d| d.hcontent_file);
            let update = match (inst, current_manifest) {
                (Some(i), Some(cur)) => cur != 0 && cur != i.manifest_id,
                _ => false,
            };
            StatusRow {
                id,
                title: detail_by_id
                    .get(&id)
                    .map(|d| d.title.clone())
                    .unwrap_or_default(),
                installed: inst.is_some(),
                subscribed: subscribed.contains(&id),
                update,
            }
        })
        .collect();

    if json {
        let arr: Vec<_> = rows
            .iter()
            .map(|r| {
                serde_json::json!({
                    "id": r.id,
                    "title": r.title,
                    "installed": r.installed,
                    "subscribed": r.subscribed,
                    "update_available": r.update,
                })
            })
            .collect();
        print_json(&serde_json::json!({ "app_id": app_id, "items": arr }));
        return Ok(());
    }

    if rows.is_empty() {
        cli_println!("No installed or subscribed Workshop items for app {app_id}.");
        return Ok(());
    }
    let mut table = Table::new()
        .right("Id")
        .left("Installed")
        .left("Subscribed")
        .left("Update")
        .left("Title");
    for r in &rows {
        table.row([
            r.id.to_string(),
            if r.installed { "yes" } else { "no" }.to_string(),
            if r.subscribed { "yes" } else { "no" }.to_string(),
            if r.update { "yes" } else { "-" }.to_string(),
            r.title.clone(),
        ]);
    }
    table.print();
    Ok(())
}

/// `workshop rate`: thumbs-up/down a Workshop item.
pub(crate) async fn cmd_workshop_rate(id: u64, up: bool, json: bool) -> Result<()> {
    let client = authed_client().await?;
    client.vote_workshop_item(id, up).await?;
    if json {
        print_json(&serde_json::json!({
            "id": id,
            "vote": if up { "up" } else { "down" },
            "status": "rated",
        }));
    } else {
        cli_println!(
            "Rated Workshop item {id} {}.",
            if up { "thumbs-up" } else { "thumbs-down" }
        );
    }
    Ok(())
}

/// `workshop comments`: read a page of a Workshop item's comments.
pub(crate) async fn cmd_workshop_comments_read(
    id: u64,
    start: i32,
    count: i32,
    json: bool,
) -> Result<()> {
    let client = authed_client().await?;
    let page = client.workshop_comments(id, start, count).await?;

    if json {
        print_json(&serde_json::json!({
            "id": id,
            "total": page.total,
            "can_post": page.can_post,
            "comments": page.comments,
        }));
        return Ok(());
    }
    if page.comments.is_empty() {
        cli_println!("No comments on Workshop item {id}.");
        return Ok(());
    }
    for c in &page.comments {
        let who = if c.author_name.is_empty() {
            c.author.to_string()
        } else {
            c.author_name.clone()
        };
        cli_println!(
            "[{}] {} (+{})",
            format_unix_timestamp(c.timestamp.max(0) as u64),
            who,
            c.upvotes
        );
        cli_println!("  {}", c.text);
    }
    cli_println!("\n{} of {} comment(s).", page.comments.len(), page.total);
    Ok(())
}

/// `workshop show`: an item's full page.
pub(crate) async fn cmd_workshop_show(id: u64, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let page = client.workshop_item_page(id).await?;
    if json {
        print_json(&page);
        return Ok(());
    }
    let item = &page.item;
    cli_println!("{} ({})", item.title, item.id);
    if !item.creator_name.is_empty() {
        cli_println!("By      : {}", item.creator_name);
    }
    cli_println!(
        "Updated : {}",
        format_unix_timestamp(item.time_updated.max(0) as u64)
    );
    cli_println!(
        "Rating  : +{} / -{}{}",
        item.votes_up,
        item.votes_down,
        match page.user_vote.as_deref() {
            Some(v) => format!(" (you voted {v})"),
            None => String::new(),
        }
    );
    cli_println!("Favorite: {}", if page.favorited { "yes" } else { "no" });
    cli_println!("Media   : {}", page.media.len());
    if !page.required_items.is_empty() {
        cli_println!("Requires:");
        for r in &page.required_items {
            cli_println!("  {} {}", r.id, r.title);
        }
    }
    cli_println!(
        "Changes : {} · Comments: {}",
        page.changes_total,
        page.comments_total
    );
    cli_println!();
    cli_println!("{}", page.description);
    Ok(())
}

/// `workshop changes`: change notes.
pub(crate) async fn cmd_workshop_changes(
    id: u64,
    start: u32,
    count: u32,
    json: bool,
) -> Result<()> {
    let client = authed_client().await?;
    let (changes, total) = client.workshop_change_history(id, start, count).await?;
    if json {
        print_json(&serde_json::json!({
            "id": id,
            "total": total,
            "changes": changes,
        }));
        return Ok(());
    }
    if changes.is_empty() {
        cli_println!("No change notes for Workshop item {id}.");
        return Ok(());
    }
    for c in &changes {
        cli_println!("[{}]", format_unix_timestamp(c.timestamp.max(0) as u64));
        cli_println!("  {}", c.description);
    }
    Ok(())
}

/// `workshop favorites`: list favourites.
pub(crate) async fn cmd_workshop_favorites(app_id: u32, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let mut items = client.favorite_workshop_items(app_id).await?;
    client.resolve_workshop_creators(&mut items).await;
    if json {
        print_json(&items);
        return Ok(());
    }
    if items.is_empty() {
        cli_println!("No favourite Workshop items for app {app_id}.");
        return Ok(());
    }
    for item in &items {
        cli_println!("{} {}", item.id, item.title);
    }
    Ok(())
}

/// `workshop user-files`: one author's items.
pub(crate) async fn cmd_workshop_user_files(
    steam_id: u64,
    app_id: u32,
    page: u32,
    count: u32,
    json: bool,
) -> Result<()> {
    let client = authed_client().await?;
    let (mut items, total) = client
        .user_workshop_files(steam_id, app_id, page, count)
        .await?;
    client.resolve_workshop_creators(&mut items).await;
    if json {
        print_json(&serde_json::json!({ "total": total, "items": items }));
        return Ok(());
    }
    if items.is_empty() {
        cli_println!("No Workshop items by {steam_id} for app {app_id}.");
        return Ok(());
    }
    for item in &items {
        cli_println!("{} {}", item.id, item.title);
    }
    cli_println!("\nPage {page}, {total} item(s) in total.");
    Ok(())
}

/// `workshop favorite` / `unfavorite`.
pub(crate) async fn cmd_workshop_favorite(id: u64, favorite: bool, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let app_id = client
        .fetch_published_file_details(&[id])
        .await?
        .first()
        .map(|i| i.app_id)
        .with_context(|| format!("Workshop item {id} not found"))?;
    client.set_workshop_favorite(id, app_id, favorite).await?;
    let now = client.is_workshop_favorite(id, app_id).await.ok();
    if json {
        print_json(&serde_json::json!({
            "id": id,
            "favorited": now.unwrap_or(favorite),
            "verified": now == Some(favorite),
        }));
    } else if now == Some(!favorite) {
        bail!(
            "Steam accepted the request, but Workshop item {id} is still {}",
            if favorite {
                "not a favourite"
            } else {
                "a favourite"
            }
        );
    } else if favorite {
        cli_println!("Added Workshop item {id} to favourites.");
    } else {
        cli_println!("Removed Workshop item {id} from favourites.");
    }
    Ok(())
}

/// `workshop comment`: post a comment to a Workshop item.
pub(crate) async fn cmd_workshop_comment(id: u64, text: String, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let comment_id = client.post_workshop_comment(id, &text).await?;
    if json {
        print_json(&serde_json::json!({
            "id": id,
            "comment_id": comment_id,
            "status": "posted",
        }));
    } else {
        cli_println!("Posted comment {comment_id} to Workshop item {id}.");
    }
    Ok(())
}

/// `workshop publish`: creates or updates an item.
pub(crate) async fn cmd_workshop_publish(
    app_id: u32,
    mut changes: ItemChanges,
    yes: bool,
    json: bool,
) -> Result<()> {
    if changes.id == 0 && changes.visibility.is_none() {
        changes.visibility = Some(VISIBILITY_PRIVATE);
    }
    let only_id = ItemChanges {
        id: changes.id,
        ..ItemChanges::default()
    };
    if changes == only_id {
        bail!("nothing to change: give at least one of --content, --title and so on");
    }
    // The daemon runs in another folder.
    changes.content = changes.content.map(|p| crate::app::output::user_path(&p));
    changes.preview = changes.preview.map(|p| crate::app::output::user_path(&p));
    // Fail before Steam creates anything.
    if let Some(dir) = changes.content.as_deref().filter(|d| !d.is_dir()) {
        bail!("{} is not a folder", dir.display());
    }
    if let Some(file) = changes.preview.as_deref().filter(|f| !f.is_file()) {
        bail!("{} is not a file", file.display());
    }
    let what = match changes.id {
        0 => format!("publish a new Workshop item for app {app_id}"),
        id => format!("update Workshop item {id}"),
    };
    confirm_write(&what, &format!("Really {what}? [y/N] "), yes, json)?;
    let client = authed_client().await?;
    let created = changes.id == 0;
    if created {
        changes.id = client.create_workshop_item(app_id, 0).await?.0;
    }
    let id = changes.id;
    let shown = std::sync::Mutex::new((0, 0));
    let progress = |status: u32, done: u64, total: u64| {
        let percent = (done * 100).checked_div(total).unwrap_or(0);
        let mut shown = shown.lock().unwrap();
        if json || *shown == (status, percent) {
            return;
        }
        *shown = (status, percent);
        cli_eprintln!(
            "{}",
            match status {
                stage::PREPARING_CONTENT => "Preparing the content...".to_owned(),
                stage::UPLOADING_CONTENT => format!("Uploading the content: {percent}%"),
                stage::UPLOADING_PREVIEW => "Uploading the preview...".to_owned(),
                _ => "Saving the changes...".to_owned(),
            }
        );
    };
    let outcome = client
        .publish_workshop_changes(app_id, &changes, &progress)
        .await;
    let done = outcome.with_context(|| {
        if created {
            format!("item {id} was created but is unfinished; retry with --item {id}")
        } else {
            format!("updating Workshop item {id} failed")
        }
    })?;
    if done.eresult != 1 {
        bail!(
            "Steam refused the changes to Workshop item {id} (EResult {})",
            done.eresult
        );
    }
    let url = format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}");
    if json {
        print_json(&serde_json::json!({
            "id": id,
            "created": created,
            "manifest_id": (done.manifest != 0).then(|| done.manifest.to_string()),
            "needs_legal_agreement": done.needs_agreement,
            "url": url,
        }));
        return Ok(());
    }
    cli_println!(
        "{} Workshop item {id}: {url}",
        if created { "Published" } else { "Updated" }
    );
    if done.needs_agreement {
        cli_println!(
            "Others see it only after you accept the Workshop agreement: \
             https://steamcommunity.com/sharedfiles/workshoplegalagreement"
        );
    }
    Ok(())
}
