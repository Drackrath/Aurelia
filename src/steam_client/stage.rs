//! Stage a build beside the install, as Steam's updater does: Steam keeps
//! running while it downloads and closes only while the files move in.
use super::platform_switch::{Depot, Manifests, NoRoom, OldContent, SwitchFiles, key, rebuild};
use super::steam_files::Lease;
use super::*;
use crate::core::acf;
use crate::core::error::{ErrorKind, classify};
use crate::core::fsutil::same_volume;
use crate::library::depot_browser::{EntryKind, entry_kind, sha1_file};

/// Steam took over Aurelia's download.
#[derive(Debug, PartialEq)]
pub(crate) enum SteamTakeover {
    /// Steam's download queued or running.
    Downloading,
    /// Steam installed the staged build.
    Installed,
    /// Steam installed another build.
    InstalledOther,
}

/// Steam queued or runs its download.
pub(crate) fn steam_downloading(manifest_path: &Path) -> bool {
    steam_downloading_while(manifest_path, SteamClient::steam_is_running)
}

/// Recorded download, and `running` Steam.
pub(super) fn steam_downloading_while(manifest_path: &Path, running: impl Fn() -> bool) -> bool {
    // Closed Steam leaves stale flags.
    std::fs::read_to_string(manifest_path)
        .is_ok_and(|raw| acf::parse_app_manifest(&raw).steam_downloading())
        && running()
}

/// `appid`'s appmanifest in `manifest_path`'s library and in each of `roots`.
pub fn steam_records(manifest_path: &Path, appid: u32, roots: &[PathBuf]) -> Vec<PathBuf> {
    let file = format!("appmanifest_{appid}.acf");
    let others = roots.iter().map(|root| root.join("steamapps").join(&file));
    std::iter::once(manifest_path.to_path_buf())
        .chain(others.filter(|path| path != manifest_path))
        .collect()
}

/// Refuse while Steam downloads `game`.
pub(crate) fn refuse_while_steam_downloads(manifest_path: &Path, game: &str) -> Result<()> {
    refuse_while(manifest_path, game, SteamClient::steam_is_running)
}

/// [`refuse_while_steam_downloads`] with a `running` probe.
pub(super) fn refuse_while(
    manifest_path: &Path,
    game: &str,
    running: impl Fn() -> bool,
) -> Result<()> {
    if steam_downloading_while(manifest_path, running) {
        return Err(steam_downloading_error(game, "nothing was started"));
    }
    Ok(())
}

/// Steam downloads `game`; `outcome` follows.
pub(crate) fn steam_downloading_error(game: &str, outcome: &str) -> anyhow::Error {
    anyhow!(crate::core::error::TypedError::new(
        ErrorKind::SteamDownloading,
        format!("Steam is downloading {game} itself, so {outcome}"),
    ))
}

/// A new build staged beside the live install.
pub(crate) struct Stage {
    /// The new build's changed files, folders and symlinks, laid out like the install.
    pub(super) dir: PathBuf,
    /// The live install.
    root: PathBuf,
    /// The game's appmanifest.
    manifest_path: PathBuf,
    /// The appmanifest when staging began. Commit refuses once it changes.
    base: ManifestSnapshot,
    /// The depots and manifests staged, in order. The stage is wiped once
    /// they differ.
    target: Vec<(u32, u64)>,
    /// Changed or new files, the only ones the download writes.
    pub(super) changed: Arc<HashSet<String>>,
    /// New-build symlinks.
    links: Vec<String>,
    /// New-build directories.
    dirs: Vec<String>,
    /// Paths only the old build had.
    pub(super) removed: Vec<String>,
    /// Whether the Steam client runs.
    pub(super) steam_running: fn() -> bool,
    /// The staged depots' manifests, read while staging.
    pub(super) manifests: Manifests,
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
    /// Stage the change from the recorded build to `selections`, minus `dropped`.
    /// Fails before writing when out of disk or a `dropped` listing is unread.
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
        let (files, manifests) =
            plan_files(client, &base.depots, appid, dropped, selections, resolved).await?;
        let mut target: Vec<_> = selections
            .iter()
            .map(|s| (s.depot_id, s.manifest_id))
            .collect();
        target.sort_unstable();
        let dir = location(manifest_path, appid, root);
        let free = crate::core::fsutil::available_space(root);
        let (root, manifest_path) = (root.to_path_buf(), manifest_path.to_path_buf());
        tokio::task::spawn_blocking(move || {
            Self::build(dir, root, manifest_path, base, target, &files, free)
                .map(|stage| Self { manifests, ..stage })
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
        target: Vec<(u32, u64)>,
        files: &SwitchFiles,
        free: Option<u64>,
    ) -> Result<Self, NoRoom> {
        // A stage left for another target may hold what this one must not reuse.
        // The stamp sits beside the stage, where no game file can take its name.
        let (stamp, wanted) = (dir.with_extension("target"), format!("{target:?}"));
        if !std::fs::read_to_string(&stamp).is_ok_and(|stamped| stamped == wanted) {
            let _ = std::fs::remove_dir_all(&dir);
            let _ = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&stamp, wanted));
        }
        let old = OldContent::index(&root, &files.old, &files.new);
        let steam_download = steam_download_dir(&manifest_path);
        // Steam's finished files, copied after planning.
        let mut steam_copies = Vec::new();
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
            let unchanged = std::fs::metadata(&live)
                .is_ok_and(|m| m.len() == f.raw.size && !lacks_exec(f.raw.flags, &m))
                && match old.at.get(&key(&f.raw.path)) {
                    Some(&old) => old == content,
                    // An old listing that wasn't read may have it: check the file itself.
                    None => {
                        files.old_unread
                            && sha1_file(&live).is_ok_and(|sha| sha == hex::encode(content))
                    }
                };
            if unchanged {
                continue;
            }
            changed.insert(f.raw.path.clone());
            // Staged by an earlier run; the download resumes it.
            let held = std::fs::symlink_metadata(&staged)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.len());
            needed += f.raw.size.saturating_sub(held.unwrap_or(0));
            // Steam's own download may have it.
            if held != Some(f.raw.size)
                && let Some(steam) = steam_download
                    .as_deref()
                    .and_then(|d| super::language::confined_path(d, &f.raw.path))
                && steam_finished(&steam, f.raw.size, content)
            {
                steam_copies.push((f, steam, live, staged, held.is_none()));
                continue;
            }
            if held.is_none() {
                seeds.push((f, live, staged));
            }
        }
        if let Some(free) = free
            && needed > free
        {
            return Err(NoRoom { needed, free });
        }

        let mut from_steam = 0u64;
        for (f, steam, live, staged, unheld) in steam_copies {
            if copy_from_steam(&steam, &staged) {
                from_steam += f.raw.size;
            } else if unheld {
                // Seed it from the install instead.
                let _ = std::fs::remove_file(&staged);
                seeds.push((f, live, staged));
            }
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
            "Staging {} changed file(s), {found} byte(s) of them found in the install, \
             {from_steam} in Steam's own download",
            changed.len()
        );

        // A depot whose files are unknown may still use any old path.
        let removed = if files.unknown.is_empty() {
            files.old_only()
        } else {
            Vec::new()
        };
        Ok(Self {
            dir,
            root,
            manifest_path,
            base,
            target,
            changed: Arc::new(changed),
            links,
            dirs,
            removed,
            steam_running: SteamClient::steam_is_running,
            manifests: Manifests::new(),
        })
    }

    /// Whether the install already holds the staged build, recorded as `buildid`,
    /// so there is nothing to move in or record and Steam may stay open.
    pub(crate) fn current(&self, buildid: Option<&str>) -> bool {
        let raw = std::fs::read_to_string(&self.manifest_path).unwrap_or_default();
        let mut recorded: Vec<_> = acf::installed_depots(&raw)
            .into_iter()
            .map(|(depot, manifest)| (depot as u32, manifest))
            .collect();
        recorded.sort_unstable();
        let present = |rel: &String| {
            super::language::confined_path(&self.root, rel)
                .is_some_and(|path| std::fs::symlink_metadata(path).is_ok())
        };
        self.changed.is_empty()
            && self.dirs.iter().chain(&self.links).all(present)
            && recorded == self.target
            && buildid.and_then(|b| b.parse().ok()) == Some(acf::parse_app_manifest(&raw).build_id)
    }

    /// Steam's takeover since staging; unqueueing isn't.
    pub(crate) fn steam_takeover(&self) -> Option<SteamTakeover> {
        if steam_downloading_while(&self.manifest_path, self.steam_running) {
            return Some(SteamTakeover::Downloading);
        }
        let now = ManifestSnapshot::read(&self.manifest_path);
        // Fully installed, nothing else.
        if now == self.base || now.downloading || now.flags != Some(4) {
            return None;
        }
        // Cancels and DLC toggles leave targets.
        let untouched = |&(depot, _): &(u32, u64)| {
            let depot = u64::from(depot);
            now.depots.get(&depot) == self.base.depots.get(&depot)
        };
        if self.target.iter().all(untouched) {
            return None;
        }
        let same = !self.target.is_empty()
            && self
                .target
                .iter()
                .all(|&(depot, manifest)| now.depots.get(&u64::from(depot)) == Some(&manifest));
        Some(if same {
            SteamTakeover::Installed
        } else {
            SteamTakeover::InstalledOther
        })
    }

    /// Close Steam and move the build in once every staged depot is `downloaded`.
    /// A refusal says `what` waits in the stage.
    pub(crate) async fn apply(
        &self,
        client: &SteamClient,
        what: &str,
        downloaded: &[(u32, u64, u64)],
    ) -> Result<Lease> {
        let download = format!("{what} is downloaded and staged");
        let lease = lease_to_apply(client, &self.manifest_path, &download).await?;
        // Shutdown waits for the swap.
        let _critical = crate::core::shutdown::Critical::enter();
        // Many renames, while Steam stays closed.
        tokio::task::block_in_place(|| self.commit(&lease, downloaded))?;
        Ok(lease)
    }

    /// End `lease` so Steam can start, then remove the stage.
    pub(crate) async fn finish(self, lease: Lease) {
        lease.finish();
        let _ = tokio::task::spawn_blocking(move || self.discard()).await;
    }

    /// Move the staged build in. Refuses, keeping the stage, if Steam changed the
    /// game or the download skipped a staged depot.
    pub(super) fn commit(
        &self,
        _steam_closed: &Lease,
        downloaded: &[(u32, u64, u64)],
    ) -> Result<()> {
        if ManifestSnapshot::read(&self.manifest_path) != self.base {
            bail!("Steam changed the game while Aurelia was downloading; run the command again");
        }
        // Its seeded files are unfinished.
        if let Some((depot, _)) = self.target.iter().find(|&&(depot, manifest)| {
            !downloaded
                .iter()
                .any(|&(d, m, _)| (d, m) == (depot, manifest))
        }) {
            bail!("the download skipped depot {depot}; run the command again");
        }
        // A partial stage would leave old files under the new build's record.
        if let Some(missing) = self.changed.iter().find(|rel| {
            super::language::confined_path(&self.dir, rel).is_none_or(|from| !from.is_file())
        }) {
            bail!("the stage is missing {missing}; run the command again");
        }
        // Like the download, refuse a path a link leads out of the install.
        let root = self.root.canonicalize()?;
        let mut paths = self
            .dirs
            .iter()
            .chain(&self.links)
            .chain(self.changed.iter());
        if let Some(rel) = paths.find(|rel| {
            super::language::confined_path(&self.root, rel).is_some_and(|to| {
                to.parent()
                    .is_some_and(|parent| !crate::core::paths::resolves_within(&root, parent))
            })
        }) {
            bail!("a link leads {rel} out of the install, so nothing was moved in");
        }
        // Left by a commit that died; this one numbers its entries the same way.
        let _ = std::fs::remove_dir_all(self.dir.with_extension("old"));
        let mut journal = Journal::default();
        self.swap_in(&mut journal).map_err(|e| {
            if journal.undo() {
                e
            } else {
                e.context("some files could not be put back; run the command again to finish")
            }
        })
    }

    /// Move the build in, logging each step in `journal` for a failure to undo.
    fn swap_in(&self, journal: &mut Journal) -> Result<()> {
        // While the old folders and links still lead where the old build put them.
        let pruned = super::language::remove_files(&self.root, &self.removed, |path| {
            // Left in place on failure, as a failed delete leaves it.
            let _ = self.set_aside(journal, path);
        });
        journal.0.extend(pruned.into_iter().map(Step::Pruned));
        for dir in &self.dirs {
            if let Some(path) = super::language::confined_path(&self.root, dir) {
                // An old file or link where the new build has a folder.
                if std::fs::symlink_metadata(&path).is_ok_and(|m| !m.is_dir()) {
                    self.set_aside(journal, &path)?;
                }
                journal.create_dir(&path)?;
            }
        }
        self.move_in(journal, self.changed.iter().chain(&self.links))
    }

    /// Rename staged entries over their live paths.
    fn move_in<'a>(
        &self,
        journal: &mut Journal,
        paths: impl IntoIterator<Item = &'a String>,
    ) -> Result<()> {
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
            match std::fs::symlink_metadata(&to) {
                // An old empty folder; one holding files fails the move.
                Ok(m) if m.is_dir() => journal.prune(&to),
                Ok(_) => self.set_aside(journal, &to)?,
                Err(_) => {}
            }
            journal.rename(&from, &to)?;
        }
        Ok(())
    }

    /// Move the live entry at `path` beside the stage, under a fresh number so
    /// it never lands behind a folder or link set aside before it.
    fn set_aside(&self, journal: &mut Journal, path: &Path) -> Result<()> {
        let aside = self.dir.with_extension("old");
        journal.rename(path, &aside.join(journal.0.len().to_string()))
    }

    pub(super) fn discard(self) {
        remove_at(&self.dir);
    }
}

/// Both builds' file lists, from `installed` to `selections`.
async fn plan_files(
    client: &SteamClient,
    installed: &HashMap<u64, u64>,
    appid: u32,
    dropped: &[u32],
    selections: &mut Vec<ManifestSelection>,
    resolved: &depots::ResolvedDepots,
) -> Result<(SwitchFiles, Manifests)> {
    let replaced =
        |depot: u32| dropped.contains(&depot) || selections.iter().any(|s| s.depot_id == depot);
    let (old, mut kept): (Vec<Depot>, Vec<Depot>) = installed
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
    let (files, manifests) = client.switch_files(&old, &new, &kept, |_| {}).await?;
    if files.old_unread && !dropped.is_empty() {
        bail!(
            "could not read the file list of a depot being removed, so its files would \
             stay with no record of them; run the command again"
        );
    }
    skip_unreadable(selections, &files.unknown, appid)?;
    Ok((files, manifests))
}

/// Paths an in-place update to `selections` deletes.
pub(crate) async fn in_place_removals(
    client: &SteamClient,
    manifest_path: &Path,
    appid: u32,
    selections: &mut Vec<ManifestSelection>,
    resolved: &depots::ResolvedDepots,
) -> Result<Vec<String>> {
    let raw = std::fs::read_to_string(manifest_path).unwrap_or_default();
    let installed = acf::installed_depots(&raw);
    let (files, _) = plan_files(client, &installed, appid, &[], selections, resolved).await?;
    // Unknown depots may use any path.
    Ok(if files.unknown.is_empty() {
        files.old_only()
    } else {
        Vec::new()
    })
}

/// Drop stages Steam installed; keep partials.
pub fn drop_stage_if_steam_installed(manifest_path: &Path) -> bool {
    let Ok(raw) = std::fs::read_to_string(manifest_path) else {
        return false;
    };
    let manifest = acf::parse_app_manifest(&raw);
    let (Some(appid), Some(installdir), Some(steamapps)) = (
        manifest.app_id,
        manifest.install_dir.as_deref(),
        manifest_path.parent(),
    ) else {
        return false;
    };
    if !manifest.fully_installed() || manifest.steam_downloading() {
        return false;
    }
    let root = steamapps.join("common").join(installdir);
    let dir = location(manifest_path, appid, &root);
    let Ok(stamp) = std::fs::read_to_string(dir.with_extension("target")) else {
        return false;
    };
    let target = stamped_target(&stamp);
    let installed = acf::installed_depots(&raw);
    let same = !target.is_empty()
        && target
            .iter()
            .all(|&(depot, manifest)| installed.get(&depot) == Some(&manifest));
    if same {
        tracing::info!("Steam installed the build staged for {appid}; dropping the stage");
        remove_at(&dir);
    }
    same
}

/// A stage left beside a game.
#[derive(Debug)]
pub struct FoundStage {
    pub app_id: u32,
    pub dir: PathBuf,
    manifest_path: PathBuf,
}

/// Stages beside games in `roots`.
pub fn find_stages(roots: &[PathBuf]) -> Vec<FoundStage> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for root in roots {
        let steamapps = root.join("steamapps");
        // Roots may alias one library.
        let Ok(real) = steamapps.canonicalize() else {
            continue;
        };
        if !seen.insert(real) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&steamapps) else {
            continue;
        };
        for entry in entries.flatten() {
            let manifest_path = entry.path();
            let is_manifest = manifest_path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("appmanifest_") && n.ends_with(".acf"));
            if !is_manifest {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
                continue;
            };
            let manifest = acf::parse_app_manifest(&raw);
            let (Some(app_id), Some(installdir)) = (manifest.app_id, manifest.install_dir) else {
                continue;
            };
            let install = steamapps.join("common").join(installdir);
            let dir = location(&manifest_path, app_id, &install);
            if dir.is_dir() {
                found.push(FoundStage {
                    app_id,
                    dir,
                    manifest_path,
                });
            }
        }
        // Left by Steam's uninstall: no appmanifest.
        let staging = steamapps.join("aurelia-staging");
        let Ok(entries) = std::fs::read_dir(&staging) else {
            continue;
        };
        let mut orphans = HashSet::new();
        for entry in entries.flatten() {
            // `<id>`, `<id>.old` or `<id>.target`.
            let name = entry.file_name();
            let Some(app_id) = name
                .to_str()
                .and_then(|n| n.split('.').next())
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            let manifest_path = steamapps.join(format!("appmanifest_{app_id}.acf"));
            if !manifest_path.exists() && orphans.insert(app_id) {
                found.push(FoundStage {
                    app_id,
                    dir: staging.join(app_id.to_string()),
                    manifest_path,
                });
            }
        }
    }
    found
}

/// Whether `target` holds nothing still wanted.
pub(super) fn stage_obsolete(
    target: &[(u64, u64)],
    installed: &HashMap<u64, u64>,
    remote: Option<&HashMap<u64, u64>>,
    steam_updated_since: bool,
) -> bool {
    let mut superseded = false;
    for (depot, manifest) in target {
        match installed.get(depot) {
            Some(have) if have == manifest => {}
            // A depot switch, not an update.
            None => return false,
            Some(_) => match remote {
                // That update is still due.
                Some(remote) if remote.get(depot) != Some(manifest) => superseded = true,
                _ => return false,
            },
        }
    }
    // Else maybe a stopped downgrade.
    !target.is_empty() && (!superseded || steam_updated_since)
}

/// Drop `stage` once no update needs it.
pub async fn drop_stage_if_unneeded(client: Option<&SteamClient>, stage: &FoundStage) -> bool {
    let raw = match std::fs::read_to_string(&stage.manifest_path) {
        Ok(raw) => raw,
        // Uninstalled outside Aurelia.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return remove_stage(stage).await,
        Err(_) => return false,
    };
    let manifest = acf::parse_app_manifest(&raw);
    // Steam's update pending, running or unqueued.
    let busy = manifest
        .state_flags
        .is_none_or(|flags| flags & 4 == 0 || flags & (2 | 256 | 512 | 1024) != 0);
    if busy {
        return false;
    }
    let target_file = stage.dir.with_extension("target");
    let Ok(stamp) = std::fs::read_to_string(&target_file) else {
        return false;
    };
    let target = stamped_target(&stamp);
    let installed = acf::installed_depots(&raw);
    let remote = match client {
        Some(client) if !client.is_offline() => client
            .remote_manifest_ids(stage.app_id, &manifest.active_branch)
            .await
            .ok()
            .filter(|remote| !remote.is_empty()),
        _ => None,
    };
    let stamped_at = std::fs::metadata(&target_file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(u64::MAX, |t| t.as_secs());
    let steam_updated_since = manifest.last_updated > stamped_at;
    if !stage_obsolete(&target, &installed, remote.as_ref(), steam_updated_since) {
        return false;
    }
    remove_stage(stage).await
}

/// Remove `stage`; always true.
async fn remove_stage(stage: &FoundStage) -> bool {
    tracing::info!(
        "No update needs the stage for {}; removing {}",
        stage.app_id,
        stage.dir.display()
    );
    let dir = stage.dir.clone();
    let _ = tokio::task::spawn_blocking(move || remove_at(&dir)).await;
    true
}

/// A stage stamp's `(depot, manifest)` pairs.
pub(super) fn stamped_target(stamp: &str) -> Vec<(u64, u64)> {
    let numbers: Vec<u64> = stamp
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse().ok())
        .collect();
    if !numbers.len().is_multiple_of(2) {
        return Vec::new();
    }
    numbers.chunks(2).map(|pair| (pair[0], pair[1])).collect()
}

/// Steam's download folder for the game.
fn steam_download_dir(manifest_path: &Path) -> Option<PathBuf> {
    let raw = std::fs::read_to_string(manifest_path).ok()?;
    let appid = acf::parse_app_manifest(&raw).app_id?;
    let dir = manifest_path
        .with_file_name("downloading")
        .join(appid.to_string());
    dir.is_dir().then_some(dir)
}

/// Steam finished writing `file`.
fn steam_finished(file: &Path, size: u64, sha: &[u8]) -> bool {
    // Steam preallocates: size alone proves nothing.
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() == size)
        && sha1_file(file).is_ok_and(|got| got == hex::encode(sha))
}

/// Copy Steam's finished file into stage.
fn copy_from_steam(from: &Path, to: &Path) -> bool {
    to.parent()
        .is_some_and(|parent| std::fs::create_dir_all(parent).is_ok())
        && std::fs::copy(from, to).is_ok()
}

/// Remove `appid`'s stage, wherever it sits.
pub(super) fn discard_at(manifest_path: &Path, appid: u32, root: &Path) {
    remove_at(&location(manifest_path, appid, root));
}

/// Remove the stage `appid` left beside its install in `steamapps`, if any.
pub(super) fn remove(steamapps: &Path, appid: u32) {
    remove_at(&steamapps.join("aurelia-staging").join(appid.to_string()));
}

fn remove_at(dir: &Path) {
    if let Err(e) = std::fs::remove_dir_all(dir)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("could not remove {}: {e}", dir.display());
    }
    let _ = std::fs::remove_dir_all(dir.with_extension("old"));
    let _ = std::fs::remove_file(dir.with_extension("target"));
    // The shared folder, once empty.
    if let Some(staging) = dir.parent() {
        let _ = std::fs::remove_dir(staging);
    }
}

/// The steps of a commit so far, oldest first, for a failure to undo.
#[derive(Default)]
struct Journal(Vec<Step>);

#[derive(Debug)]
enum Step {
    Made(PathBuf),
    /// Renamed from the first path to the second.
    Moved(PathBuf, PathBuf),
    Pruned(PathBuf),
}

impl Journal {
    /// Make `dir` and any missing parents.
    fn create_dir(&mut self, dir: &Path) -> Result<()> {
        if dir.is_dir() {
            return Ok(());
        }
        if let Some(parent) = dir.parent() {
            self.create_dir(parent)?;
        }
        std::fs::create_dir(dir).with_context(|| format!("failed creating {}", dir.display()))?;
        self.0.push(Step::Made(dir.into()));
        Ok(())
    }

    fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        if let Some(parent) = to.parent() {
            self.create_dir(parent)?;
        }
        std::fs::rename(from, to)
            .with_context(|| format!("failed moving {} to {}", from.display(), to.display()))?;
        self.0.push(Step::Moved(from.into(), to.into()));
        Ok(())
    }

    /// Remove `dir` if it is empty.
    fn prune(&mut self, dir: &Path) {
        if std::fs::remove_dir(dir).is_ok() {
            self.0.push(Step::Pruned(dir.into()));
        }
    }

    /// Undo every step, newest first, returning whether all came back.
    fn undo(self) -> bool {
        let mut whole = true;
        for step in self.0.into_iter().rev() {
            let undone = match &step {
                Step::Made(dir) => std::fs::remove_dir(dir),
                Step::Moved(from, to) => std::fs::rename(to, from),
                Step::Pruned(dir) => std::fs::create_dir(dir),
            };
            if let Err(e) = undone {
                tracing::warn!("could not undo {step:?}: {e}");
                whole = false;
            }
        }
        whole
    }
}

/// Whether `flags` make a file executable that `live` isn't. The download sets
/// the mode only on a file it writes.
#[cfg(unix)]
fn lacks_exec(flags: u32, live: &std::fs::Metadata) -> bool {
    use crate::library::depot_browser::FLAG_EXECUTABLE;
    use std::os::unix::fs::PermissionsExt;
    flags & FLAG_EXECUTABLE != 0 && live.permissions().mode() & 0o111 == 0
}

#[cfg(not(unix))]
fn lacks_exec(_: u32, _: &std::fs::Metadata) -> bool {
    false
}

/// Drop the `unreadable` selections the download would skip as denied. Fails on
/// any other, or once no required depot is left.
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
        bail!(crate::core::error::TypedError::new(
            ErrorKind::AccessDenied,
            format!(
                "Steam denies every required depot of app {appid}, so there is nothing to stage"
            ),
        ));
    }
    Ok(())
}

/// Never close Steam mid-download.
pub(super) fn refuse_to_apply(
    manifest_path: &Path,
    download: &str,
    running: impl Fn() -> bool,
) -> Result<()> {
    if steam_downloading_while(manifest_path, running) {
        return Err(anyhow!(crate::core::error::TypedError::new(
            ErrorKind::SteamDownloading,
            format!(
                "{download}, but Steam is downloading the game itself, so Aurelia left \
                 Steam open and changed nothing. Run the command again once Steam is done"
            ),
        )));
    }
    Ok(())
}

/// Lease the record to apply a finished `download`, which a refusal says waits.
pub(crate) async fn lease_to_apply(
    client: &SteamClient,
    manifest_path: &Path,
    download: &str,
) -> Result<Lease> {
    refuse_to_apply(manifest_path, download, SteamClient::steam_is_running)?;
    match client.lease_steam_files(&[manifest_path]).await {
        Err(err) if classify(&err).kind == ErrorKind::SteamRunning => {
            Err(super::steam_running(download))
        }
        leased => leased,
    }
}

/// Where `appid`'s stage goes: beside `steamapps/common`, which Steam ignores, or
/// inside the install when it may sit on another volume, as files move in by rename.
pub(super) fn location(manifest_path: &Path, appid: u32, root: &Path) -> PathBuf {
    let staging = match manifest_path.parent() {
        Some(steamapps) if same_volume(steamapps, root) == Some(true) => {
            steamapps.join("aurelia-staging")
        }
        _ => root.join(".aurelia-staging"),
    };
    staging.join(appid.to_string())
}
