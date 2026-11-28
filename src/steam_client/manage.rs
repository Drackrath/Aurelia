//! `SteamClient` methods: update-branch, uninstall, move/relink/import, availability.
//!
//! Shares the parent's imports via `use super::*`.
use super::*;
use crate::core::acf;

/// A checked relink; see [`SteamClient::plan_relink`].
#[derive(Debug)]
pub struct RelinkPlan {
    appid: u32,
    src_manifest: PathBuf,
    src_library: PathBuf,
    dest_manifest: PathBuf,
    dest_library: PathBuf,
    dest_common: PathBuf,
}

/// A checked import; see [`SteamClient::plan_import`].
#[derive(Debug)]
pub struct ImportPlan {
    appid: u32,
    name: String,
    installdir: String,
    installed_depots: Vec<(u32, u64, u64)>,
    buildid: Option<String>,
    library: PathBuf,
    common_dir: PathBuf,
    manifest: PathBuf,
}

impl SteamClient {
    /// Resolve an installed app's on-disk layout from its `appmanifest`:
    /// `(manifest, steamapps_dir, library_root, installdir)`. Shared by the
    /// move/relink flows, which differ only in the message reported when no
    /// manifest exists (`missing_manifest_msg`, already formatted by the caller).
    async fn resolve_source_layout(
        &self,
        appid: u32,
        missing_manifest_msg: &str,
    ) -> Result<(PathBuf, PathBuf, PathBuf, String)> {
        let src_manifest = self.appmanifest_path(appid).await?;
        if !src_manifest.exists() {
            bail!("{missing_manifest_msg}");
        }
        let src_steamapps = src_manifest
            .parent()
            .ok_or_else(|| anyhow!("invalid manifest path for app {appid}"))?
            .to_path_buf();
        let src_lib_root = src_steamapps
            .parent()
            .ok_or_else(|| anyhow!("invalid library path for app {appid}"))?
            .to_path_buf();

        let raw = std::fs::read_to_string(&src_manifest)
            .with_context(|| format!("failed reading {}", src_manifest.display()))?;
        let installdir = acf::parse_app_manifest(&raw)
            .install_dir
            .ok_or_else(|| anyhow!("appmanifest for {appid} has no installdir"))?;
        if !crate::core::paths::is_safe_dir_name(&installdir) {
            bail!("app {appid} has unsafe installdir {installdir:?}");
        }

        Ok((src_manifest, src_steamapps, src_lib_root, installdir))
    }

    pub async fn update_app_branch(&self, appid: u32, branch: &str) -> Result<()> {
        let manifest_path = self.appmanifest_path(appid).await?;
        if !manifest_path.exists() {
            bail!("appmanifest not found for app {appid}");
        }

        let raw = std::fs::read_to_string(&manifest_path)
            .with_context(|| format!("failed reading {}", manifest_path.display()))?;

        let rewritten = acf::rewrite_branch(&raw, branch);
        crate::core::atomic::write_atomic(&manifest_path, rewritten.as_bytes())?;

        Ok(())
    }

    pub async fn uninstall_game(&self, appid: u32, delete_prefix: bool) -> Result<()> {
        // Resolve the appmanifest across *every* Steam library (including other
        // drives), not just the configured main library. Otherwise uninstalling
        // a game installed on a secondary-drive library fails with "no
        // appmanifest or install directory found", since its manifest lives in
        // that library's steamapps — mirrors how move/relink locate the source.
        let appmanifest = self.appmanifest_path(appid).await?;
        let steamapps = appmanifest
            .parent()
            .ok_or_else(|| anyhow!("invalid steamapps path for app {appid}"))?
            .to_path_buf();

        let installdir = if appmanifest.exists() {
            let raw = std::fs::read_to_string(&appmanifest)
                .with_context(|| format!("failed reading {}", appmanifest.display()))?;
            acf::parse_app_manifest(&raw).install_dir
        } else {
            None
        };
        // Never delete outside steamapps/common/<dir>.
        if let Some(dir) = installdir
            .as_deref()
            .filter(|d| !crate::core::paths::is_safe_dir_name(d))
        {
            bail!("refusing to uninstall app {appid}: unsafe installdir {dir:?}");
        }
        let install_dir = steamapps
            .join("common")
            .join(installdir.unwrap_or_else(|| appid.to_string()));

        // Nothing to remove for an app that was never installed here — report it
        // rather than silently claiming success.
        if !appmanifest.exists() && !install_dir.exists() {
            bail!("app {appid} is not installed (no appmanifest or install directory found)");
        }

        // Resolve while the manifest exists.
        let compat = match crate::core::config::load_launcher_config().await {
            Ok(config) => {
                let dir =
                    crate::core::paths::game_compat_data_dir(&config, appid, Some(&install_dir));
                // Custom folders must look like compatdata.
                let safe = config.prefix_dir(appid).is_none() || dir.join("pfx").is_dir();
                safe.then_some(dir)
            }
            Err(_) => Some(steamapps.join("compatdata").join(appid.to_string())),
        };

        if install_dir.exists() {
            std::fs::remove_dir_all(&install_dir)
                .with_context(|| format!("failed deleting {}", install_dir.display()))?;
        }

        if appmanifest.exists() {
            std::fs::remove_file(&appmanifest)
                .with_context(|| format!("failed deleting {}", appmanifest.display()))?;
        }

        if delete_prefix
            && let Some(compat) = compat
            && compat.exists()
        {
            std::fs::remove_dir_all(&compat)
                .with_context(|| format!("failed deleting {}", compat.display()))?;
        }

        Ok(())
    }

    /// Check a move; safe while Steam runs.
    pub async fn plan_move(
        &self,
        appid: u32,
        dest_library: PathBuf,
        unify: Option<crate::library::relocate::plan::Unify>,
    ) -> Result<crate::library::relocate::plan::MovePlan> {
        use crate::library::relocate::plan;

        let (src_manifest, _, _, installdir) = self
            .resolve_source_layout(
                appid,
                &format!("app {appid} is not installed (no appmanifest found)"),
            )
            .await?;
        let config = crate::core::config::load_launcher_config().await?;
        let dest_steamapps = dest_library.join("steamapps");
        let dest_registered = crate::library::all_library_roots()
            .await
            .iter()
            .any(|r| r.join("steamapps") == dest_steamapps);

        // Sizing walks the whole install.
        tokio::task::spawn_blocking(move || {
            plan::plan_move(
                &plan::MoveRequest {
                    appid,
                    src_manifest: &src_manifest,
                    installdir: &installdir,
                    dest_library: &dest_library,
                    main_library: Path::new(&config.steam_library_path),
                    prefix_dir: config.prefix_dir(appid),
                    dest_registered,
                    unify,
                },
                &crate::core::paths::library_supports_symlinks,
            )
        })
        .await
        .context("move planning task failed")?
    }

    /// Move an installed game to a different Steam library folder.
    ///
    /// Relocates the game files (`steamapps/common/<installdir>`), the Proton
    /// prefix (if present) and the `appmanifest_<appid>.acf`, then updates
    /// `libraryfolders.vdf`'s `apps` index so the Steam client recognises the
    /// game at its new path instead of reporting it as missing. Returns a
    /// progress stream (`Moving` events).
    ///
    /// Steam should not be running during the move — it overwrites these files on
    /// exit. A failed move restores the original layout.
    pub async fn move_install(
        &self,
        plan: crate::library::relocate::plan::MovePlan,
    ) -> Result<Receiver<DownloadProgress>> {
        use crate::library::relocate;

        let roots = crate::library::all_library_roots().await;
        let libraryfolders = relocate::find_libraryfolders_vdf(&roots);

        let (tx, rx) = tokio::sync::mpsc::channel(64);

        tokio::task::spawn_blocking(move || {
            let result = (|| -> Result<()> {
                relocate::plan::execute(&plan, |done, file| {
                    let _ = tx.blocking_send(DownloadProgress {
                        state: DownloadProgressState::Moving,
                        bytes_downloaded: done,
                        total_bytes: plan.total_bytes,
                        current_file: file.to_string(),
                        ..Default::default()
                    });
                })?;

                // libraryfolders.vdf apps index (best-effort; Steam reconciles from
                // the appmanifests on next launch if this can't be edited cleanly).
                if let Some(vdf_path) = &libraryfolders {
                    match std::fs::read_to_string(vdf_path) {
                        Ok(text) => {
                            match relocate::update_libraryfolders_apps(
                                &text,
                                plan.appid,
                                &plan.src_library,
                                &plan.dest_library,
                                plan.game_bytes,
                            ) {
                                Some(updated) => {
                                    if let Err(e) = crate::core::atomic::write_atomic(
                                        vdf_path,
                                        updated.as_bytes(),
                                    ) {
                                        tracing::warn!(
                                            "moved game but could not write libraryfolders.vdf: {e}"
                                        );
                                    }
                                }
                                None => tracing::warn!(
                                    "could not locate library entries in libraryfolders.vdf; \
                                     Steam will reconcile the index on next launch"
                                ),
                            }
                        }
                        Err(e) => tracing::warn!("could not read libraryfolders.vdf: {e}"),
                    }
                }

                Ok(())
            })();

            match result {
                Ok(()) => {
                    let _ = tx.blocking_send(DownloadProgress::completed(""));
                }
                Err(e) => {
                    let _ = tx.blocking_send(DownloadProgress::failed_with("move", &e));
                }
            }
        });

        Ok(rx)
    }

    /// Whether a game is installed and its files are present on disk
    pub async fn is_game_available(&self, appid: u32) -> (bool, Option<String>) {
        let Ok(manifest) = self.appmanifest_path(appid).await else {
            return (false, None);
        };
        if !manifest.exists() {
            return (false, None);
        }
        // A manifest written at install start
        match std::fs::read_to_string(&manifest) {
            Ok(raw) if !acf::parse_app_manifest(&raw).fully_installed() => return (false, None),
            Ok(_) => {}
            Err(_) => return (false, None),
        }
        match self.install_root_for_app(appid).await {
            Ok(path) => (path.exists(), Some(path.to_string_lossy().into_owned())),
            Err(_) => (false, None),
        }
    }

    /// Check a relink without changing anything.
    pub async fn plan_relink(&self, appid: u32, dest_library: PathBuf) -> Result<RelinkPlan> {
        let (src_manifest, src_steamapps, src_library, installdir) = self
            .resolve_source_layout(
                appid,
                &format!("app {appid} is not registered (no appmanifest to relink)"),
            )
            .await?;

        let dest_steamapps = dest_library.join("steamapps");
        if !dest_steamapps.exists() {
            bail!(
                "{} is not a Steam library folder (no steamapps/)",
                dest_library.display()
            );
        }
        if dest_steamapps == src_steamapps {
            bail!(
                "app {appid} is already linked to {}",
                dest_library.display()
            );
        }
        let dest_common = dest_steamapps.join("common").join(&installdir);
        if !dest_common.exists() {
            bail!(
                "game files not found at {} — relink only updates Steam's records; use \
                 `move` to copy the files there first",
                dest_common.display()
            );
        }
        Ok(RelinkPlan {
            appid,
            src_manifest,
            src_library,
            dest_manifest: dest_steamapps.join(format!("appmanifest_{appid}.acf")),
            dest_library,
            dest_common,
        })
    }

    /// Relink
    pub async fn relink_install(&self, plan: RelinkPlan) -> Result<PathBuf> {
        // Move only the manifest (files are already in place).
        std::fs::copy(&plan.src_manifest, &plan.dest_manifest)
            .with_context(|| format!("failed writing {}", plan.dest_manifest.display()))?;
        std::fs::remove_file(&plan.src_manifest)
            .with_context(|| format!("failed removing {}", plan.src_manifest.display()))?;

        update_libraryfolders_for(
            &plan.src_library,
            &plan.dest_library,
            plan.appid,
            &plan.dest_common,
        )
        .await;
        Ok(plan.dest_common)
    }

    /// Import an on-disk install that Steam doesn't know about: write an
    /// `appmanifest_<appid>.acf` for the existing files in `library` and register
    /// it in `libraryfolders.vdf`. Depot manifests and the build id come from PICS
    /// so Steam sees the game as installed and up to date. Steam should not be
    /// running. Returns the install directory.
    ///
    /// This half only checks.
    pub async fn plan_import(
        &self,
        appid: u32,
        library: PathBuf,
        platform: DepotPlatform,
    ) -> Result<ImportPlan> {
        let steamapps = library.join("steamapps");
        if !steamapps.exists() {
            bail!(
                "{} is not a Steam library folder (no steamapps/)",
                library.display()
            );
        }
        let manifest = steamapps.join(format!("appmanifest_{appid}.acf"));
        if manifest.exists() {
            bail!(
                "app {appid} is already registered at {}",
                manifest.display()
            );
        }

        let buffer = self
            .pics_buffer(appid, "failed requesting appinfo product info for import")
            .await?;

        let vdf = find_vdf_in_pics(&buffer).context("failed to parse product info VDF")?;
        let app_obj = pics_app_section(vdf.value())
            .as_obj()
            .context("root is not an object")?;

        let common = app_obj.get("common").and_then(|v| v.as_obj());
        let name = common
            .and_then(|c| c.get("name"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("App {appid}"));
        let installdir = pics_installdir(pics_app_section(vdf.value()))
            .ok_or_else(|| anyhow!("PICS appinfo for {appid} has no installdir; cannot import"))?;
        if !crate::core::paths::is_safe_dir_name(&installdir) {
            bail!("PICS appinfo for {appid} has unsafe installdir {installdir:?}");
        }

        let depots_obj = app_obj.get("depots").and_then(|v| v.as_obj());
        let buildid = depots_obj
            .and_then(|d| d.get("branches"))
            .and_then(|v| v.as_obj())
            .and_then(|b| b.get("public"))
            .and_then(|v| v.as_obj())
            .and_then(|p| p.get("buildid"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        // Platform-matched, non-DLC depots with a public manifest → InstalledDepots.
        let mut installed_depots: Vec<(u32, u64, u64)> = Vec::new();
        if let Some(depots) = depots_obj {
            for (depot_id, _obj, public) in platform_depot_rows(depots, appid, platform) {
                let Some(public) = public else { continue };
                if let Some(mid) = public
                    .get("gid")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    let size = public
                        .get("size")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0);
                    installed_depots.push((depot_id, mid, size));
                }
            }
        }

        let common_dir = steamapps.join("common").join(&installdir);
        if !common_dir.exists() {
            bail!(
                "game files not found at {} — `import` registers existing files; use \
                 `install` to download the game",
                common_dir.display()
            );
        }
        Ok(ImportPlan {
            appid,
            name,
            installdir,
            installed_depots,
            buildid,
            library,
            common_dir,
            manifest,
        })
    }

    /// Write the appmanifest for a checked import.
    pub async fn import_install(&self, plan: ImportPlan) -> Result<PathBuf> {
        let ImportPlan {
            appid,
            name,
            installdir,
            installed_depots,
            buildid,
            library,
            common_dir,
            manifest,
        } = plan;
        let content = super::manifests::render_appmanifest(
            None,
            AppManifestSpec {
                appid,
                game_name: &name,
                installdir: &installdir,
                installed_depots,
                buildid: buildid.as_deref(),
                fully_installed: true,
                pin_updates: false,
                language: None,
                platform_override: crate::steam_client::PlatformOverride::Keep,
                owner: self.steam_id(),
            },
        );
        crate::core::atomic::write_atomic(&manifest, content.as_bytes())?;

        // Register in libraryfolders.vdf (add to this library; nothing to remove).
        update_libraryfolders_for(&library, &library, appid, &common_dir).await;
        Ok(common_dir)
    }
}
