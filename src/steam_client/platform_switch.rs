//! Reuse the installed build when an install switches platform.
//!
//! Like Steam: files whose content didn't change are linked to their new
//! paths, and changed files are rebuilt from any old chunk with the same
//! hash, so only chunks found nowhere on disk are downloaded. The old build
//! stays whole until the switch finishes, so an interrupted one leaves a
//! valid install behind.
use super::depot_files::{ListedFile, listing};
use super::*;
use crate::library::depot_browser::{EntryKind, entry_kind};
use sha1::Digest;
use std::io::{Read, Seek, SeekFrom, Write};

/// `(source app, depot, manifest)`.
pub(super) type Depot = (u32, u32, u64);

/// Manifests already read, by `(depot, manifest)`.
pub(super) type Manifests = HashMap<(u32, u64), steam_cdn::DepotManifest>;

/// An install replacing a build of another platform.
pub(crate) struct PlatformSwitch {
    /// Installed depots of the other platform.
    stale: Vec<Depot>,
    /// Other installed depots the new build doesn't select; they stay.
    kept: Vec<Depot>,
    files: Option<SwitchFiles>,
    /// New files already in place.
    pub(crate) in_place: Arc<HashSet<String>>,
}

/// Both builds' manifests.
#[derive(Default)]
pub(super) struct SwitchFiles {
    pub(super) old: Vec<ListedFile>,
    pub(super) new: Vec<ListedFile>,
    pub(super) kept: Vec<ListedFile>,
    /// New or kept depots whose manifests couldn't be read, and why.
    pub(super) unknown: HashMap<u32, anyhow::Error>,
    /// Whether an old depot's manifest couldn't be read.
    pub(super) old_unread: bool,
}

impl SwitchFiles {
    /// Paths only the old build has.
    pub(super) fn old_only(&self) -> Vec<String> {
        let path = |f: &ListedFile| f.raw.path.clone();
        super::language::files_to_delete(
            &[self.old.iter().map(path).collect()],
            &[self.new.iter().chain(&self.kept).map(path).collect()],
        )
    }
}

impl PlatformSwitch {
    /// The switch an install over `installed` makes, if any of those depots
    /// belong to another platform.
    pub(crate) fn plan(
        installed: &HashMap<u64, u64>,
        selections: &[ManifestSelection],
        resolved: &depots::ResolvedDepots,
        platform: DepotPlatform,
    ) -> Option<Self> {
        let (stale, kept): (Vec<Depot>, Vec<Depot>) = installed
            .iter()
            .map(|(&depot, &manifest)| (resolved.source_app(depot as u32), depot as u32, manifest))
            .filter(|&(_, depot, _)| !selections.iter().any(|s| s.depot_id == depot))
            .partition(|&(_, depot, _)| {
                resolved
                    .rows
                    .get(&depot.to_string())
                    .is_some_and(|row| !should_keep_depot(depots::depot_oslist(row), platform))
            });
        (!stale.is_empty()).then_some(Self {
            stale,
            kept,
            files: None,
            in_place: Arc::default(),
        })
    }

    /// Old depots to keep listed while switching, so a resumed switch knows them.
    pub(crate) fn pending_depots(&self) -> Vec<(u32, u64, u64)> {
        self.stale.iter().map(|&(_, d, m)| (d, m, 0)).collect()
    }

    /// Put the old build's content where the new one expects it, counting
    /// the new build's size and its progress in `state`, which is reading the
    /// manifests; checking the files after is quick. Returns the bytes still
    /// to fetch. Fails with `DiskFull` before any change.
    pub(crate) async fn prepare(
        &mut self,
        client: &SteamClient,
        root: &Path,
        installed: &HashMap<u64, u64>,
        selections: &[ManifestSelection],
        state: &Arc<std::sync::RwLock<crate::core::models::DownloadState>>,
    ) -> Result<u64> {
        let new: Vec<Depot> = selections
            .iter()
            .map(|s| (s.app_id, s.depot_id, s.manifest_id))
            .collect();
        // Selected depots already installed belong to the old build too.
        let old: Vec<Depot> = selections
            .iter()
            .filter_map(|s| {
                Some((
                    s.app_id,
                    s.depot_id,
                    *installed.get(&u64::from(s.depot_id))?,
                ))
            })
            .chain(self.stale.iter().copied())
            .collect();
        let estimate = state.read().map(|s| s.total_bytes).unwrap_or(0);
        let depots = (old.len() + new.len() + self.kept.len()).max(1) as u64;
        let listed = |count: u64| {
            if let Ok(mut state) = state.write() {
                state.downloaded_bytes = estimate * count / depots;
            }
        };
        let (files, _) = client.switch_files(&old, &new, &self.kept, listed).await?;
        let total: u64 = files
            .new
            .iter()
            .filter(|f| regular(f))
            .map(|f| f.raw.size)
            .sum();
        if let Ok(mut state) = state.write() {
            state.total_bytes = total;
        }
        let root = root.to_path_buf();
        let free = crate::core::fsutil::available_space(&root);
        let Ok((files, reused)) = tokio::task::spawn_blocking(move || {
            let reused = reuse(&root, &files.old, &files.new, free);
            (files, reused)
        })
        .await
        else {
            return Ok(0);
        };
        let reused = reused.map_err(|no_room| no_room.error("switch platform"))?;
        self.files = Some(files);
        self.in_place = Arc::new(reused.in_place);
        Ok(reused.missing)
    }

    /// Delete what only the old build used and unlist its depots.
    pub(crate) fn finish(
        &self,
        lease: &super::steam_files::Lease,
        root: &Path,
        manifest_path: &Path,
        installed: &[(u32, u64, u64)],
    ) -> Result<()> {
        if let Some(files) = &self.files {
            let unread = files.unknown.keys().any(|d| {
                installed.iter().any(|(id, ..)| id == d)
                    || self.kept.iter().any(|&(_, id, _)| id == *d)
            });
            if !unread {
                super::language::delete_files(root, &files.old_only());
            }
        }
        let dropped = self.stale.iter().map(|&(_, d, _)| d).collect();
        lease.edit(manifest_path, |raw| {
            Ok(super::manifests::replace_depots_in_manifest(
                raw,
                &dropped,
                &[],
                &HashMap::new(),
            ))
        })
    }
}

/// Where a known chunk sits on disk.
pub(super) type ChunkSource = (Arc<Path>, u64);

fn regular(f: &ListedFile) -> bool {
    entry_kind(f.raw.flags, &f.raw.link_target) == EntryKind::File
}

/// `path` as the download writes it, in any case.
pub(super) fn key(path: &str) -> String {
    super::language::confined_path(Path::new(""), path)
        .map_or_else(|| path.into(), |p| p.to_string_lossy().into_owned())
        .to_ascii_lowercase()
}

/// The old build's content on disk.
#[derive(Default)]
pub(super) struct OldContent<'a> {
    /// Content hash at each old path, but one old depots list apart.
    pub(super) at: HashMap<String, &'a [u8]>,
    contents: HashSet<&'a [u8]>,
    /// An intact file with each content, at a path the new build doesn't rewrite.
    linkable: HashMap<&'a [u8], Arc<Path>>,
    /// An intact copy of each chunk.
    pub(super) chunks: HashMap<&'a [u8], ChunkSource>,
}

impl<'a> OldContent<'a> {
    /// Index `old`'s files under `root`. Intact ones still have their listed size.
    pub(super) fn index(root: &Path, old: &'a [ListedFile], new: &[ListedFile]) -> Self {
        let new_paths: HashSet<String> = new.iter().map(|f| key(&f.raw.path)).collect();
        let mut index = Self::default();
        let mut clashing = HashSet::new();
        for f in old.iter().filter(|f| regular(f)) {
            let content = f.raw.sha_content.as_slice();
            if index
                .at
                .insert(key(&f.raw.path), content)
                .is_some_and(|other| other != content)
            {
                clashing.insert(key(&f.raw.path));
            }
            index.contents.insert(content);
            let Some(path) = super::language::confined_path(root, &f.raw.path) else {
                continue;
            };
            if std::fs::metadata(&path).ok().map(|m| m.len()) != Some(f.raw.size) {
                continue;
            }
            let path: Arc<Path> = path.into();
            // A path the new build rewrites can't share its file.
            if !new_paths.contains(&key(&f.raw.path)) {
                index
                    .linkable
                    .entry(content)
                    .or_insert_with(|| Arc::clone(&path));
            }
            for (sha, offset, _) in &f.chunks {
                index
                    .chunks
                    .entry(sha.as_slice())
                    .or_insert_with(|| (Arc::clone(&path), *offset));
            }
        }
        // Which depot's file is on disk isn't known.
        index.at.retain(|path, _| !clashing.contains(path));
        index
    }
}

/// One new file's handling.
enum Step {
    /// Linked from an identical old file.
    Link(PathBuf, PathBuf),
    /// Rebuilt beside its target.
    Rebuild(PathBuf),
    /// At its target, gaps downloaded.
    Held(PathBuf),
    /// Downloaded whole.
    Fetch,
}

/// The change doesn't fit the disk.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NoRoom {
    pub needed: u64,
    pub free: u64,
}

impl NoRoom {
    /// `DiskFull`: not enough space to `doing`.
    pub(super) fn error(self, doing: &str) -> anyhow::Error {
        let Self { needed, free } = self;
        anyhow!(crate::core::error::TypedError::new(
            crate::core::error::ErrorKind::DiskFull,
            format!(
                "not enough space to {doing}: needs {needed} more bytes beside the \
                 installed build but only {free} are free"
            ),
        ))
    }
}

/// What [`reuse`] left for the download.
pub(crate) struct Reused {
    /// New-build bytes found nowhere on disk.
    pub missing: u64,
    /// New files already in place.
    pub in_place: HashSet<String>,
}

/// Put the old build's content where the new build expects it, refused when
/// over `free`.
///
/// Rebuilt and downloaded files need room. Linked and unchanged ones don't.
pub(crate) fn reuse(
    root: &Path,
    old: &[ListedFile],
    new: &[ListedFile],
    free: Option<u64>,
) -> Result<Reused, NoRoom> {
    let old = OldContent::index(root, old, new);

    // Plan first, write later.
    let mut steps = Vec::new();
    let mut needed = 0u64;
    let mut placed = HashSet::new();
    for f in new.iter().filter(|f| regular(f) && f.raw.size > 0) {
        let content = f.raw.sha_content.as_slice();
        if old.at.get(&key(&f.raw.path)) == Some(&content) {
            placed.insert(f.raw.path.clone());
            continue;
        }
        let Some(to) = super::language::confined_path(root, &f.raw.path) else {
            steps.push((f, Step::Fetch));
            continue;
        };
        if let Some(from) = old.linkable.get(content) {
            placed.insert(f.raw.path.clone());
            steps.push((f, Step::Link(from.to_path_buf(), to)));
            continue;
        }
        let at_target = std::fs::metadata(&to).ok().map(|m| m.len());
        let in_place = at_target == Some(f.raw.size);
        // Placed by an earlier, interrupted switch.
        if in_place && old.contents.contains(content) {
            placed.insert(f.raw.path.clone());
            continue;
        }
        if f.chunks
            .iter()
            .any(|(sha, ..)| old.chunks.contains_key(sha.as_slice()))
        {
            needed += f.raw.size;
            steps.push((f, Step::Rebuild(to)));
        } else if in_place {
            steps.push((f, Step::Held(to)));
        } else {
            // Overwrites the file there.
            needed += f.raw.size.saturating_sub(at_target.unwrap_or(0));
            steps.push((f, Step::Fetch));
        }
    }
    if let Some(free) = free
        && needed > free
    {
        return Err(NoRoom { needed, free });
    }

    // Read everything before placing anything, so every source stays put.
    let mut missing = 0;
    let mut links = Vec::new();
    let mut renames = Vec::new();
    for (f, step) in steps {
        let found = match step {
            Step::Link(from, to) => {
                links.push((from, to));
                continue;
            }
            Step::Rebuild(to) => {
                let part = part_path(&to);
                match rebuild(&part, &to, f, &old.chunks) {
                    Ok(0) => 0,
                    Ok(found) => {
                        renames.push((part, to));
                        found
                    }
                    Err(e) => {
                        tracing::warn!("could not rebuild {} from the old build: {e}", f.raw.path);
                        let _ = std::fs::remove_file(&part);
                        0
                    }
                }
            }
            Step::Held(to) => held_bytes(&to, f),
            Step::Fetch => 0,
        };
        missing += f.raw.size - found;
    }
    tracing::info!(
        "Reusing the installed build: {} file(s) linked, {} rebuilt, {missing} byte(s) to fetch",
        links.len(),
        renames.len()
    );
    for (from, to) in &links {
        if let Some(parent) = to.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::remove_file(to);
        if std::fs::hard_link(from, to).is_err() {
            let _ = std::fs::rename(from, to);
        }
    }
    for (part, to) in renames {
        let _ = std::fs::rename(&part, &to);
    }
    Ok(Reused {
        missing,
        in_place: placed,
    })
}

fn part_path(to: &Path) -> PathBuf {
    let mut name = to.file_name().unwrap_or_default().to_os_string();
    name.push(".aurelia-reuse");
    to.with_file_name(name)
}

/// Write `f` to `part` from known chunks, keeping chunks `to` already holds.
/// Returns the bytes found; the rest stays zeroed for the download to fill.
/// Nothing is left behind when nothing was found.
pub(super) fn rebuild(
    part: &Path,
    to: &Path,
    f: &ListedFile,
    chunks: &HashMap<&[u8], ChunkSource>,
) -> std::io::Result<u64> {
    let _ = std::fs::remove_file(part);
    let mut open = HashMap::new();
    let mut out = None;
    let mut found = 0;
    for (sha, offset, size) in &f.chunks {
        let known = chunks.get(sha.as_slice()).map(|(path, at)| (&**path, *at));
        let Some(buf) = known
            .into_iter()
            .chain([(to, *offset)])
            .find_map(|(source, at)| read_chunk(&mut open, source, at, sha, *size))
        else {
            continue;
        };
        let out = match &mut out {
            Some(out) => out,
            None => {
                if let Some(parent) = part.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let file = std::fs::File::create(part)?;
                file.set_len(f.raw.size)?;
                out.insert(file)
            }
        };
        out.seek(SeekFrom::Start(*offset))?;
        out.write_all(&buf)?;
        found += u64::from(*size);
    }
    Ok(found)
}

/// Bytes of `f`'s chunks `path` already holds in place.
fn held_bytes(path: &Path, f: &ListedFile) -> u64 {
    let mut open = HashMap::new();
    f.chunks
        .iter()
        .filter(|(sha, offset, size)| read_chunk(&mut open, path, *offset, sha, *size).is_some())
        .map(|(_, _, size)| u64::from(*size))
        .sum()
}

/// The chunk at `at` in `source`, if its hash is `sha`.
fn read_chunk(
    open: &mut HashMap<PathBuf, std::fs::File>,
    source: &Path,
    at: u64,
    sha: &[u8],
    size: u32,
) -> Option<Vec<u8>> {
    let file = match open.entry(source.to_path_buf()) {
        std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
        std::collections::hash_map::Entry::Vacant(e) => e.insert(std::fs::File::open(source).ok()?),
    };
    let mut buf = vec![0; size as usize];
    file.seek(SeekFrom::Start(at)).ok()?;
    file.read_exact(&mut buf).ok()?;
    (sha1::Sha1::digest(&buf).as_slice() == sha).then_some(buf)
}

impl SteamClient {
    /// Both builds' manifests, read in parallel. One that can't be read (an
    /// unowned DLC depot) is left out, but a read that panicked fails them all.
    pub(super) async fn switch_files(
        &self,
        old: &[Depot],
        new: &[Depot],
        kept: &[Depot],
        listed: impl Fn(u64),
    ) -> Result<(SwitchFiles, Manifests)> {
        // A depot the new build leaves as it was is in both: read it once.
        let mut sides: HashMap<Depot, Vec<u8>> = HashMap::new();
        for (side, depots) in [(0, old), (1, new), (2, kept)] {
            for &depot in depots {
                sides.entry(depot).or_default().push(side);
            }
        }
        let limit = Arc::new(tokio::sync::Semaphore::new(16));
        let mut tasks = tokio::task::JoinSet::new();
        for ((app, depot, manifest), sides) in sides {
            let client = self.clone();
            let limit = Arc::clone(&limit);
            tasks.spawn(async move {
                let _permit = limit.acquire_owned().await;
                let fetched = client.fetch_manifest(app, depot, manifest).await;
                (sides, depot, manifest, fetched)
            });
        }
        let mut files = SwitchFiles::default();
        let mut manifests = Manifests::new();
        let mut done = 0;
        while let Some(joined) = tasks.join_next().await {
            let (sides, depot, manifest_id, fetched) =
                joined.context("failed reading the depot listings")?;
            done += sides.len() as u64;
            listed(done);
            let manifest = match fetched {
                Ok(manifest) => manifest,
                Err(e) => {
                    if sides.contains(&0) {
                        tracing::warn!("manifest of old depot {depot}: {e}");
                        files.old_unread = true;
                    }
                    if sides.iter().any(|&side| side != 0) {
                        files.unknown.insert(depot, e);
                    }
                    continue;
                }
            };
            for side in &sides {
                match side {
                    0 => files.old.extend(listing(&manifest)),
                    1 => files.new.extend(listing(&manifest)),
                    _ => files.kept.extend(listing(&manifest)),
                }
            }
            if sides.contains(&1) {
                manifests.insert((depot, manifest_id), manifest);
            }
        }
        Ok((files, manifests))
    }
}
