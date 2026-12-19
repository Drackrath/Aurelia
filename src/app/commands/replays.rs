//! Shader replays `shaders --skip` can reach.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use aurelia::core::error::{ErrorKind, TypedError};
use aurelia::launch::shaders::ShaderCancel;

use crate::app::commands::common::*;

struct Entry {
    id: u64,
    app_id: u32,
    cancel: ShaderCancel,
}

/// Launches and replays in this process.
static REPLAYS: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

/// Lists a command until dropped.
pub(crate) struct ReplayGuard(u64);

impl ReplayGuard {
    pub(crate) fn register(app_id: u32) -> (Self, ShaderCancel) {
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

/// `aurelia shaders <app_id> --skip`.
pub(crate) fn cmd_shaders_skip(app_id: u32, json: bool) -> Result<()> {
    if !skip(app_id, ShaderCancel::is_replaying) {
        return Err(TypedError::new(
            ErrorKind::NotFound,
            format!("no Vulkan shaders are being processed for app {app_id}"),
        )
        .into());
    }
    if json {
        print_result_line(serde_json::json!({ "app_id": app_id, "status": "skipped" }));
    } else {
        cli_println!("Skipped processing Vulkan shaders for app {app_id}.");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
