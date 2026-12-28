//! Cross-cutting command helpers shared across command modules.

use crate::app::daemon;

use anyhow::{Context, Result, bail};
use aurelia::core::config::load_launcher_config;
use aurelia::core::config::load_session;
use aurelia::core::config::{load_library_cache, load_library_cache_for};
use aurelia::core::error::{ErrorKind, TypedError};
use aurelia::core::models::{DownloadProgress, DownloadProgressState, DownloadState, LibraryGame};
use aurelia::library::{build_game_library, scan_installed_app_info};
use aurelia::steam_client::{SharedApp, SteamClient};
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

/// Pretty-print JSON to stdout.
pub(crate) fn print_json<T: serde::Serialize + ?Sized>(value: &T) {
    match serde_json::to_string_pretty(value) {
        Ok(s) => cli_println!("{s}"),
        Err(e) => {
            cli_eprintln!("failed serializing JSON output: {e}");
            cli_println!("{{}}");
        }
    }
}

/// Print a JSON value as a single compact line (for NDJSON streams).
pub(crate) fn print_json_line(value: &serde_json::Value) {
    match serde_json::to_string(value) {
        Ok(s) => cli_println!("{s}"),
        Err(_) => cli_println!("{{}}"),
    }
}

/// Version of the `--json` contract.
pub(crate) const JSON_SCHEMA: u32 = 1;

/// Print a `result` event, schema-stamped.
pub(crate) fn print_result_line(mut value: serde_json::Value) {
    value["event"] = "result".into();
    value["schema"] = JSON_SCHEMA.into();
    print_json_line(&value);
}

/// Emit an intermediate NDJSON *event* (progress ticks, login challenges) to
/// **stderr**, keeping stdout reserved for the single terminal result object so
/// a driver like Heroic can `JSON.parse` stdout without scanning for the last
/// value.
pub(crate) fn eprint_json_line(value: &serde_json::Value) {
    match serde_json::to_string(value) {
        Ok(s) => cli_eprintln!("{s}"),
        Err(_) => cli_eprintln!("{{}}"),
    }
}

/// Build a client and restore a persisted session if one exists.
///
/// Inside the daemon this returns a cheap client backed by the **single shared
/// connection** (no logon); only a standalone run actually re-authenticates here.
pub(crate) async fn restored_client() -> Result<SteamClient> {
    if daemon::in_daemon() {
        return Ok(daemon::shared_restored_client().await);
    }
    let mut client = SteamClient::new()?;
    // Surface decrypt/parse failures, don't mask as logged-out.
    let saved = load_session()
        .await
        .context("could not read the stored session")?;
    if saved.refresh_token.is_some() && saved.account_name.is_some() {
        tracing::info!("Restoring Steam session (connecting to Steam) ...");
        match client.restore_session().await {
            Ok(_) => tracing::info!("Restored Steam session from refresh token"),
            Err(e) => {
                tracing::warn!("Stored refresh token failed ({e:#}); run `aurelia login`");
                client.set_restore_error(e);
            }
        }
    }
    Ok(client)
}

/// User argument to SteamID64, CM only.
pub(crate) async fn resolve_user_ident(client: &SteamClient, input: &str) -> Result<u64> {
    use aurelia::steam_client::ident::{Ident, match_friend_name, parse_ident};
    match parse_ident(input)? {
        Ident::SteamId(id) => Ok(id),
        Ident::Me => client.steam_id().ok_or_else(|| {
            TypedError::new(ErrorKind::AuthRequired, "`me` needs a logged-in session").into()
        }),
        Ident::Name(name) => {
            let friends = if daemon::in_daemon() {
                daemon::shared_roster().await
            } else {
                let mut all = client
                    .collect_friends(std::time::Duration::from_secs(3))
                    .await?;
                all.retain(|f| f.is_friend());
                all
            };
            Ok(match_friend_name(&name, &friends)?.steam_id)
        }
    }
}

/// Typed restore failure; unknown kinds mean re-login.
fn restore_failed(
    kind: ErrorKind,
    retry_after: Option<std::time::Duration>,
    reason: &str,
) -> anyhow::Error {
    let kind = if kind == ErrorKind::Unknown {
        ErrorKind::AuthRequired
    } else {
        kind
    };
    TypedError::new(
        kind,
        format!("could not restore the stored session: {reason}"),
    )
    .with_retry_after(retry_after)
    .into()
}

/// Require an authenticated client, erroring out with a helpful message otherwise.
pub(crate) async fn authed_client() -> Result<SteamClient> {
    let client = restored_client().await?;
    if !client.is_authenticated() {
        // The daemon's restore failure explains why better than "not logged in".
        if let Some((kind, retry_after, reason)) = daemon::last_restore_error().await {
            return Err(restore_failed(kind, retry_after, &reason));
        }
        if let Some(e) = client.restore_error() {
            let c = aurelia::core::error::classify(e);
            return Err(restore_failed(c.kind, c.retry_after, &format!("{e:#}")));
        }
        return Err(TypedError::new(
            ErrorKind::AuthRequired,
            "not logged in — run `aurelia login` first",
        )
        .into());
    }
    Ok(client)
}

/// A web session for the web-surface commands (inventory, wallet, market
/// listings): minted off the CM session when one exists, otherwise built from
/// the browser web token stored by `login --web-token` (if unexpired). Only
/// with neither does this error.
pub(crate) async fn web_access() -> Result<aurelia::web::web_session::WebSession> {
    web_access_with(&restored_client().await?).await
}

/// [`web_access`] over an already restored client.
pub(crate) async fn web_access_with(
    client: &SteamClient,
) -> Result<aurelia::web::web_session::WebSession> {
    if client.is_authenticated() {
        return client.web_session().await;
    }
    let session = load_session().await.unwrap_or_default();
    let Some(token) = session
        .web_token
        .as_ref()
        .map(|t| t.expose())
        .filter(|t| !t.trim().is_empty())
    else {
        bail!(
            "not logged in — run `aurelia login` first, or `aurelia login --web-token` for \
             web-only (inventory/wallet/market) access"
        );
    };
    let steam_id = session.steam_id.context(
        "the stored session has a web token but no SteamID — re-run `aurelia login --web-token`",
    )?;
    // 60 s of leeway so a token about to lapse doesn't fail mid-command. Opaque
    // tokens carry no readable expiry; Steam rejects those server-side instead.
    aurelia::web::web_token::check_stored_expiry(token, aurelia::web::web_token::now_unix(), 60)?;
    aurelia::web::web_session::WebSession::new(steam_id, token, None)
}

/// Build the merged owned + installed library.
pub(crate) async fn load_library(client: &mut SteamClient, app: Option<u32>) -> Vec<LibraryGame> {
    let cached = load_library_cache().await.unwrap_or_default();
    let owned = if client.is_authenticated() {
        tracing::info!("Fetching owned games from Steam ...");
        match client.fetch_owned_games().await {
            Ok(games) => {
                tracing::info!("Fetched {} owned games", games.len());
                games
            }
            Err(e) => {
                tracing::warn!("Could not fetch owned games ({e:#}); using cached library");
                // Foreign or unknown cache owns nothing.
                load_library_cache_for(account_steam_id(client).await).await
            }
        }
    } else if !cached.is_empty() {
        cached
    } else {
        // Not logged in to Aurelia (and nothing cached). The Steam client is
        // almost always already signed in on Linux and keeps the whole library
        // on disk, so fall back to reading its caches. This makes `list` show
        // the full library instead of only locally-installed games.
        aurelia::library::local_library::discover_local_owned_games().await
    };
    let installed = scan_installed_app_info(app).await.unwrap_or_default();
    build_game_library(owned, installed, client.steam_id()).games
}

/// Owned apps and app types from the licence list.
pub(crate) async fn load_licensed_library(
    client: &mut SteamClient,
) -> Result<(Vec<LibraryGame>, HashMap<u32, String>)> {
    if !client.is_authenticated() || client.is_offline() {
        bail!("--license needs an authenticated, online session");
    }
    tracing::info!("Reading the licence list from Steam ...");
    let apps = client.fetch_licensed_apps().await?;
    tracing::info!("Licence list grants {} apps", apps.len());
    let types: HashMap<u32, String> = apps
        .iter()
        .filter_map(|a| a.app_type.clone().map(|t| (a.app_id, t)))
        .collect();
    let (own, borrowed): (Vec<_>, Vec<_>) =
        apps.into_iter().partition(|a| a.lender_steamid.is_none());
    let owned = own
        .into_iter()
        .map(|a| aurelia::core::models::OwnedGame {
            app_id: a.app_id,
            name: a.name.unwrap_or_else(|| format!("App {}", a.app_id)),
            playtime_forever_minutes: 0,
            last_played: None,
            local_manifest_ids: HashMap::new(),
            update_available: false,
        })
        .collect();
    let installed = scan_installed_app_info(None).await.unwrap_or_default();
    let mut games = build_game_library(owned, installed, client.steam_id()).games;
    merge_family_shared(
        &mut games,
        borrowed
            .into_iter()
            .map(|a| SharedApp {
                app_id: a.app_id,
                name: a.name.unwrap_or_else(|| format!("App {}", a.app_id)),
                owner_steamid: a.lender_steamid,
                last_played: None,
            })
            .collect(),
    );
    Ok((games, types))
}

/// Signed-in SteamID, else the stored session's.
pub(crate) async fn account_steam_id(client: &SteamClient) -> Option<u64> {
    if let Some(id) = client.steam_id() {
        return Some(id);
    }
    aurelia::core::config::load_session()
        .await
        .ok()
        .and_then(|s| s.steam_id)
}

/// How the account may play a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Licence {
    Owned,
    FamilyShared,
    /// Ticket issued; family status unknown.
    Licensed,
}

/// Steam's word on a licence, gaki's order.
pub(crate) async fn decide_licence<F, T>(
    owned: bool,
    offline: bool,
    app_id: u32,
    family: F,
    ticket: T,
) -> Option<Licence>
where
    F: std::future::Future<Output = Result<Vec<u32>>>,
    T: std::future::Future<Output = Result<()>>,
{
    if owned {
        return Some(Licence::Owned);
    }
    if offline {
        return None;
    }
    let family_known = match family.await {
        Ok(apps) if apps.contains(&app_id) => return Some(Licence::FamilyShared),
        Ok(_) => true,
        Err(e) => {
            tracing::warn!("family sharing lookup failed: {e:#}");
            false
        }
    };
    // Covers never-played free-to-play titles.
    match ticket.await {
        Ok(()) if family_known => Some(Licence::Owned),
        Ok(()) => Some(Licence::Licensed),
        Err(e) => {
            tracing::info!(appid = app_id, "no ownership ticket: {e:#}");
            None
        }
    }
}

/// Why the installed game wants Steam.
pub(crate) async fn steam_wanted(game: &LibraryGame) -> Option<&'static str> {
    let dir = std::path::PathBuf::from(game.install_path.clone()?);
    tokio::task::spawn_blocking(move || aurelia::steam_client::steam_wanted_reason(&dir))
        .await
        .ok()
        .flatten()
}

/// Steam by default: wanted and installed.
pub(crate) async fn steam_by_default(game: &LibraryGame) -> Option<&'static str> {
    let reason = steam_wanted(game).await?;
    aurelia::core::steam_host::host_steam_client_path().map(|_| reason)
}

/// What a want-Steam reason means.
pub(crate) fn steam_wanted_text(reason: &str) -> &'static str {
    match reason {
        "steamstub" => "SteamStub DRM",
        _ => "the Steamworks API",
    }
}

/// Refuse games this account can't play.
pub(crate) async fn require_licence(client: &SteamClient, game: &mut LibraryGame) -> Result<()> {
    let app_id = game.app_id;
    let family = async {
        Ok(client
            .fetch_family_shared_apps()
            .await?
            .into_iter()
            .map(|a| a.app_id)
            .collect())
    };
    let ticket = async {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            client.get_app_ticket(app_id),
        )
        .await
        .context("ownership ticket request timed out")??;
        Ok(())
    };
    match decide_licence(game.is_owned, client.is_offline(), app_id, family, ticket).await {
        Some(Licence::Owned) => {
            game.is_owned = true;
            game.is_family_shared = false;
            Ok(())
        }
        Some(Licence::FamilyShared) => {
            game.is_family_shared = true;
            Ok(())
        }
        // Keep the LastOwner-based flag.
        Some(Licence::Licensed) => Ok(()),
        None => Err(TypedError::new(
            ErrorKind::AccessDenied,
            format!(
                "this Steam account has no licence for {} (app {app_id}), \
                 neither owned nor shared through Steam Family",
                game.name
            ),
        )
        .into()),
    }
}

/// Merge Family-Shared apps into the library. Apps already present (e.g. installed,
/// or surfaced via another path) are flagged as family-shared if not owned; apps not
/// yet present are added as non-installed family-shared entries.
pub(crate) fn merge_family_shared(games: &mut Vec<LibraryGame>, shared: Vec<SharedApp>) {
    for app in shared {
        if aurelia::library::is_ignored_steam_app(app.app_id, &app.name) {
            continue;
        }
        if let Some(existing) = games.iter_mut().find(|g| g.app_id == app.app_id) {
            if !existing.is_owned {
                existing.is_family_shared = true;
            }
            existing.last_played = existing.last_played.or(app.last_played);
            // An installed copy takes its name from the local appmanifest
            if existing.name.starts_with("App ") && !app.name.starts_with("App ") {
                existing.name = app.name;
            }
            continue;
        }
        games.push(LibraryGame {
            app_id: app.app_id,
            name: app.name,
            playtime_forever_minutes: None,
            last_played: app.last_played,
            is_installed: false,
            install_path: None,
            local_manifest_ids: Default::default(),
            update_available: false,
            steam_config_mismatch: false,
            update_queued: false,
            active_branch: "public".to_string(),
            is_owned: false,
            is_family_shared: true,
            online_required: None,
            platform: None,
            from_windows_steam: false,
            size_on_disk: None,
        });
    }
}

pub(crate) async fn find_game(client: &mut SteamClient, app_id: u32) -> Result<LibraryGame> {
    load_library(client, Some(app_id))
        .await
        .into_iter()
        .find(|g| g.app_id == app_id)
        .ok_or_else(|| {
            TypedError::new(
                ErrorKind::NotFound,
                format!("app {app_id} is not in your library"),
            )
            .into()
        })
}

/// Confirm action; honors `--yes`/`--json`.
pub(crate) fn confirm_write(action: &str, prompt: &str, yes: bool, json: bool) -> Result<()> {
    if yes {
        return Ok(());
    }
    if json {
        bail!("refusing to {action} without confirmation — pass `--yes` in --json mode");
    }
    let answer = prompt_line(prompt)?;
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        bail!("aborted");
    }
}

/// Cloud-collections wrapper over [`confirm_write`].
pub(crate) fn confirm_cloud_write(
    action: &str,
    count: usize,
    deletions: usize,
    yes: bool,
    json: bool,
) -> Result<()> {
    confirm_write(
        action,
        &cloud_write_prompt(action, count, deletions),
        yes,
        json,
    )
}

/// Confirmation text, deletions called out.
pub(crate) fn cloud_write_prompt(action: &str, count: usize, deletions: usize) -> String {
    let warn = if deletions > 0 {
        format!(" WARNING: this DELETES {deletions} collection(s) from your Steam account.")
    } else {
        String::new()
    };
    format!("About to {action} {count} collection(s) to your Steam account.{warn} Continue? [y/N] ")
}

/// Human label for a raw EPersonaState value.
pub(crate) fn persona_state_label(state: Option<u32>) -> &'static str {
    match state {
        Some(0) | None => "offline",
        Some(1) => "online",
        Some(2) => "busy",
        Some(3) => "away",
        Some(4) => "snooze",
        Some(5) => "looking to trade",
        Some(6) => "looking to play",
        Some(7) => "invisible",
        Some(_) => "online",
    }
}

pub(crate) fn yesno(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

/// Tracks in-flight installs in this process (the daemon) so `install stop` /
/// `install list` can reach a running download's shared state across the
/// separate forwarded connections that the daemon serves.
pub(crate) static ACTIVE_INSTALLS: OnceLock<Mutex<HashMap<u32, Arc<RwLock<DownloadState>>>>> =
    OnceLock::new();

pub(crate) fn active_installs() -> &'static Mutex<HashMap<u32, Arc<RwLock<DownloadState>>>> {
    ACTIVE_INSTALLS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// RAII handle: registers an install's shared state on construction and removes
/// it on drop, so the registry entry is cleared on success, error, or `?`/abort.
///
/// Dropping the guard also raises the operation's abort flag.
pub(crate) struct InstallGuard {
    app_id: u32,
    state: Arc<RwLock<DownloadState>>,
}

impl InstallGuard {
    /// Register a fresh shared [`DownloadState`].
    pub(crate) fn begin(app_id: u32) -> Result<(Self, Arc<RwLock<DownloadState>>)> {
        let state = Arc::new(RwLock::new(DownloadState::default()));
        let guard = Self::register(app_id, Arc::clone(&state))?;
        Ok((guard, state))
    }

    /// Register `app_id`'s operation
    pub(crate) fn register(app_id: u32, state: Arc<RwLock<DownloadState>>) -> Result<Self> {
        let mut map = active_installs()
            .lock()
            .map_err(|_| anyhow::anyhow!("install registry lock poisoned"))?;
        if map.contains_key(&app_id) {
            bail!(
                "an install/update/verify for app {app_id} is already running, wait for it \
                 or stop it with `aurelia install stop {app_id}`"
            );
        }
        map.insert(app_id, Arc::clone(&state));
        Ok(Self { app_id, state })
    }
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        if let Ok(state) = self.state.read() {
            state.abort_signal.store(true, Ordering::SeqCst);
        }
        if let Ok(mut map) = active_installs().lock() {
            map.remove(&self.app_id);
        }
    }
}

/// Free bytes on the filesystem/drive that `path` lives on, or `None` if it
/// can't be determined (no mounted disk contains the path).
pub(crate) fn available_space_for(path: &std::path::Path) -> Option<u64> {
    aurelia::core::fsutil::available_space(path)
}

/// Format a byte count as a human-readable size (binary units).
/// Percent progress printer; JSON-silent.
pub(crate) fn byte_progress_printer(json: bool) -> impl FnMut(u64, u64) {
    let mut last_pct: i64 = -1;
    move |done: u64, total: u64| {
        if json || total == 0 {
            return;
        }
        let pct = (done.saturating_mul(100) / total) as i64;
        if pct != last_pct {
            last_pct = pct;
            cli_print!(
                "\r  {pct:>3}%  ({} / {})        ",
                human_bytes(done),
                human_bytes(total)
            );
        }
    }
}

pub(crate) fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes == 0 {
        return "0 B".to_string();
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

/// Non-default branch suffix, else empty.
pub(crate) fn branch_suffix(game: &LibraryGame) -> String {
    if game.active_branch != "public" {
        format!(" [{}]", game.active_branch)
    } else {
        String::new()
    }
}

/// Print the final result of a streaming operation (install/verify/update).
pub(crate) fn report_operation(app_id: u32, status: &str, json: bool) {
    if json {
        print_json(&serde_json::json!({ "app_id": app_id, "status": status }));
    }
}

/// Resolve the Steam API language name (e.g. "german", "schinese") to use for
/// user-facing store text: an explicit `--lang` flag wins, else the
/// `aurelia config language` setting, else "english".
pub(crate) async fn resolve_steam_language(flag: Option<String>) -> String {
    if let Some(l) = flag {
        return l;
    }
    if let Some(l) = load_launcher_config().await.ok().and_then(|c| c.language) {
        return l;
    }
    aurelia::core::locale::detect_env_locale()
        .map(|l| aurelia::core::locale::steam_language(&l).to_string())
        .unwrap_or_else(|| "english".to_string())
}

/// Country: flag, config, locale, then US.
pub(crate) async fn resolve_steam_country(flag: Option<String>) -> Result<String> {
    use aurelia::core::locale::{detect_env_locale, normalize_country, steam_country};
    if let Some(raw) = flag {
        return normalize_country(&raw).ok_or_else(|| {
            TypedError::new(
                ErrorKind::InvalidInput,
                format!("invalid country code `{raw}` — use a two-letter ISO code like US or DE"),
            )
            .into()
        });
    }
    if let Some(cc) = load_launcher_config().await.ok().and_then(|c| c.country) {
        return Ok(cc);
    }
    Ok(detect_env_locale()
        .map(|l| steam_country(&l))
        .unwrap_or_else(|| "US".to_string()))
}

/// Best-effort game-name lookup from the offline library cache, for pretty-printing
/// in the `scripts` commands. Returns `None` when the id isn't in the cache.
pub(crate) async fn resolve_game_name(app_id: u32) -> Option<String> {
    load_library_cache().await.ok().and_then(|games| {
        games
            .into_iter()
            .find(|g| g.app_id == app_id)
            .map(|g| g.name)
    })
}

/// Format a Unix timestamp (seconds) as `YYYY-MM-DD HH:MM:SS` (UTC).
pub(crate) fn format_unix_timestamp(secs: u64) -> String {
    let tod = secs % 86_400;
    let (h, m, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    format!(
        "{} {:02}:{:02}:{:02}",
        aurelia::core::time::unix_to_ymd(secs as i64),
        h,
        m,
        s
    )
}

/// Consume a download/verify progress stream, rendering it to the terminal.
/// In JSON mode each update is emitted as a compact NDJSON line (one object per
/// line) on stdout; the caller still prints the final result object afterward.
pub(crate) async fn drive_progress(
    rx: tokio::sync::mpsc::Receiver<DownloadProgress>,
    json: bool,
) -> Result<()> {
    drive_progress_until(rx, json).await.map(|_| ())
}

/// Like [`drive_progress`]; `false` if never completed.
pub(crate) async fn drive_progress_until(
    mut rx: tokio::sync::mpsc::Receiver<DownloadProgress>,
    json: bool,
) -> Result<bool> {
    // De-duplicate identical consecutive JSON events (the reporter ticks on a timer,
    // so it would otherwise repeat e.g. "0/0" lines while a manifest is being fetched).
    let mut last: Option<(u8, u64, u64)> = None;
    let mut rate = RateTracker::new();
    while let Some(p) = rx.recv().await {
        match p.state {
            DownloadProgressState::Queued => {
                rate.reset();
                if json {
                    emit_progress_json("queued", &p, 0.0, None, &mut last);
                } else {
                    cli_println!("Queued ...");
                }
            }
            DownloadProgressState::Downloading
            | DownloadProgressState::Verifying
            | DownloadProgressState::Moving => {
                let (state, label) = match p.state {
                    DownloadProgressState::Verifying => ("verifying", "Verifying"),
                    DownloadProgressState::Moving => ("moving", "Moving"),
                    _ => ("downloading", "Downloading"),
                };
                // Disk reuse isn't network speed.
                let (speed, eta) = rate.sample(
                    p.bytes_downloaded.saturating_sub(p.reused_bytes),
                    p.total_bytes.saturating_sub(p.reused_bytes),
                );
                if json {
                    emit_progress_json(state, &p, speed, eta, &mut last);
                } else {
                    print_progress(label, &p, speed, eta);
                }
            }
            DownloadProgressState::Completed => {
                // The caller emits the terminal result object; nothing more here.
                if !json {
                    cli_println!("\nDone.");
                }
                return Ok(true);
            }
            DownloadProgressState::Failed => {
                if !json {
                    cli_println!();
                }
                let message = format!("operation failed: {}", p.current_file);
                return Err(match p.error_kind {
                    Some(kind) => {
                        anyhow::anyhow!(aurelia::core::error::TypedError::new(kind, message))
                    }
                    None => anyhow::anyhow!(message),
                });
            }
        }
    }
    Ok(false)
}

/// Percentage (one decimal) of `done` out of `total`, 0 when total is unknown.
pub(crate) fn percent_of(done: u64, total: u64) -> f64 {
    if total > 0 {
        ((done as f64 / total as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    }
}

/// Emit one compact NDJSON progress event, skipping it if identical to the last.
/// Reports the whole-app progress (`percent`), the current depot's progress
/// (`depot_percent`), and the transfer rate (`speed_bps`, bytes/sec) and
/// `eta_seconds` (null when not yet estimable).
pub(crate) fn emit_progress_json(
    state: &str,
    p: &DownloadProgress,
    speed_bps: f64,
    eta_seconds: Option<u64>,
    last: &mut Option<(u8, u64, u64)>,
) {
    // Cheap discriminator for the state so we can dedupe (state, overall, depot).
    let state_key = match state {
        "queued" => 0u8,
        "downloading" => 1,
        "verifying" => 2,
        "moving" => 3,
        _ => 4,
    };
    let key = (state_key, p.bytes_downloaded, p.depot_bytes_downloaded);
    if *last == Some(key) {
        return;
    }
    *last = Some(key);

    let value = serde_json::json!({
        "event": "progress",
        "state": state,
        // Whole-app (all depots) progress.
        "bytes_downloaded": p.bytes_downloaded,
        // Part of it verified from disk.
        "reused_bytes": p.reused_bytes,
        // Network bytes still expected, when known up front.
        "fetch_bytes": p.fetch_bytes,
        "total_bytes": p.total_bytes,
        "percent": percent_of(p.bytes_downloaded, p.total_bytes),
        // Current depot progress.
        "depot_id": p.depot_id,
        "depot_bytes_downloaded": p.depot_bytes_downloaded,
        "depot_total_bytes": p.depot_total_bytes,
        "depot_percent": percent_of(p.depot_bytes_downloaded, p.depot_total_bytes),
        // Rate / time remaining (for a download-manager progress bar).
        "speed_bps": speed_bps.round() as u64,
        "eta_seconds": eta_seconds,
        "file": p.current_file,
    });
    // Compact single line of NDJSON on stderr, so stdout keeps only the
    // terminal result object.
    if let Ok(s) = serde_json::to_string(&value) {
        cli_eprintln!("{s}");
    }
}

pub(crate) fn print_progress(
    phase: &str,
    p: &DownloadProgress,
    speed_bps: f64,
    eta_seconds: Option<u64>,
) {
    let overall = percent_of(p.bytes_downloaded, p.total_bytes);
    let rate = format_rate(speed_bps, eta_seconds);
    if p.depot_id != 0 {
        let depot = percent_of(p.depot_bytes_downloaded, p.depot_total_bytes);
        cli_print!(
            "\r{phase}: {overall:5.1}% overall  {}/{} bytes  | depot {}: {depot:5.1}%{rate}   ",
            p.bytes_downloaded,
            p.total_bytes,
            p.depot_id
        );
    } else {
        cli_print!(
            "\r{phase}: {overall:5.1}%  {}/{} bytes{rate}  {}   ",
            p.bytes_downloaded,
            p.total_bytes,
            p.current_file
        );
    }
    let _ = std::io::stdout().flush();
}

/// Tracks the transfer rate across successive progress samples, deriving a lightly
/// smoothed speed (bytes/sec) and an ETA. Used by `drive_progress` so every
/// long-running op (download/verify/move) reports speed and time remaining.
pub(crate) struct RateTracker {
    /// `(time, bytes)` within the window.
    samples: std::collections::VecDeque<(std::time::Instant, u64)>,
    speed_bps: f64,
}

/// Span the speed is averaged over.
const RATE_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);

impl RateTracker {
    pub(crate) fn new() -> Self {
        Self {
            samples: std::collections::VecDeque::new(),
            speed_bps: 0.0,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.samples.clear();
        self.speed_bps = 0.0;
    }

    /// Feed the latest cumulative `bytes` (out of `total`); returns
    /// `(speed_bps, eta_seconds)`, averaged over the last few seconds.
    pub(crate) fn sample(&mut self, bytes: u64, total: u64) -> (f64, Option<u64>) {
        self.sample_at(std::time::Instant::now(), bytes, total)
    }

    pub(crate) fn sample_at(
        &mut self,
        now: std::time::Instant,
        bytes: u64,
        total: u64,
    ) -> (f64, Option<u64>) {
        // A counter reset starts over.
        if self.samples.back().is_some_and(|&(_, b)| bytes < b) {
            self.samples.clear();
        }
        self.samples.push_back((now, bytes));
        // Keep one point older than the window.
        while self.samples.len() > 2 && now.duration_since(self.samples[1].0) >= RATE_WINDOW {
            self.samples.pop_front();
        }
        let (t0, b0) = self.samples[0];
        let dt = now.duration_since(t0).as_secs_f64();
        if dt >= 0.10 {
            self.speed_bps = (bytes - b0) as f64 / dt;
        }
        let eta = if self.speed_bps > 1.0 && total > bytes {
            Some(((total - bytes) as f64 / self.speed_bps).round() as u64)
        } else {
            None
        };
        (self.speed_bps, eta)
    }
}

/// Human-readable ` 12.34 MiB/s  ETA 00:01:23` suffix (empty when no rate yet).
pub(crate) fn format_rate(speed_bps: f64, eta_seconds: Option<u64>) -> String {
    if speed_bps <= 0.0 {
        return String::new();
    }
    let mib = speed_bps / (1024.0 * 1024.0);
    match eta_seconds {
        Some(s) => format!("  {mib:6.2} MiB/s  ETA {}", format_eta(s)),
        None => format!("  {mib:6.2} MiB/s"),
    }
}

/// Format a seconds count as `HH:MM:SS`.
pub(crate) fn format_eta(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

/// Word-wrap text to a maximum line width, preserving existing line breaks.
pub(crate) fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut current = String::new();
        for word in paragraph.split_whitespace() {
            if current.is_empty() {
                current.push_str(word);
            } else if current.chars().count() + 1 + word.chars().count() <= width {
                current.push(' ');
                current.push_str(word);
            } else {
                lines.push(std::mem::take(&mut current));
                current.push_str(word);
            }
        }
        lines.push(current);
    }
    lines
}

pub(crate) fn prompt_line(prompt: &str) -> Result<String> {
    // Write the prompt to stderr so stdout stays clean (important for --json).
    cli_eprint!("{prompt}");
    std::io::stderr().flush().ok();
    // Shared reader keeps buffered stdin intact.
    let input = crate::app::output::read_line_opt_blocking()
        .context("failed reading input")?
        .unwrap_or_default();
    Ok(input.trim().to_string())
}

#[cfg(test)]
mod tests;
