//! umu-launcher plugin — on-the-fly download manager.
//!
//! [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) is a unified
//! launcher (`umu-run`) that runs Windows games through Proton **outside** of Steam,
//! selecting the Proton build via `PROTONPATH` and identifying the title via `GAMEID`.
//! Aurelia treats it as an **optional plugin**: unlike luxtorpeda (which *replaces* the
//! runner with a native engine), umu *wraps* Proton — the WineTkg/Proton runner still
//! resolves the Proton tree, but the game is spawned through `umu-run` instead of a bare
//! `proton run`. It is never bundled or linked in, only downloaded into Aurelia's own data
//! dir when the user enables the feature and a game is actually routed through it.
//!
//! The payload lives under `~/.config/Aurelia/plugins/umu` so it is self-contained and
//! removable. Lifecycle shared via [`crate::compat::plugin`].

use crate::compat::plugin::{self, InstalledPlugin, PluginSpec};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The executable Aurelia invokes from an extracted / configured umu install.
const ENTRY_NAME: &str = "umu-run";

/// The shared-plugin description of umu-launcher.
static SPEC: PluginSpec = PluginSpec {
    id: "umu",
    display: "umu-launcher",
    host: "GitHub",
    release_api: "https://api.github.com/repos/Open-Wine-Components/umu-launcher/releases/latest",
    user_agent: "aurelia-umu-plugin",
    root_marker: |p| p.join(ENTRY_NAME).is_file(),
    entry_point,
    archive_marker_missing: "umu-launcher archive did not contain a `umu-run` executable",
};

/// Find the install root under `base`: `base` itself if it holds an `umu-run`,
/// otherwise the first immediate subdirectory that does (the tarball's own top dir).
fn find_entry_root(base: &Path) -> Option<PathBuf> {
    plugin::find_root(&SPEC, base)
}

/// The executable to invoke for an install rooted at `root`.
pub fn entry_point(root: &Path) -> PathBuf {
    root.join(ENTRY_NAME)
}

/// Install in use: custom, managed, PATH.
pub fn installed(custom: Option<&Path>) -> Option<InstalledPlugin> {
    if let Some(custom) = custom {
        return external(custom);
    }
    // Downloaded umu can't run there.
    if crate::core::nixos::needs_fhs() {
        return system();
    }
    plugin::managed_install(&SPEC).or_else(system)
}

/// An externally-managed install at `path`.
fn external(path: &Path) -> Option<InstalledPlugin> {
    if path.is_file() {
        let root = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf());
        return Some(InstalledPlugin {
            version: "custom".to_string(),
            entry: path.to_path_buf(),
            root,
        });
    }
    let root = find_entry_root(path)?;
    Some(InstalledPlugin {
        version: "custom".to_string(),
        entry: entry_point(&root),
        root,
    })
}

/// The first `umu-run` on `PATH`.
fn system() -> Option<InstalledPlugin> {
    let path = std::env::var_os("PATH")?;
    find_on_path(&path)
}

/// Search `path` like a shell would.
fn find_on_path(path: &std::ffi::OsStr) -> Option<InstalledPlugin> {
    crate::core::nixos::which(ENTRY_NAME, path).map(|entry| InstalledPlugin {
        version: "system".to_string(),
        root: entry.parent().map(Path::to_path_buf).unwrap_or_default(),
        entry,
    })
}

/// Download the latest umu-launcher release and extract it into the plugin directory,
/// replacing any previous payload. Returns the resolved `umu-run` path.
pub async fn install(on_progress: &mut (dyn FnMut(u64, u64) + Send)) -> Result<PathBuf> {
    if crate::core::nixos::needs_fhs() {
        anyhow::bail!(crate::core::nixos::USE_NIXPKGS_UMU);
    }
    plugin::install(&SPEC, on_progress).await
}

/// Usable `umu-run`; downloads only as fallback.
pub async fn ensure_installed(custom: Option<&Path>) -> Result<PathBuf> {
    if let Some(custom) = custom {
        return installed(Some(custom))
            .map(|inst| inst.entry)
            .with_context(|| {
                format!(
                    "umu path '{}' is not a `umu-run` executable or a directory holding one",
                    custom.display()
                )
            });
    }
    if let Some(inst) = installed(None) {
        return Ok(inst.entry);
    }
    if crate::core::nixos::needs_fhs() {
        anyhow::bail!(crate::core::nixos::USE_NIXPKGS_UMU);
    }
    plugin::ensure_managed(&SPEC).await
}

/// umu settings for one `play`.
#[derive(Debug, Clone, Default)]
pub struct UmuRequest {
    /// External `umu-run`, never downloads.
    pub run: Option<PathBuf>,
    /// Variables for `umu-run`; these win.
    pub env: Vec<(String, String)>,
}

impl UmuRequest {
    /// Whether this asks for umu.
    pub fn is_set(&self) -> bool {
        self.run.is_some() || !self.env.is_empty()
    }
}

/// Game is pinned to enabled umu.
pub fn pinned(config: &crate::core::config::LauncherConfig, app_id: u32) -> bool {
    cfg!(target_os = "linux")
        && config.umu_enabled
        && config
            .game_configs
            .get(&app_id)
            .is_some_and(|g| g.runner == crate::core::config::GameRunner::Umu)
}

/// Parse one `KEY=VALUE` umu variable.
pub fn parse_env(arg: &str) -> std::result::Result<(String, String), String> {
    let (key, value) = arg
        .split_once('=')
        .ok_or_else(|| format!("expected KEY=VALUE, got '{arg}'"))?;
    let valid = key
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        return Err(format!("'{key}' is not a valid variable name"));
    }
    Ok((key.to_string(), value.to_string()))
}

/// umu's id; sets `SteamAppId` from it.
pub fn game_id(app_id: u32) -> String {
    format!("umu-{app_id}")
}

/// Runtime for a native game.
pub fn native_runtime(needs_scout: bool) -> &'static str {
    if needs_scout {
        "umu-scout"
    } else {
        "umu-sniper"
    }
}

/// Apply user umu variables over defaults.
pub fn apply_env(
    env: &mut std::collections::HashMap<String, String>,
    overrides: &[(String, String)],
) {
    env.extend(overrides.iter().cloned());
}

/// Remove the umu payload from disk. Returns `false` if nothing was installed.
pub fn uninstall() -> Result<bool> {
    plugin::uninstall(&SPEC)
}

#[cfg(test)]
mod tests;
