//! Installs from start to finish: checks, backlog, download, pinning.
//!
//! [`SteamClient::install_game`] only downloads. The functions here also
//! check space and platform, keep the install backlog in step, keep Steam
//! on the installed build and let another task stop the operation.

use crate::core::config::load_launcher_config;
use crate::core::error::{ErrorKind, TypedError, classify};
use crate::core::locale::{resolve_steam_country, resolve_steam_language};
use crate::core::models::{
    DepotPlatform, DownloadProgress, DownloadProgressState, DownloadState, LibraryGame,
};
use crate::library::backlog;
use crate::steam_client::{DlcSelection, InstallOptions, PlatformOverride, SteamClient};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

mod active;
mod control;
mod platform;
mod run;
mod sweep;
mod update;
mod versions;
mod windows_build;

pub use active::*;
pub use control::*;
pub use platform::*;
pub use run::*;
pub use sweep::*;
pub use update::*;
pub use versions::*;

/// What an operation reports while it runs.
#[derive(Debug, Clone)]
pub enum InstallEvent {
    /// Chosen as none was requested.
    PlatformSelected(DepotPlatform),
    /// A backlog entry is starting again.
    Resuming(backlog::BacklogEntry),
    Progress(DownloadProgress),
    /// A finished side step, for people.
    Message(String),
    /// Went wrong without stopping the operation.
    Warning(String),
}

/// Receives [`InstallEvent`]s; pass `&mut |_| {}` to ignore them.
pub type OnEvent<'a> = &'a mut (dyn FnMut(InstallEvent) + Send);

/// Report progress until the stream ends.
///
/// `false` if it ended without completing.
pub async fn drive(
    mut rx: tokio::sync::mpsc::Receiver<DownloadProgress>,
    on_event: OnEvent<'_>,
) -> Result<bool> {
    while let Some(progress) = rx.recv().await {
        on_event(InstallEvent::Progress(progress.clone()));
        match progress.state {
            DownloadProgressState::Completed => return Ok(true),
            DownloadProgressState::Failed => return Err(failure(&progress)),
            _ => {}
        }
    }
    Ok(false)
}

/// A `Failed` progress as an error.
pub fn failure(progress: &DownloadProgress) -> anyhow::Error {
    let message = format!("operation failed: {}", progress.current_file);
    match progress.error_kind {
        Some(kind) => TypedError::new(kind, message).into(),
        None => anyhow::anyhow!(message),
    }
}

#[cfg(test)]
mod tests;
