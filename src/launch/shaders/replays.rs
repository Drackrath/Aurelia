//! Shader replays another task can skip.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use super::ShaderCancel;
use crate::core::error::{ErrorKind, TypedError};
use anyhow::Result;

struct Entry {
    id: u64,
    app_id: u32,
    cancel: ShaderCancel,
}

/// Launches and replays in this process.
static REPLAYS: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

/// Lists a command until dropped.
pub struct ReplayGuard(u64);

impl ReplayGuard {
    pub fn register(app_id: u32) -> (Self, ShaderCancel) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let cancel = ShaderCancel::default();
        entries().push(Entry {
            id,
            app_id,
            cancel: cancel.clone(),
        });
        (Self(id), cancel)
    }
}

impl Drop for ReplayGuard {
    fn drop(&mut self) {
        entries().retain(|e| e.id != self.0);
    }
}

fn entries() -> std::sync::MutexGuard<'static, Vec<Entry>> {
    REPLAYS.lock().unwrap_or_else(|p| p.into_inner())
}

/// Cancel `app_id`'s `replaying` entries; whether any.
fn skip(app_id: u32, replaying: impl Fn(&ShaderCancel) -> bool) -> bool {
    let mut any = false;
    for entry in entries().iter().filter(|e| e.app_id == app_id) {
        if replaying(&entry.cancel) {
            entry.cancel.cancel();
            any = true;
        }
    }
    any
}

/// Skip the shaders replaying for `app_id`.
///
/// Fails if none are; the game then starts as usual.
pub fn skip_replay(app_id: u32) -> Result<()> {
    if skip(app_id, ShaderCancel::is_replaying) {
        return Ok(());
    }
    Err(TypedError::new(
        ErrorKind::NotFound,
        format!("no Vulkan shaders are being processed for app {app_id}"),
    )
    .into())
}

#[cfg(test)]
mod tests;
