//! Daemon log file, size-rotated.
//!
//! `logs/daemon.log` plus two older files.

use std::fs::{File, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Rotate past this size.
pub const MAX_BYTES: u64 = 5 * 1024 * 1024;
/// Older files kept beside it.
pub const KEEP: usize = 2;

/// Steam crates capped: may hold tokens.
const QUIET: &str =
    "steam_vent=warn,steam_vent_proto=warn,steam_vent_core=warn,aurelia_steam_vent_chat=warn";

/// Owner-only: SteamIDs and game activity.
#[cfg(unix)]
const MODE: u32 = 0o600;

/// File filter for the daemon's verbosity.
pub fn directives(verbosity: u8) -> String {
    let base = if verbosity >= 1 { "debug" } else { "info" };
    format!("{base},{QUIET}")
}

/// The daemon's file layer.
pub fn file_layer<S>(writer: RotatingFile, verbosity: u8) -> impl tracing_subscriber::Layer<S>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    use tracing_subscriber::Layer;
    tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .with_target(true)
        .log_internal_errors(false)
        .with_filter(tracing_subscriber::EnvFilter::new(directives(verbosity)))
}

/// Tightens older files to owner-only.
#[cfg(unix)]
fn restrict(path: &Path) {
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(MODE));
}

/// No Unix modes elsewhere.
#[cfg(not(unix))]
fn restrict(_path: &Path) {}

/// Where the daemon log lives.
pub fn daemon_log_path() -> Option<PathBuf> {
    crate::core::config::config_dir()
        .ok()
        .map(|d| d.join("logs").join("daemon.log"))
}

/// `daemon.log.N` for rotation slot `n`.
pub fn rotated(path: &Path, n: usize) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{n}"));
    PathBuf::from(name)
}

/// Shifts files up; oldest drops off.
pub fn rotate(path: &Path, keep: usize) {
    if keep == 0 {
        let _ = std::fs::remove_file(path);
        return;
    }
    let _ = std::fs::remove_file(rotated(path, keep));
    for n in (1..keep).rev() {
        let _ = std::fs::rename(rotated(path, n), rotated(path, n + 1));
    }
    let _ = std::fs::rename(path, rotated(path, 1));
    for n in 1..=keep {
        let old = rotated(path, n);
        if old.exists() {
            restrict(&old);
        }
    }
}

struct Inner {
    path: PathBuf,
    max: u64,
    keep: usize,
    file: Option<File>,
    size: u64,
}

impl Inner {
    fn open(&mut self) -> Option<&mut File> {
        if self.file.is_none() {
            if let Some(dir) = self.path.parent() {
                let mut builder = std::fs::DirBuilder::new();
                builder.recursive(true);
                #[cfg(unix)]
                builder.mode(0o700);
                let _ = builder.create(dir);
            }
            let mut options = OpenOptions::new();
            options.create(true).append(true);
            #[cfg(unix)]
            options.mode(MODE);
            let file = options.open(&self.path).ok()?;
            // Files from older versions too.
            #[cfg(unix)]
            let _ = file.set_permissions(std::fs::Permissions::from_mode(MODE));
            self.size = file.metadata().map_or(0, |m| m.len());
            self.file = Some(file);
        }
        self.file.as_mut()
    }

    fn write(&mut self, buf: &[u8]) {
        if self.size > 0 && self.size + buf.len() as u64 > self.max {
            self.file = None;
            rotate(&self.path, self.keep);
        }
        let Some(file) = self.open() else { return };
        if file.write_all(buf).is_ok() {
            self.size += buf.len() as u64;
        }
    }
}

/// Shared, size-capped log file.
#[derive(Clone)]
pub struct RotatingFile(Arc<Mutex<Inner>>);

impl RotatingFile {
    pub fn new(path: PathBuf, max: u64, keep: usize) -> Self {
        Self(Arc::new(Mutex::new(Inner {
            path,
            max,
            keep,
            file: None,
            size: 0,
        })))
    }
}

/// One event's writer handle.
pub struct LineWriter(Arc<Mutex<Inner>>);

impl Write for LineWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).write(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RotatingFile {
    type Writer = LineWriter;

    fn make_writer(&'a self) -> Self::Writer {
        LineWriter(Arc::clone(&self.0))
    }
}

#[cfg(test)]
mod tests;
