//! `SteamClient` methods: content servers, manifest requests, CDN, launch options, achievements.
//!
//! Shares the parent's imports via `use super::*`.
use super::*;

/// One content server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContentHost {
    pub host: String,
    pub https: bool,
    /// Steam issues tokens to `CDN` hosts only.
    pub needs_token: bool,
}

/// Host entry for a content server.
pub(crate) fn content_host(server_type: &str, host: &str, https_support: &str) -> ContentHost {
    ContentHost {
        host: host.to_string(),
        https: supports_https(https_support),
        needs_token: server_type == "CDN",
    }
}

/// Whether `https_support` allows TLS.
pub(crate) fn supports_https(https_support: &str) -> bool {
    matches!(https_support, "mandatory" | "optional")
}

/// Keep HTTPS hosts when any exist.
pub(crate) fn prefer_https(hosts: Vec<ContentHost>) -> Vec<ContentHost> {
    if hosts.iter().any(|h| h.https) {
        return hosts.into_iter().filter(|h| h.https).collect();
    }
    if !hosts.is_empty() {
        tracing::warn!("No HTTPS content servers offered; downloading over plain HTTP");
    }
    hosts
}

/// CDN pool from hosts; never empty.
pub(crate) fn cdn_pool(
    hosts: &[ContentHost],
    cell_id: u32,
    tokens: Vec<Option<String>>,
) -> Result<Vec<steam_cdn::web_api::content_service::CDNServer>> {
    if hosts.is_empty() {
        bail!("Steam offered no usable content servers");
    }
    let tokens = tokens.into_iter().chain(std::iter::repeat(None));
    Ok(hosts
        .iter()
        .zip(tokens)
        .map(|(host, token)| super::install::cdn_server_for(host, cell_id, token))
        .collect())
}

/// One pool attempt's failure.
#[derive(Debug)]
pub(crate) enum PoolError {
    /// Try the next pool.
    Next(anyhow::Error),
    /// Give up now.
    Stop(anyhow::Error),
}

/// Hosts split into fallback pools.
pub(crate) fn host_pools(hosts: &[ContentHost]) -> std::slice::Chunks<'_, ContentHost> {
    hosts.chunks(super::install::HOST_POOL_SIZE)
}

/// Failures across pool attempts.
#[derive(Debug, Default)]
pub(crate) struct PoolRun {
    last: Option<anyhow::Error>,
}

impl PoolRun {
    /// `Some` ends the pool loop.
    pub(crate) fn step<T>(
        &mut self,
        outcome: std::result::Result<T, PoolError>,
    ) -> Option<Result<T>> {
        match outcome {
            Ok(value) => Some(Ok(value)),
            Err(PoolError::Stop(e)) => Some(Err(e)),
            Err(PoolError::Next(e)) => {
                tracing::warn!("Content server pool failed, trying next: {e:#}");
                self.last = Some(e);
                None
            }
        }
    }

    /// Error once every pool failed.
    pub(crate) fn exhausted(self) -> anyhow::Error {
        self.last
            .unwrap_or_else(|| anyhow!("Steam offered no usable content servers"))
    }
}

impl SteamClient {
    /// Pool with per-host auth tokens.
    pub(crate) async fn cdn_servers(
        &self,
        app_id: u32,
        depot_id: u32,
        hosts: &[ContentHost],
        cell_id: u32,
    ) -> Result<Vec<steam_cdn::web_api::content_service::CDNServer>> {
        let mut tokens = Vec::with_capacity(hosts.len());
        for host in hosts {
            tokens.push(self.cdn_token_for(app_id, depot_id, host).await);
        }
        cdn_pool(hosts, cell_id, tokens)
    }

    /// Auth token, asked only of `CDN` hosts.
    pub(crate) async fn cdn_token_for(
        &self,
        app_id: u32,
        depot_id: u32,
        host: &ContentHost,
    ) -> Option<String> {
        if !host.needs_token {
            return None;
        }
        match self.get_cdn_auth_token(app_id, depot_id, &host.host).await {
            Ok(token) => Some(token),
            Err(e) => {
                // Other hosts may still work.
                tracing::debug!("No auth token for host {}: {e}", host.host);
                None
            }
        }
    }

    /// Content servers for the configured region.
    pub(crate) async fn get_content_servers(&self) -> Result<Vec<ContentHost>> {
        let connection = self.require_connection()?;
        let automatic = connection.cell_id();
        let cell_id = crate::core::config::load_launcher_config()
            .await
            .map_or(automatic, |c| c.download_cell(automatic));
        tracing::debug!("Asking for content servers of cell {cell_id}");
        let mut request = CContentServerDirectory_GetServersForSteamPipe_Request::new();
        request.set_cell_id(cell_id);
        request.set_max_servers(20);

        let response: CContentServerDirectory_GetServersForSteamPipe_Response = connection
            .service_method(request)
            .await
            .context("failed calling ContentServerDirectory.GetServersForSteamPipe")?;

        let mut servers: Vec<_> = response
            .servers
            .iter()
            .filter(|server| matches!(server.type_(), "SteamCache" | "CDN"))
            // Unusable here: China-only, proxies.
            .filter(|server| !server.steam_china_only() && !server.use_as_proxy())
            .collect();
        // Least-loaded first, as Steam does.
        servers.sort_by(|a, b| a.weighted_load().total_cmp(&b.weighted_load()));
        let hosts = prefer_https(
            servers
                .iter()
                .map(|s| content_host(s.type_(), s.host(), s.https_support()))
                .collect(),
        );

        if hosts.is_empty() {
            tracing::error!("ContentServerDirectory returned 0 valid CDN servers");
        }

        Ok(hosts)
    }

    pub async fn get_manifest_request_code(
        &self,
        app_id: u32,
        depot_id: u32,
        manifest_id: u64,
    ) -> Result<u64> {
        let connection = self.require_connection()?;
        let mut request = CContentServerDirectory_GetManifestRequestCode_Request::new();
        request.set_app_id(app_id);
        request.set_depot_id(depot_id);
        request.set_manifest_id(manifest_id);

        let response: CContentServerDirectory_GetManifestRequestCode_Response = connection
            .service_method(request)
            .await
            .context("failed calling ContentServerDirectory.GetManifestRequestCode")?;

        let code = response.manifest_request_code();
        // A 0 code means the service-method response came back empty/default — worth
        // surfacing because the subsequent CDN manifest fetch will then fail.
        if code == 0 {
            tracing::warn!(
                "GetManifestRequestCode returned 0 (empty response) for app {app_id} depot {depot_id} manifest {manifest_id}"
            );
        } else {
            tracing::debug!(
                "GetManifestRequestCode for app {app_id} depot {depot_id} manifest {manifest_id} = {code}"
            );
        }
        Ok(code)
    }

    pub async fn get_cdn_auth_token(
        &self,
        app_id: u32,
        depot_id: u32,
        host_name: &str,
    ) -> Result<String> {
        let connection = self.require_connection()?;
        let mut request = CContentServerDirectory_GetCDNAuthToken_Request::new();
        request.set_app_id(app_id);
        request.set_depot_id(depot_id);
        request.set_host_name(host_name.to_string());

        let response: CContentServerDirectory_GetCDNAuthToken_Response = connection
            .service_method(request)
            .await
            .context("failed calling ContentServerDirectory.GetCDNAuthToken")?;

        if response.token().is_empty() {
            // An empty token with the expiration field still set is a normal Steam
            // response (many SteamPipe CDNs don't require a per-host token), so this is
            // only a debug-level note, not an anomaly.
            tracing::debug!(
                "GetCDNAuthToken returned an empty token for app {app_id} depot {depot_id} host {host_name} (has_expiration={})",
                response.has_expiration_time()
            );
            return Err(anyhow!("Empty Auth Token returned"));
        }

        tracing::debug!(
            "GetCDNAuthToken for app {app_id} depot {depot_id} host {host_name}: token len {}",
            response.token().len()
        );
        Ok(response.token().to_string())
    }

    /// List a game's launch options from its PICS `config/launch` table — the set
    /// of executables/arguments Steam can start the game with, plus their platform
    /// constraints. Read with the binary-safe VDF path (works for both binary and
    /// text PICS payloads). Entry `"0"` is sorted first (the default).
    pub async fn fetch_launch_options(&self, app_id: u32) -> Result<Vec<LaunchOptionInfo>> {
        let buffer = self
            .pics_buffer(
                app_id,
                "failed requesting appinfo product info for launch options",
            )
            .await?;

        let vdf = find_vdf_in_pics(&buffer).context("failed to parse product info VDF")?;
        let root_obj = vdf.as_obj().context("root is not an object")?;

        // `config` sits at the root or under the numeric/"appinfo" wrapper.
        let config = root_obj.get("config").and_then(|v| v.as_obj()).or_else(|| {
            root_obj
                .get("appinfo")
                .and_then(|v| v.as_obj())
                .and_then(|o| o.get("config"))
                .and_then(|v| v.as_obj())
        });

        let mut out = Vec::new();
        if let Some(launch) = config
            .and_then(|c| c.get("launch"))
            .and_then(|v| v.as_obj())
        {
            for (id, entry) in launch.iter() {
                let Some(e) = entry.as_obj() else { continue };
                let field = |k: &str| e.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                let cfg = e.get("config").and_then(|v| v.as_obj());
                let cfg_field = |k: &str| {
                    cfg.and_then(|c| c.get(k))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string()
                };

                out.push(LaunchOptionInfo {
                    id: id.to_string(),
                    description: field("description"),
                    executable: field("executable"),
                    arguments: field("arguments"),
                    working_dir: field("workingdir"),
                    oslist: cfg_field("oslist"),
                    osarch: cfg_field("osarch"),
                    launch_type: field("type"),
                });
            }
        }

        // Default entry ("0") first, then by id.
        out.sort_by(|a, b| match (a.id.as_str(), b.id.as_str()) {
            ("0", "0") => std::cmp::Ordering::Equal,
            ("0", _) => std::cmp::Ordering::Less,
            (_, "0") => std::cmp::Ordering::Greater,
            _ => a.id.cmp(&b.id),
        });
        Ok(out)
    }

    /// Fetch the logged-in user's achievements for a game, combining the game's
    /// achievement definitions + global rarity (`Player.GetGameAchievements`) with
    /// the user's per-achievement unlock state and time (`ClientGetUserStats`,
    /// whose binary-KV schema maps each achievement to its stat/bit). Achievements
    /// the user hasn't unlocked are returned with `unlocked = false`.
    pub async fn fetch_achievements(
        &self,
        appid: u32,
        language: &str,
    ) -> Result<Vec<GameAchievement>> {
        let connection = self.require_connection()?;
        let steam_id = self
            .steam_id()
            .context("not logged in — achievements need an authenticated session")?;

        // 1. Definitions + global rarity (localized).
        let mut def_req = CPlayer_GetGameAchievements_Request::new();
        def_req.set_appid(appid);
        def_req.set_language(language.to_string());
        let def_resp: CPlayer_GetGameAchievements_Response = connection
            .service_method(def_req)
            .await
            .context("Player.GetGameAchievements failed")?;

        // 2. The user's unlock state. A user who never launched the game returns no
        //    blocks (everything stays locked) — not an error.
        let mut stats_req = CMsgClientGetUserStats::new();
        stats_req.set_game_id(u64::from(appid));
        stats_req.set_steam_id_for_user(steam_id);
        let stats_resp: CMsgClientGetUserStatsResponse = connection
            .job(stats_req)
            .await
            .context("ClientGetUserStats failed")?;

        // api-name -> (stat_id, bit), parsed from the binary-KV schema.
        let bit_index = parse_achievement_schema(stats_resp.schema());
        // Case-insensitive fallback (some games' definition vs schema names differ in case).
        let bit_index_ci: HashMap<String, (u32, u32)> = bit_index
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), *v))
            .collect();
        // stat_id -> unlock_time vector (indexed by bit).
        let mut unlock_by_stat: HashMap<u32, &Vec<u32>> = HashMap::new();
        for block in &stats_resp.achievement_blocks {
            unlock_by_stat.insert(block.achievement_id(), &block.unlock_time);
        }
        tracing::debug!(
            appid,
            eresult = stats_resp.eresult(),
            schema_bytes = stats_resp.schema().len(),
            schema_achievements = bit_index.len(),
            unlock_blocks = unlock_by_stat.len(),
            "achievements: parsed user-stats schema"
        );
        if !stats_resp.schema().is_empty() && bit_index.is_empty() {
            tracing::warn!(
                appid,
                schema_bytes = stats_resp.schema().len(),
                "achievement schema present but parsed 0 entries; unlock state unavailable"
            );
        }

        let mut out = Vec::new();
        for ach in &def_resp.achievements {
            let api = ach.internal_name().to_string();
            let mapped = bit_index
                .get(&api)
                .or_else(|| bit_index_ci.get(&api.to_ascii_lowercase()))
                .copied();
            let (unlocked, unlock_time) = match mapped {
                Some((stat_id, bit)) => {
                    let t = unlock_by_stat
                        .get(&stat_id)
                        .and_then(|times| times.get(bit as usize))
                        .copied()
                        .unwrap_or(0);
                    if t > 0 {
                        (true, Some(t))
                    } else {
                        (false, None)
                    }
                }
                None => (false, None),
            };

            out.push(GameAchievement {
                name: ach.localized_name().to_string(),
                description: ach.localized_desc().to_string(),
                hidden: ach.hidden(),
                icon_unlocked: achievement_icon_url(appid, ach.icon()),
                icon_locked: achievement_icon_url(appid, ach.icon_gray()),
                global_percent: ach.player_percent_unlocked().parse::<f32>().unwrap_or(0.0),
                unlocked,
                unlock_time,
                api_name: api,
            });
        }
        Ok(out)
    }
}
