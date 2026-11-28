//! Planning and running a game move.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use walkdir::WalkDir;

use super::{LinkMode, LinkTarget, Transfer, link_target, transfer_dir};
use crate::core::paths::{compat_data_dir, prefix_library_root};

/// Inputs for [`plan_move`].
pub struct MoveRequest<'a> {
    pub appid: u32,
    /// The game's current `appmanifest_<appid>.acf`.
    pub src_manifest: &'a Path,
    pub installdir: &'a str,
    pub dest_library: &'a Path,
    /// Configured main library.
    pub main_library: &'a Path,
    /// Per-game custom compatdata folder.
    pub prefix_dir: Option<&'a Path>,
    /// Destination is in `libraryfolders.vdf`.
    pub dest_registered: bool,
}

/// Change to the per-game `prefix_dir`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrefixDirChange {
    Keep,
    Set(PathBuf),
    Clear,
}

/// One directory to relocate.
#[derive(Debug)]
pub struct Step {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub bytes: u64,
    /// Free bytes a copy needs.
    pub required_free: u64,
    pub links: LinkMode,
}

/// A checked, ready-to-run move.
#[derive(Debug)]
pub struct MovePlan {
    pub appid: u32,
    pub src_manifest: PathBuf,
    pub dest_manifest: PathBuf,
    pub src_library: PathBuf,
    pub dest_library: PathBuf,
    /// Game files first, then the prefix.
    pub steps: Vec<Step>,
    pub game_bytes: u64,
    pub total_bytes: u64,
    /// Where the prefix lives afterwards.
    pub prefix_path: Option<PathBuf>,
    pub prefix_dir: PrefixDirChange,
    /// Shown before the move starts.
    pub warnings: Vec<String>,
    /// Game-file links replaced by copies.
    pub links_copied: usize,
    /// Dangling game-file links dropped.
    pub links_skipped: usize,
}

/// `<library>/steamapps/compatdata/<appid>` shape check.
fn is_library_compatdata(dir: &Path, appid: u32) -> bool {
    let name = |p: &Path| p.file_name().and_then(|n| n.to_str()).map(str::to_owned);
    let parent = dir.parent();
    let grandparent = parent.and_then(Path::parent);
    name(dir).as_deref() == Some(appid.to_string().as_str())
        && parent.and_then(name).as_deref() == Some("compatdata")
        && grandparent.and_then(name).as_deref() == Some("steamapps")
}

/// Count links: (copyable, unusable).
fn count_links(dir: &Path) -> (usize, usize) {
    let mut counts = (0, 0);
    for entry in WalkDir::new(dir).into_iter().filter_map(|e| e.ok()) {
        if entry.file_type().is_symlink() {
            match link_target(entry.path()) {
                LinkTarget::Unusable => counts.1 += 1,
                _ => counts.0 += 1,
            }
        }
    }
    counts
}

/// False only when certainly different.
fn maybe_same_volume(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(a), Ok(b)) => a.dev() == b.dev(),
            _ => true,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        true
    }
}

/// Check a move; changes nothing.
pub fn plan_move(
    req: &MoveRequest<'_>,
    supports_symlinks: &dyn Fn(&Path) -> bool,
) -> Result<MovePlan> {
    let appid = req.appid;
    let src_steamapps = req
        .src_manifest
        .parent()
        .with_context(|| format!("invalid manifest path for app {appid}"))?;
    let src_library = src_steamapps
        .parent()
        .with_context(|| format!("invalid library path for app {appid}"))?;

    let src_common = src_steamapps.join("common").join(req.installdir);
    if !src_common.exists() {
        bail!("install directory not found: {}", src_common.display());
    }

    let dest_library = req.dest_library;
    let dest_steamapps = dest_library.join("steamapps");
    if !dest_steamapps.exists() {
        bail!(
            "{} is not a Steam library folder (no steamapps/). Add the drive in \
             Steam \u{2192} Settings \u{2192} Storage first.",
            dest_library.display()
        );
    }
    // Compare real paths: `~/.steam/steam` aliases the library.
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let src_real = real(src_library);
    let dest_real = real(dest_library);
    let main_real = real(req.main_library);
    if dest_real == src_real {
        bail!("app {appid} is already in {}", dest_library.display());
    }
    // A second registered install.
    if dest_steamapps
        .join(format!("appmanifest_{appid}.acf"))
        .exists()
    {
        bail!(
            "app {appid} is already installed in {} (it has its own appmanifest there); \
             remove one of the two installs instead of moving",
            dest_library.display()
        );
    }
    let dest_common = dest_steamapps.join("common").join(req.installdir);
    if dest_common.exists() {
        bail!("destination already exists: {}", dest_common.display());
    }

    let mut warnings = Vec::new();
    if !req.dest_registered {
        warnings.push(format!(
            "{} is not a registered Steam library.\nSteam may not show the game until \
             the folder is added in Settings \u{2192} Storage.",
            dest_library.display()
        ));
    }

    let dest_links = supports_symlinks(&dest_real);
    let (links_copied, links_skipped) = if dest_links {
        (0, 0)
    } else {
        count_links(&src_common)
    };

    // Prefix: current and target location.
    let managed = req
        .prefix_dir
        .filter(|dir| is_library_compatdata(dir, appid));
    let custom = req.prefix_dir.filter(|_| managed.is_none());
    let current = managed.map(real).unwrap_or_else(|| {
        let home = prefix_library_root(&src_real, &main_real, supports_symlinks);
        compat_data_dir(&home, appid)
    });
    let has_prefix = custom.is_none() && current.exists();

    let target_library = prefix_library_root(&dest_real, &main_real, supports_symlinks);
    // Launch resolves this without `prefix_dir`.
    let resolvable = dest_links || target_library != dest_real;
    let (target, prefix_dir, prefix_note) = if let Some(dir) = custom {
        let note = format!("The Proton prefix stays at:\n{}", dir.display());
        (dir.to_path_buf(), PrefixDirChange::Keep, note)
    } else if resolvable {
        let target = compat_data_dir(&target_library, appid);
        let change = if managed.is_some() {
            PrefixDirChange::Clear
        } else {
            PrefixDirChange::Keep
        };
        let note = format!(
            "The Proton prefix is kept in the main library:\n{}",
            target.display()
        );
        (target, change, note)
    } else if has_prefix {
        let note = format!(
            "The main library cannot hold symlinks either.\n\
             The Proton prefix stays at:\n{}",
            current.display()
        );
        (current.clone(), PrefixDirChange::Set(current.clone()), note)
    } else {
        let note = "The main library cannot hold symlinks either.\n\
                    A Proton prefix created for this game will not work."
            .to_string();
        (current.clone(), PrefixDirChange::Keep, note)
    };

    if !dest_links {
        let mut warning = format!(
            "{} cannot hold symlinks.\n{prefix_note}",
            dest_library.display()
        );
        if links_copied + links_skipped > 0 {
            warning.push_str(&format!(
                "\n{links_copied} symlink(s) in the game files will be replaced by copies."
            ));
            if links_skipped > 0 {
                warning.push_str(&format!(
                    " {links_skipped} dangling one(s) will be dropped."
                ));
            }
        }
        warnings.push(warning);
    }

    let game_bytes = crate::core::fsutil::dir_size(&src_common);
    let prefix_step = (has_prefix && target != current).then(|| {
        let bytes = crate::core::fsutil::dir_size(&current);
        Step {
            src: current.clone(),
            dst: target.clone(),
            bytes,
            required_free: bytes,
            links: LinkMode::Keep,
        }
    });
    if let Some(step) = &prefix_step
        && step.dst.exists()
    {
        // A rollback would delete it.
        bail!("destination already exists: {}", step.dst.display());
    }
    let prefix_in_dest = prefix_step
        .as_ref()
        .filter(|step| step.dst.starts_with(&dest_real))
        .map_or(0, |step| step.bytes);

    let mut steps = vec![Step {
        src: src_common,
        dst: dest_common,
        bytes: game_bytes,
        required_free: game_bytes + prefix_in_dest,
        links: if dest_links {
            LinkMode::Keep
        } else {
            LinkMode::Materialize
        },
    }];
    steps.extend(prefix_step);

    // Catch a full disk early.
    for step in &steps {
        let volume = step
            .dst
            .ancestors()
            .find(|p| p.exists())
            .unwrap_or(&step.dst);
        if maybe_same_volume(&step.src, volume) {
            continue;
        }
        if let Some(free) = crate::core::fsutil::available_space(volume)
            && free < step.required_free
        {
            bail!(
                "not enough free space in {}: need {} MiB, {} MiB available",
                volume.display(),
                step.required_free.div_ceil(1024 * 1024),
                free / (1024 * 1024)
            );
        }
    }

    Ok(MovePlan {
        appid,
        src_manifest: req.src_manifest.to_path_buf(),
        dest_manifest: dest_steamapps.join(format!("appmanifest_{appid}.acf")),
        src_library: src_library.to_path_buf(),
        dest_library: dest_library.to_path_buf(),
        total_bytes: steps.iter().map(|s| s.bytes).sum(),
        steps,
        game_bytes,
        prefix_path: (has_prefix || custom.is_some() || !dest_links).then_some(target),
        prefix_dir,
        warnings,
        links_copied,
        links_skipped,
    })
}

/// Run a plan; failures roll back.
pub fn execute(plan: &MovePlan, mut on_progress: impl FnMut(u64, &str)) -> Result<()> {
    let mut transfers: Vec<Transfer> = Vec::new();
    let mut place = || -> Result<()> {
        let mut base = 0u64;
        for step in &plan.steps {
            let transfer = transfer_dir(
                &step.src,
                &step.dst,
                step.bytes,
                step.required_free,
                step.links,
                |copied, file| on_progress((base + copied).min(plan.total_bytes), file),
            )
            .with_context(|| {
                format!(
                    "failed moving {} to {}",
                    step.src.display(),
                    step.dst.display()
                )
            })?;
            transfers.push(transfer);
            base += step.bytes;
        }

        // Steam must see one appmanifest.
        std::fs::copy(&plan.src_manifest, &plan.dest_manifest)
            .with_context(|| format!("failed writing {}", plan.dest_manifest.display()))?;
        std::fs::remove_file(&plan.src_manifest)
            .with_context(|| format!("failed removing {}", plan.src_manifest.display()))?;
        Ok(())
    };

    if let Err(e) = place() {
        let _ = std::fs::remove_file(&plan.dest_manifest);
        for transfer in transfers.into_iter().rev() {
            if let Err(undo) = transfer.rollback() {
                tracing::warn!("could not fully undo the failed move: {undo}");
            }
        }
        return Err(e);
    }

    // Move succeeded; drop old copies.
    for transfer in transfers {
        if let Err(e) = transfer.commit() {
            tracing::warn!("moved game but could not delete the old copy: {e}");
        }
    }
    Ok(())
}
