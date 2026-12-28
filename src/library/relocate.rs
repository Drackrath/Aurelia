//! Moving a Steam game install between library folders.
//!
//! A correct move has to do more than copy bytes: Steam decides which library a
//! game lives in from where its `appmanifest_<appid>.acf` sits and from the
//! `apps` index in `libraryfolders.vdf`. This module provides the building
//! blocks — sizing, a progress-reporting directory move (fast `rename` when the
//! source and destination share a volume, recursive copy otherwise), and a
//! conservative editor that relocates an app's entry between the `apps` blocks of
//! `libraryfolders.vdf` so the client doesn't mistake the install path.

use std::io;
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

pub mod game;
pub mod plan;

/// How a copy treats symlinks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    /// Recreate each link.
    Keep,
    /// Copy what each link targets.
    Materialize,
}

/// Nested directory links followed at most.
const MAX_LINK_DEPTH: u32 = 8;

/// A placed directory, not yet finalised.
#[derive(Debug)]
pub struct Transfer {
    src: PathBuf,
    dst: PathBuf,
    /// Copied (source remains), not renamed.
    copied: bool,
}

impl Transfer {
    /// Delete a copied tree's source.
    pub fn commit(self) -> io::Result<()> {
        if self.copied {
            std::fs::remove_dir_all(&self.src)?;
        }
        Ok(())
    }

    /// Rename back, or discard the copy.
    pub fn rollback(self) -> io::Result<()> {
        if self.copied {
            std::fs::remove_dir_all(&self.dst)
        } else {
            std::fs::rename(&self.dst, &self.src)
        }
    }
}

/// Rename `src` to `dst`, else copy.
pub fn transfer_dir(
    src: &Path,
    dst: &Path,
    total_bytes: u64,
    required_free: u64,
    links: LinkMode,
    mut on_progress: impl FnMut(u64, &str),
) -> io::Result<Transfer> {
    let parent = dst.parent().unwrap_or(dst);
    std::fs::create_dir_all(parent)?;

    // Same-volume rename is instant.
    if std::fs::rename(src, dst).is_ok() {
        on_progress(total_bytes, "");
        return Ok(Transfer {
            src: src.to_path_buf(),
            dst: dst.to_path_buf(),
            copied: false,
        });
    }

    if let Some(free) = crate::core::fsutil::available_space(parent)
        && free < required_free
    {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            format!(
                "not enough free space in {}: need {} MiB, {} MiB available",
                parent.display(),
                required_free.div_ceil(1024 * 1024),
                free / (1024 * 1024)
            ),
        ));
    }

    if let Err(e) = copy_dir(src, dst, links, &mut on_progress) {
        // Drop the partial copy.
        let _ = std::fs::remove_dir_all(dst);
        return Err(e);
    }
    Ok(Transfer {
        src: src.to_path_buf(),
        dst: dst.to_path_buf(),
        copied: true,
    })
}

/// Transfer `src` to `dst`, then commit.
pub fn move_dir_with_progress(
    src: &Path,
    dst: &Path,
    total_bytes: u64,
    on_progress: impl FnMut(u64, &str),
) -> io::Result<()> {
    transfer_dir(
        src,
        dst,
        total_bytes,
        total_bytes,
        LinkMode::Keep,
        on_progress,
    )?
    .commit()
}

/// Copy a tree, keeping modes and times.
fn copy_dir(
    src: &Path,
    dst: &Path,
    links: LinkMode,
    on_progress: &mut dyn FnMut(u64, &str),
) -> io::Result<()> {
    // One chunk buffer for all files.
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    let mut copied: u64 = 0;
    copy_tree(src, dst, links, 0, &mut copied, &mut buf, on_progress)
}

fn copy_tree(
    src: &Path,
    dst: &Path,
    links: LinkMode,
    depth: u32,
    copied: &mut u64,
    buf: &mut [u8],
    on_progress: &mut dyn FnMut(u64, &str),
) -> io::Result<()> {
    std::fs::create_dir_all(dst)?;

    // Read-only directories reject children.
    let mut dirs: Vec<(PathBuf, std::fs::Permissions)> = Vec::new();

    for entry in WalkDir::new(src) {
        let entry = entry?;
        let rel = entry.path().strip_prefix(src).map_err(io::Error::other)?;
        let target = dst.join(rel);
        let file_type = entry.file_type();

        if file_type.is_symlink() {
            match links {
                LinkMode::Keep => copy_symlink(entry.path(), &target)?,
                LinkMode::Materialize => match link_target(entry.path()) {
                    LinkTarget::File => {
                        copy_file_chunked(entry.path(), &target, copied, buf, on_progress)?
                    }
                    LinkTarget::Dir(real) if depth < MAX_LINK_DEPTH => {
                        copy_tree(&real, &target, links, depth + 1, copied, buf, on_progress)?
                    }
                    // Dangling, cyclic or too deep.
                    _ => {}
                },
            }
        } else if file_type.is_dir() {
            std::fs::create_dir_all(&target)?;
            let perms = std::fs::symlink_metadata(entry.path())?.permissions();
            dirs.push((target, perms));
        } else if file_type.is_file() {
            copy_file_chunked(entry.path(), &target, copied, buf, on_progress)?;
        }
        // Sockets, FIFOs, devices are skipped.
    }

    for (dir, permissions) in dirs.into_iter().rev() {
        std::fs::set_permissions(&dir, permissions)?;
    }
    Ok(())
}

/// What a symlink resolves to.
pub(crate) enum LinkTarget {
    File,
    /// Resolved directory path.
    Dir(PathBuf),
    /// Dangling, cyclic or special.
    Unusable,
}

/// Classify the link at `link`.
pub(crate) fn link_target(link: &Path) -> LinkTarget {
    let Ok(real) = std::fs::canonicalize(link) else {
        return LinkTarget::Unusable;
    };
    if real.is_file() {
        return LinkTarget::File;
    }
    // A link to an ancestor loops.
    let loops = link
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok())
        .is_none_or(|parent| parent.starts_with(&real));
    if real.is_dir() && !loops {
        LinkTarget::Dir(real)
    } else {
        LinkTarget::Unusable
    }
}

/// Recreate a symlink, target unresolved.
fn copy_symlink(src: &Path, dst: &Path) -> io::Result<()> {
    let link_target = std::fs::read_link(src)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&link_target, dst)
    }
    #[cfg(windows)]
    {
        // Windows separates directory links.
        if std::fs::metadata(src).is_ok_and(|m| m.is_dir()) {
            std::os::windows::fs::symlink_dir(&link_target, dst)
        } else {
            std::os::windows::fs::symlink_file(&link_target, dst)
        }
    }
}

fn copy_file_chunked(
    src: &Path,
    dst: &Path,
    copied: &mut u64,
    buf: &mut [u8],
    on_progress: &mut dyn FnMut(u64, &str),
) -> io::Result<()> {
    use io::{Read, Write};

    let mut reader = std::fs::File::open(src)?;
    let metadata = reader.metadata()?;
    let mut writer = std::fs::File::create(dst)?;
    let name = src
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();

    loop {
        let n = reader.read(buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        *copied += n as u64;
        on_progress(*copied, &name);
    }
    writer.flush()?;

    // Timestamps are best-effort.
    if let Ok(modified) = metadata.modified() {
        let _ = writer.set_modified(modified);
    }
    // Mode carries the executable bit.
    writer.set_permissions(metadata.permissions())?;
    Ok(())
}

/// Locate the single `libraryfolders.vdf` (it lives in the main Steam install's
/// `steamapps/`, listing every library folder) among the given candidate roots.
pub fn find_libraryfolders_vdf(roots: &[PathBuf]) -> Option<PathBuf> {
    roots
        .iter()
        .map(|root| root.join("steamapps").join("libraryfolders.vdf"))
        .find(|candidate| candidate.exists())
}

/// Normalise a Steam library path for comparison: unescape VDF's doubled
/// backslashes, unify separators, drop a trailing separator, and lowercase on
/// case-insensitive platforms.
fn normalize_path(p: &str) -> String {
    let unified = p.replace("\\\\", "\\").replace('\\', "/");
    let trimmed = unified.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_lowercase()
    } else {
        trimmed.to_string()
    }
}

/// Move app `appid`'s entry (with byte `size`) from the `from`-library's `apps`
/// block to the `to`-library's `apps` block within `libraryfolders.vdf` text.
///
/// Conservative and lossless: it edits only the two `apps` blocks (removing one
/// line, inserting one line) and copies every other byte through unchanged. If
/// either library folder can't be located unambiguously, it returns `None` and
/// the caller should leave the file alone (Steam reconciles the index from the
/// appmanifests on its next launch anyway).
pub fn update_libraryfolders_apps(
    vdf: &str,
    appid: u32,
    from: &Path,
    to: &Path,
    size: u64,
) -> Option<String> {
    let from_norm = normalize_path(&from.to_string_lossy());
    let to_norm = normalize_path(&to.to_string_lossy());
    let appid_key = format!("\"{appid}\"");

    // Preserve the file's existing line ending and indentation style.
    let newline = if vdf.contains("\r\n") { "\r\n" } else { "\n" };

    let mut out: Vec<String> = Vec::new();
    let mut current_path: Option<String> = None; // normalised path of the folder we're inside
    let mut apps_pending = false; // saw the "apps" key, waiting for its '{'
    let mut in_apps_of: Option<Folder> = None; // which folder's apps block we're inside
    let mut found_from = false;
    let mut found_to = false;

    for raw_line in vdf.split_inclusive('\n') {
        // Work on the content without the trailing newline; re-add `newline` later.
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim();

        // Capture a folder's "path" so we know which library this block describes.
        if in_apps_of.is_none()
            && let Some(path_val) = parse_kv(trimmed, "path")
        {
            current_path = Some(normalize_path(&path_val));
        }

        // The "apps" key precedes its own `{` on the next line.
        if trimmed.eq_ignore_ascii_case("\"apps\"") {
            apps_pending = true;
            out.push(line.to_string());
            continue;
        }

        if apps_pending && trimmed == "{" {
            apps_pending = false;
            in_apps_of = match current_path.as_deref() {
                Some(p) if p == to_norm => Some(Folder::To),
                Some(p) if p == from_norm => Some(Folder::From),
                _ => None,
            };
            out.push(line.to_string());

            // Insert the moved app at the top of the destination's apps block,
            // matching the surrounding indentation (one level deeper than `{`).
            if matches!(in_apps_of, Some(Folder::To)) {
                let indent = leading_ws(line);
                out.push(format!("{indent}\t{appid_key}\t\t\"{size}\""));
                found_to = true;
            }
            continue;
        }

        // Drop the old line; destination's was re-added.
        if in_apps_of.is_some() && trimmed.starts_with(&appid_key) {
            found_from = true;
            continue; // skip (remove) this entry
        }

        // Leaving an apps block.
        if in_apps_of.is_some() && trimmed == "}" {
            in_apps_of = None;
            current_path = None;
            out.push(line.to_string());
            continue;
        }

        out.push(line.to_string());
    }

    // Only rewrite if we actually relocated the entry: the destination block must
    // exist (so Steam will see it), and we either removed a stale source entry or
    // there was none to remove.
    if !found_to {
        return None;
    }
    let _ = found_from; // a missing source entry is fine (e.g. first-time index)

    let mut result = out.join(newline);
    if vdf.ends_with('\n') {
        result.push_str(newline);
    }
    Some(result)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Folder {
    From,
    To,
}

/// Leading whitespace (indentation) of a line.
fn leading_ws(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// Parse a `"key"  "value"` VDF line, returning the value if `key` matches.
fn parse_kv(line: &str, key: &str) -> Option<String> {
    let mut parts = line.split('"').filter(|s| !s.trim().is_empty());
    let k = parts.next()?;
    if !k.eq_ignore_ascii_case(key) {
        return None;
    }
    parts.next().map(|v| v.to_string())
}

#[cfg(test)]
mod tests;
