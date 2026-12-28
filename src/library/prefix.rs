//! Find, open and reset a game's Proton prefix.

use crate::core::config::{LauncherConfig, load_library_cache, load_user_configs};
use crate::core::error::{ErrorKind, TypedError};
use crate::core::models::UserAppConfig;
use crate::core::runner::{RunnerKind, classify_runner, derive_runner_root, resolve_runner_opt};
use crate::launch::runners::wine_tkg::save_prefix::{SavePrefixRequest, launch_save_prefix};
use crate::launch::runners::wine_tkg::steam_mode::{SteamMode, resolve_steam_mode_for};
use anyhow::{Context, Result, anyhow};
use std::path::{Path, PathBuf};

/// Where a game's Proton prefix lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamePrefix {
    pub app_id: u32,
    /// Compatdata folder; `reset` removes it.
    pub folder: PathBuf,
    /// Wine prefix inside `folder`.
    pub wine_prefix: PathBuf,
    /// Whether `folder` exists.
    pub exists: bool,
    /// Set with `config game --prefix`.
    pub custom: bool,
    /// Aurelia's shared Steam prefix.
    pub shared: bool,
    /// Other games using the same folder.
    pub also_used_by: Vec<u32>,
}

/// Prefix a launch would use; offline.
///
/// VAC stays unknown without Steam.
pub async fn locate(app_id: u32) -> Result<GamePrefix> {
    let mut config = LauncherConfig::load().await?;
    // Same choice a launch makes.
    crate::launch::stand_in_auto::apply(
        &mut config,
        crate::core::steam_host::is_steam_running,
        crate::launch::stand_in_auto::installed,
    );
    if config.aureliaworks {
        use crate::launch::stand_in_guard as guard;
        let anticheats = super::scan_installed_app_info()
            .await?
            .get(&app_id)
            .map(|info| crate::compat::anticheat::detect(&info.install_path))
            .unwrap_or_default();
        let found = guard::protections(Some(&[]), &anticheats);
        guard::apply_to_config(&mut config, app_id, found);
    }
    let user_configs = load_user_configs().await?;
    // Unowned games launch with `--steam`.
    let owned = load_library_cache().await.unwrap_or_default();
    let steam_forced = !owned.is_empty() && !owned.iter().any(|g| g.app_id == app_id);
    let user_config = user_configs.get(&app_id);
    Ok(locate_with(&config, user_config, app_id, steam_forced))
}

fn locate_with(
    config: &LauncherConfig,
    user_config: Option<&UserAppConfig>,
    app_id: u32,
    steam_forced: bool,
) -> GamePrefix {
    let own = crate::core::paths::game_compat_data_dir(config, app_id, None);
    let own_prefix = own.join("pfx");
    let umu = crate::compat::umu::pinned(config, app_id);
    let mut wine_prefix = launch_save_prefix(&SavePrefixRequest {
        config,
        app_id,
        install_path: None,
        user_config,
        proton: &config.proton_version,
        steam_enabled: steam_forced,
        umu,
        umu_env: &[],
    });
    // Unknown runner: assume Proton's layout.
    if wine_prefix != own_prefix
        && !umu
        && !config.aureliaworks
        && !runner_known(config, app_id)
        && resolve_steam_mode_for(user_config, config, steam_forced).0 != SteamMode::InWineSteam
    {
        wine_prefix = own_prefix;
    }
    let folder = match wine_prefix.parent() {
        Some(parent) if wine_prefix.ends_with("pfx") => parent.to_path_buf(),
        _ => wine_prefix.clone(),
    };
    let master = crate::core::steam_host::get_master_steam_config().root_dir;
    let real_folder = real(&folder);
    let mut also_used_by: Vec<u32> = config
        .game_configs
        .iter()
        .filter(|(id, game)| {
            **id != app_id
                && game
                    .prefix_dir
                    .as_deref()
                    .is_some_and(|dir| real(dir) == real_folder)
        })
        .map(|(id, _)| *id)
        .collect();
    also_used_by.sort_unstable();
    GamePrefix {
        app_id,
        exists: folder.is_dir(),
        custom: config.prefix_dir(app_id).is_some(),
        // Anything but its own folder is shared.
        shared: real_folder != real(&own) || overlaps(&real_folder, &real(&master)),
        folder,
        wine_prefix,
        also_used_by,
    }
}

/// Whether the runner is Proton or Wine.
fn runner_known(config: &LauncherConfig, app_id: u32) -> bool {
    let runner = config
        .game_configs
        .get(&app_id)
        .and_then(|game| game.forced_proton_version.as_deref())
        .unwrap_or(&config.proton_version);
    let library = Path::new(&config.steam_library_path);
    resolve_runner_opt(runner, library)
        .is_some_and(|dir| classify_runner(&derive_runner_root(&dir)) != RunnerKind::Unknown)
}

/// Resolve symlinks, even above missing folders.
fn real(path: &Path) -> PathBuf {
    if let Ok(resolved) = std::fs::canonicalize(path) {
        return resolved;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => real(parent).join(name),
        _ => path.to_path_buf(),
    }
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// Refuse a reset that isn't safe.
pub async fn check_reset(prefix: &GamePrefix) -> Result<()> {
    let config = LauncherConfig::load().await?;
    let mut keep = vec![PathBuf::from(&config.steam_library_path)];
    keep.extend(crate::core::config::home_dir().ok());
    keep.extend(crate::core::config::config_dir().ok());
    check_folder(prefix, &keep)?;
    check_not_running(prefix)
}

/// `keep`: folders a reset must not contain.
fn check_folder(prefix: &GamePrefix, keep: &[PathBuf]) -> Result<()> {
    let app_id = prefix.app_id;
    let folder = prefix.folder.display();
    if prefix.shared {
        return Err(refused(format!(
            "app {app_id} runs in Aurelia's shared Steam prefix ({folder}), which also holds \
             the Steam client and other games; it will not be deleted"
        )));
    }
    if !prefix.exists {
        return Err(TypedError::new(
            ErrorKind::NotFound,
            format!("app {app_id} has no Proton prefix yet ({folder} does not exist)"),
        )
        .into());
    }
    // Custom folders must look like compatdata.
    if prefix.custom && !prefix.folder.join("pfx").is_dir() {
        return Err(refused(format!(
            "the custom prefix folder {folder} has no `pfx` folder inside, so it does not \
             look like a Proton prefix; it will not be deleted"
        )));
    }
    let real_folder = real(&prefix.folder);
    if let Some(inside) = keep
        .iter()
        .filter(|dir| !dir.as_os_str().is_empty())
        .find(|dir| real(dir).starts_with(&real_folder))
    {
        return Err(refused(format!(
            "the prefix folder {folder} also contains {}; it will not be deleted",
            inside.display()
        )));
    }
    Ok(())
}

fn check_not_running(prefix: &GamePrefix) -> Result<()> {
    use crate::compat::running;
    let folder = real(&prefix.folder);
    let users = || std::iter::once(prefix.app_id).chain(prefix.also_used_by.iter().copied());
    let running = running::list_active()
        .into_iter()
        .find(|game| {
            users().any(|id| id == game.app_id)
                || game
                    .wineprefix
                    .as_deref()
                    .is_some_and(|dir| real(dir).starts_with(&folder))
        })
        .map(|game| game.app_id)
        // Also games Steam itself started.
        .or_else(|| users().find(|id| !running::processes_for_app(*id).is_empty()));
    match running {
        Some(id) => Err(refused(format!(
            "app {id} is running in this prefix; quit it first (`aurelia stop {id}`)"
        ))),
        None => Ok(()),
    }
}

fn refused(message: String) -> anyhow::Error {
    TypedError::new(ErrorKind::InvalidInput, message).into()
}

/// Delete the prefix, or rename it.
///
/// Returns the backup folder, if any.
pub async fn reset(prefix: &GamePrefix, backup: bool) -> Result<Option<PathBuf>> {
    check_reset(prefix).await?;
    let folder = prefix.folder.clone();
    tokio::task::spawn_blocking(move || {
        let _critical = crate::core::shutdown::Critical::enter();
        if backup {
            move_aside(&folder).map(Some)
        } else {
            delete(&folder).map(|()| None)
        }
    })
    .await
    .context("the prefix reset was interrupted")?
}

/// Rename to the first free `.backup` name.
fn move_aside(folder: &Path) -> Result<PathBuf> {
    let name = folder
        .file_name()
        .ok_or_else(|| anyhow!("{} has no folder name", folder.display()))?
        .to_string_lossy();
    let target = (1..)
        .map(|n| match n {
            1 => format!("{name}.backup"),
            n => format!("{name}.backup-{n}"),
        })
        .map(|name| folder.with_file_name(name))
        // Sees dangling links too.
        .find(|path| path.symlink_metadata().is_err())
        .context("no free backup name")?;
    std::fs::rename(folder, &target)
        .with_context(|| format!("failed moving {} to {}", folder.display(), target.display()))?;
    Ok(target)
}

fn delete(folder: &Path) -> Result<()> {
    let failed = || format!("failed deleting {}", folder.display());
    if !folder.is_symlink() {
        return std::fs::remove_dir_all(folder).with_context(failed);
    }
    // Keep the link; empty its target.
    for entry in std::fs::read_dir(folder).with_context(failed)? {
        let entry = entry.with_context(failed)?;
        if entry.file_type().with_context(failed)?.is_dir() {
            std::fs::remove_dir_all(entry.path()).with_context(failed)?;
        } else {
            std::fs::remove_file(entry.path()).with_context(failed)?;
        }
    }
    Ok(())
}

/// Time an opener gets to fail.
const OPEN_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Open the prefix in the file manager.
pub fn open(prefix: &GamePrefix) -> Result<()> {
    if !prefix.exists {
        return Err(TypedError::new(
            ErrorKind::NotFound,
            format!(
                "app {} has no Proton prefix yet ({} does not exist)",
                prefix.app_id,
                prefix.folder.display()
            ),
        )
        .into());
    }
    let opener = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut child = std::process::Command::new(opener)
        .arg(&prefix.folder)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("failed starting `{opener}`"))?;
    // Some openers stay until closed.
    let deadline = std::time::Instant::now() + OPEN_WAIT;
    while std::time::Instant::now() < deadline {
        if let Some(status) = child.try_wait().context("failed waiting for the opener")? {
            // Explorer exits 1 on success.
            if status.success() || cfg!(target_os = "windows") {
                return Ok(());
            }
            return Err(anyhow!(
                "`{opener}` could not open {} ({status})",
                prefix.folder.display()
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
