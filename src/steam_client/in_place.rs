//! Updates written over the install, as before staging: no room beside it is
//! needed, but Steam stays closed for the whole download.
use super::stage::Stage;
use super::steam_files::Lease;
use super::*;
use crate::core::config::UpdateStaging;
use crate::core::error::{ErrorKind, classify};

/// Where an update downloads.
pub(crate) enum UpdateTarget {
    /// Beside the install, Steam open.
    Staged(Box<Stage>),
    /// Over the install, Steam closed.
    InPlace(InPlace),
}

/// An update downloading over the install.
pub(crate) struct InPlace {
    lease: Lease,
    /// Paths only the old build had.
    removed: Vec<String>,
}

/// Stage, or update in place per config.
pub(crate) async fn prepare_update(
    client: &SteamClient,
    manifest_path: &Path,
    appid: u32,
    root: &Path,
    game: &str,
    selections: &mut Vec<ManifestSelection>,
    resolved: &depots::ResolvedDepots,
) -> Result<UpdateTarget> {
    let mode = crate::core::config::load_launcher_config()
        .await
        .map(|c| c.update_staging)
        .unwrap_or_default();
    if mode != UpdateStaging::InPlace {
        match Stage::prepare(
            client,
            manifest_path,
            appid,
            root,
            &[],
            selections,
            resolved,
        )
        .await
        {
            Ok(stage) => return Ok(UpdateTarget::Staged(Box::new(stage))),
            Err(err)
                if mode == UpdateStaging::Auto && classify(&err).kind == ErrorKind::DiskFull =>
            {
                tracing::info!("{err:#}; updating {game} in place instead");
            }
            Err(err) => return Err(err),
        }
    }
    let why = if mode == UpdateStaging::InPlace {
        format!(
            "Updates download in place (`aurelia config update-staging`), so updating \
             {game} needs Steam closed"
        )
    } else {
        format!(
            "There is no room to stage the update of {game} beside the install, so it \
             updates in place, which needs Steam closed"
        )
    };
    let removed =
        super::stage::in_place_removals(client, manifest_path, appid, selections, resolved).await?;
    let lease = super::stage::lease_to_apply(client, manifest_path, &why).await?;
    // Mixed builds until it finishes.
    lease.edit(manifest_path, |raw| {
        Ok(super::manifests::mark_update_required(raw))
    })?;
    // A stage would be stale now.
    super::stage::discard_at(manifest_path, appid, root);
    Ok(UpdateTarget::InPlace(InPlace { lease, removed }))
}

impl InPlace {
    /// Delete old-only files; Steam stays closed.
    pub(crate) fn finish(self, root: &Path) -> Lease {
        let removed = tokio::task::block_in_place(|| {
            super::language::remove_files(root, &self.removed, |path| {
                if let Err(e) = std::fs::remove_file(path) {
                    tracing::warn!("could not remove {}: {e}", path.display());
                }
            })
        });
        tracing::info!(
            "Updated in place: {} old file(s) removed, {} empty folder(s)",
            self.removed.len(),
            removed.len()
        );
        self.lease
    }
}
