//! `SteamClient` methods: branches, platform detection, install.
//!
//! Shares the parent's imports via `use super::*`.
use super::platform_switch::PlatformSwitch;
use super::stage::Stage;
use super::*;
use crate::core::acf;
use crate::core::error::{ErrorKind, TypedError, io_kind, message_kind};

/// CDN hosts tried together.
pub(crate) const HOST_POOL_SIZE: usize = 4;

/// Shared limit for every depot download.
static DOWNLOAD_LIMITER: std::sync::LazyLock<Arc<steam_cdn::RateLimiter>> =
    std::sync::LazyLock::new(|| Arc::new(steam_cdn::RateLimiter::new(0)));

/// How often running downloads reread config.
const LIMIT_REFRESH: Duration = Duration::from_secs(5);

/// Apply the configured download limit.
async fn refresh_download_limit() {
    // Unreadable config keeps the old limit.
    if let Ok(cfg) = load_launcher_config().await {
        DOWNLOAD_LIMITER.set_rate(cfg.download_limit_bytes());
    }
}

/// Rereads the limit until dropped.
struct LimitWatcher(tokio::task::JoinHandle<()>);

impl LimitWatcher {
    async fn start() -> Self {
        refresh_download_limit().await;
        Self(tokio::spawn(async {
            loop {
                tokio::time::sleep(LIMIT_REFRESH).await;
                refresh_download_limit().await;
            }
        }))
    }
}

impl Drop for LimitWatcher {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Content host as CDN server.
pub(crate) fn cdn_server_for(
    content: &ContentHost,
    cell_id: u32,
    auth_token: Option<String>,
) -> steam_cdn::web_api::content_service::CDNServer {
    let default_port = if content.https { 443 } else { 80 };
    let (host_name, port) = match content.host.rsplit_once(':') {
        Some((name, port)) => (name, port.parse::<u16>().unwrap_or(default_port)),
        None => (content.host.as_str(), default_port),
    };
    steam_cdn::web_api::content_service::CDNServer {
        r#type: "CDN".to_string(),
        https: content.https || port == 443,
        host: host_name.to_string(),
        vhost: host_name.to_string(),
        port,
        cell_id,
        load: 0,
        weighted_load: 0,
        auth_token,
    }
}

/// Typed stop for a depot download.
fn aborted_error() -> anyhow::Error {
    anyhow!(TypedError::new(ErrorKind::Cancelled, "download aborted"))
}

/// Kind for a CDN client error.
pub(crate) fn cdn_error_kind(err: &steam_cdn::Error) -> Option<ErrorKind> {
    match err {
        steam_cdn::Error::Io(io) => io_kind(io),
        other => message_kind(&other.to_string()),
    }
}

/// Optional knobs for `SteamClient::install_game`.
#[derive(Default)]
pub struct InstallOptions {
    /// Pre-fetched appinfo VDF bytes.
    pub cached_vdf: Option<Vec<u8>>,
    /// Only install these depot ids.
    pub filter_depots: Option<Vec<u64>>,
    /// Library root instead of default.
    pub library_override: Option<String>,
    /// Depot → manifest pins (downgrade).
    pub manifest_overrides: Option<std::collections::HashMap<u32, u64>>,
    /// Branch for the recorded build id.
    pub branch: Option<String>,
    /// Chosen language, already validated.
    pub language: Option<String>,
    pub steam_deck: bool,
    /// Manifest platform override handling.
    pub platform_override: crate::steam_client::PlatformOverride,
    /// DLCs a base install downloads.
    pub dlcs: DlcSelection,
}

/// Where an install downloads, and when it leases its appmanifest.
enum Target {
    /// Into the install, under a lease held throughout: a platform switch,
    /// which rebuilds the install.
    Held(Lease),
    /// Beside the install, with Steam open until the stage moves in.
    Staged(Box<Stage>),
    /// Over the install, Steam closed throughout.
    InPlace(super::in_place::InPlace),
    /// Into the install with Steam open until it is recorded: a new or
    /// interrupted install, whose appmanifest lists no build yet.
    Resumed,
}

impl Target {
    fn stage(&self) -> Option<&Stage> {
        match self {
            Self::Staged(stage) => Some(stage),
            _ => None,
        }
    }
}

/// One depot to download or verify.
pub(crate) struct DepotJob<'a> {
    pub app_id: u32,
    pub depot_id: u32,
    pub manifest_id: u64,
    /// 32-byte depot decryption key.
    pub key: Vec<u8>,
    /// Whole-app total; `0` accumulates per-depot.
    pub grand_total_bytes: u64,
    pub verify_mode: bool,
    /// Files already in place, not read back.
    pub trusted_files: Arc<HashSet<String>>,
    /// The only files to write, when set.
    pub only_files: Option<Arc<HashSet<String>>>,
    /// The manifest, when already read.
    pub manifest: Option<&'a steam_cdn::DepotManifest>,
}

impl SteamClient {
    pub async fn fetch_branches(&self, appid: u32) -> Result<Vec<String>> {
        // PICS returns the appinfo as *binary* VDF; parse that first and only fall
        // back to text (mirroring `get_available_platforms`). Parsing the binary
        // buffer as text — as this used to — fails with "Expected a valid token for
        // object start", which is why `branches` was broken.
        let buffer = self
            .pics_buffer(appid, "failed requesting appinfo product info for branches")
            .await?;
        let appinfo_vdf_text = String::from_utf8_lossy(&buffer);
        let vdf = steam_vdf_parser::parse_binary(&buffer)
            .or_else(|_| steam_vdf_parser::parse_text(&appinfo_vdf_text).map(|v| v.into_owned()))
            .context("failed parsing appinfo VDF")?;
        vdf.as_obj().context("appinfo VDF root is not an object")?;

        let depots = pics_depots_value(&vdf);

        let mut names: Vec<String> = Vec::new();
        if let Some(branches) = depots
            .and_then(|v| v.as_obj())
            .and_then(|d| d.get("branches"))
            .and_then(|b| b.as_obj())
        {
            for (name, node) in branches.iter() {
                // Skip private (password-protected) branches.
                let private = node
                    .as_obj()
                    .and_then(|o| o.get("pwdrequired"))
                    .and_then(|v| v.as_str())
                    .is_some_and(|v| v != "0");
                if !private {
                    names.push(name.to_string());
                }
            }
        }

        if !names.iter().any(|n| n == "public") {
            names.push("public".to_string());
        }

        names.sort();
        names.dedup();
        Ok(names)
    }

    pub async fn get_available_platforms(
        &mut self,
        appid: u32,
    ) -> Result<(Vec<DepotPlatform>, Vec<u8>)> {
        let buffer = self
            .pics_buffer(appid, "failed requesting appinfo product info")
            .await?;
        let appinfo_vdf_text = String::from_utf8_lossy(&buffer);

        let vdf_res = steam_vdf_parser::parse_binary(&buffer)
            .or_else(|_| steam_vdf_parser::parse_text(&appinfo_vdf_text).map(|v| v.into_owned()));

        let Ok(vdf) = vdf_res else {
            tracing::warn!(
                "get_available_platforms: VDF parse failed for {appid}, using fallback discovery"
            );
            return Ok((vec![DepotPlatform::Windows, DepotPlatform::Linux], buffer));
        };
        let platforms = match self.dlc_parent_in(appid, &vdf).await {
            Some(parent) => self.dlc_platforms(parent, appid, &vdf).await?,
            None => available_platforms(pics_depots_value(&vdf).and_then(|v| v.as_obj())),
        };

        Ok((platforms, buffer))
    }

    /// Install `appid`'s depots for `platform`.
    ///
    /// `manifest_overrides` (depot → manifest) pins specific depots to an explicit
    /// (typically older) manifest id instead of the branch's current one — the
    /// engine behind `aurelia downgrade`. Overridden depots are always included even
    /// if the platform/language filter would otherwise drop them; depots without an
    /// override keep their current manifest. When any override is present the written
    /// appmanifest sets `AutoUpdateBehavior "1"` so the official client won't eagerly
    /// re-patch the pinned build.
    ///
    /// `branch`, when given, is used to resolve the build id recorded in the
    /// appmanifest (via PICS); `None` keeps the appinfo-derived (public) build id.
    pub async fn install_game(
        &self,
        appid: u32,
        platform: DepotPlatform,
        opts: InstallOptions,
        shared_state: Arc<std::sync::RwLock<crate::core::models::DownloadState>>,
    ) -> Result<Receiver<DownloadProgress>> {
        let InstallOptions {
            cached_vdf,
            filter_depots,
            library_override,
            manifest_overrides,
            branch,
            language: chosen_language,
            platform_override,
            steam_deck,
            dlcs,
        } = opts;
        let connection = self.require_connection_owned()?;

        let cfg = load_launcher_config().await?;
        // Install into the caller-chosen library (a drive/location picked in the
        // UI) when given, else the configured default. DLCs ignore this and
        // follow their base game's library (handled below).
        let library_root = library_override.unwrap_or_else(|| cfg.steam_library_path.clone());
        let (mut game_name, pics_installdir) = self.resolve_install_game_info(appid).await;
        let mut existing_installdir = None;

        // Re-installing / resuming into a library that already registers this app
        let existing_manifest = Path::new(&library_root)
            .join("steamapps")
            .join(format!("appmanifest_{appid}.acf"));
        if let Ok(raw) = std::fs::read_to_string(&existing_manifest) {
            let parsed = acf::parse_app_manifest(&raw);
            if let Some(dir) = parsed.install_dir.clone() {
                let existing_dir = Path::new(&library_root)
                    .join("steamapps")
                    .join("common")
                    .join(&dir);
                if existing_dir.is_dir() && crate::core::paths::is_safe_dir_name(&dir) {
                    existing_installdir = Some(dir);
                }
            }
            if game_name.starts_with("App ")
                && let Some(name) = parsed.display_name().filter(|n| !n.starts_with("App "))
            {
                game_name = name;
            }
        }

        // If this app is a DLC, its content must land in the base game's install
        // directory and be registered in the base game's appmanifest (so the game
        // sees the DLC as installed/enabled) rather than getting its own manifest.
        let dlc_parent = self.resolve_dlc_parent(appid).await;
        let dlc_appid = dlc_parent.map(|_| appid);

        let (install_dir, manifest_path, installdir) = if let Some(base_appid) = dlc_parent {
            let base_manifest = self.appmanifest_path(base_appid).await?;
            if !base_manifest.exists() {
                bail!(
                    "cannot install DLC {appid}: its base game (app {base_appid}) is not installed — install it first"
                );
            }
            let base_raw = std::fs::read_to_string(&base_manifest)
                .with_context(|| format!("failed reading {}", base_manifest.display()))?;
            let base_installdir =
                acf::parse_app_manifest(&base_raw)
                    .install_dir
                    .ok_or_else(|| {
                        anyhow!("could not determine base game install dir for app {base_appid}")
                    })?;
            let steamapps = base_manifest
                .parent()
                .ok_or_else(|| anyhow!("invalid base manifest path for app {base_appid}"))?;
            let dir = steamapps.join("common").join(&base_installdir);
            tracing::info!(
                "DLC {appid} -> installing into base game {base_appid} at {}",
                dir.display()
            );
            (dir, base_manifest, base_installdir)
        } else {
            // DLCs lack installdir; check only here.
            let pics_installdir = match pics_installdir {
                Some(dir) => Some(dir),
                None => self.retry_pics_installdir(appid).await,
            };
            let installdir = choose_install_dir(appid, pics_installdir, existing_installdir)?;
            let dir = Path::new(&library_root)
                .join("steamapps")
                .join("common")
                .join(&installdir);
            let mp = Path::new(&library_root)
                .join("steamapps")
                .join(format!("appmanifest_{appid}.acf"));
            (dir, mp, installdir)
        };

        let steam_records = super::stage::steam_records(
            &manifest_path,
            appid,
            &crate::library::all_library_roots().await,
        );
        for record in &steam_records {
            super::stage::refuse_while_steam_downloads(record, &game_name)?;
        }

        // Same language source order as Steam.
        let manifest_language = std::fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|raw| super::manifests::user_config_language(&raw));
        let manifest_has_language = manifest_language.is_some();
        let explicit_language = chosen_language.is_some();
        let wanted_language = chosen_language.unwrap_or_else(|| {
            crate::core::locale::pick_install_language(
                manifest_language.as_deref(),
                crate::core::locale::steam_client_language().as_deref(),
                cfg.language.as_deref(),
            )
        });

        let recorded = std::fs::read_to_string(&manifest_path)
            .map(|raw| acf::installed_depots(&raw))
            .unwrap_or_default();
        std::fs::create_dir_all(&install_dir)
            .with_context(|| format!("failed creating {}", install_dir.display()))?;
        if let Ok(mut state) = shared_state.write() {
            state.install_dir = Some(install_dir.clone());
        }

        let installed = if dlc_appid.is_none() && filter_depots.is_none() {
            recorded.clone()
        } else {
            HashMap::new()
        };

        let (tx, rx) = tokio::sync::mpsc::channel(128);
        let client_clone = self.clone();
        let shared_state_clone = shared_state.clone();
        // A downgrade (any manifest override present) writes the appmanifest with
        // AutoUpdateBehavior "1" so the official client won't re-patch the pin.
        let pin_updates = manifest_overrides.is_some();

        tokio::task::spawn(async move {
            emit_queued(&tx, "").await;

            let appinfo_vdf_bytes_owned;
            let appinfo_vdf_bytes = if let Some(cached) = cached_vdf {
                appinfo_vdf_bytes_owned = cached;
                &appinfo_vdf_bytes_owned
            } else {
                match super::pics_app_buffer(&connection, appid, "failed requesting appinfo").await
                {
                    Ok(buffer) => {
                        appinfo_vdf_bytes_owned = buffer;
                        &appinfo_vdf_bytes_owned
                    }
                    Err(e) => {
                        emit_failed_err(&tx, "appinfo", &e).await;
                        return;
                    }
                }
            };

            let mut selections = Vec::new();
            // Build id of the installed content (from PICS), recorded in the appmanifest
            // so the Steam launcher sees the install as current and doesn't re-download.
            let mut build_id: Option<String> = None;
            // Sum of all selected depots' max (uncompressed) sizes — the whole-app total
            // used to report overall download progress across depots.
            let mut grand_total_bytes: u64 = 0;
            let mut depot_sizes = HashMap::new();
            let mut dlc_tags = HashMap::new();
            // UserConfig language, if chosen.
            let mut recorded_language = None;
            // Content DLCs left out, kept.
            let mut skipped_dlcs = std::collections::BTreeSet::new();
            let mut kept_dlcs = std::collections::BTreeSet::new();

            let mut has_windows = false;
            let mut switch = None;
            let mut has_matching = false;
            let mut resolved_depots = None;
            if find_vdf_in_pics(appinfo_vdf_bytes).is_ok() {
                if let Ok(vdf) = find_vdf_in_pics(appinfo_vdf_bytes) {
                    let resolved = match dlc_parent {
                        Some(parent) => client_clone.dlc_depots(parent, appid, &vdf).await,
                        None => depots::resolve(&connection, appid, vdf).await,
                    };
                    let resolved = match resolved {
                        Ok(resolved) => resolved,
                        Err(error) => {
                            let stage = if dlc_parent.is_some() {
                                "DLC depot metadata"
                            } else {
                                "required shared depot metadata"
                            };
                            emit_failed_err(&tx, stage, &error).await;
                            return;
                        }
                    };
                    let resolved_value = steam_vdf_parser::Value::Obj(resolved.rows.clone());
                    let depots_val = Some(&resolved_value);
                    // An install already on disk without a recorded language keeps its
                    // own language, not Steam's. A DLC takes it from its base game's depots.
                    let inherits_language =
                        !explicit_language && !manifest_has_language && !recorded.is_empty();
                    let language_rows = match dlc_parent {
                        Some(parent) if inherits_language => client_clone
                            .resolved_depots(parent)
                            .await
                            .ok()
                            .map(|r| r.rows),
                        _ => None,
                    };
                    let wanted = super::language::effective_language(
                        language_rows.as_ref().unwrap_or(&resolved.rows),
                        &recorded,
                        explicit_language || manifest_has_language,
                        wanted_language.clone(),
                    );
                    recorded_language = super::language::recorded_language(
                        &resolved.rows,
                        appid,
                        platform,
                        &wanted,
                        explicit_language,
                    );
                    // Depot filter language.
                    let language = recorded_language
                        .clone()
                        .unwrap_or_else(|| "english".to_string());
                    if language != wanted_language {
                        tracing::info!(
                            "app {appid} has no {wanted_language} depots; installing {language}"
                        );
                    }

                    // depots -> branches -> public -> buildid
                    build_id = depots_val
                        .and_then(|d| d.get_obj(&["branches", "public"]))
                        .and_then(|b| b.get("buildid"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());

                    if let Some(depots) = depots_val.and_then(|v| v.as_obj()) {
                        let superseded = depots::superseded_32bit(depots, platform);
                        for (key, value) in depots.iter() {
                            if let Ok(d_id) = key.parse::<u32>() {
                                let oslist = depots::depot_oslist(value);

                                if oslist.is_some_and(|os| DepotPlatform::Windows.in_oslist(os)) {
                                    has_windows = true;
                                }

                                // A manifest override for this depot takes precedence over
                                // its current manifest AND over the platform/language/filter
                                // gating — the user named this depot explicitly for a
                                // downgrade, so it is always included.
                                let override_mid = manifest_overrides
                                    .as_ref()
                                    .and_then(|m| m.get(&d_id).copied());

                                let manifest_id = if let Some(mid) = override_mid {
                                    Some(mid)
                                } else {
                                    let match_os = should_keep_depot(oslist, platform)
                                        && (steam_deck
                                            || !depots::deck_only(value)
                                            || installed.contains_key(&u64::from(d_id)))
                                        && depots::depot_matches_language(value, &language)
                                        && !superseded.contains(&d_id);

                                    let depot_id_u64 = d_id as u64;
                                    let is_allowed = filter_depots
                                        .as_ref()
                                        .is_none_or(|list| list.contains(&depot_id_u64));
                                    // Base install: honour `dlcs`.
                                    let dlc_kept = match depots::dlc_app(value, appid) {
                                        Some(dlc) if dlc_parent.is_none() => {
                                            let kept = dlcs.keeps(dlc);
                                            if kept {
                                                kept_dlcs.insert(dlc);
                                            } else {
                                                skipped_dlcs.insert(dlc);
                                            }
                                            kept
                                        }
                                        _ => true,
                                    };

                                    if match_os && is_allowed && dlc_kept {
                                        has_matching = true;
                                        extract_manifest_id_robust(value, "public")
                                    } else {
                                        None
                                    }
                                };

                                if let Some(manifest_id) = manifest_id {
                                    // Uncompressed size for this depot. Prefer the
                                    // per-manifest size (present even when the
                                    // depot-level "maxsize" is absent/zero). For an
                                    // overridden (older) manifest this is only the
                                    // current build's size — a progress-bar estimate.
                                    let depot_size = value
                                        .get_obj(&["manifests", "public"])
                                        .and_then(|m| m.get("size"))
                                        .and_then(|v| v.as_str())
                                        .and_then(|s| s.parse::<u64>().ok())
                                        .or_else(|| {
                                            value
                                                .get("maxsize")
                                                .and_then(|v| v.as_str())
                                                .and_then(|s| s.parse::<u64>().ok())
                                        })
                                        .unwrap_or(0);
                                    grand_total_bytes += depot_size;
                                    depot_sizes.insert(d_id, depot_size);
                                    if let Some(dlc) = depots::dlc_app(value, appid) {
                                        dlc_tags.insert(d_id, dlc);
                                    }
                                    selections.push(ManifestSelection {
                                        app_id: resolved.source_app(d_id),
                                        depot_id: d_id,
                                        manifest_id,
                                        // The download loop below consumes only
                                        // depot_id / manifest_id; the appinfo VDF is
                                        // never read from these selections, so avoid
                                        // cloning the (potentially multi-MB) VDF text
                                        // once per depot. (Mirrors launch.rs, which
                                        // also leaves this empty.)
                                        appinfo_vdf: String::new(),
                                        required: dlc_appid.is_some()
                                            || depots::required_depot(value, appid),
                                        pinned: override_mid.is_some(),
                                    });
                                }
                            }
                        }
                    }
                    // Nothing for this build: license-only, or the base game has it all.
                    if dlc_appid.is_some() && !has_matching && selections.is_empty() {
                        let lease = client_clone.lease_steam_files(&[&manifest_path]).await;
                        let enabled = lease.and_then(|lease| {
                            let enabled = lease.edit(&manifest_path, |raw| {
                                super::manifests::enable_dlc_text(raw, appid, &[])
                            });
                            lease.finish();
                            enabled
                        });
                        match enabled {
                            Ok(()) => emit_completed(&tx, "completed").await,
                            Err(error) => emit_failed_err(&tx, "appmanifest", &error).await,
                        }
                        return;
                    }
                    switch = PlatformSwitch::plan(&installed, &selections, &resolved, platform);
                    resolved_depots = Some(resolved);
                }
            } else {
                tracing::error!("VDF parse failed for app {appid}");
            }

            if selections.is_empty() {
                let msg = if has_windows && matches!(platform, DepotPlatform::Linux) {
                    "No native Linux depots found. This game may only support Windows (Proton)."
                } else {
                    "No matching depots found for the selected platform."
                };

                emit_failed(&tx, msg.to_string()).await;
                return;
            }

            // For a downgrade against a named branch, record that branch's build id in
            // the appmanifest instead of the appinfo-derived (public) one.
            if let Some(branch_name) = branch.as_deref()
                && let Some(bid) =
                    SteamClient::remote_buildid_static(&connection, appid, branch_name).await
            {
                build_id = Some(bid);
            }

            let mut target = if switch.is_some() {
                match client_clone.lease_steam_files(&[&manifest_path]).await {
                    Ok(lease) => Target::Held(lease),
                    Err(err) => {
                        emit_failed_err(&tx, "platform switch", &err).await;
                        return;
                    }
                }
            } else if let Some(resolved) = &resolved_depots
                && !recorded.is_empty()
            {
                match super::in_place::prepare_update(
                    &client_clone,
                    &manifest_path,
                    appid,
                    &install_dir,
                    &game_name,
                    &mut selections,
                    resolved,
                )
                .await
                {
                    Ok(super::in_place::UpdateTarget::Staged(stage)) => Target::Staged(stage),
                    Ok(super::in_place::UpdateTarget::InPlace(in_place)) => {
                        Target::InPlace(in_place)
                    }
                    Err(err) => {
                        emit_failed_err(&tx, "staging the download", &err).await;
                        if let Ok(mut state) = shared_state_clone.write() {
                            state.finish("Download failed");
                        }
                        return;
                    }
                }
            } else {
                Target::Resumed
            };

            let _ = tx
                .send(DownloadProgress {
                    // A platform switch starts by checking the installed build.
                    state: if switch.is_some() {
                        DownloadProgressState::Verifying
                    } else {
                        DownloadProgressState::Downloading
                    },
                    total_bytes: grand_total_bytes,
                    current_file: format!("starting download of {} depots", selections.len()),
                    ..Default::default()
                })
                .await;

            // Whole-app total for overall progress.
            if let Ok(mut state) = shared_state_clone.write() {
                state.begin(
                    appid,
                    game_name.clone(),
                    grand_total_bytes,
                    format!("Initializing download for {}...", game_name),
                );
            }

            if let Some(switch) = switch.as_mut() {
                let checking = spawn_progress_reporter(
                    tx.clone(),
                    shared_state_clone.clone(),
                    DownloadProgressState::Verifying,
                );
                let prepared = switch
                    .prepare(
                        &client_clone,
                        &install_dir,
                        &installed,
                        &selections,
                        &shared_state_clone,
                    )
                    .await;
                checking.abort();
                let _ = checking.await;
                match prepared {
                    Ok(fetch) => {
                        let total = shared_state_clone
                            .write()
                            .map(|mut state| {
                                state.downloaded_bytes = 0;
                                state.fetch_bytes = Some(fetch);
                                state.total_bytes
                            })
                            .unwrap_or(0);
                        // The reporter may have stopped short of the end.
                        let _ = tx
                            .send(DownloadProgress {
                                state: DownloadProgressState::Verifying,
                                bytes_downloaded: total,
                                total_bytes: total,
                                ..Default::default()
                            })
                            .await;
                    }
                    Err(err) => {
                        // Nothing was touched yet.
                        tracing::error!("platform switch of app {appid} not started: {err:#}");
                        if let Ok(mut state) = shared_state_clone.write() {
                            state.finish("Download failed");
                        }
                        let _ = tx
                            .send(DownloadProgress::failed_with("platform switch", &err))
                            .await;
                        return;
                    }
                }
            }

            // A platform switch records the old depots while it rebuilds, so a resume
            // knows them. Other targets record only once applied.
            if let Target::Held(lease) = &target {
                let spec = AppManifestSpec {
                    appid,
                    game_name: &game_name,
                    installdir: &installdir,
                    installed_depots: switch
                        .as_ref()
                        .map(PlatformSwitch::pending_depots)
                        .unwrap_or_default(),
                    buildid: build_id.as_deref(),
                    fully_installed: false,
                    pin_updates,
                    language: recorded_language.as_deref(),
                    platform_override,
                    owner: client_clone.steam_id(),
                };
                if let Err(e) = lease.rewrite(&manifest_path, |old| {
                    Ok(super::manifests::render_appmanifest(old, spec))
                }) {
                    tracing::warn!("failed writing initial appmanifest for app {appid}: {e:#}");
                } else {
                    tracing::info!(
                        "Registered install start with Steam for app {appid} (buildid {})",
                        build_id.as_deref().unwrap_or("0")
                    );
                }
            }

            // Periodically forward the live byte counters over the channel. The
            // download callbacks only mutate the shared state; this reporter is what
            // turns that into the progress the CLI renders.
            spawn_progress_reporter(
                tx.clone(),
                shared_state_clone.clone(),
                DownloadProgressState::Downloading,
            );

            // 2-3. Shared content-server + depot loop.
            let outcome = match fetch_content_hosts(&client_clone, &tx, appid).await {
                Some(hosts) => {
                    if let Target::InPlace(in_place) = &mut target
                        && let Err(err) = in_place.begin(&shared_state_clone)
                    {
                        if let Ok(mut state) = shared_state_clone.write() {
                            state.finish("Download failed");
                        }
                        emit_failed_err(&tx, "install", &err).await;
                        return;
                    }
                    let (downloaded, steam) = run_depot_loop_watched(
                        &DepotLoopCtx {
                            client: &client_clone,
                            connection: &connection,
                            tx: &tx,
                            shared_state: &shared_state_clone,
                        },
                        appid,
                        selections,
                        target.stage().map_or(&install_dir, |stage| &stage.dir),
                        &hosts,
                        &DepotLoopOpts {
                            verify_mode: false,
                            grand_total_bytes,
                            depot_sizes,
                            trusted_files: switch
                                .as_ref()
                                .map(|s| Arc::clone(&s.in_place))
                                .unwrap_or_default(),
                            only_files: target.stage().map(|stage| Arc::clone(&stage.changed)),
                            quiet_abort: Arc::default(),
                            manifests: target.stage().map(|stage| &stage.manifests),
                        },
                        || {
                            steam_records
                                .iter()
                                .any(|r| super::stage::steam_downloading(r))
                                .then_some(())
                        },
                    )
                    .await;
                    // Downloaded files stay for resume.
                    if steam.is_some() {
                        let err = super::stage::steam_downloading_error(
                            &game_name,
                            "Aurelia stopped its own download and keeps what it has",
                        );
                        if let Ok(mut state) = shared_state_clone.write() {
                            state.finish("Stopped for Steam");
                        }
                        // Even a finished download: never apply.
                        emit_failed_err(&tx, "install", &err).await;
                        return;
                    }
                    downloaded
                }
                None => None,
            };
            let Some(successful_depots) = outcome else {
                if let Ok(mut state) = shared_state_clone.write() {
                    state.finish("Download failed");
                }
                return;
            };

            if let Ok(mut state) = shared_state_clone.write() {
                state.is_downloading = false;
                state.status_text = "Download complete".to_string();
            }

            let owner = client_clone.steam_id();
            let record = |old: Option<&str>| -> Result<String> {
                if dlc_appid.is_some() {
                    // Register the DLC's depots into the base game's manifest (enable it).
                    let old = old.context("the file is missing")?;
                    return super::manifests::enable_dlc_text(old, appid, &successful_depots);
                }
                let spec = AppManifestSpec {
                    appid,
                    game_name: &game_name,
                    installdir: &installdir,
                    installed_depots: successful_depots.clone(),
                    buildid: build_id.as_deref(),
                    fully_installed: true,
                    pin_updates,
                    language: recorded_language.as_deref(),
                    platform_override,
                    owner,
                };
                let rendered = super::manifests::render_appmanifest(old, spec);
                let tagged =
                    super::manifests::tag_dlc_depots(&rendered, &successful_depots, &dlc_tags);
                // A chosen set: Steam honours it.
                Ok(if dlcs.is_all() {
                    tagged
                } else {
                    super::dlc::record_dlc_choice(&tagged, &skipped_dlcs, &kept_dlcs)
                })
            };

            // A staged or resumed download closes Steam only now, to apply it.
            let (lease, stage) = match target {
                Target::Held(lease) => (Ok(lease), None),
                Target::InPlace(in_place) => (in_place.finish(&install_dir), None),
                Target::Staged(stage) => {
                    // Choices can change without files.
                    let recorded = std::fs::read_to_string(&manifest_path).is_ok_and(|old| {
                        record(Some(&old))
                            .is_ok_and(|new| super::manifests::same_choices(&old, &new))
                    });
                    if recorded && stage.current(build_id.as_deref()) {
                        let _ = tokio::task::spawn_blocking(move || stage.discard()).await;
                        emit_completed(&tx, "completed: already installed").await;
                        return;
                    }
                    let applied = stage.apply(&client_clone, &game_name, &successful_depots);
                    (applied.await, Some(stage))
                }
                Target::Resumed => {
                    let download = format!("{game_name} is downloaded");
                    let lease =
                        super::stage::lease_to_apply(&client_clone, &manifest_path, &download);
                    (lease.await, None)
                }
            };
            let lease = match lease {
                Ok(lease) => lease,
                Err(err) => {
                    emit_failed_err(&tx, "install", &err).await;
                    return;
                }
            };

            let manifest_result = lease.rewrite(&manifest_path, record);
            let manifest_result = manifest_result.and_then(|()| match &switch {
                Some(switch) => {
                    switch.finish(&lease, &install_dir, &manifest_path, &successful_depots)
                }
                None => Ok(()),
            });
            if let Err(err) = manifest_result {
                tracing::warn!("failed updating appmanifest for {appid}: {err:#}");
            } else if dlc_appid.is_some() {
                tracing::info!("Enabled DLC {appid} in {}", manifest_path.display());
            } else {
                tracing::info!(
                    "Wrote appmanifest for app {appid}: fully installed, buildid {}",
                    build_id.as_deref().unwrap_or("0")
                );
            }
            match stage {
                Some(stage) => stage.finish(lease).await,
                None => lease.finish(),
            }
            emit_completed(&tx, "completed").await;
        });

        Ok(rx)
    }

    /// Download a single depot's content (one manifest) into `dest`, reusing the
    /// content-server / manifest-request-code / depot-key / CDN flow. Tries each CDN
    /// host until one succeeds. Updates `shared_state` byte counters as it goes.
    /// Returns the depot's downloaded (uncompressed) size on success.
    ///
    /// This public entry-point fetches content servers internally (one network round-trip).
    /// It delegates to [`download_depot_to_with_hosts`] which accepts pre-fetched hosts
    /// — use that internal variant when you want a single host-fetch across many depots
    /// (as `install_game` does).
    pub(crate) async fn download_depot_to(
        &self,
        app_id: u32,
        depot_id: u32,
        manifest_id: u64,
        dest: &std::path::Path,
        shared_state: Arc<std::sync::RwLock<crate::core::models::DownloadState>>,
    ) -> anyhow::Result<u64> {
        let connection = self.require_connection_owned()?;

        let hosts = self.get_content_servers().await?;
        let key = self
            .get_depot_key(app_id, depot_id)
            .await
            .with_context(|| format!("failed to get depot key for depot {depot_id}"))?;

        // grand_total_bytes = 0: this standalone call has no whole-app total, so
        // on_manifest will accumulate per-depot totals into state.total_bytes.
        self.download_depot_to_with_hosts(
            DepotJob {
                app_id,
                depot_id,
                manifest_id,
                key,
                grand_total_bytes: 0,
                verify_mode: false,
                trusted_files: Arc::default(),
                only_files: None,
                manifest: None,
            },
            dest,
            shared_state,
            &hosts,
            &connection,
        )
        .await
    }

    /// Internal variant of [`download_depot_to`] that accepts pre-fetched CDN hosts,
    /// the whole-app grand total (for accurate overall progress), and a pre-fetched
    /// depot decryption key. Used by `install_game` so that (a) content servers are
    /// fetched only once for all depots and (b) a missing key can be handled as a
    /// silent skip at the call site rather than an error.
    ///
    /// `grand_total_bytes`: the sum of all selected depots' sizes (0 when unknown),
    /// used to decide whether to add this depot's size to `state.total_bytes`.
    pub(crate) async fn download_depot_to_with_hosts(
        &self,
        job: DepotJob<'_>,
        dest: &std::path::Path,
        shared_state: Arc<std::sync::RwLock<crate::core::models::DownloadState>>,
        hosts: &[ContentHost],
        connection: &Connection,
    ) -> anyhow::Result<u64> {
        let DepotJob {
            app_id,
            depot_id,
            manifest_id,
            key,
            grand_total_bytes,
            verify_mode,
            trusted_files,
            only_files,
            manifest,
        } = job;
        // A valid depot key is exactly 32 bytes; a short/all-zero key would
        // decrypt chunks to garbage (the chunk path then fails the zip parse
        // with "Could not find EOCD").
        tracing::debug!(
            "Depot {} key: {} bytes, all_zero={}",
            depot_id,
            key.len(),
            key.iter().all(|&b| b == 0)
        );
        let key: [u8; 32] = key
            .as_slice()
            .try_into()
            .map_err(|_| anyhow!("depot {depot_id} key has {} bytes, expected 32", key.len()))?;

        let manifest_code = if manifest.is_some() {
            None
        } else {
            self.get_manifest_request_code(app_id, depot_id, manifest_id)
                .await
                .inspect_err(|e| {
                    tracing::warn!("Failed to get manifest request code for depot {depot_id}: {e}");
                })
                .ok()
        };

        let depot_size = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut depot_success = false;
        let mut last_error: Option<steam_cdn::Error> = None;

        // Counters before this depot, per attempt.
        let (base_downloaded, base_reused, base_total) = shared_state
            .read()
            .map(|s| (s.downloaded_bytes, s.reused_bytes, s.total_bytes))
            .unwrap_or_default();

        let _limit = LimitWatcher::start().await;

        for pool in hosts.chunks(HOST_POOL_SIZE) {
            let servers = self
                .cdn_servers(app_id, depot_id, pool, connection.cell_id())
                .await?;
            let host = pool
                .iter()
                .map(|h| h.host.as_str())
                .collect::<Vec<_>>()
                .join(", ");

            // A retry re-verifies from disk.
            if let Ok(mut state) = shared_state.write() {
                state.downloaded_bytes = base_downloaded;
                state.reused_bytes = base_reused;
                state.total_bytes = base_total;
                state.depot_downloaded_bytes = 0;
            }

            let mut cdn_client =
                steam_cdn::CDNClient::with_servers(Arc::new(connection.clone()), servers)
                    .with_rate_limiter(DOWNLOAD_LIMITER.clone())
                    .with_trusted_files(trusted_files.clone());
            if let Some(only) = &only_files {
                cdn_client = cdn_client.with_only_files(Arc::clone(only));
            }

            let state_for_closure = shared_state.clone();
            let on_progress: steam_cdn::ProgressFn = Arc::new(move |bytes: u64, reused: bool| {
                if let Ok(mut state) = state_for_closure.write() {
                    // Overall (whole app) and current-depot counters.
                    state.downloaded_bytes += bytes;
                    state.depot_downloaded_bytes += bytes;
                    if reused {
                        state.reused_bytes += bytes;
                    }
                }
            });

            let state_for_manifest = shared_state.clone();
            let size_clone = depot_size.clone();
            let grand_total_fallback = grand_total_bytes;
            let on_manifest = Arc::new(move |total_bytes: u64| {
                size_clone.store(total_bytes, std::sync::atomic::Ordering::SeqCst);
                if let Ok(mut state) = state_for_manifest.write() {
                    // The manifest gives this depot's exact uncompressed size.
                    state.depot_total_bytes = total_bytes;
                    // If PICS carried no maxsize for the whole app, fall back to
                    // accumulating per-depot totals so overall progress still has a
                    // denominator.
                    if grand_total_fallback == 0 {
                        state.total_bytes += total_bytes;
                    }
                }
            });

            let abort_signal = shared_state.read().ok().map(|s| s.abort_signal.clone());

            let downloaded = match manifest {
                Some(manifest) => {
                    on_manifest(manifest.original_size());
                    cdn_client
                        .download_from_manifest(
                            manifest,
                            key,
                            dest,
                            verify_mode,
                            abort_signal,
                            Some(on_progress),
                        )
                        .await
                }
                None => {
                    cdn_client
                        .download_depot(
                            app_id,
                            depot_id,
                            manifest_id,
                            &key,
                            dest,
                            manifest_code,
                            verify_mode,
                            abort_signal,
                            Some(on_progress),
                            Some(on_manifest),
                        )
                        .await
                }
            };
            match downloaded {
                Ok(_) => {
                    if download_aborted(&shared_state) {
                        return Err(aborted_error());
                    }

                    tracing::info!("Depot {} download complete from {}!", depot_id, host);
                    depot_success = true;
                    break;
                }
                Err(e) => {
                    tracing::error!("CDN Error from {}: {}", host, e);
                    if download_aborted(&shared_state) {
                        return Err(aborted_error());
                    }
                    // Another host won't fix this.
                    if cdn_error_kind(&e) == Some(ErrorKind::DiskFull) {
                        return Err(anyhow!(TypedError::new(
                            ErrorKind::DiskFull,
                            format!("writing depot {depot_id} to {}: {e}", dest.display()),
                        )));
                    }
                    last_error = Some(e);
                }
            }
        }

        if depot_success {
            Ok(depot_size.load(std::sync::atomic::Ordering::SeqCst))
        } else {
            let detail = last_error
                .as_ref()
                .map(|e| format!(" (last: {e})"))
                .unwrap_or_default();
            let message =
                format!("Failed to download depot {depot_id} from all available servers{detail}");
            match last_error.as_ref().and_then(cdn_error_kind) {
                Some(kind) => Err(anyhow!(TypedError::new(kind, message))),
                None => Err(anyhow!(message)),
            }
        }
    }
}
