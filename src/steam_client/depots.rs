//! Depot metadata, shared-depot resolution, and depot-specific `SteamClient` methods.
use super::*;
use std::future::Future;
use steam_vdf_parser::{Obj, Value, Vdf};

#[derive(Debug)]
pub(crate) struct DepotKeyError {
    pub(super) depot_id: u32,
    pub(super) eresult: i32,
}

impl std::fmt::Display for DepotKeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "failed to get depot key for depot {}: eresult {}",
            self.depot_id, self.eresult
        )
    }
}

impl std::error::Error for DepotKeyError {}

/// Does a key failure skip it?
///
/// Access denied skips any depot the user didn't pin.
/// Optional depots skip on any refusal.
pub(crate) fn skip_key_failure(error: &anyhow::Error, selection: &ManifestSelection) -> bool {
    !selection.pinned
        && error
            .downcast_ref::<DepotKeyError>()
            .is_some_and(|e| e.eresult == 15 || !selection.required)
}

/// `total` without the estimated size of each skipped depot.
pub(crate) fn accessible_total(total: u64, sizes: &HashMap<u32, u64>, skipped: &[u32]) -> u64 {
    let skipped_bytes: u64 = skipped
        .iter()
        .filter_map(|depot_id| sizes.get(depot_id))
        .sum();
    total.saturating_sub(skipped_bytes)
}

/// Installed DLC depots are optional.
pub(crate) fn mark_dlc_optional(
    selections: &mut [ManifestSelection],
    dlc_depots: &HashMap<u64, u32>,
) {
    for selection in selections {
        if dlc_depots.contains_key(&(selection.depot_id as u64)) {
            selection.required = false;
        }
    }
}

pub(crate) fn has_installable_content(
    successful: usize,
    required_selected: bool,
    required_successful: usize,
) -> bool {
    successful > 0 && (!required_selected || required_successful > 0)
}

pub(crate) struct ResolvedDepots {
    pub rows: Obj<'static>,
    sources: HashMap<u32, u32>,
    app_id: u32,
}

impl ResolvedDepots {
    pub fn source_app(&self, depot_id: u32) -> u32 {
        self.sources.get(&depot_id).copied().unwrap_or(self.app_id)
    }

    /// Add `other`'s depots missing here.
    pub fn extend(&mut self, other: ResolvedDepots) {
        for (key, row) in other.rows.iter() {
            if let Ok(depot_id) = key.parse()
                && !self.rows.contains_key(key)
            {
                // Unresolved rows too, else `source_app` falls back to this app.
                self.sources.insert(depot_id, other.source_app(depot_id));
                self.rows.insert(key.clone(), row.clone());
            }
        }
    }

    pub fn manifest_ids(&self, branch: &str) -> HashMap<u64, u64> {
        self.rows
            .iter()
            .filter_map(|(key, value)| {
                let depot_id = key.parse().ok()?;
                let manifest_id = extract_manifest_id_robust(value, branch).or_else(|| {
                    (branch != "public")
                        .then(|| extract_manifest_id_robust(value, "public"))
                        .flatten()
                })?;
                Some((depot_id, manifest_id))
            })
            .collect()
    }

    pub fn download_selections(
        &self,
        installed: &HashMap<u64, u64>,
        branch: &str,
        verify_mode: bool,
    ) -> Vec<ManifestSelection> {
        let manifests = if verify_mode {
            // Verification must keep installed (possibly pinned) manifest versions.
            installed.clone()
        } else {
            let mut manifests = self.manifest_ids(branch);
            if !installed.is_empty() {
                manifests.retain(|depot_id, _| installed.contains_key(depot_id));
            }
            manifests
        };
        let mut selections: Vec<ManifestSelection> = manifests
            .into_iter()
            .map(|(depot_id, manifest_id)| ManifestSelection {
                app_id: self.source_app(depot_id as u32),
                depot_id: depot_id as u32,
                manifest_id,
                appinfo_vdf: String::new(),
                required: self
                    .rows
                    .get(&depot_id.to_string())
                    .is_none_or(|row| required_depot(row, self.app_id)),
                pinned: false,
            })
            .collect();
        // Appinfo order: a later depot's files override an earlier one's.
        selections.sort_by_key(|s| self.rows.keys().position(|k| k.parse() == Ok(s.depot_id)));
        selections
    }
}

/// Every selected manifest is already installed.
pub(crate) fn selections_match_installed(
    selections: &[ManifestSelection],
    installed: &HashMap<u64, u64>,
) -> bool {
    !selections.is_empty()
        && selections
            .iter()
            .all(|s| installed.get(&(s.depot_id as u64)) == Some(&s.manifest_id))
}

/// A depot row's `config/language`, if set.
pub(crate) fn depot_language<'a>(value: &'a Value<'_>) -> Option<&'a str> {
    value
        .get_obj(&["config"])
        .and_then(|c| c.get("language"))
        .and_then(|l| l.as_str())
        .map(str::trim)
        .filter(|l| !l.is_empty())
}

/// A depot row's `config/oslist`, if set.
pub(crate) fn depot_oslist<'a>(value: &'a Value<'_>) -> Option<&'a str> {
    value
        .get_obj(&["config"])
        .and_then(|c| c.get("oslist"))
        .and_then(|o| o.as_str())
}

/// A depot row's `config/osarch`, if set.
pub(crate) fn depot_osarch<'a>(value: &'a Value<'_>) -> Option<&'a str> {
    value
        .get_obj(&["config"])
        .and_then(|c| c.get("osarch"))
        .and_then(|o| o.as_str())
        .map(str::trim)
}

pub(crate) fn deck_only(value: &Value<'_>) -> bool {
    number(value.get_obj(&["config"]).and_then(|c| c.get("steamdeck"))) == Some(1)
}

/// DLC app a depot belongs to.
fn depot_owner(row: &Value<'_>) -> Option<String> {
    row.as_obj()
        .and_then(|o| o.get("dlcappid"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// 32-bit depots a 64-bit sibling replaces.
///
/// Steam installs only the 64-bit one on a 64-bit system; both can ship the
/// same paths with different content.
pub(crate) fn superseded_32bit(rows: &Obj<'_>, platform: DepotPlatform) -> HashSet<u32> {
    if !cfg!(target_pointer_width = "64") {
        return HashSet::new();
    }
    let on_platform = |row: &Value<'_>| pics::should_keep_depot(depot_oslist(row), platform);
    let has_64 = |wanted: Option<String>| {
        rows.values().any(|row| {
            depot_osarch(row) == Some("64") && on_platform(row) && depot_owner(row) == wanted
        })
    };
    rows.iter()
        .filter(|(_, row)| depot_osarch(row) == Some("32") && on_platform(row))
        .filter(|(_, row)| has_64(depot_owner(row)))
        .filter_map(|(key, _)| key.parse().ok())
        .collect()
}

/// Whether a depot serves `language`.
pub(crate) fn depot_matches_language(value: &Value<'_>, language: &str) -> bool {
    depot_language(value).is_none_or(|l| l.eq_ignore_ascii_case(language))
}

/// DLC app owning a depot.
pub(crate) fn dlc_app(value: &Value<'_>, app_id: u32) -> Option<u32> {
    number(value.get("dlcappid")).filter(|&id| id != 0 && id != app_id)
}

pub(crate) fn required_depot(value: &Value<'_>, app_id: u32) -> bool {
    number(value.get("dlcappid")).is_none_or(|id| id == 0 || id == app_id)
}

fn number(value: Option<&Value<'_>>) -> Option<u32> {
    let value = value?;
    value
        .as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| value.as_u64().and_then(|n| u32::try_from(n).ok()))
}

pub(crate) async fn resolve(
    connection: &Connection,
    app_id: u32,
    vdf: Vdf<'static>,
) -> Result<ResolvedDepots> {
    resolve_selected(connection, app_id, vdf, None).await
}

pub(crate) async fn fetch(
    connection: &Connection,
    app_id: u32,
    selected: Option<&HashMap<u64, u64>>,
) -> Result<ResolvedDepots> {
    let buffer = pics_app_buffer(connection, app_id, "failed requesting depot metadata").await?;
    let vdf = find_vdf_in_pics(&buffer).context("failed to parse depot metadata")?;
    resolve_selected(connection, app_id, vdf, selected).await
}

async fn resolve_selected(
    connection: &Connection,
    app_id: u32,
    vdf: Vdf<'static>,
    selected: Option<&HashMap<u64, u64>>,
) -> Result<ResolvedDepots> {
    resolve_with(app_id, vdf, selected, |source_app| {
        shared_appinfo(connection, source_app)
    })
    .await
}

/// Depots DLC `dlc` installs into `parent`.
///
/// Steam lists them in the parent's appinfo, tagged `dlcappid`; keys and
/// request codes then use the parent id. The DLC's own depots use the DLC
/// id, unless the parent tags them. Empty for a license toggle DLC.
pub(crate) async fn resolve_dlc(
    connection: &Connection,
    parent: u32,
    parent_vdf: &Vdf<'_>,
    dlc: u32,
    dlc_vdf: &Vdf<'_>,
) -> Result<ResolvedDepots> {
    resolve_dlc_with(parent, parent_vdf, dlc, dlc_vdf, |app| {
        shared_appinfo(connection, app)
    })
    .await
}

async fn resolve_dlc_with<F, Fut>(
    parent: u32,
    parent_vdf: &Vdf<'_>,
    dlc: u32,
    dlc_vdf: &Vdf<'_>,
    mut fetch: F,
) -> Result<ResolvedDepots>
where
    F: FnMut(u32) -> Fut + Send,
    Fut: Future<Output = Result<Vdf<'static>>> + Send,
{
    let parent_rows = pics_depots_value(parent_vdf).and_then(Value::as_obj);
    let mut tagged = Obj::new();
    for (key, row) in parent_rows.into_iter().flat_map(Obj::iter) {
        if dlc_app(row, parent) == Some(dlc) {
            tagged.insert(key.to_string(), row.clone().into_owned());
        }
    }
    let mut own = Obj::new();
    for (key, row) in pics_depots_value(dlc_vdf)
        .and_then(Value::as_obj)
        .into_iter()
        .flat_map(Obj::iter)
    {
        let parent_tag = parent_rows
            .and_then(|rows| rows.get(key))
            .and_then(|row| dlc_app(row, parent));
        if key.parse::<u32>().is_ok() && parent_tag.is_none() {
            own.insert(key.to_string(), row.clone().into_owned());
        }
    }
    let mut resolved = resolve_with(parent, depots_section(tagged), None, &mut fetch).await?;
    resolved.extend(resolve_with(dlc, depots_section(own), None, fetch).await?);
    Ok(resolved)
}

fn depots_section(rows: Obj<'static>) -> Vdf<'static> {
    let mut section = Obj::new();
    section.insert("depots", Value::Obj(rows));
    Vdf::new("appinfo", Value::Obj(section))
}

/// Appinfo of a shared depot's source.
async fn shared_appinfo(connection: &Connection, source_app: u32) -> Result<Vdf<'static>> {
    let buffer = pics_app_buffer(
        connection,
        source_app,
        "failed requesting shared depot appinfo",
    )
    .await?;
    find_vdf_in_pics(&buffer)
}

/// One depot, shared installs included.
pub(crate) async fn resolve_depot(
    connection: &Connection,
    app_id: u32,
    vdf: Vdf<'static>,
    depot_id: u32,
) -> Result<ResolvedDepots> {
    resolve_one_with(app_id, vdf, depot_id, |source_app| {
        shared_appinfo(connection, source_app)
    })
    .await
}

/// Resolve one depot, sharedinstall included.
async fn resolve_one_with<F, Fut>(
    app_id: u32,
    vdf: Vdf<'static>,
    depot_id: u32,
    fetch: F,
) -> Result<ResolvedDepots>
where
    F: FnMut(u32) -> Fut + Send,
    Fut: Future<Output = Result<Vdf<'static>>> + Send,
{
    let advertised = pics_depots_value(&vdf)
        .and_then(Value::as_obj)
        .context("appinfo has no depots object")?
        .contains_key(&depot_id.to_string());
    let mut rows = Obj::new();
    let mut sources = HashMap::new();
    // Unknown depot: caller reports it.
    if advertised {
        let mut resolver = Resolver {
            apps: HashMap::from([(app_id, vdf)]),
            fetch,
            allow_missing_manifests: false,
        };
        let (row, source) = resolver.entry(app_id, depot_id, Vec::new()).await?;
        rows.insert(depot_id.to_string(), row);
        sources.insert(depot_id, source);
    }
    Ok(ResolvedDepots {
        rows,
        sources,
        app_id,
    })
}

async fn resolve_with<F, Fut>(
    app_id: u32,
    vdf: Vdf<'static>,
    selected: Option<&HashMap<u64, u64>>,
    fetch: F,
) -> Result<ResolvedDepots>
where
    F: FnMut(u32) -> Fut + Send,
    Fut: Future<Output = Result<Vdf<'static>>> + Send,
{
    let mut rows = pics_depots_value(&vdf)
        .and_then(Value::as_obj)
        .cloned()
        .context("appinfo has no depots object")?;
    // Uninstalled shared depots must not block updating or verifying this copy.
    let ids: Vec<u32> = rows
        .keys()
        .filter_map(|key| key.parse().ok())
        .filter(|id| selected.is_none_or(|depots| depots.contains_key(&u64::from(*id))))
        .collect();
    let mut resolver = Resolver {
        apps: HashMap::from([(app_id, vdf)]),
        fetch,
        allow_missing_manifests: selected.is_some(),
    };
    let mut sources = HashMap::new();
    for depot_id in ids {
        let original = rows.get(&depot_id.to_string()).unwrap();
        // sharedinstall=1 belongs to a separate installation (e.g. Common Redists),
        // not to this game's directory. Prerequisite installation is a separate step.
        if original.get("sharedinstall").and_then(Value::as_str) == Some("1") {
            continue;
        }
        let optional = !required_depot(original, app_id);
        match resolver.entry(app_id, depot_id, Vec::new()).await {
            Ok((row, source)) => {
                rows.insert(depot_id.to_string(), row);
                sources.insert(depot_id, source);
            }
            Err(error) if optional && selected.is_none() => {
                tracing::warn!(
                    depot_id,
                    "Optional DLC depot metadata unavailable: {error:#}"
                );
            }
            Err(error) => return Err(error),
        }
    }
    Ok(ResolvedDepots {
        rows,
        sources,
        app_id,
    })
}

struct Resolver<F> {
    apps: HashMap<u32, Vdf<'static>>,
    fetch: F,
    allow_missing_manifests: bool,
}

impl<F, Fut> Resolver<F>
where
    F: FnMut(u32) -> Fut + Send,
    Fut: Future<Output = Result<Vdf<'static>>> + Send,
{
    async fn entry(
        &mut self,
        app_id: u32,
        depot_id: u32,
        mut path: Vec<(u32, u32)>,
    ) -> Result<(Value<'static>, u32)> {
        if path.len() >= 16 || path.contains(&(app_id, depot_id)) {
            bail!("shared depot reference cycle or depth limit for app {app_id} depot {depot_id}");
        }
        path.push((app_id, depot_id));
        if !self.apps.contains_key(&app_id) {
            let vdf = (self.fetch)(app_id).await.with_context(|| {
                format!("failed resolving shared depot {depot_id} from app {app_id}")
            })?;
            self.apps.insert(app_id, vdf);
        }
        let mut row = pics_depots_value(&self.apps[&app_id])
            .and_then(Value::as_obj)
            .and_then(|depots| depots.get(&depot_id.to_string()))
            .cloned()
            .with_context(|| format!("app {app_id} does not advertise shared depot {depot_id}"))?;
        let Some(source) = number(row.get("depotfromapp")) else {
            return Ok((row, app_id));
        };
        if source == 0 {
            bail!("invalid source app for shared depot {depot_id}");
        }
        // A proxy can supply its own branch manifests. Keep those rather than
        // substituting the parent's branch, but use the containing app for CDN auth.
        if row.get("manifests").is_some() {
            return Ok((row, source));
        }
        let (parent, containing_app) = Box::pin(self.entry(source, depot_id, path)).await?;
        let parent = parent
            .as_obj()
            .context("shared depot metadata is not an object")?;
        let child = row
            .as_obj_mut()
            .context("shared depot reference is not an object")?;
        for (key, value) in parent.iter() {
            if !child.contains_key(key) {
                child.insert(key.clone(), value.clone());
            }
        }
        // Installed versions remain verifiable after current manifests disappear.
        if child.get("manifests").is_none() && !self.allow_missing_manifests {
            bail!("shared depot {depot_id} from app {containing_app} has no manifests");
        }
        Ok((row, containing_app))
    }
}

/// Current manifest per depot and branch.
pub(crate) fn manifest_infos(rows: &Obj<'_>) -> Vec<DepotManifestInfo> {
    // Quoted string or raw u64.
    fn parse_gid(v: &Value) -> Option<u64> {
        if let Some(s) = v.as_str() {
            return s.parse::<u64>().ok();
        }
        v.as_u64()
    }

    let mut out = Vec::new();
    for (key, value) in rows.iter() {
        let Ok(depot_id) = key.parse::<u32>() else {
            continue;
        };
        let Some(obj) = value.as_obj() else { continue };
        let depot_name = obj.get("name").and_then(|v| v.as_str()).map(str::to_string);

        let Some(manifests) = obj.get("manifests").and_then(|v| v.as_obj()) else {
            continue;
        };
        for (branch, entry) in manifests.iter() {
            // Object, or bare gid string.
            let (manifest_id, size) = match entry.as_obj() {
                Some(bo) => (
                    bo.get("gid").and_then(parse_gid),
                    bo.get("size")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0),
                ),
                None => (parse_gid(entry), 0),
            };
            if let Some(manifest_id) = manifest_id {
                out.push(DepotManifestInfo {
                    depot_id,
                    depot_name: depot_name.clone(),
                    branch: branch.to_string(),
                    manifest_id,
                    size,
                });
            }
        }
    }
    out.sort_by(|a, b| a.depot_id.cmp(&b.depot_id).then(a.branch.cmp(&b.branch)));
    out
}

impl SteamClient {
    pub async fn get_depot_list(&self, app_id: u32) -> Result<Vec<DepotInfo>> {
        let buffer = self
            .pics_buffer(
                app_id,
                "failed requesting appinfo product info for depot list",
            )
            .await?;

        let mut out = Vec::new();
        if let Ok(vdf) = find_vdf_in_pics(&buffer) {
            vdf.as_obj().context("root is not an object")?;
            let depots_val = pics_depots_value(&vdf);

            if let Some(depots) = depots_val.and_then(|v| v.as_obj()) {
                for (key, value) in depots.iter() {
                    if let (Ok(d_id), Some(obj)) = (key.parse::<u64>(), value.as_obj()) {
                        let name = obj
                            .get("name")
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("Depot {d_id}"));

                        let size = obj
                            .get("maxsize")
                            .and_then(|v| v.as_str())
                            .and_then(|s| s.parse::<u64>().ok())
                            .unwrap_or(0);

                        let mut config_parts = Vec::new();
                        if let Some(config) = obj.get("config").and_then(|v| v.as_obj()) {
                            if let Some(os) = config.get("oslist").and_then(|v| v.as_str()) {
                                config_parts.push(format!("os: {}", os));
                            }
                            if let Some(lang) = config.get("language").and_then(|v| v.as_str()) {
                                config_parts.push(format!("lang: {}", lang));
                            }
                        }

                        out.push(DepotInfo {
                            id: d_id,
                            name,
                            size,
                            file_count: 0, // Not easily available in PICS VDF without manifest
                            config: config_parts.join(", "),
                            is_owned: None,
                        });
                    }
                }
            }
        }

        out.sort_by_key(|d| d.id);
        Ok(out)
    }

    /// List, per depot, the *current* manifest id on every branch that PICS
    /// advertises (the version-discovery data behind `aurelia manifests`).
    ///
    /// Steam's protocol only exposes the current manifest per branch, so this
    /// never returns historical/older ids — those live on SteamDB. Reuses the same
    /// appinfo `depots -> <depot> -> manifests -> <branch> -> gid/size` walk the
    /// install pipeline reads.
    pub async fn list_depot_manifests(&self, app_id: u32) -> Result<Vec<DepotManifestInfo>> {
        Ok(manifest_infos(&self.resolved_depots(app_id).await?.rows))
    }

    /// Depot rows with shared depots resolved.
    pub(crate) async fn resolved_depots(&self, app_id: u32) -> Result<ResolvedDepots> {
        let buffer = self
            .pics_buffer(
                app_id,
                "failed requesting appinfo product info for manifests",
            )
            .await?;
        self.app_rows(app_id, find_vdf_in_pics(&buffer)?).await
    }

    /// `app_id`'s depot rows; a DLC's come from its parent.
    async fn app_rows(&self, app_id: u32, vdf: Vdf<'static>) -> Result<ResolvedDepots> {
        match self.dlc_parent_in(app_id, &vdf).await {
            Some(parent) => self.dlc_depots(parent, app_id, &vdf).await,
            None => depots::resolve(self.require_connection()?, app_id, vdf).await,
        }
    }

    /// Appinfo of DLC parent `parent`.
    async fn parent_appinfo(&self, parent: u32) -> Result<Vdf<'static>> {
        let buffer = self
            .pics_buffer(parent, "failed requesting DLC parent appinfo")
            .await?;
        find_vdf_in_pics(&buffer)
            .with_context(|| format!("failed reading appinfo of DLC parent {parent}"))
    }

    /// Depots DLC `dlc` installs into `parent`.
    pub(crate) async fn dlc_depots(
        &self,
        parent: u32,
        dlc: u32,
        dlc_vdf: &Vdf<'_>,
    ) -> Result<ResolvedDepots> {
        let parent_vdf = self.parent_appinfo(parent).await?;
        let mut resolved = resolve_dlc(
            self.require_connection()?,
            parent,
            &parent_vdf,
            dlc,
            dlc_vdf,
        )
        .await?;
        // The base game updates its own depots; a DLC must not rewrite them.
        if let Some(raw) = self
            .appmanifest_path(parent)
            .await
            .ok()
            .and_then(|path| std::fs::read_to_string(path).ok())
        {
            for depot in super::manifests::installed_base_depots(&raw) {
                resolved.rows.remove(&depot.to_string());
            }
        }
        Ok(resolved)
    }

    /// Platforms DLC `dlc` installs as.
    ///
    /// The installed base game's build when its depots name one, else every
    /// platform the DLC's depots list.
    pub(crate) async fn dlc_platforms(
        &self,
        parent: u32,
        dlc: u32,
        dlc_vdf: &Vdf<'_>,
    ) -> Result<Vec<DepotPlatform>> {
        let parent_vdf = self.parent_appinfo(parent).await?;
        if let Some(rows) = pics_depots_value(&parent_vdf).and_then(Value::as_obj)
            && let Ok((installed, _)) = self.local_manifest_info_for_appid(parent).await
            && let Some(platform) = super::pics::installed_depot_platform(rows, parent, &installed)
        {
            return Ok(vec![platform]);
        }
        let resolved = resolve_dlc(
            self.require_connection()?,
            parent,
            &parent_vdf,
            dlc,
            dlc_vdf,
        )
        .await?;
        Ok(available_platforms(Some(&resolved.rows)))
    }

    /// Estimate the download and on-disk size of installing `app_id` on `platform`,
    /// without fetching any manifests. Reads each depot's `manifests.public.size`
    /// (disk) and `manifests.public.download` (compressed) from PICS appinfo and
    /// sums the depots that match the target platform — mirroring the install
    /// pipeline's [`should_keep_depot`] selection. Owned DLC depots count when
    /// `dlcs` keeps them; a DLC's estimate covers the depots it installs.
    pub async fn estimate_install_size(
        &self,
        app_id: u32,
        platform: DepotPlatform,
        dlcs: &DlcSelection,
    ) -> Result<InstallSizeEstimate> {
        let resolved = self.estimate_rows(app_id).await?;
        let (estimate, _, _) = self
            .dlc_estimate(&resolved.rows, app_id, platform, dlcs)
            .await;
        Ok(estimate)
    }

    /// Total, base and per-DLC sizes.
    async fn dlc_estimate(
        &self,
        rows: &Obj<'_>,
        app_id: u32,
        platform: DepotPlatform,
        dlcs: &DlcSelection,
    ) -> (InstallSizeEstimate, InstallSizeEstimate, Vec<DlcPreview>) {
        let base = estimate_from_rows(rows, app_id, platform);
        let per_dlc = dlc_estimates_from_rows(rows, app_id, platform);
        let ids: Vec<u32> = per_dlc.keys().copied().collect();
        let owned = match self.owned_among(app_id, &ids).await {
            Ok(owned) => Some(owned),
            Err(e) => {
                tracing::warn!("could not check DLC ownership of app {app_id}: {e:#}");
                None
            }
        };
        let previews: Vec<DlcPreview> = per_dlc
            .into_iter()
            .map(|(id, est)| {
                let owned = owned.as_ref().map(|o| o.contains(&id));
                DlcPreview {
                    app_id: id,
                    download_size: est.download_size,
                    disk_size: est.disk_size,
                    owned,
                    selected: dlcs.keeps(id) && owned != Some(false),
                }
            })
            .collect();
        (selected_total(&base, &previews), base, previews)
    }

    /// Size estimate plus language choices.
    ///
    /// Reads the local appmanifest, never writes.
    pub async fn install_preview(
        &self,
        app_id: u32,
        platform: DepotPlatform,
        dlcs: &DlcSelection,
    ) -> Result<InstallPreview> {
        let resolved = self.estimate_rows(app_id).await?;
        let (estimate, base, dlc_previews) = self
            .dlc_estimate(&resolved.rows, app_id, platform, dlcs)
            .await;
        // A DLC's language comes from its base game, as in install_game.
        let language_app = self.resolve_dlc_parent(app_id).await.unwrap_or(app_id);
        let manifest = self
            .appmanifest_path(language_app)
            .await
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok());
        let installed_language = manifest
            .as_deref()
            .and_then(super::manifests::user_config_language)
            .map(|l| l.to_ascii_lowercase());
        let installed = manifest
            .as_deref()
            .map(crate::core::acf::installed_depots)
            .unwrap_or_default();
        let cfg_language = load_launcher_config().await.ok().and_then(|c| c.language);
        // Same order as install_game.
        let steam_wanted = crate::core::locale::pick_install_language(
            installed_language.as_deref(),
            crate::core::locale::steam_client_language().as_deref(),
            cfg_language.as_deref(),
        );
        // Installed depots of a DLC are the base game's, so read the base's rows.
        let language_rows =
            if language_app != app_id && installed_language.is_none() && !installed.is_empty() {
                self.resolved_depots(language_app)
                    .await
                    .ok()
                    .map(|r| r.rows)
            } else {
                None
            };
        let wanted = super::language::effective_language(
            language_rows.as_ref().unwrap_or(&resolved.rows),
            &installed,
            installed_language.is_some(),
            steam_wanted,
        );
        Ok(InstallPreview {
            estimate,
            base,
            dlcs: dlc_previews,
            languages: super::language::language_choices(&resolved.rows, app_id, platform),
            default_language: Some(super::language::default_language(
                &resolved.rows,
                app_id,
                platform,
                &wanted,
            )),
            installed_language,
        })
    }

    /// Normalised `--language`, or typed error.
    pub async fn check_install_language(
        &self,
        app_id: u32,
        platform: DepotPlatform,
        language: &str,
    ) -> Result<String> {
        let resolved = self.resolved_depots(app_id).await?;
        super::language::validate_language(&resolved.rows, app_id, platform, language)
    }

    /// Resolved depot rows for estimates.
    async fn estimate_rows(&self, app_id: u32) -> Result<ResolvedDepots> {
        let buffer = self
            .pics_buffer(
                app_id,
                "failed requesting appinfo product info for size estimate",
            )
            .await?;
        let vdf = find_vdf_in_pics(&buffer).context("failed to parse product info VDF")?;
        vdf.as_obj().context("root is not an object")?;
        self.app_rows(app_id, vdf).await
    }

    pub async fn get_depot_key(&self, app_id: u32, depot_id: u32) -> Result<Vec<u8>> {
        let connection = self.require_connection()?;
        let mut request = CMsgClientGetDepotDecryptionKey::new();
        request.set_depot_id(depot_id);
        request.set_app_id(app_id);

        let response: CMsgClientGetDepotDecryptionKeyResponse = connection.job(request).await?;
        if response.eresult() != 1 {
            return Err(DepotKeyError {
                depot_id,
                eresult: response.eresult(),
            }
            .into());
        }

        Ok(response.depot_encryption_key().to_vec())
    }
}

/// Sum platform depot sizes from rows.
pub(crate) fn estimate_from_rows(
    rows: &Obj<'_>,
    app_id: u32,
    platform: DepotPlatform,
) -> InstallSizeEstimate {
    let mut est = InstallSizeEstimate::default();
    for (_depot_id, obj, public) in platform_depot_rows(rows, app_id, platform) {
        add_depot_size(&mut est, obj, public);
    }
    est
}

/// Sizes of each DLC's platform depots.
pub(crate) fn dlc_estimates_from_rows(
    rows: &Obj<'_>,
    app_id: u32,
    platform: DepotPlatform,
) -> std::collections::BTreeMap<u32, InstallSizeEstimate> {
    let mut per_dlc = std::collections::BTreeMap::new();
    for row in super::pics::tagged_depot_rows(rows, app_id, platform) {
        if let Some(dlc) = row.dlc {
            let est = per_dlc
                .entry(dlc)
                .or_insert_with(InstallSizeEstimate::default);
            add_depot_size(est, row.obj, row.public);
        }
    }
    per_dlc
}

/// Base plus selected DLCs.
pub(crate) fn selected_total(
    base: &InstallSizeEstimate,
    dlcs: &[DlcPreview],
) -> InstallSizeEstimate {
    let mut total = base.clone();
    for dlc in dlcs.iter().filter(|d| d.selected) {
        total.download_size += dlc.download_size;
        total.disk_size += dlc.disk_size;
    }
    total
}

/// Add one depot's sizes.
fn add_depot_size(est: &mut InstallSizeEstimate, obj: &Obj<'_>, public: Option<&Obj<'_>>) {
    let disk = public
        .and_then(|p| p.get("size"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| {
            obj.get("maxsize")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<u64>().ok())
        })
        .unwrap_or(0);
    // Compressed size, else uncompressed.
    let download = public
        .and_then(|p| p.get("download"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(disk);
    if disk > 0 || download > 0 {
        est.disk_size += disk;
        est.download_size += download;
        est.depot_count += 1;
    }
}

#[cfg(test)]
mod tests;
