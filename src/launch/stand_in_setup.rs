//! Install and set up the aureliaworks stand-in.

use crate::core::config::{LauncherConfig, load_launcher_config};
use crate::launch::{stand_in_dll, stand_in_download, stand_in_guard, stand_in_lib};
use anyhow::{Result, anyhow, bail};
use std::path::{Path, PathBuf};

/// Error off Linux and macOS.
const UNSUPPORTED: &str = "the aureliaworks stand-in runs on Linux, and on macOS for Wine games";

/// When launches use the stand-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandInMode {
    Off,
    On,
    /// Only while Valve's client is closed.
    Auto,
}

impl StandInMode {
    /// Mode `config` holds.
    pub fn of(config: &LauncherConfig) -> Self {
        if config.aureliaworks {
            Self::On
        } else if config.aureliaworks_auto {
            Self::Auto
        } else {
            Self::Off
        }
    }

    /// Set the mode; the caller saves.
    ///
    /// Check [`require_installed`] before turning it on.
    pub fn apply(self, config: &mut LauncherConfig) {
        config.aureliaworks = self == Self::On;
        config.aureliaworks_auto = self == Self::Auto;
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
            Self::Auto => "auto",
        }
    }
}

/// Allow or refuse an anti-cheat game; the caller saves.
///
/// Show [`stand_in_guard::allow_prompt`] before allowing one.
pub fn allow_protected(config: &mut LauncherConfig, app_id: u32, allow: bool) {
    let allowed = &mut config.aureliaworks_allowed_protected;
    allowed.retain(|id| *id != app_id);
    if allow {
        allowed.push(app_id);
        allowed.sort_unstable();
    }
}

/// Aurelia's own stand-in directory.
///
/// `None` where the stand-in cannot run.
pub fn default_dir() -> Option<PathBuf> {
    if !stand_in_guard::os_supported() {
        return None;
    }
    stand_in_lib::default_client_dir()
}

/// Check and install your own build from `input`.
///
/// `input` is a library file or checkout; relative paths start at `cwd`.
pub fn install_build(input: &str, cwd: &Path) -> Result<stand_in_lib::Resolved> {
    let dir = default_dir().ok_or_else(|| anyhow!(UNSUPPORTED))?;
    let home = crate::core::config::home_dir()?;
    let mut found = stand_in_lib::resolve(input, cwd, &home)?;
    if !cfg!(target_os = "linux") {
        // macOS runs only Wine games.
        found.sdk64 = None;
        found.sdk32 = None;
        if found.win64.is_none() && found.win32.is_none() {
            bail!(
                "no Windows steamclient DLL in {input}; on this OS the stand-in is the DLL \
                 (build aureliaworks for x86_64-pc-windows-gnu)"
            );
        }
    }
    let installed = stand_in_lib::install(&found, &dir)?;
    stand_in_download::forget_release(&dir)?;
    Ok(installed)
}

/// Download and install the latest release.
///
/// `on_progress` gets the bytes done and the total.
pub async fn install_release(
    on_progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<stand_in_download::Installed> {
    let dir = default_dir().ok_or_else(|| anyhow!(UNSUPPORTED))?;
    stand_in_download::install_latest(&dir, on_progress).await
}

/// Installed release tag, if it was downloaded.
pub fn installed_release(config: &LauncherConfig) -> Option<String> {
    // Only Aurelia's own folder has releases.
    if config.aureliaworks_path.is_some() {
        return None;
    }
    stand_in_download::installed_release(&default_dir()?)
}

/// Fail unless a stand-in is installed.
///
/// Looks in the configured directory, or in Aurelia's own.
pub async fn require_installed(own_dir: bool) -> Result<()> {
    let config = load_launcher_config().await?;
    let dir = match own_dir {
        false => stand_in_lib::configured_client_dir(&config),
        true => default_dir(),
    }
    .ok_or_else(|| anyhow!(UNSUPPORTED))?;
    let dll = stand_in_dll::resolve_wine_libs(&dir).is_ok();
    #[cfg(target_os = "linux")]
    let so = crate::launch::steamworks_overlay::resolve_client_libs(&dir).is_ok();
    #[cfg(not(target_os = "linux"))]
    let so = false;
    if !so && !dll {
        bail!(
            "no stand-in is installed in {}; add `--install` to download the latest release, \
             or pass your own build with `--path <libsteamclient.so, steamclient.dll or \
             checkout>`",
            dir.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
