//! Steam Linux Runtime install before launch.
use super::*;
use crate::launch::linux_runtime::{self, Pick, Runtime, RuntimeChoice, RuntimeEvent};

/// Cap on a pre-launch install.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(900);

/// What decides this launch's runtime.
pub(crate) struct RuntimeNeed<'a> {
    pub app: &'a LibraryGame,
    pub target: LaunchTarget,
    /// Proton name or path, if any.
    pub proton: Option<&'a str>,
    pub config: &'a crate::core::config::LauncherConfig,
    pub user_config: Option<&'a crate::core::models::UserAppConfig>,
    pub steam_enabled: bool,
    /// umu or luxtorpeda handle it.
    pub own_container: bool,
}

/// Runtime this launch will need.
pub(crate) async fn needed_runtime(need: &RuntimeNeed<'_>) -> Option<Runtime> {
    if !cfg!(target_os = "linux") || need.own_container {
        return None;
    }
    let choice = need
        .config
        .game_configs
        .get(&need.app.app_id)
        .map(|g| g.linux_runtime)
        .unwrap_or_default();
    match need.target {
        LaunchTarget::NativeLinux => {
            let pick = match choice.pick() {
                Some(pick) => pick,
                None if need.config.linux_runtime => {
                    linux_runtime::load_steam_native_pick(need.app.app_id).await
                }
                None => Pick::Host,
            };
            match pick {
                Pick::Container(runtime) => Some(runtime),
                Pick::Host => None,
            }
        }
        LaunchTarget::WindowsProton => {
            if !need.config.linux_runtime || choice == RuntimeChoice::None {
                return None;
            }
            let (mode, _) = crate::launch::runners::wine_tkg::steam_mode::resolve_steam_mode_for(
                need.user_config,
                need.config,
                need.steam_enabled,
            );
            if mode == crate::launch::runners::wine_tkg::steam_mode::SteamMode::InWineRuntime {
                return None;
            }
            let library = PathBuf::from(&need.config.steam_library_path);
            let binary = crate::core::runner::resolve_runner_opt(need.proton?, &library)?;
            let root = crate::core::runner::derive_runner_root(&binary);
            linux_runtime::proton_runtime(&root)
        }
        LaunchTarget::NativeMacos => None,
    }
}

impl SteamClient {
    /// Install a missing runtime; best-effort.
    pub(crate) async fn ensure_linux_runtime(
        &self,
        runtime: Runtime,
        report: Option<&linux_runtime::RuntimeEventFn>,
    ) {
        let emit = |event| {
            if let Some(report) = report {
                report(event);
            }
        };
        let libraries = crate::library::all_library_roots().await;
        for &needed in runtime.requires() {
            if linux_runtime::locate(needed, &libraries).is_some() {
                continue;
            }
            if self.is_offline() {
                tracing::warn!(
                    "{} is missing and Aurelia is offline",
                    needed.display_name()
                );
                continue;
            }
            tracing::info!(
                "Installing {} (app {}) to run this game like Steam",
                needed.display_name(),
                needed.app_id()
            );
            emit(RuntimeEvent::Installing(needed));
            let mut progress = |p: &DownloadProgress| {
                if p.total_bytes > 0 {
                    emit(RuntimeEvent::Progress {
                        runtime: needed,
                        done: p.bytes_downloaded,
                        total: p.total_bytes,
                    });
                }
            };
            let install = tokio::time::timeout(
                INSTALL_TIMEOUT,
                self.install_tool_app(needed.app_id(), &mut progress),
            );
            match install.await.unwrap_or_else(|_| Err(anyhow!("timed out"))) {
                Ok(()) => {
                    tracing::info!("Installed {}", needed.display_name());
                    emit(RuntimeEvent::Installed(needed));
                }
                Err(e) => {
                    tracing::warn!("Could not install {}: {e:#}", needed.display_name());
                    emit(RuntimeEvent::InstallFailed {
                        runtime: needed,
                        error: format!("{e:#}"),
                    });
                }
            }
        }
    }
}
