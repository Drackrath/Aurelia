//! `SteamClient` methods: owned/family games, profile, app metadata, store info, product info.
//!
//! Shares the parent's imports via `use super::*`.
use super::*;
use crate::core::acf;
use crate::core::error::{ErrorKind, TypedError};

/// Owned games, free licences included.
/// Apps per artwork request.
const STORE_ART_BATCH: usize = 250;
const STORE_ART_PARALLEL: usize = 4;

pub(crate) fn owned_games_request(steamid: u64, appinfo: bool) -> CPlayer_GetOwnedGames_Request {
    CPlayer_GetOwnedGames_Request {
        steamid: Some(steamid),
        include_appinfo: Some(appinfo),
        include_played_free_games: Some(true),
        // Claimed but never played free games.
        include_free_sub: Some(true),
        // Steam defaults this to true.
        skip_unvetted_apps: Some(false),
        ..Default::default()
    }
}

/// Steam omits `game_count` when hidden.
pub(crate) fn check_library_visible(
    response: &CPlayer_GetOwnedGames_Response,
    steam_id: u64,
    own_id: u64,
) -> std::result::Result<(), TypedError> {
    if steam_id == own_id || response.game_count.is_some() || !response.games.is_empty() {
        return Ok(());
    }
    Err(TypedError::new(
        ErrorKind::PrivacyRestricted,
        format!("Steam does not expose the games of {steam_id} to you"),
    ))
}

impl SteamClient {
    pub async fn fetch_owned_games(&mut self) -> Result<Vec<OwnedGame>> {
        let steam_id = u64::from(self.require_connection()?.steam_id());
        let owned = self.user_owned_games(steam_id).await?;
        save_library_cache(&owned, self.steam_id()).await.ok();
        Ok(owned)
    }

    /// Any account's games, as their privacy settings allow.
    pub async fn user_owned_games(&self, steam_id: u64) -> Result<Vec<OwnedGame>> {
        let connection = self.require_connection()?;

        tracing::debug!("Calling Player.GetOwnedGames ...");
        let (response, bare) = tokio::join!(
            connection.service_method::<CPlayer_GetOwnedGames_Request>(owned_games_request(
                steam_id, true
            )),
            connection.service_method::<CPlayer_GetOwnedGames_Request>(owned_games_request(
                steam_id, false
            )),
        );
        let response = response.context("failed calling Player.GetOwnedGames")?;
        tracing::debug!(
            "Player.GetOwnedGames returned {} games",
            response.games.len()
        );
        check_library_visible(&response, steam_id, u64::from(connection.steam_id()))?;

        let mut owned: Vec<OwnedGame> = response
            .games
            .iter()
            .map(|game| OwnedGame {
                app_id: game.appid() as u32,
                name: if game.name().is_empty() {
                    format!("App {}", game.appid())
                } else {
                    game.name().to_string()
                },
                playtime_forever_minutes: game.playtime_forever() as u32,
                last_played: Some(game.rtime_last_played()).filter(|&t| t != 0),
                local_manifest_ids: HashMap::new(),
                update_available: false,
            })
            .collect();

        // Appinfo pass drops some apps.
        match bare {
            Ok(bare) => {
                let mut known: HashSet<u32> = owned.iter().map(|g| g.app_id).collect();
                for game in bare.games {
                    let app_id = game.appid() as u32;
                    if known.insert(app_id) {
                        owned.push(OwnedGame {
                            app_id,
                            name: format!("App {app_id}"),
                            playtime_forever_minutes: game.playtime_forever() as u32,
                            last_played: Some(game.rtime_last_played()).filter(|&t| t != 0),
                            local_manifest_ids: HashMap::new(),
                            update_available: false,
                        });
                    }
                }
            }
            Err(e) => tracing::warn!("appinfo-less GetOwnedGames failed: {e:#}"),
        }

        Ok(owned)
    }

    /// Every app the licence list grants.
    pub async fn fetch_licensed_apps(&self) -> Result<Vec<super::licence_list::LicensedApp>> {
        let connection = self.require_connection()?;
        super::licence_list::licensed_apps(connection).await
    }

    /// PICS app buffer per app, batched, with access tokens.
    pub async fn fetch_app_info_buffers(&self, app_ids: &[u32]) -> Result<HashMap<u32, Vec<u8>>> {
        let connection = self.require_connection()?;
        super::licence_list::app_buffers(connection, app_ids).await
    }

    /// Family group of this account, if any.
    pub(crate) async fn family_group_id(&self) -> Result<Option<u64>> {
        let connection = self.require_connection()?;
        let mut request = CFamilyGroups_GetFamilyGroupForUser_Request::new();
        request.set_steamid(u64::from(connection.steam_id()));
        request.set_include_family_group_response(true);

        tracing::debug!("Calling FamilyGroups.GetFamilyGroupForUser ...");
        let response: CFamilyGroups_GetFamilyGroupForUser_Response = connection
            .service_method(request)
            .await
            .context("failed calling FamilyGroups.GetFamilyGroupForUser")?;
        Ok(Some(response.family_groupid()).filter(|id| *id != 0))
    }

    /// Fetch games available to this account through Steam Family Sharing that the
    /// account does **not** itself own. Returns an empty list if the account is not
    /// part of a family group. These may or may not be installed locally.
    pub async fn fetch_family_shared_apps(&self) -> Result<Vec<SharedApp>> {
        let connection = self.require_connection()?;
        let my_steamid = u64::from(connection.steam_id());

        // 1. Resolve the family group this account belongs to.
        let Some(family_groupid) = self.family_group_id().await? else {
            // Account is not in a family group; nothing is shared with it.
            return Ok(Vec::new());
        };

        // 2. List apps shared with us by other family members (exclude our own).
        let mut apps_req = CFamilyGroups_GetSharedLibraryApps_Request::new();
        apps_req.set_family_groupid(family_groupid);
        apps_req.set_steamid(my_steamid);
        apps_req.set_include_own(false);
        apps_req.set_include_excluded(false);
        apps_req.set_include_non_games(false);
        apps_req.set_max_apps(10_000);
        apps_req.set_language("english".to_string());

        let apps_resp: CFamilyGroups_GetSharedLibraryApps_Response = connection
            .service_method(apps_req)
            .await
            .context("failed calling FamilyGroups.GetSharedLibraryApps")?;

        let shared = apps_resp
            .apps
            .iter()
            .map(|app| {
                let app_id = app.appid();
                SharedApp {
                    app_id,
                    name: if app.name().is_empty() {
                        format!("App {app_id}")
                    } else {
                        app.name().to_string()
                    },
                    owner_steamid: app.owner_steamids.first().copied(),
                    last_played: Some(app.rt_last_played()).filter(|&t| t != 0),
                }
            })
            .collect();
        Ok(shared)
    }

    // (see `installed_depots_need_update` below for the update-detection logic)

    pub async fn check_for_updates(&self, games: &mut [LibraryGame]) -> Result<()> {
        for game in games.iter_mut() {
            game.update_available = false;
            game.steam_config_mismatch = false;
            game.local_manifest_ids.clear();

            if !game.is_installed {
                continue;
            }

            let (local, branch, update_pending) = self.local_manifest_info(game)?;
            game.local_manifest_ids = local.clone();
            game.active_branch = branch;

            // Offline: trust Steam's flag.
            if self.is_offline() || self.connection.is_none() {
                game.update_available = update_pending;
                continue;
            }

            let remote = self
                .remote_manifest_ids(game.app_id, &game.active_branch)
                .await
                .unwrap_or_default();
            if remote.is_empty() {
                game.update_available = update_pending;
                continue;
            }

            let (update, mismatch) = update_state(&local, &remote, update_pending);
            game.update_available = update;
            game.steam_config_mismatch = mismatch;
        }

        Ok(())
    }

    /// Returns the installed depot manifest ids, the active branch, and whether the
    /// appmanifest marks an update as pending (Steam's `StateUpdateRequired` flag).
    pub(crate) fn local_manifest_info(
        &self,
        game: &LibraryGame,
    ) -> Result<(HashMap<u64, u64>, String, bool)> {
        let install_path = match &game.install_path {
            Some(path) => PathBuf::from(path),
            None => return Ok((HashMap::new(), "public".to_string(), false)),
        };

        let steamapps = match install_path.parent().and_then(|p| p.parent()) {
            Some(path) => path.to_path_buf(),
            None => return Ok((HashMap::new(), "public".to_string(), false)),
        };

        let manifest_path = steamapps.join(format!("appmanifest_{}.acf", game.app_id));
        if !manifest_path.exists() {
            return Ok((HashMap::new(), "public".to_string(), false));
        }

        let raw = std::fs::read_to_string(&manifest_path)
            .with_context(|| format!("failed reading {}", manifest_path.display()))?;
        let manifests = acf::installed_depots(&raw);
        let parsed = acf::parse_app_manifest(&raw);
        let update_pending = parsed.update_pending();
        Ok((manifests, parsed.active_branch, update_pending))
    }

    pub(crate) async fn remote_manifest_ids(
        &self,
        appid: u32,
        branch: &str,
    ) -> Result<HashMap<u64, u64>> {
        let connection = self.require_connection()?;
        SteamClient::remote_manifest_ids_static(connection, appid, branch).await
    }

    pub async fn get_extended_app_info(&self, appid: u32) -> Result<ExtendedAppInfo> {
        let buffer = self
            .pics_buffer(
                appid,
                "failed requesting appinfo product info for extended metadata",
            )
            .await?;

        // PICS product-info buffers are usually *binary* VDF (text only for some
        // apps), so parse via `find_vdf_in_pics` rather than the text-only
        // `parse_appinfo` — otherwise binary appinfo silently yields no DLC/depots.
        // Extract everything in a block so the borrowed VDF tree is dropped before
        // the later `.await`.
        let (name, dlcs, depots, launch_options, store_meta) = {
            let vdf = find_vdf_in_pics(&buffer).context("failed to parse product info VDF")?;
            let section = pics_app_section(vdf.value());

            let name = section.get_str(&["common", "name"]).map(str::to_string);

            // The canonical DLC list is `extended/listofdlc` — a comma-separated
            // string of app ids.
            let dlcs = dlc_ids_from_section(section);

            let depots = depots_from_section(section);
            let launch_options = launch_options_from_section(section);
            let store_meta = store_meta_from_section(section);

            (name, dlcs, depots, launch_options, store_meta)
        };

        let manifest_path = self.appmanifest_path(appid).await?;
        let active_branch = if manifest_path.exists() {
            let raw = std::fs::read_to_string(&manifest_path).unwrap_or_default();
            acf::parse_app_manifest(&raw).active_branch
        } else {
            "public".to_string()
        };

        Ok(ExtendedAppInfo {
            name,
            dlcs,
            depots,
            launch_options,
            active_branch,
            metacritic_score: store_meta.metacritic_score,
            metacritic_url: store_meta.metacritic_url,
            homepage: store_meta.homepage,
            genre_ids: store_meta.genre_ids,
            category_ids: store_meta.category_ids,
        })
    }

    /// Raw `common`/`extended` appinfo sections (maintainer tool).
    pub async fn appinfo_debug(&self, appid: u32) -> Result<String> {
        let buffer = self
            .pics_buffer(appid, "failed requesting appinfo for the raw dump")
            .await?;
        let vdf = find_vdf_in_pics(&buffer).context("failed to parse product info VDF")?;
        let section = pics_app_section(vdf.value());
        let mut out = String::new();
        for key in ["common", "extended"] {
            out.push_str(&format!("[{key}]\n{:#?}\n", section.get(key)));
        }
        Ok(out)
    }

    /// Store category ids from PICS.
    pub async fn fetch_category_ids(&self, appid: u32) -> Result<Option<Vec<u32>>> {
        let buffer = self
            .pics_buffer(appid, "failed requesting appinfo for store categories")
            .await?;
        Ok(category_ids_from_pics(&buffer))
    }

    /// The app's Cloud quota, if set.
    pub async fn fetch_cloud_quota(&self, appid: u32) -> Result<Option<CloudQuota>> {
        let buffer = self
            .pics_buffer(appid, "failed requesting appinfo for the Cloud quota")
            .await?;
        let vdf = find_vdf_in_pics(&buffer).context("failed to parse product info VDF")?;
        Ok(cloud_quota_from_section(pics_app_section(vdf.value())))
    }

    /// Fetch the app's PICS UFS config.
    pub async fn fetch_ufs_config(&self, appid: u32) -> Result<UfsConfig> {
        let buffer = self
            .pics_buffer(
                appid,
                "failed requesting appinfo product info for UFS save specs",
            )
            .await?;

        let vdf = find_vdf_in_pics(&buffer).context("failed to parse product info VDF")?;
        Ok(ufs_config_from_section(pics_app_section(vdf.value())))
    }

    /// Fetch a single app's PICS appinfo and infer whether it appears to require
    /// an online connection to play. Steam exposes no explicit flag for this, so
    /// the answer is derived from the app's store categories — see
    /// [`category_online_required`]. Requires an active Steam connection.
    pub async fn fetch_online_required(&self, appid: u32) -> Result<bool> {
        let buffer = self
            .pics_buffer(
                appid,
                "failed requesting appinfo product info for online-required check",
            )
            .await?;

        // PICS product-info buffers are usually *binary* VDF (text only for some
        // apps), so go through `find_vdf_in_pics` rather than the text-only
        // `parse_appinfo`. `pics_app_section` descends past the `appinfo`/numeric
        // wrapper so the category map can be read directly at `common/category`.
        let vdf = find_vdf_in_pics(&buffer).context("failed to parse product info VDF")?;
        let section = pics_app_section(vdf.value());

        let mut categories = HashMap::new();
        if let Some(cat_obj) = section.get_obj(&["common", "category"]) {
            for (key, value) in cat_obj.iter() {
                if let Some(v) = value.as_str() {
                    categories.insert(key.to_string(), v.to_string());
                }
            }
        }

        Ok(category_online_required(&categories))
    }

    /// Store artwork and type, batched.
    ///
    /// Unknown ids are absent.
    pub async fn fetch_store_art(
        &self,
        app_ids: &[u32],
        country: &str,
    ) -> Result<HashMap<u32, StoreArt>> {
        let connection = self.require_connection()?;
        let mut art = HashMap::new();
        for wave in app_ids.chunks(STORE_ART_BATCH * STORE_ART_PARALLEL) {
            let mut set = tokio::task::JoinSet::new();
            for chunk in wave.chunks(STORE_ART_BATCH) {
                let mut data = StoreBrowseItemDataRequest::new();
                data.set_include_assets(true);
                let mut context = StoreBrowseContext::new();
                context.set_language("english".to_string());
                context.set_country_code(country.to_string());
                let mut request = CStoreBrowse_GetItems_Request::new();
                request.context = MessageField::some(context);
                request.data_request = MessageField::some(data);
                for &id in chunk {
                    let mut item_id = StoreItemID::new();
                    item_id.set_appid(id);
                    request.ids.push(item_id);
                }
                let connection = connection.clone();
                set.spawn(async move {
                    connection
                        .service_method::<CStoreBrowse_GetItems_Request>(request)
                        .await
                });
            }
            while let Some(joined) = set.join_next().await {
                let response: CStoreBrowse_GetItems_Response = joined
                    .context("store art task failed")?
                    .context("failed calling StoreBrowse.GetItems for artwork")?;
                // Removed apps echo only `id`.
                for item in &response.store_items {
                    let id = if item.appid() != 0 {
                        item.appid()
                    } else {
                        item.id()
                    };
                    if id != 0 {
                        art.insert(id, store_art(item));
                    }
                }
            }
        }
        Ok(art)
    }

    /// Fetch human-facing store metadata for one or more apps via the
    /// `StoreBrowse.GetItems` service method (over the CM connection — no HTTPS
    /// storefront API). Returns one [`StoreAppInfo`] per app the store knows
    /// about; unknown/region-locked ids are simply omitted. Requires a connection.
    /// `language` is a Steam API language name (e.g. "english", "german").
    /// `country` selects the price region.
    pub async fn fetch_store_apps(
        &self,
        app_ids: &[u32],
        language: &str,
        country: &str,
    ) -> Result<Vec<StoreAppInfo>> {
        if app_ids.is_empty() {
            return Ok(Vec::new());
        }
        let connection = self.require_connection()?;

        let mut data = StoreBrowseItemDataRequest::new();
        data.set_include_basic_info(true);
        data.set_include_release(true);
        data.set_include_platforms(true);
        data.set_include_reviews(true);
        data.set_include_all_purchase_options(true);
        data.set_include_full_description(true);
        data.set_include_assets(true);
        data.set_include_tag_count(20);
        data.set_include_ratings(true);
        data.set_include_links(true);
        data.set_include_screenshots(true);
        data.set_include_trailers(true);

        let mut context = StoreBrowseContext::new();
        context.set_language(language.to_string());
        context.set_country_code(country.to_string());

        let mut request = CStoreBrowse_GetItems_Request::new();
        request.context = MessageField::some(context);
        request.data_request = MessageField::some(data);
        for &id in app_ids {
            let mut item_id = StoreItemID::new();
            item_id.set_appid(id);
            request.ids.push(item_id);
        }

        let response: CStoreBrowse_GetItems_Response = connection
            .service_method(request)
            .await
            .context("failed calling StoreBrowse.GetItems")?;

        let mut apps: Vec<StoreAppInfo> = response
            .store_items
            .iter()
            .filter(|item| item.appid() != 0)
            .map(|item| store_item_to_app_info(item, country))
            .collect();

        // Resolve tag names once for the whole batch.
        let mut ids: Vec<u32> = apps
            .iter()
            .flat_map(|a| a.tags.iter().map(|t| t.id))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if !ids.is_empty() {
            let names = self.resolve_tag_names(&ids, language).await;
            for tag in apps.iter_mut().flat_map(|a| a.tags.iter_mut()) {
                tag.name = names.get(&tag.id).cloned();
            }
        }
        Ok(apps)
    }

    /// Launch entries for `app`, and the platform its installed depots pin down.
    pub async fn get_product_info(
        &mut self,
        app: &LibraryGame,
    ) -> Result<(Vec<LaunchInfo>, Option<DepotPlatform>)> {
        let (options, installed, _) = self.get_product_info_and_categories(app).await?;
        Ok((options, installed))
    }

    /// Launch entries plus store category ids.
    pub async fn get_product_info_and_categories(
        &mut self,
        app: &LibraryGame,
    ) -> Result<(Vec<LaunchInfo>, Option<DepotPlatform>, Option<Vec<u32>>)> {
        let appid = app.app_id;
        let buffer = match self
            .pics_buffer(
                appid,
                "failed requesting appinfo product info for launch metadata",
            )
            .await
        {
            Ok(buffer) => buffer,
            // A long download/update can leave Steam having dropped the CM connection;
            // the launch-metadata request then fails with "closed connection". Rebuild
            // the session from the stored refresh token and retry the request once.
            Err(err) if Self::is_closed_connection_text(&format!("{err:#}")) => {
                tracing::warn!(
                    appid,
                    "launch-metadata request hit a closed Steam connection ({err:#}); \
                     reconnecting and retrying once"
                );
                self.restore_session().await.context(
                    "the Steam connection dropped (e.g. after a long download) and could not be \
                     re-established for the launch-metadata request",
                )?;
                self.pics_buffer(
                    appid,
                    "failed requesting appinfo product info for launch metadata (after reconnect)",
                )
                .await?
            }
            Err(err) => return Err(err),
        };
        let (options, installed) =
            self.product_info_from_buffer(app, &buffer, DepotPlatform::host())?;
        Ok((options, installed, category_ids_from_pics(&buffer)))
    }

    pub(super) fn product_info_from_buffer(
        &self,
        app: &LibraryGame,
        buffer: &[u8],
        host: DepotPlatform,
    ) -> Result<(Vec<LaunchInfo>, Option<DepotPlatform>)> {
        let appid = app.app_id;
        let raw_vdf = String::from_utf8_lossy(buffer);
        if raw_vdf.trim().is_empty() {
            bail!("empty appinfo payload returned for app {appid}")
        }

        let options = parse_launch_info_from_vdf(appid, &raw_vdf, host)
            .context("failed to parse launch metadata from PICS appinfo")?;
        Ok((options, self.installed_depot_platform(app, buffer)))
    }

    fn installed_depot_platform(&self, app: &LibraryGame, buffer: &[u8]) -> Option<DepotPlatform> {
        let (installed, ..) = self.local_manifest_info(app).ok()?;
        pics::installed_platform_in(buffer, app.app_id, &installed)
    }
}

/// Category ids; `None` when unparseable.
pub(crate) fn category_ids_from_pics(buffer: &[u8]) -> Option<Vec<u32>> {
    let vdf = find_vdf_in_pics(buffer).ok()?;
    let section = pics_app_section(vdf.value());
    section.get_obj(&["common"])?;
    Some(store_meta_from_section(section).category_ids)
}

/// Storefront-ish fields PICS carries.
#[derive(Default)]
struct PicsStoreMeta {
    metacritic_score: Option<i64>,
    metacritic_url: Option<String>,
    homepage: Option<String>,
    genre_ids: Vec<u32>,
    category_ids: Vec<u32>,
}

fn store_meta_from_section(section: &steam_vdf_parser::Value) -> PicsStoreMeta {
    let mut meta = PicsStoreMeta {
        metacritic_score: section
            .get_str(&["common", "metacritic_score"])
            .and_then(|s| s.trim().parse::<i64>().ok())
            .filter(|&s| s > 0),
        metacritic_url: section
            .get_str(&["common", "metacritic_fullurl"])
            .map(str::to_string)
            .filter(|s| !s.is_empty()),
        homepage: section
            .get_str(&["extended", "homepage"])
            .map(str::to_string)
            .filter(|s| !s.is_empty()),
        ..Default::default()
    };
    // `genres` values are ids.
    if let Some(genres) = section.get_obj(&["common", "genres"]) {
        for (_, v) in genres.iter() {
            if let Some(id) = v.as_str().and_then(|s| s.parse::<u32>().ok()) {
                meta.genre_ids.push(id);
            }
        }
    }
    // `category_N` keys carry the id.
    if let Some(categories) = section.get_obj(&["common", "category"]) {
        for (k, _) in categories.iter() {
            if let Some(id) = k
                .strip_prefix("category_")
                .and_then(|s| s.parse::<u32>().ok())
            {
                meta.category_ids.push(id);
            }
        }
    }
    meta.category_ids.sort_unstable();
    meta
}

/// Depot `(id, name)` pairs from an app's PICS section. The `depots` object holds
/// numeric depot-id keys alongside non-numeric siblings (`branches`,
/// `baselanguages`, …); only the numeric ones are kept.
fn depots_from_section(section: &steam_vdf_parser::Value) -> Vec<(u32, String)> {
    let mut depots = Vec::new();
    if let Some(depots_obj) = section.get_obj(&["depots"]) {
        for (id_str, node) in depots_obj.iter() {
            let Ok(id) = id_str.parse::<u32>() else {
                continue;
            };
            let name = node
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown Depot")
                .to_string();
            depots.push((id, name));
        }
    }
    depots
}

/// Raw launch options (`executable`, `arguments`) from an app's PICS
/// `config/launch` section, in declaration order.
fn launch_options_from_section(section: &steam_vdf_parser::Value) -> Vec<RawLaunchOption> {
    let mut launch_options = Vec::new();
    if let Some(launch_obj) = section.get_obj(&["config", "launch"]) {
        for entry in launch_obj.values() {
            launch_options.push(RawLaunchOption {
                executable: entry
                    .get("executable")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                arguments: entry
                    .get("arguments")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
            });
        }
    }
    launch_options
}

/// Decide whether an installed game has a pending update, given its installed
/// (`local`) depot→manifest map (from the appmanifest) and the full remote
/// (`remote`) depot→manifest map from PICS.
/// `(update_available, steam_config_mismatch)` for a game.
///
/// Steam also flags other wanted depots.
/// Current depots mean nothing to download.
fn update_state(
    local: &HashMap<u64, u64>,
    remote: &HashMap<u64, u64>,
    update_pending: bool,
) -> (bool, bool) {
    let newer = installed_depots_need_update(local, remote);
    let mismatch = update_pending && !newer && !local.is_empty();
    (newer || (update_pending && local.is_empty()), mismatch)
}

fn installed_depots_need_update(local: &HashMap<u64, u64>, remote: &HashMap<u64, u64>) -> bool {
    local.iter().any(|(depot, local_manifest)| {
        remote
            .get(depot)
            .is_some_and(|remote_manifest| remote_manifest != local_manifest)
    })
}

#[cfg(test)]
mod tests;
