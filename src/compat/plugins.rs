//! Optional plugins: enable, install, own path.

use super::plugin::InstalledPlugin;
use super::{luxtorpeda, umu};
use crate::core::config::{LauncherConfig, load_launcher_config, update_launcher_config};
use crate::core::runner;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

/// A plugin Aurelia can download and use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plugin {
    /// Native engines for old games.
    Luxtorpeda,
    /// Proton through umu-launcher.
    Umu,
}

/// Settings and install of a [`Plugin`].
#[derive(Debug, Clone)]
pub struct PluginStatus {
    pub enabled: bool,
    pub custom_path: Option<String>,
    pub installed: Option<InstalledPlugin>,
}

impl Plugin {
    /// Command and config name.
    pub fn slug(self) -> &'static str {
        match self {
            Self::Luxtorpeda => "luxtorpeda",
            Self::Umu => "umu",
        }
    }

    /// Project name.
    pub fn project(self) -> &'static str {
        match self {
            Self::Luxtorpeda => "luxtorpeda",
            Self::Umu => "umu-launcher",
        }
    }

    fn fields(self, config: &mut LauncherConfig) -> (&mut bool, &mut Option<String>) {
        match self {
            Self::Luxtorpeda => (&mut config.luxtorpeda_enabled, &mut config.luxtorpeda_path),
            Self::Umu => (&mut config.umu_enabled, &mut config.umu_path),
        }
    }

    /// Install at `custom`, or the managed one.
    pub fn installed(self, custom: Option<&Path>) -> Option<InstalledPlugin> {
        match self {
            Self::Luxtorpeda => luxtorpeda::installed(custom),
            Self::Umu => umu::installed(custom),
        }
    }

    /// Settings and what is installed.
    pub async fn status(self) -> Result<PluginStatus> {
        Ok(self.status_in(load_launcher_config().await?))
    }

    fn status_in(self, mut config: LauncherConfig) -> PluginStatus {
        let (enabled, path) = self.fields(&mut config);
        let custom_path = path.take();
        PluginStatus {
            enabled: *enabled,
            installed: self.installed(custom_path.as_deref().map(Path::new)),
            custom_path,
        }
    }

    /// Turn the plugin on or off.
    pub async fn set_enabled(self, enabled: bool) -> Result<PluginStatus> {
        let config = update_launcher_config(|c| *self.fields(c).0 = enabled)
            .await
            .context("failed saving launcher config")?;
        Ok(self.status_in(config))
    }

    /// Use your own install; `None` returns to the managed one.
    pub async fn set_path(self, path: Option<String>) -> Result<()> {
        if let Some(path) = path.as_deref()
            && self.installed(Some(Path::new(path))).is_none()
        {
            let reason = match self {
                Self::Luxtorpeda => "no toolmanifest.vdf found there or in a subdirectory",
                Self::Umu => "no `umu-run` found there, in a subdirectory, or as the path itself",
            };
            bail!("'{path}' is not a {} install ({reason})", self.slug());
        }
        update_launcher_config(|c| *self.fields(c).1 = path)
            .await
            .context("failed saving launcher config")?;
        Ok(())
    }

    /// Fail if a download would be useless.
    pub async fn check_install(self) -> Result<()> {
        let config = load_launcher_config().await?;
        if !runner::PROTON_SUPPORTED {
            bail!(
                "{} Nothing to install.",
                runner::linux_only_msg(self.project())
            );
        }
        if let Some(path) = self.status_in(config).custom_path {
            let slug = self.slug();
            bail!(
                "a custom {slug} path is configured ({path}); Aurelia uses that install and \
                 does not download a managed copy. Run `aurelia {slug} path --clear` first \
                 to switch to the managed download."
            );
        }
        Ok(())
    }

    /// Download the latest release; returns its executable.
    ///
    /// `on_progress` gets the bytes done and the total.
    pub async fn install(self, on_progress: &mut (dyn FnMut(u64, u64) + Send)) -> Result<PathBuf> {
        self.check_install().await?;
        match self {
            Self::Luxtorpeda => luxtorpeda::install(on_progress).await,
            Self::Umu => umu::install(on_progress).await,
        }
        .with_context(|| format!("failed installing {}", self.project()))
    }

    /// Delete the download; returns whether there was one.
    pub fn uninstall(self) -> Result<bool> {
        match self {
            Self::Luxtorpeda => luxtorpeda::uninstall(),
            Self::Umu => umu::uninstall(),
        }
        .with_context(|| format!("failed removing {}", self.project()))
    }
}

#[cfg(test)]
mod tests;
