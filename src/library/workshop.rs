//! Workshop items: install, status, publish.

use crate::core::models::{DownloadState, WorkshopItem};
use crate::library::install::{OnEvent, drive};
use crate::steam_client::SteamClient;
use crate::steam_client::workshop_publish::{ItemChanges, Progress, VISIBILITY_PRIVATE};
use anyhow::{Context, Result, bail};
use std::sync::{Arc, RwLock};

/// Items behind `ids`; collections become their items.
///
/// `no_recurse` keeps collections as they are.
pub async fn resolve_items(
    client: &SteamClient,
    ids: Vec<u64>,
    no_recurse: bool,
) -> Result<Vec<WorkshopItem>> {
    let ids = if no_recurse {
        ids
    } else {
        client.expand_collections(&ids).await?
    };
    client.fetch_published_file_details(&ids).await
}

/// Download one item and wait for it.
pub async fn install_item(
    client: &SteamClient,
    item: &WorkshopItem,
    on_event: OnEvent<'_>,
) -> Result<()> {
    let state = Arc::new(RwLock::new(DownloadState::default()));
    let rx = client
        .install_workshop_item(item, state)
        .await
        .with_context(|| format!("failed to start install for Workshop item {}", item.id))?;
    drive(rx, on_event).await.map(drop)
}

/// One installed or subscribed item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkshopStatus {
    pub id: u64,
    /// Empty when Steam did not answer.
    pub title: String,
    pub installed: bool,
    pub subscribed: bool,
    pub update_available: bool,
}

/// Installed and subscribed items of a game.
pub async fn status(client: &SteamClient, app_id: u32) -> Result<Vec<WorkshopStatus>> {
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
    let detail_by_id: std::collections::HashMap<u64, &crate::core::models::WorkshopItem> =
        details.iter().map(|d| (d.id, d)).collect();
    let installed_by_id: std::collections::HashMap<u64, &_> =
        installed.iter().map(|i| (i.id, i)).collect();

    Ok(all_ids
        .iter()
        .map(|&id| {
            let inst = installed_by_id.get(&id).copied();
            let current_manifest = detail_by_id.get(&id).map(|d| d.hcontent_file);
            let update = match (inst, current_manifest) {
                (Some(i), Some(cur)) => cur != 0 && cur != i.manifest_id,
                _ => false,
            };
            WorkshopStatus {
                id,
                title: detail_by_id
                    .get(&id)
                    .map(|d| d.title.clone())
                    .unwrap_or_default(),
                installed: inst.is_some(),
                subscribed: subscribed.contains(&id),
                update_available: update,
            }
        })
        .collect())
}

/// Add or remove a favourite.
///
/// Returns what Steam says afterwards, if it answers.
pub async fn set_favorite(client: &SteamClient, id: u64, favorite: bool) -> Result<Option<bool>> {
    let app_id = client
        .fetch_published_file_details(&[id])
        .await?
        .first()
        .map(|i| i.app_id)
        .with_context(|| format!("Workshop item {id} not found"))?;
    client.set_workshop_favorite(id, app_id, favorite).await?;
    let now = client.is_workshop_favorite(id, app_id).await.ok();
    if now == Some(!favorite) {
        bail!(
            "Steam accepted the request, but Workshop item {id} is still {}",
            if favorite {
                "not a favourite"
            } else {
                "a favourite"
            }
        );
    }
    Ok(now)
}

/// Default and check `changes` without asking Steam.
///
/// New items without a visibility become private.
pub fn check_changes(changes: &mut ItemChanges) -> Result<()> {
    if changes.id == 0 && changes.visibility.is_none() {
        changes.visibility = Some(VISIBILITY_PRIVATE);
    }
    let only_id = ItemChanges {
        id: changes.id,
        ..ItemChanges::default()
    };
    if *changes == only_id {
        bail!("nothing to change: give at least one of --content, --title and so on");
    }
    // Fail before Steam creates anything.
    if let Some(dir) = changes.content.as_deref().filter(|d| !d.is_dir()) {
        bail!("{} is not a folder", dir.display());
    }
    if let Some(file) = changes.preview.as_deref().filter(|f| !f.is_file()) {
        bail!("{} is not a file", file.display());
    }
    Ok(())
}

/// Result of [`publish`].
#[derive(Debug, Clone)]
pub struct PublishedItem {
    pub id: u64,
    pub created: bool,
    pub url: String,
    /// Manifest of the uploaded content.
    pub manifest_id: Option<u64>,
    /// Hidden until the Workshop agreement is accepted.
    pub needs_agreement: bool,
}

/// Create an item (`changes.id` 0) or update one.
///
/// This publishes to the account; ask the user first.
pub async fn publish(
    client: &SteamClient,
    app_id: u32,
    mut changes: ItemChanges,
    on_progress: &Progress<'_>,
) -> Result<PublishedItem> {
    check_changes(&mut changes)?;
    let created = changes.id == 0;
    if created {
        changes.id = client.create_workshop_item(app_id, 0).await?.0;
    }
    let id = changes.id;
    let done = client
        .publish_workshop_changes(app_id, &changes, on_progress)
        .await
        .with_context(|| {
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
    Ok(PublishedItem {
        id,
        created,
        url: format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}"),
        manifest_id: (done.manifest != 0).then_some(done.manifest),
        needs_agreement: done.needs_agreement,
    })
}

#[cfg(test)]
mod tests;
