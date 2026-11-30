//! Stage a change to an installed build beside the install, like Steam's own
//! updater.
//!
//! The change's new files are downloaded into a folder Steam ignores, so
//! Steam can run meanwhile. It has to close only while they are moved in.
use super::depot_files::ListedFile;
use super::platform_switch::{Depot, NoRoom, OldContent, SwitchFiles, key, rebuild};
use super::steam_files::Lease;
use super::*;
use crate::core::acf;
use crate::core::error::{ErrorKind, TypedError, classify};
use crate::library::depot_browser::{EntryKind, entry_kind};

/// A new build staged beside the live install. A running Steam keeps a whole old
/// build until `commit` moves the changed files in, with Steam closed.
pub(crate) struct Stage {
    /// The new build's changed files, folders and symlinks, laid out like the install.
    pub(super) dir: PathBuf,
    /// The live install.
    root: PathBuf,
    /// The game's appmanifest.
    manifest_path: PathBuf,
    /// The appmanifest when staging began. Commit refuses once it changes.
    base: ManifestSnapshot,
    /// Changed or new files, the only ones the download writes.
    pub(super) changed: Arc<HashSet<String>>,
    /// New-build symlinks.
    links: Vec<String>,
    /// New-build directories.
    dirs: Vec<String>,
    /// Paths only the old build had.
    pub(super) removed: Vec<String>,
}

/// What Steam records of a game, as far as staging cares: the installed build
/// and how far Steam's own update of it has got.
#[derive(PartialEq)]
pub(super) struct ManifestSnapshot {
    depots: HashMap<u64, u64>,
    /// `StateFlags` without update-required (2), which Steam sets on its own
    /// before it touches any file.
    flags: Option<u32>,
    /// Steam's download folder for the game.
    downloading: bool,
}

impl ManifestSnapshot {
    pub(super) fn read(manifest_path: &Path) -> Self {
        let raw = std::fs::read_to_string(manifest_path).unwrap_or_default();
        let manifest = acf::parse_app_manifest(&raw);
        let downloading = manifest.app_id.is_some_and(|appid| {
            manifest_path
                .with_file_name("downloading")
                .join(appid.to_string())
                .exists()
        });
        Self {
            depots: acf::installed_depots(&raw),
            flags: manifest.state_flags.map(|flags| flags & !2),
            downloading,
        }
    }
}

impl Stage {
    /// Stage the change from the build `manifest_path` records at `root` to
    /// `selections`, with the `dropped` depots removed. Fails with `DiskFull`
    /// before writing anything.
    pub(crate) async fn prepare(
        client: &SteamClient,
        manifest_path: &Path,
        appid: u32,
        root: &Path,
        dropped: &[u32],
        selections: &mut Vec<ManifestSelection>,
        resolved: &depots::ResolvedDepots,
    ) -> Result<Self> {
        let base = ManifestSnapshot::read(manifest_path);
        let replaced =
            |depot: u32| dropped.contains(&depot) || selections.iter().any(|s| s.depot_id == depot);
        let (old, mut kept): (Vec<Depot>, Vec<Depot>) = base
            .depots
            .iter()
            .map(|(&depot, &manifest)| (resolved.source_app(depot as u32), depot as u32, manifest))
            .partition(|&(_, depot, _)| replaced(depot));
        // Kept files only spare old ones from removal.
        if old.is_empty() {
            kept.clear();
        }
        let new: Vec<Depot> = selections
            .iter()
            .map(|s| (s.app_id, s.depot_id, s.manifest_id))
            .collect();
        let files = client.switch_files(&old, &new, &kept, |_| {}).await;
        skip_unreadable(selections, &files.unknown, appid)?;
        let dir = location(manifest_path, appid, root);
        let free = crate::core::fsutil::available_space(root);
        let (root, manifest_path) = (root.to_path_buf(), manifest_path.to_path_buf());
        tokio::task::spawn_blocking(move || {
            Self::build(dir, root, manifest_path, base, &files, free)
        })
        .await?
        .map_err(|no_room| no_room.error("stage the download"))
    }

    /// Plan the stage from both builds' listings and seed changed files from
    /// the install's chunks, refused when over `free`.
    pub(super) fn build(
        dir: PathBuf,
        root: PathBuf,
        manifest_path: PathBuf,
        base: ManifestSnapshot,
        files: &SwitchFiles,
        free: Option<u64>,
    ) -> Result<Self, NoRoom> {
        let old = OldContent::index(&root, &files.old, &files.new);
        let (mut changed, mut links, mut dirs) = (HashSet::new(), Vec::new(), Vec::new());
        // Plan first, write later.
        let mut seeds = Vec::new();
        let mut needed = 0u64;
        for f in &files.new {
            match entry_kind(f.raw.flags, &f.raw.link_target) {
                EntryKind::Directory => {
                    dirs.push(f.raw.path.clone());
                    continue;
                }
                EntryKind::Symlink => {
                    links.push(f.raw.path.clone());
                    continue;
                }
                EntryKind::File => {}
            }
            let (Some(live), Some(staged)) = (
                super::language::confined_path(&root, &f.raw.path),
                super::language::confined_path(&dir, &f.raw.path),
            ) else {
                continue;
            };
            let content = f.raw.sha_content.as_slice();
            if old.at.get(&key(&f.raw.path)) == Some(&content)
                && std::fs::metadata(&live).is_ok_and(|m| m.len() == f.raw.size)
            {
                continue;
            }
            changed.insert(f.raw.path.clone());
            // Staged by an earlier run; the download resumes it.
            let held = std::fs::symlink_metadata(&staged)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.len());
            needed += f.raw.size.saturating_sub(held.unwrap_or(0));
            if held.is_none() {
                seeds.push((f, live, staged));
            }
        }
        if let Some(free) = free
            && needed > free
        {
            return Err(NoRoom { needed, free });
        }

        let mut found = 0;
        for (f, live, staged) in &seeds {
            match rebuild(staged, live, f, &old.chunks) {
                Ok(bytes) => found += bytes,
                Err(e) => {
                    tracing::warn!("could not seed {} from the install: {e}", f.raw.path);
                    let _ = std::fs::remove_file(staged);
                }
            }
        }
        tracing::info!(
            "Staging {} changed file(s), {found} byte(s) of them found in the install",
            changed.len()
        );

        // A depot whose files are unknown may still use any old path.
        let removed = if files.unknown.is_empty() {
            let paths = |lists: &[&[ListedFile]]| -> Vec<String> {
                lists
                    .iter()
                    .flat_map(|list| list.iter().map(|f| f.raw.path.clone()))
                    .collect()
            };
            super::language::files_to_delete(
                &[paths(&[&files.old])],
                &[paths(&[&files.new, &files.kept])],
            )
        } else {
            Vec::new()
        };
        Ok(Self {
            dir,
            root,
            manifest_path,
            base,
            changed: Arc::new(changed),
            links,
            dirs,
            removed,
        })
    }

    /// Close Steam and move the staged build in, returning the lease to record
    /// it under. If Steam is open and may not be stopped, the refusal says
    /// `what` waits in the stage for the next run.
    pub(crate) async fn apply(&self, client: &SteamClient, what: &str) -> Result<Lease> {
        let lease = if self.changed.is_empty() {
            client.lease_steam_files(&[&self.manifest_path]).await?
        } else {
            let download = format!("{what} is downloaded and staged");
            lease_to_apply(client, &self.manifest_path, &download).await?
        };
        self.commit(&lease)?;
        Ok(lease)
    }

    /// End `lease`, so Steam can start, then remove the stage, which takes a
    /// while when it is large.
    pub(crate) async fn finish(self, lease: Lease) {
        lease.finish();
        let _ = tokio::task::spawn_blocking(move || self.discard()).await;
    }

    /// Move the staged build into the install. Refuses if Steam changed the
    /// game since staging began, keeping the stage for the next run to reuse.
    pub(super) fn commit(&self, _steam_closed: &Lease) -> Result<()> {
        if ManifestSnapshot::read(&self.manifest_path) != self.base {
            bail!("Steam changed the game while Aurelia was downloading; run the command again");
        }
        // A partial stage would leave old files under the new build's record.
        if let Some(missing) = self.changed.iter().find(|rel| {
            super::language::confined_path(&self.dir, rel).is_none_or(|from| !from.is_file())
        }) {
            bail!("the stage is missing {missing}; run the command again");
        }
        for dir in &self.dirs {
            if let Some(path) = super::language::confined_path(&self.root, dir) {
                std::fs::create_dir_all(&path)
                    .with_context(|| format!("failed creating {}", path.display()))?;
            }
        }
        self.move_in(self.changed.iter())?;
        // Before the links, which may replace old folders.
        super::language::delete_files(&self.root, &self.removed);
        self.move_in(&self.links)
    }

    /// Rename staged entries over their live paths.
    fn move_in<'a>(&self, paths: impl IntoIterator<Item = &'a String>) -> Result<()> {
        for rel in paths {
            let (Some(from), Some(to)) = (
                super::language::confined_path(&self.dir, rel),
                super::language::confined_path(&self.root, rel),
            ) else {
                continue;
            };
            // The download prunes unsafe links.
            if std::fs::symlink_metadata(&from).is_err() {
                continue;
            }
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("failed creating {}", parent.display()))?;
            }
            std::fs::rename(&from, &to)
                .with_context(|| format!("failed moving {} into place", to.display()))?;
        }
        Ok(())
    }

    /// Remove the stage.
    pub(super) fn discard(self) {
        if let Err(e) = std::fs::remove_dir_all(&self.dir) {
            tracing::warn!("could not remove {}: {e}", self.dir.display());
        }
        // The shared folder, once empty.
        if let Some(staging) = self.dir.parent().filter(|p| p.ends_with("aurelia-staging")) {
            let _ = std::fs::remove_dir(staging);
        }
    }
}

/// Drop the `selections` whose manifests are `unreadable` and which the download
/// would skip, as Steam denies their keys. Fails, as the download would, on any
/// other unreadable one, or once no required depot is left.
pub(super) fn skip_unreadable(
    selections: &mut Vec<ManifestSelection>,
    unreadable: &HashMap<u32, anyhow::Error>,
    appid: u32,
) -> Result<()> {
    for s in selections.iter() {
        if let Some(e) = unreadable.get(&s.depot_id)
            && !depots::skip_key_failure(e, s)
        {
            bail!(
                "could not read the manifest of depot {} to stage the download: {e:#}",
                s.depot_id
            );
        }
    }
    let required = selections.iter().any(|s| s.required);
    selections.retain(|s| !unreadable.contains_key(&s.depot_id));
    if required && !selections.iter().any(|s| s.required) {
        bail!("Steam denies every required depot of app {appid}, so there is nothing to stage");
    }
    Ok(())
}

/// Lease the record to apply a finished download. If Steam is open and may not
/// be stopped, the refusal says the `download` waits for the next run.
pub(crate) async fn lease_to_apply(
    client: &SteamClient,
    manifest_path: &Path,
    download: &str,
) -> Result<Lease> {
    match client.lease_steam_files(&[manifest_path]).await {
        Err(err) if classify(&err).kind == ErrorKind::SteamRunning => Err(TypedError::new(
            ErrorKind::SteamRunning,
            format!("{download}. Close Steam and run the command again, or add -r, to apply it."),
        )
        .into()),
        leased => leased,
    }
}

/// Where `appid`'s change to the install at `root` stages:
/// `<steamapps>/aurelia-staging/<appid>`, which Steam ignores and which can't
/// pass for a game's folder under `common`. Moving files in needs one volume,
/// so an install not known to share its appmanifest's stages inside itself.
fn location(manifest_path: &Path, appid: u32, root: &Path) -> PathBuf {
    match manifest_path.parent() {
        Some(steamapps) if same_volume(steamapps, root) => manifest_path
            .with_file_name("aurelia-staging")
            .join(appid.to_string()),
        _ => root.join(".aurelia-staging"),
    }
}

/// Whether `a` and `b` are known to be on one volume.
#[cfg(unix)]
fn same_volume(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev(),
        _ => false,
    }
}

/// Windows can't tell a junctioned install's volume this way.
#[cfg(not(unix))]
fn same_volume(_: &Path, _: &Path) -> bool {
    false
}
