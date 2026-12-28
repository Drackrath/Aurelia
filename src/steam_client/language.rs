//! Switch an installed game's language.
//!
//! Swaps language depots like Steam does.
use super::stage::Stage;
use super::*;
use crate::core::acf;
use steam_vdf_parser::{Obj, Value};

/// What a language switch will change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LanguagePlan {
    /// Installed depots to drop.
    pub remove: Vec<(u32, u64)>,
    /// Depots to download, with manifests.
    pub add: Vec<(u32, u64)>,
    /// Installed depots that stay.
    pub keep: Vec<(u32, u64)>,
    /// Added depot to its DLC app.
    pub dlc: HashMap<u32, u32>,
}

/// Platform of the installed depots.
///
/// Windows and Linux installs never download a Mac-only depot, so one marks a
/// macOS install. Depots shared with macOS say nothing.
pub(crate) fn installed_platform(rows: &Obj<'_>, installed: &HashMap<u64, u64>) -> DepotPlatform {
    let oslists: Vec<&str> = installed
        .keys()
        .filter_map(|depot| rows.get(&depot.to_string()).and_then(depots::depot_oslist))
        .collect();
    let mac_only = |os: &&str| {
        DepotPlatform::Macos.in_oslist(os)
            && !DepotPlatform::Windows.in_oslist(os)
            && !DepotPlatform::Linux.in_oslist(os)
    };
    if oslists.iter().any(mac_only) {
        DepotPlatform::Macos
    } else if oslists.iter().any(|os| DepotPlatform::Linux.in_oslist(os)) {
        DepotPlatform::Linux
    } else {
        DepotPlatform::Windows
    }
}

/// Language depots of the base game.
fn is_language_row(row: &Value<'_>, app_id: u32, platform: DepotPlatform) -> bool {
    depots::depot_language(row).is_some()
        && depots::required_depot(row, app_id)
        && should_keep_depot(depots::depot_oslist(row), platform)
}

/// Languages with their own depots.
pub(crate) fn depot_languages(rows: &Obj<'_>, app_id: u32, platform: DepotPlatform) -> Vec<String> {
    let mut langs: Vec<String> = rows
        .values()
        .filter(|row| is_language_row(row, app_id, platform))
        .filter_map(|row| depots::depot_language(row).map(str::to_ascii_lowercase))
        .collect();
    langs.sort();
    langs.dedup();
    langs
}

/// Languages an install may choose.
///
/// English plus base-game language depots.
pub(crate) fn language_choices(
    rows: &Obj<'_>,
    app_id: u32,
    platform: DepotPlatform,
) -> Vec<String> {
    let mut langs = depot_languages(rows, app_id, platform);
    if !langs.iter().any(|l| l == "english") {
        langs.push("english".to_string());
        langs.sort();
    }
    langs
}

/// Typed error listing valid languages.
pub(crate) fn unknown_language(app_id: u32, language: &str, choices: &[String]) -> anyhow::Error {
    crate::core::error::TypedError::new(
        crate::core::error::ErrorKind::InvalidInput,
        format!(
            "app {app_id} has no {language} depots; available: {}",
            choices.join(", ")
        ),
    )
    .into()
}

/// Normalise and check a chosen language.
pub(crate) fn validate_language(
    rows: &Obj<'_>,
    app_id: u32,
    platform: DepotPlatform,
    language: &str,
) -> Result<String> {
    let language = language.trim().to_ascii_lowercase();
    if language.is_empty() {
        return Err(crate::core::error::TypedError::new(
            crate::core::error::ErrorKind::InvalidInput,
            "language must not be empty",
        )
        .into());
    }
    let choices = language_choices(rows, app_id, platform);
    if !choices.contains(&language) {
        return Err(unknown_language(app_id, &language, &choices));
    }
    Ok(language)
}

/// `UserConfig` language for an install.
///
/// Only real language-depot choices count.
pub(crate) fn recorded_language(
    rows: &Obj<'_>,
    app_id: u32,
    platform: DepotPlatform,
    wanted: &str,
    explicit: bool,
) -> Option<String> {
    let wanted = wanted.trim().to_ascii_lowercase();
    let langs = depot_languages(rows, app_id, platform);
    let chosen = langs.contains(&wanted) || (explicit && !langs.is_empty() && wanted == "english");
    chosen.then_some(wanted)
}

/// Language a plain install installs.
pub(crate) fn default_language(
    rows: &Obj<'_>,
    app_id: u32,
    platform: DepotPlatform,
    wanted: &str,
) -> String {
    recorded_language(rows, app_id, platform, wanted, false).unwrap_or_else(|| "english".into())
}

/// Language of an unrecorded install.
///
/// `rows` are the base game's.
pub(crate) fn unrecorded_language(
    rows: &Obj<'_>,
    app_id: u32,
    installed: &HashMap<u64, u64>,
    wanted: &str,
) -> String {
    if installed.is_empty() {
        return wanted.to_string();
    }
    let tagged = |base: bool| -> Vec<String> {
        let mut langs: Vec<String> = installed
            .keys()
            .filter_map(|depot| rows.get(&depot.to_string()))
            .filter(|row| depots::required_depot(row, app_id) == base)
            .filter_map(|row| depots::depot_language(row).map(str::to_ascii_lowercase))
            .collect();
        langs.sort();
        langs
    };
    // Several: wanted, then English.
    let pick = |langs: Vec<String>| {
        [wanted, "english"]
            .into_iter()
            .find(|l| langs.iter().any(|have| have.eq_ignore_ascii_case(l)))
            .map(str::to_string)
            .or_else(|| langs.first().cloned())
    };
    pick(tagged(true))
        .or_else(|| {
            let platform = installed_platform(rows, installed);
            let has_choice = !depot_languages(rows, app_id, platform).is_empty();
            // English fallbacks are never recorded.
            has_choice.then(|| "english".to_string())
        })
        // No base choice: ask installed DLC.
        .or_else(|| pick(tagged(false)))
        .unwrap_or_else(|| wanted.to_string())
}

/// Plan the depot swap for `language`.
pub(crate) fn plan_language_switch(
    rows: &Obj<'_>,
    app_id: u32,
    installed: &HashMap<u64, u64>,
    manifests: &HashMap<u64, u64>,
    language: &str,
) -> Result<LanguagePlan> {
    let platform = installed_platform(rows, installed);
    let language = validate_language(rows, app_id, platform, language)?;

    let on_platform = |row: &Value<'_>| should_keep_depot(depots::depot_oslist(row), platform);
    let owner = |row: &Value<'_>| depots::dlc_app(row, app_id).unwrap_or(app_id);
    // Base game plus installed DLC.
    let mut owners: HashSet<u32> = installed
        .keys()
        .filter_map(|depot| rows.get(&depot.to_string()))
        .map(owner)
        .collect();
    owners.insert(app_id);
    // Owners with target or untagged depots.
    let mut has_target = HashSet::new();
    let mut has_base = HashSet::new();
    let depot_rows = rows
        .iter()
        .filter(|(key, row)| key.parse::<u32>().is_ok() && on_platform(row));
    for (_, row) in depot_rows {
        match depots::depot_language(row) {
            Some(l) if l.eq_ignore_ascii_case(&language) => has_target.insert(owner(row)),
            Some(_) => false,
            None => has_base.insert(owner(row)),
        };
    }

    let mut plan = LanguagePlan::default();
    for (&depot, &manifest) in installed {
        // Drop only replaceable language depots.
        let drop = rows.get(&depot.to_string()).is_some_and(|row| {
            let id = owner(row);
            on_platform(row)
                && depots::depot_language(row).is_some_and(|l| !l.eq_ignore_ascii_case(&language))
                && (has_target.contains(&id) || has_base.contains(&id))
        });
        if drop {
            plan.remove.push((depot as u32, manifest));
        } else {
            plan.keep.push((depot as u32, manifest));
        }
    }
    for (key, row) in rows.iter() {
        let Ok(depot) = key.parse::<u64>() else {
            continue;
        };
        let wanted = on_platform(row)
            && owners.contains(&owner(row))
            && depots::depot_language(row).is_some_and(|l| l.eq_ignore_ascii_case(&language));
        if installed.contains_key(&depot) || !wanted {
            continue;
        }
        if let Some(&manifest) = manifests.get(&depot) {
            plan.add.push((depot as u32, manifest));
            if let Some(dlc) = depots::dlc_app(row, app_id) {
                plan.dlc.insert(depot as u32, dlc);
            }
        }
    }
    plan.remove.sort_unstable();
    plan.add.sort_unstable();
    plan.keep.sort_unstable();
    Ok(plan)
}

/// Files only the removed depots own.
pub(crate) fn files_to_delete(removed: &[Vec<String>], remaining: &[Vec<String>]) -> Vec<String> {
    let key = super::platform_switch::key;
    let keep: HashSet<String> = remaining.iter().flatten().map(|f| key(f)).collect();
    let mut out: Vec<String> = removed
        .iter()
        .flatten()
        .filter(|f| !keep.contains(&key(f)))
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Relative manifest path, safely under `root`, by the download's rules.
pub(crate) fn confined_path(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = crate::core::paths::safe_relative_path(rel)?;
    // Colons mean streams on Windows.
    let stream = cfg!(windows) && rel.to_string_lossy().contains(':');
    (!stream).then(|| root.join(rel))
}

/// Delete files, then listed or emptied folders once empty, but none a link
/// leads out of `root`.
pub(crate) fn delete_files(root: &Path, files: &[String]) -> usize {
    let mut removed = 0;
    remove_files(root, files, |path| {
        removed += usize::from(std::fs::remove_file(path).is_ok());
    });
    removed
}

/// [`delete_files`], with each file or link handed to `remove`. Returns the
/// folders removed, deepest first.
pub(crate) fn remove_files(
    root: &Path,
    files: &[String],
    mut remove: impl FnMut(&Path),
) -> Vec<PathBuf> {
    let mut dirs = HashSet::new();
    let Ok(real) = root.canonicalize() else {
        return Vec::new();
    };
    for rel in files {
        let Some(path) = confined_path(root, rel) else {
            tracing::warn!("skipping unsafe depot path {rel:?}");
            continue;
        };
        if path
            .parent()
            .is_none_or(|parent| !crate::core::paths::resolves_within(&real, parent))
        {
            tracing::warn!("skipping {rel:?}, which a link leads out of the install");
            continue;
        }
        // Links too, dangling or to folders.
        match std::fs::symlink_metadata(&path) {
            Ok(m) if m.is_dir() => _ = dirs.insert(path.clone()),
            Ok(_) => remove(&path),
            Err(_) => {}
        }
        let mut parent = path.parent();
        while let Some(dir) = parent.filter(|d| d.starts_with(root) && *d != root) {
            dirs.insert(dir.to_path_buf());
            parent = dir.parent();
        }
    }
    // Deepest first; non-empty ones fail.
    let mut dirs: Vec<_> = dirs.into_iter().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    dirs.retain(|dir| std::fs::remove_dir(dir).is_ok());
    dirs
}

impl SteamClient {
    /// Installed language, else `wanted`.
    ///
    /// DLC follow their base game.
    pub(crate) async fn keep_installed_language(
        &self,
        app_id: u32,
        parent: Option<u32>,
        rows: &Obj<'_>,
        installed: &HashMap<u64, u64>,
        wanted: String,
    ) -> Result<String> {
        if installed.is_empty() {
            return Ok(wanted);
        }
        let Some(parent) = parent else {
            return Ok(unrecorded_language(rows, app_id, installed, &wanted));
        };
        let base = self
            .resolved_depots(parent)
            .await
            .with_context(|| format!("failed reading the language of base game {parent}"))?;
        Ok(unrecorded_language(&base.rows, parent, installed, &wanted))
    }

    /// Switch an installed game's language.
    ///
    /// Download new, delete old-only files.
    pub async fn set_game_language(
        &self,
        appid: u32,
        language: &str,
        shared_state: Arc<std::sync::RwLock<crate::core::models::DownloadState>>,
    ) -> Result<Receiver<DownloadProgress>> {
        let connection = self.require_connection_owned()?;
        let manifest_path = self.appmanifest_path(appid).await?;
        let raw = std::fs::read_to_string(&manifest_path)
            .with_context(|| format!("app {appid} is not installed"))?;
        let installed = acf::installed_depots(&raw);
        if installed.is_empty() {
            bail!("app {appid} has no installed depots; install it first");
        }
        let branch = acf::parse_app_manifest(&raw).active_branch;
        let install_root = self.install_root_for_app(appid).await?;
        let language = language.trim().to_ascii_lowercase();
        if language.is_empty() {
            bail!("language must not be empty");
        }
        let resolved = depots::fetch(&connection, appid, None).await?;
        let manifests = resolved.manifest_ids(&branch);
        let plan = plan_language_switch(&resolved.rows, appid, &installed, &manifests, &language)?;
        let game_name = acf::parse_app_manifest(&raw)
            .display_name()
            .unwrap_or_else(|| format!("App {appid}"));

        let (tx, rx) = tokio::sync::mpsc::channel(128);
        let client = self.clone();
        tokio::task::spawn(async move {
            if let Ok(mut state) = shared_state.write() {
                state.begin(
                    appid,
                    game_name.clone(),
                    0,
                    format!("Switching {game_name} to {language}..."),
                );
            }
            emit_queued(&tx, "reading depot file lists").await;

            // The new language downloads beside the install while Steam runs.
            let mut selections = plan
                .add
                .iter()
                .map(|&(depot_id, manifest_id)| ManifestSelection {
                    app_id: resolved.source_app(depot_id),
                    depot_id,
                    manifest_id,
                    appinfo_vdf: String::new(),
                    required: true,
                    pinned: false,
                })
                .collect();
            let dropped: Vec<u32> = plan.remove.iter().map(|&(depot, _)| depot).collect();
            let stage = match Stage::prepare(
                &client,
                &manifest_path,
                appid,
                &install_root,
                &dropped,
                &mut selections,
                &resolved,
            )
            .await
            {
                Ok(stage) => stage,
                Err(e) => {
                    emit_failed_err(&tx, "staging the language switch", &e).await;
                    return;
                }
            };

            let mut added = Vec::new();
            if !selections.is_empty() {
                let Some(hosts) = fetch_content_hosts(&client, &tx, appid).await else {
                    return;
                };
                spawn_progress_reporter(
                    tx.clone(),
                    shared_state.clone(),
                    DownloadProgressState::Downloading,
                );
                let Some(done) = run_depot_loop(
                    &DepotLoopCtx {
                        client: &client,
                        connection: &connection,
                        tx: &tx,
                        shared_state: &shared_state,
                    },
                    appid,
                    selections,
                    &stage.dir,
                    &hosts,
                    &DepotLoopOpts {
                        verify_mode: false,
                        grand_total_bytes: 0,
                        depot_sizes: HashMap::new(),
                        trusted_files: Arc::default(),
                        only_files: Some(Arc::clone(&stage.changed)),
                        quiet_abort: Arc::default(),
                        manifests: Some(&stage.manifests),
                    },
                )
                .await
                else {
                    if let Ok(mut state) = shared_state.write() {
                        state.finish("Language switch failed");
                    }
                    return;
                };
                added = done;
            }

            let what = format!("The {language} version of {game_name}");
            let lease = match stage.apply(&client, &what, &added).await {
                Ok(lease) => lease,
                Err(err) => {
                    emit_failed_err(&tx, "language switch", &err).await;
                    return;
                }
            };
            let remove: HashSet<u32> = dropped.into_iter().collect();
            let result = lease.edit(&manifest_path, |raw| {
                Ok(super::manifests::switch_language_in_manifest(
                    raw, &remove, &added, &plan.dlc, &language,
                ))
            });
            if let Err(err) = result {
                emit_failed_err(&tx, "appmanifest", &err).await;
                return;
            }
            stage.finish(lease).await;
            if let Ok(mut state) = shared_state.write() {
                state.finish("Language switched");
            }
            emit_completed(&tx, "language switched").await;
        });
        Ok(rx)
    }
}

#[cfg(test)]
mod tests;
