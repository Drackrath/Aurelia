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
    /// How to settle a duplicate install.
    pub unify: Option<Unify>,
}

/// Which copy survives a duplicate install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unify {
    /// Keep the destination's; delete ours.
    Destination,
    /// Move ours over the destination's.
    Source,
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
    /// Unify: source game folder to delete.
    pub discard_source: Option<PathBuf>,
    /// Unify: destination copy being replaced.
    pub set_aside: Vec<PathBuf>,
}

/// Where a replaced path waits.
fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".aurelia-replaced");
    path.with_file_name(name)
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
    let dest_manifest = dest_steamapps.join(format!("appmanifest_{appid}.acf"));
    let duplicate = dest_manifest.exists();
    if duplicate && req.unify.is_none() {
        bail!(
            "app {appid} is already installed in {}. Re-run with --unify to keep that \
             copy and delete the one in {}, or --unify=source to replace it with this one",
            dest_library.display(),
            src_library.display()
        );
    }
    let keep_dest = duplicate && req.unify == Some(Unify::Destination);
    let mut unify_notes = Vec::new();
    let mut set_aside = Vec::new();
    let read = |path: &Path| {
        std::fs::read_to_string(path)
            .map(|raw| crate::core::acf::parse_app_manifest(&raw))
            .with_context(|| format!("failed reading {}", path.display()))
    };
    // The duplicate's own game folder.
    let other_dir = if duplicate {
        read(&dest_manifest)?
            .install_dir
            .filter(|dir| crate::core::paths::is_safe_dir_name(dir))
            .map(|dir| dest_steamapps.join("common").join(dir))
            .filter(|dir| dir.is_dir())
    } else {
        None
    };
    let dest_common = if keep_dest {
        // Only a complete copy may win.
        let kept = read(&dest_manifest)?;
        let Some(dir) = other_dir.filter(|_| kept.fully_installed()) else {
            bail!(
                "the copy of app {appid} in {} is incomplete; cannot unify to it",
                dest_library.display()
            );
        };
        let ours = read(req.src_manifest)?;
        if ours.build_id != kept.build_id {
            unify_notes.push(format!(
                "The kept copy is build {}, the deleted one was build {}.\n\
                 The game may need an update.",
                kept.build_id, ours.build_id
            ));
        }
        dir
    } else {
        let dir = dest_steamapps.join("common").join(req.installdir);
        // Replaced copy steps aside first.
        if dir.exists() && other_dir.as_deref() != Some(&dir) {
            bail!("destination already exists: {}", dir.display());
        }
        if duplicate {
            set_aside.push(dest_manifest.clone());
            set_aside.extend(other_dir);
            if let Some(stale) = set_aside
                .iter()
                .map(|p| backup_path(p))
                .find(|p| p.exists())
            {
                bail!("leftover from an earlier move: {}", stale.display());
            }
        }
        dir
    };

    let mut warnings = unify_notes;
    if !req.dest_registered {
        warnings.push(format!(
            "{} is not a registered Steam library.\nSteam may not show the game until \
             the folder is added in Settings \u{2192} Storage.",
            dest_library.display()
        ));
    }

    let dest_links = supports_symlinks(&dest_real);
    let (links_copied, links_skipped) = if dest_links || keep_dest {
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

    // Unify indexes the kept copy.
    let game_bytes =
        crate::core::fsutil::dir_size(if keep_dest { &dest_common } else { &src_common });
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
    let prefix_step = match prefix_step {
        // Unify keeps the destination's prefix.
        Some(step) if step.dst.exists() && duplicate => {
            warnings.push(format!(
                "The game already has a Proton prefix at:\n{}\n\
                 The other one was left untouched at:\n{}",
                step.dst.display(),
                step.src.display()
            ));
            None
        }
        // A rollback would delete it.
        Some(step) if step.dst.exists() => {
            bail!("destination already exists: {}", step.dst.display())
        }
        other => other,
    };
    let prefix_in_dest = prefix_step
        .as_ref()
        .filter(|step| step.dst.starts_with(&dest_real))
        .map_or(0, |step| step.bytes);

    let mut steps = Vec::new();
    if !keep_dest {
        steps.push(Step {
            src: src_common.clone(),
            dst: dest_common.clone(),
            bytes: game_bytes,
            required_free: game_bytes + prefix_in_dest,
            links: if dest_links {
                LinkMode::Keep
            } else {
                LinkMode::Materialize
            },
        });
    }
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
        dest_manifest,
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
        discard_source: keep_dest.then_some(src_common),
        set_aside,
    })
}

/// Run a plan; failures roll back.
pub fn execute(plan: &MovePlan, mut on_progress: impl FnMut(u64, &str)) -> Result<()> {
    // Replaced copy waits beside itself.
    let restore = |done: &[PathBuf]| {
        for path in done.iter().rev() {
            if let Err(e) = std::fs::rename(backup_path(path), path) {
                tracing::warn!("could not restore {}: {e}", path.display());
            }
        }
    };
    for (i, path) in plan.set_aside.iter().enumerate() {
        if let Err(e) = std::fs::rename(path, backup_path(path)) {
            restore(&plan.set_aside[..i]);
            return Err(e).with_context(|| format!("failed setting aside {}", path.display()));
        }
    }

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
        if plan.discard_source.is_none() {
            std::fs::copy(&plan.src_manifest, &plan.dest_manifest)
                .with_context(|| format!("failed writing {}", plan.dest_manifest.display()))?;
        }
        std::fs::remove_file(&plan.src_manifest)
            .with_context(|| format!("failed removing {}", plan.src_manifest.display()))?;
        Ok(())
    };

    if let Err(e) = place() {
        // Unify never wrote that manifest.
        if plan.discard_source.is_none() {
            let _ = std::fs::remove_file(&plan.dest_manifest);
        }
        for transfer in transfers.into_iter().rev() {
            if let Err(undo) = transfer.rollback() {
                tracing::warn!("could not fully undo the failed move: {undo}");
            }
        }
        restore(&plan.set_aside);
        return Err(e);
    }

    // Move succeeded; drop old copies.
    for transfer in transfers {
        if let Err(e) = transfer.commit() {
            tracing::warn!("moved game but could not delete the old copy: {e}");
        }
    }
    for path in &plan.set_aside {
        let old = backup_path(path);
        let removed = if old.is_dir() {
            std::fs::remove_dir_all(&old)
        } else {
            std::fs::remove_file(&old)
        };
        if let Err(e) = removed {
            tracing::warn!("could not delete replaced copy {}: {e}", old.display());
        }
    }
    if let Some(dir) = &plan.discard_source {
        std::fs::remove_dir_all(dir)
            .with_context(|| format!("unified, but failed deleting {}", dir.display()))?;
    }
    Ok(())
}
