//! A game's DLC: list, status, on and off.

use crate::core::config::{
    DLC_OWNED_BACKOFF_SECS, DlcRefresh, load_dlc_cache, load_launcher_config, save_dlc_cache,
};
use crate::core::error::{ErrorKind, TypedError, classify};
use crate::core::locale::{resolve_steam_country, resolve_steam_language};
use crate::core::models::DlcState;
use crate::steam_client::{SteamClient, StoreAppInfo};
use crate::web::steam_urls;
use anyhow::{Context, Result, bail};

/// What [`list_dlc`] should list.
#[derive(Debug, Clone, Copy, Default)]
pub struct DlcRequest {
    pub app_id: u32,
    /// Include retired DLC never owned.
    pub all: bool,
    pub no_cache: bool,
}

/// One DLC of a game.
#[derive(Debug, Clone)]
pub struct DlcEntry {
    pub app_id: u32,
    pub store: Option<StoreAppInfo>,
    pub state: Option<DlcState>,
    /// Gone from the store; `None`: unknown.
    pub retired: Option<bool>,
}

impl DlcEntry {
    /// Store name, if there is one.
    pub fn name(&self) -> Option<&str> {
        self.store
            .as_ref()
            .map(|i| i.name.as_str())
            .filter(|n| !n.is_empty())
    }

    /// Header image URL.
    pub fn image_url(&self) -> String {
        dlc_image(self.store.as_ref(), self.app_id)
    }

    /// Small image, if the header is missing.
    pub fn fallback_image_url(&self) -> String {
        dlc_fallback_image(self.store.as_ref(), self.app_id)
    }
}

/// A game's DLC, sorted by app id.
///
/// `client` is only awaited if the cache can't answer.
pub async fn list_dlc(
    client: impl Future<Output = Result<SteamClient>>,
    request: DlcRequest,
) -> Result<Vec<DlcEntry>> {
    let app_id = request.app_id;
    let country = resolve_steam_country(None).await?;
    let lang = resolve_steam_language(None).await;
    let now = crate::core::time::now_unix();
    let cached = if request.no_cache {
        None
    } else {
        load_dlc_cache(app_id, &lang, &country).await
    };
    // Cache times from `config dlc-cache`.
    let config = load_launcher_config().await.unwrap_or_default();
    let (list_ttl, owned_ttl) = (config.dlc_list_cache_secs, config.dlc_owned_cache_secs);
    // Ownership is per account.
    let account = crate::core::config::load_session()
        .await
        .ok()
        .and_then(|s| s.steam_id);
    // Daemon knows the live licence list.
    let licences = account.and_then(crate::steam_client::licence_list::current_fingerprint);
    let cached = cached.map(|mut c| {
        c.bind_account(account);
        c.bind_licences(licences);
        c
    });
    let need = cached.as_ref().map_or(
        DlcRefresh {
            list: true,
            owned: true,
        },
        |c| c.refresh_needed(now, list_ttl, owned_ttl),
    );
    let mut record = cached.unwrap_or_else(|| crate::core::config::CachedDlcList {
        steam_id: account,
        ..Default::default()
    });
    // Throttled: keep old ownership, ask later.
    let paused = need.owned && record.ownership_paused(now);
    if paused {
        let wait = record.retry_after.saturating_sub(now);
        if record.owned_at == 0 {
            return Err(TypedError::new(
                ErrorKind::RateLimited,
                format!("Steam throttled DLC ownership checks; retry in {wait} s"),
            )
            .with_retry_after(Some(std::time::Duration::from_secs(wait)))
            .into());
        }
        tracing::warn!("Steam throttled DLC ownership checks; showing ownership from the cache");
    }
    let check_owned = need.owned && !paused;
    // Fresh cache: no logon at all.
    let steam = if need.list || check_owned {
        client.await?
    } else {
        SteamClient::new()?
    };

    // Store data failed: retirement is unknown.
    let mut store_ok = true;
    if need.list {
        // Ids from PICS, data from StoreBrowse.
        let ids = steam
            .get_extended_app_info(app_id)
            .await
            .with_context(|| format!("failed to read the DLC list of app {app_id}"))?
            .dlcs;
        record.store = steam
            .fetch_store_apps(&ids, &lang, &country)
            .await
            .unwrap_or_else(|e| {
                tracing::warn!("could not fetch DLC store records: {e:#}");
                store_ok = false;
                Vec::new()
            });
        record.dlc_ids = ids;
        record.fetched_at = now;
    }
    if check_owned {
        match steam.owned_among(app_id, &record.dlc_ids).await {
            Ok(owned) => {
                record.owned = owned.into_iter().collect();
                record.owned_at = now;
                record.retry_after = 0;
                record.licence_fingerprint =
                    account.and_then(crate::steam_client::licence_list::current_fingerprint);
            }
            Err(e) => {
                let kind = classify(&e).kind;
                if matches!(
                    kind,
                    ErrorKind::RateLimited | ErrorKind::NetworkTimeout | ErrorKind::Offline
                ) {
                    // Remember the pause for later calls.
                    record.retry_after = now + DLC_OWNED_BACKOFF_SECS;
                    if store_ok
                        && let Err(save) = save_dlc_cache(app_id, &lang, &country, &record).await
                    {
                        tracing::warn!("could not write the DLC cache: {save:#}");
                    }
                }
                return Err(e.context(format!("failed to resolve DLC status for app {app_id}")));
            }
        }
    }
    if (need.list || check_owned)
        && store_ok
        && let Err(e) = save_dlc_cache(app_id, &lang, &country, &record).await
    {
        tracing::warn!("could not write the DLC cache: {e:#}");
    }

    let dlc_ids = record.dlc_ids.clone();
    let owned: std::collections::HashSet<u32> = record.owned.iter().copied().collect();
    let store: std::collections::HashMap<u32, StoreAppInfo> =
        record.store.into_iter().map(|i| (i.app_id, i)).collect();
    // Installed/disabled: always fresh, local only.
    let states = steam
        .dlc_states_with_owned(app_id, &dlc_ids, &owned)
        .await
        .with_context(|| format!("failed to resolve DLC status for app {app_id}"))?;
    let mut dlc_ids = dlc_ids;
    dlc_ids.sort_unstable();
    let mut store = store;
    let entries = dlc_ids.into_iter().map(|id| {
        let info = store.remove(&id);
        DlcEntry {
            app_id: id,
            state: states.iter().find(|s| s.app_id == id).cloned(),
            retired: store_ok.then(|| dlc_is_retired(info.as_ref())),
            store: info,
        }
    });
    Ok(entries
        .filter(|e| dlc_is_listed(e.retired == Some(true), e.state.as_ref(), request.all))
        .collect())
}

/// Result of [`set_dlc_enabled`].
#[derive(Debug, Clone)]
pub struct DlcToggled {
    /// DLC app id and its game's.
    pub changed: Vec<(u32, u32)>,
    pub steam_restarted: bool,
}

/// Turn owned DLC on or off in Steam.
///
/// Each works for itself; failures are reported together at the end.
pub async fn set_dlc_enabled(
    client: &SteamClient,
    app_ids: &[u32],
    enable: bool,
) -> Result<DlcToggled> {
    let verb = if enable { "enable" } else { "disable" };

    // Held across every DLC, so Steam, if one stops it, restarts once at the end.
    let batch = client.lease_steam_files(&[]).await?;
    let mut bases = Vec::with_capacity(app_ids.len());
    let mut failed = Vec::new();
    for &app_id in app_ids {
        match client.dlc_base_manifest(app_id).await {
            Ok((base, manifest)) => bases.push((app_id, base, manifest)),
            Err(error) => failed.push(format!("{app_id}: {error:#}")),
        }
    }
    // Leased together, so play can't start Steam between two edits.
    let manifests: Vec<_> = bases
        .iter()
        .map(|(.., manifest)| manifest.as_path())
        .collect();
    let lease = client.lease_steam_files(&manifests).await?;
    for (app_id, _, manifest) in &bases {
        if let Err(error) = SteamClient::set_dlc_enabled(&lease, manifest, *app_id, enable) {
            failed.push(format!("{app_id}: {error:#}"));
        }
    }
    drop(lease);
    drop(batch);
    let steam_restarted = client.steam_restarted()?;
    if !failed.is_empty() {
        bail!("failed to {verb} DLC {}", failed.join("; "));
    }
    Ok(DlcToggled {
        changed: bases.into_iter().map(|(id, base, _)| (id, base)).collect(),
        steam_restarted,
    })
}

/// No named store item: retired.
fn dlc_is_retired(store: Option<&StoreAppInfo>) -> bool {
    store.is_none_or(|i| i.name.trim().is_empty())
}

/// Store header, else flat CDN path.
fn dlc_image(store: Option<&StoreAppInfo>, id: u32) -> String {
    store
        .and_then(|i| i.assets.header.clone())
        .unwrap_or_else(|| steam_urls::header_url(id))
}

/// Store small capsule, else CDN.
fn dlc_fallback_image(store: Option<&StoreAppInfo>, id: u32) -> String {
    store
        .and_then(|i| i.assets.small_capsule.clone())
        .unwrap_or_else(|| steam_urls::small_capsule_url(id))
}

/// Listed unless retired and untouched.
fn dlc_is_listed(retired: bool, state: Option<&crate::core::models::DlcState>, all: bool) -> bool {
    all || !retired || state.is_some_and(|s| s.owned || s.installed || s.disabled)
}

#[cfg(test)]
mod tests;
