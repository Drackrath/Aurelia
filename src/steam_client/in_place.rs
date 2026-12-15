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
    /// Held until `finish` hands it on.
    lease: Option<Lease>,
    manifest_path: PathBuf,
    /// Paths only the old build had.
    removed: Vec<String>,
    /// Progress when Aurelia marked it.
    marked_at: Option<(
        Arc<std::sync::RwLock<crate::core::models::DownloadState>>,
        u64,
    )>,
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
    // A stage would be stale now.
    super::stage::discard_at(manifest_path, appid, root);
    Ok(UpdateTarget::InPlace(InPlace::new(
        lease,
        manifest_path,
        removed,
    )))
}

impl InPlace {
    pub(super) fn new(lease: Lease, manifest_path: &Path, removed: Vec<String>) -> Self {
        Self {
            lease: Some(lease),
            manifest_path: manifest_path.to_path_buf(),
            removed,
            marked_at: None,
        }
    }

    /// Mark mixed builds before the first write.
    pub(crate) fn begin(
        &mut self,
        state: &Arc<std::sync::RwLock<crate::core::models::DownloadState>>,
    ) -> Result<()> {
        let raw = std::fs::read_to_string(&self.manifest_path).unwrap_or_default();
        // Steam's own mark stays as is.
        if crate::core::acf::parse_app_manifest(&raw).update_pending() {
            return Ok(());
        }
        let Some(lease) = &self.lease else {
            return Ok(());
        };
        lease.edit(&self.manifest_path, |raw| {
            Ok(super::manifests::with_update_required(raw, true))
        })?;
        let done = state.read().map(|s| s.downloaded_bytes).unwrap_or(0);
        self.marked_at = Some((Arc::clone(state), done));
        Ok(())
    }

    /// Clear Aurelia's own mark.
    fn unmark(&mut self) {
        if self.marked_at.take().is_none() {
            return;
        }
        let Some(lease) = &self.lease else {
            return;
        };
        if let Err(e) = lease.edit(&self.manifest_path, |raw| {
            Ok(super::manifests::with_update_required(raw, false))
        }) {
            tracing::warn!("could not clear update-required: {e:#}");
        }
    }

    /// Delete old-only files; Steam stays closed.
    pub(crate) fn finish(mut self, root: &Path) -> Result<Lease> {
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
        self.unmark();
        self.lease
            .take()
            .context("the in-place update no longer holds Steam closed")
    }
}

impl Drop for InPlace {
    fn drop(&mut self) {
        // Nothing written: no mixed build.
        let untouched = self
            .marked_at
            .as_ref()
            .is_some_and(|(state, at)| state.read().is_ok_and(|s| s.downloaded_bytes <= *at));
        if untouched {
            self.unmark();
        }
    }
}
