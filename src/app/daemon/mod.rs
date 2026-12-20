//! Persistent session daemon.
//!
//! The per-invocation CLI re-authenticates with Steam on every command, and Steam
//! throttles repeated logons (the `invalid credentials` / `RateLimitExceeded`
//! churn). This module lets **one** long-running `aurelia daemon` process hold a
//! single authenticated Steam session and execute every other `aurelia` command on
//! its behalf, so the whole machine logs on once per daemon lifetime.
//!
//! - [`server`] accepts forwarded commands and runs them against the shared session.
//! - [`client`] is what a normal `aurelia <cmd>` uses to forward itself to a running
//!   daemon (auto-spawning one if needed), transparently relaying stdio + exit code.
//! - The shared session lives in [`DaemonState`]; [`shared_restored_client`] hands
//!   each request a cheap clone-backed [`SteamClient`] over the one live connection.

pub mod client;
mod game_tcp;
pub use game_tcp::issue_game_token;
mod owner;
mod proto;
mod server;
mod stage_sweep;
mod steamworks;
pub use steamworks::JoinTarget;
mod steamworks_apps;
mod steamworks_calls;
mod steamworks_gc;
mod steamworks_http;
mod steamworks_inventory;
mod steamworks_launcher;
#[cfg(test)]
pub use steamworks_launcher::EVENTS as GAME_EVENTS;
pub use steamworks_launcher::LauncherCommand;
mod steamworks_link;
mod steamworks_lobbies;
mod steamworks_screenshots;
mod steamworks_servers;
mod steamworks_sessions;
mod steamworks_stats;
mod steamworks_workshop;
mod transport;

use std::sync::Arc;
use std::sync::OnceLock;
// The roster cache is shared with the (synchronous) friends watcher
use std::sync::RwLock as StdRwLock;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use aurelia::core::error::ErrorKind;
use aurelia::steam_client::{Friend, Roster, SteamClient};

pub use server::run_server;
pub(crate) use server::{begin_drain, draining};

/// The request header the client sends first: the command's argv (including the
/// program name at index 0, so the daemon can `Cli::try_parse_from` it directly).
#[derive(Debug, Serialize, Deserialize)]
struct Header {
    argv: Vec<String>,
    /// Client's canonical config dir.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    config_dir: Option<std::path::PathBuf>,
    /// Client's working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<std::path::PathBuf>,
}

/// This process's canonical config dir.
fn own_config_dir() -> Option<std::path::PathBuf> {
    aurelia::core::config::config_dir()
        .ok()
        .map(|d| transport::canonical(&d))
}

/// Refusal message when config dirs differ.
fn config_dir_mismatch(
    client: Option<&std::path::Path>,
    own: Option<&std::path::Path>,
) -> Option<String> {
    // Old clients send none: accept.
    let (client, own) = (client?, own?);
    if client == own {
        return None;
    }
    Some(format!(
        "this session daemon serves the config directory {}, not {}; set \
         AURELIA_DAEMON_SOCKET to a separate socket or AURELIA_NO_DAEMON=1",
        own.display(),
        client.display()
    ))
}

/// Identity marker a running daemon writes next to its socket so a thin client can tell
/// whether the daemon it is about to use was built from the same binary.
///
/// This is deliberately an out-of-band file, not a socket handshake: the problem case is
/// a daemon from an *older* build that doesn't understand a newly added command, and such
/// a daemon can't answer a new protocol query either. A daemon predating this marker
/// leaves it absent — which the client reads as a mismatch and restarts, exactly the
/// desired behavior. The pid lets the client stop precisely that daemon rather than every
/// `aurelia` process on the machine.
#[derive(Debug, Serialize, Deserialize)]
struct DaemonInfo {
    /// The daemon's compiled crate version (`CARGO_PKG_VERSION`).
    version: String,
    /// The daemon's process id.
    pid: u32,
    /// The daemon binary's identity (mtime + size). The crate version alone misses
    /// a rebuild at the same version, leaving a daemon serving stale code. Absent
    /// on markers from older builds, which clients treat as a mismatch.
    #[serde(default)]
    build_id: Option<String>,
    /// Process the daemon exits with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_pid: Option<u32>,
}

/// This binary's identity: executable mtime and size.
pub(crate) fn current_build_id() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let meta = std::fs::metadata(exe).ok()?;
    let mtime = aurelia::core::time::unix_secs(meta.modified().ok()?)?;
    Some(format!("{mtime}-{}", meta.len()))
}

/// Record this daemon's identity marker. Best-effort — a missing marker just makes
/// clients conservatively restart the daemon.
fn write_daemon_info(owner_pid: Option<u32>) {
    let info = DaemonInfo {
        version: aurelia::core::version::NUMBER.to_string(),
        pid: std::process::id(),
        build_id: current_build_id(),
        owner_pid,
    };
    let path = transport::version_marker_path();
    match serde_json::to_vec(&info) {
        Ok(bytes) => {
            if let Err(e) = aurelia::core::atomic::write_atomic(&path, &bytes) {
                tracing::warn!(
                    "daemon: could not write version marker {}: {e}",
                    path.display()
                );
            }
        }
        Err(e) => tracing::warn!("daemon: could not serialize version marker: {e}"),
    }
}

/// Read the running daemon's identity marker, if present and parseable.
fn read_daemon_info() -> Option<DaemonInfo> {
    // Planted markers could name victims.
    if !transport::location_trusted() {
        return None;
    }
    let bytes = std::fs::read(transport::version_marker_path()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Remove the marker (best-effort) on clean daemon shutdown.
fn clear_daemon_info() {
    let _ = std::fs::remove_file(transport::version_marker_path());
}

/// Process-global daemon session. Present (`Some`) only inside the daemon process;
/// a normal CLI invocation never initializes it, which is how [`in_daemon`]
/// distinguishes the two.
static DAEMON: OnceLock<DaemonState> = OnceLock::new();

/// After a failed session restore, wait at least this long before the next request
/// is allowed to retry. Long enough that a genuinely bad/throttled token can't
/// re-create the per-request logon storm the daemon exists to prevent, short enough
/// that a *transient* failure (CM blip, timeout during a heavy download) self-heals
/// on a later command instead of wedging the daemon until `login --reconnect`.
const RESTORE_RETRY_BACKOFF: Duration = Duration::from_secs(30);

/// How often the background liveness loop probes the shared connection. A dropped
/// socket is otherwise invisible (steam-vent leaves the `Connection` API-usable), so
/// without this the session only heals when a command happens to fail on it.
const LIVENESS_PROBE_INTERVAL: Duration = Duration::from_secs(60);

/// After a failed probe, wait this long and probe once more before reconnecting — a
/// single failure can be a transient hiccup, and a needless reconnect drops a working
/// session and burns a logon.
const LIVENESS_RECHECK_DELAY: Duration = Duration::from_secs(2);

/// Bounds the first `friends` call.
const ANNOUNCE_NAME_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

struct DaemonState {
    slot: RwLock<Slot>,
    /// The shared friends cache. Populated asynchronously by the single watcher task
    /// (see [`DaemonState::spawn_watcher`]) from Steam friend/persona broadcasts, and
    /// read by [`shared_roster`]. An `Arc` so the watcher task can own a handle to the
    /// same map that survives session teardown (the Arc outlives any one watcher).
    roster: Arc<StdRwLock<Roster>>,
    /// Handle to the single in-flight watcher task. Kept so we never spawn a duplicate
    /// watcher while one is still running, and so [`invalidate`](Self::invalidate) can
    /// abort it when the session is torn down. A std `Mutex` (not tokio) because it is
    /// only locked for the instant it takes to inspect/replace the handle, never across
    /// an `.await`.
    watcher: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

struct Slot {
    /// The canonical authenticated client holding the live shared connection.
    client: Option<SteamClient>,
    /// `session.json` mtime the current `client`/failure reflects — so we re-attempt
    /// a restore exactly when the token file changes (e.g. after `login`), rather
    /// than re-logging-on per request (which would re-create the storm).
    session_mtime: Option<SystemTime>,
    /// When the last restore attempt for `session_mtime` failed, if it did. Gates
    /// retries to one per [`RESTORE_RETRY_BACKOFF`]: a transient failure is retried
    /// (and self-heals) once the window elapses, but a persistently failing token is
    /// not retried fast enough to re-create the logon storm. `None` means the last
    /// attempt succeeded or none has been made.
    last_failure: Option<Instant>,
    /// Why the last restore failed.
    last_error: Option<RestoreFailure>,
}

/// A classified restore failure.
#[derive(Clone)]
struct RestoreFailure {
    kind: ErrorKind,
    retry_after: Option<Duration>,
    reason: String,
}

impl Slot {
    /// Record that the restore for the current `mtime` failed: drop any client and
    /// arm the retry backoff. The matching `tracing::warn!` is emitted by the caller
    /// (each failure path has its own message); this only mutates the slot.
    fn record_failure(&mut self, kind: ErrorKind, retry_after: Option<Duration>, reason: String) {
        self.client = None;
        self.last_failure = Some(Instant::now());
        self.last_error = Some(RestoreFailure {
            kind,
            retry_after,
            reason,
        });
    }

    /// Whether the slot already reflects `mtime` and needs no restore attempt now:
    /// either a live client exists, or a recent failure is still within its backoff.
    fn is_current(&self, mtime: Option<SystemTime>) -> bool {
        if self.session_mtime != mtime {
            return false; // token file changed — must re-restore.
        }
        if self.client.is_some() {
            return true; // healthy session already established.
        }
        // No client: retry, unless a failure is still inside the backoff window.
        self.last_failure
            .is_some_and(|at| at.elapsed() < RESTORE_RETRY_BACKOFF)
    }
}

/// Clap-parsed argv is bare `daemon`.
pub(crate) fn is_daemon_argv(cmd: &[String]) -> bool {
    use clap::Parser;
    crate::app::cli::Cli::try_parse_from(cmd).is_ok_and(|c| {
        matches!(
            c.command,
            crate::app::cli::Command::Daemon { command: None, .. }
        )
    })
}

/// Pass a purchase decision on.
pub fn decide_microtxn(
    order_id: u64,
    authorized: bool,
) -> anyhow::Result<aurelia::steam_client::microtxn::MicroTxnRequest> {
    steamworks::microtxn_decide(&server::steamworks_router(), order_id, authorized)
}

/// Events of one game for a launcher.
pub fn attach_launcher(
    app_id: u32,
) -> (u64, tokio::sync::mpsc::UnboundedReceiver<serde_json::Value>) {
    server::steamworks_router().launchers.attach(app_id)
}

/// Takes the overlay away again.
pub fn detach_launcher(app_id: u32, id: u64) {
    let router = server::steamworks_router();
    if router.launchers.detach(id) {
        for command in [
            LauncherCommand::Hidden,
            LauncherCommand::Capable { overlay: false },
        ] {
            router.push_from_launcher(app_id, &command);
        }
    }
}

/// Carries out one launcher line.
pub async fn launcher_command(
    app_id: u32,
    id: u64,
    command: &LauncherCommand,
) -> anyhow::Result<()> {
    use steamworks::Backend;
    if let LauncherCommand::Invite { friend, lobby } = *command {
        let backend = steamworks::DaemonBackend;
        return backend.lobby_invite(app_id, lobby, friend).await;
    }
    let router = server::steamworks_router();
    if let LauncherCommand::Capable { overlay } = command {
        router.launchers.set_overlay(id, *overlay);
    }
    router.push_from_launcher(app_id, command);
    Ok(())
}

/// Tell running games to join.
pub fn join_running_game(app_id: u32, friend: u64, target: &JoinTarget) -> usize {
    steamworks::join_running(&server::steamworks_router(), app_id, friend, target)
}

/// Whether this process is the daemon (vs. a thin client / standalone run).
pub fn in_daemon() -> bool {
    DAEMON.get().is_some()
}

fn init_state() -> &'static DaemonState {
    DAEMON.get_or_init(|| DaemonState {
        slot: RwLock::new(Slot {
            client: None,
            session_mtime: None,
            last_failure: None,
            last_error: None,
        }),
        roster: Arc::new(StdRwLock::new(Roster::new())),
        watcher: std::sync::Mutex::new(None),
    })
}

async fn session_mtime() -> Option<SystemTime> {
    let path = aurelia::core::config::session_path().ok()?;
    tokio::fs::metadata(&path).await.ok()?.modified().ok()
}

impl DaemonState {
    /// Ensure the shared session reflects the current `session.json`. Restores when
    /// the token file appears or changes; otherwise a no-op (no per-request logon)
    /// while a live session exists. A failed restore is retried on a later request
    /// once [`RESTORE_RETRY_BACKOFF`] has elapsed, so a transient drop self-heals
    /// without re-creating the logon storm.
    async fn ensure_session(&self) {
        let mtime = session_mtime().await;
        {
            let s = self.slot.read().await;
            if s.is_current(mtime) {
                return;
            }
        }
        let mut s = self.slot.write().await;
        // Re-check under the write lock (another task may have just restored).
        if s.is_current(mtime) {
            return;
        }

        // No session file: logged out, nothing to restore.
        if mtime.is_none() {
            s.client = None;
            s.last_failure = None;
            s.last_error = None;
            s.session_mtime = None;
            return;
        }

        match SteamClient::new() {
            Ok(mut client) => match client.restore_session().await {
                Ok(_) if client.is_authenticated() => {
                    tracing::info!("daemon: shared Steam session established");
                    s.client = Some(client);
                    s.last_failure = None;
                    s.last_error = None;
                    // Rebind watcher to the new connection.
                    self.spawn_watcher(s.client.as_ref().unwrap());
                    resend_games_played(s.client.as_ref().unwrap());
                }
                Ok(_) => {
                    tracing::warn!("daemon: session restore did not authenticate");
                    s.record_failure(
                        ErrorKind::AuthRequired,
                        None,
                        "session restore did not authenticate".to_string(),
                    );
                }
                Err(e) => {
                    tracing::warn!("daemon: could not restore shared session: {e:#}");
                    let c = aurelia::core::error::classify(&e);
                    s.record_failure(c.kind, c.retry_after, format!("{e:#}"));
                }
            },
            Err(e) => {
                tracing::warn!("daemon: could not build Steam client: {e:#}");
                s.record_failure(
                    ErrorKind::Unknown,
                    None,
                    format!("could not build Steam client: {e:#}"),
                );
            }
        }
        // Restore rewrites session.json; stamp afterwards.
        s.session_mtime = session_mtime().await.or(mtime);
    }

    /// Spawn the background friends watcher on `client`, replacing any previous one.
    ///
    /// The watcher runs forever against the client's connection, populating the shared
    /// [`roster`](Self::roster) from Steam friend/persona broadcasts, and returns only
    /// when that connection's streams end (i.e. the session died).
    ///
    /// Each restore opens a new connection.
    fn spawn_watcher(&self, client: &SteamClient) {
        let mut guard = self.watcher.lock().unwrap();
        if let Some(old) = guard.take() {
            old.abort();
        }
        // Old roster may be another account.
        self.roster.write().unwrap().clear();
        // Both the client (cheap Arc-backed clone over the shared connection) and the
        // roster Arc are moved into the task so it can outlive this call.
        let client = client.clone();
        let roster = Arc::clone(&self.roster);
        let handle = tokio::spawn(async move {
            let auth = client.run_auth_ticket_watcher();
            let purchases = client.run_microtxn_watcher(|request| {
                steamworks::microtxn_arrived(&server::steamworks_router(), &request);
            });
            let friends = async {
                let watcher = client.run_friends_watcher(roster);
                tokio::pin!(watcher);
                tokio::select! {
                    biased;
                    res = &mut watcher => res,
                    res = purchases => {
                        if let Err(e) = res {
                            tracing::warn!("daemon: purchase watcher exited: {e:#}");
                        }
                        // Friends watcher decides the end.
                        watcher.await
                    }
                }
            };
            tokio::pin!(auth, friends);
            // Auth subscribes before friends drain.
            let outcome = tokio::select! {
                biased;
                res = &mut auth => {
                    if let Err(e) = res {
                        tracing::warn!("daemon: auth ticket watcher exited: {e:#}");
                    }
                    friends.await
                }
                res = &mut friends => res,
            };
            match outcome {
                Ok(aurelia::steam_client::WatcherEnd::LoggedOff(eresult)) => {
                    tracing::warn!(
                        eresult,
                        "daemon: Steam ended the shared session; reconnecting on next command"
                    );
                    if let Some(session) = client.connection().map(|c| c.session_id()) {
                        init_state().drop_session(session).await;
                    }
                }
                Ok(aurelia::steam_client::WatcherEnd::StreamsClosed) => {}
                Err(e) => tracing::warn!("daemon: friends watcher exited: {e:#}"),
            }
        });
        tracing::info!("daemon: friends watcher started");
        *guard = Some(handle);
    }

    /// Announce, then wait for persona names.
    async fn announce_and_await_names(&self) {
        let client = self.slot.read().await.client.clone();
        let Some(client) = client else { return };
        let fresh = client.announced_persona().is_none();
        if let Err(e) = client.announce_configured_presence().await {
            tracing::warn!("could not announce presence: {e:#}");
            return;
        }
        if !fresh || client.announced_persona().is_none() {
            return;
        }
        // Watcher folds the reply in.
        let deadline = tokio::time::Instant::now() + ANNOUNCE_NAME_WAIT;
        while tokio::time::Instant::now() < deadline {
            let unnamed = self
                .roster
                .read()
                .unwrap()
                .values()
                .any(|f| f.is_friend() && f.persona_name.is_none());
            if !unnamed {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }

    /// Drop the session if still `session_id`.
    ///
    /// Lazy: the next command reconnects, not the liveness loop.
    async fn drop_session(&self, session_id: i32) {
        let current = {
            let s = self.slot.read().await;
            s.client
                .as_ref()
                .and_then(|c| c.connection())
                .map(|c| c.session_id())
        };
        if current == Some(session_id) {
            self.invalidate().await;
        }
    }

    /// Drop the shared session and clear the failure backoff so the next
    /// [`ensure_session`] re-attempts immediately (used after login/logout). Also tears
    /// down the friends watcher and empties the roster: the watcher is bound to the dead
    /// connection, so a reconnect must start a fresh one over the new connection rather
    /// than leave a defunct task and stale friends data behind.
    async fn invalidate(&self) {
        let mut s = self.slot.write().await;
        s.client = None;
        s.last_failure = None;
        s.last_error = None;
        s.session_mtime = None;
        // Abort the watcher bound to the now-dead connection and drop its handle so the
        // next `ensure_session` spawns a fresh one. (A held std lock, but no `.await`
        // occurs while it is held.)
        if let Some(handle) = self.watcher.lock().unwrap().take() {
            handle.abort();
        }
        // Clear stale friends data so a read between teardown and the next watcher's
        // first broadcast doesn't return friends from the previous session.
        self.roster.write().unwrap().clear();
    }

    /// Periodically verify the shared connection is still alive and re-establish it if
    /// not. steam-vent leaves a `Connection` usable in its API after the socket dies,
    /// so a dropped session is otherwise invisible until a command fails on it. On a
    /// confirmed-dead connection this re-establishes the session in the background so
    /// the next command doesn't have to eat the failure first. Never returns.
    async fn liveness_loop(&self) {
        loop {
            tokio::time::sleep(LIVENESS_PROBE_INTERVAL).await;

            // Healthy, or nothing to probe — wait for the next tick.
            if self.probe_once().await {
                continue;
            }
            // One failure can be a transient hiccup; confirm before paying for a
            // reconnect (which drops a possibly-fine session and burns a logon).
            tokio::time::sleep(LIVENESS_RECHECK_DELAY).await;
            if self.probe_once().await {
                continue;
            }

            tracing::warn!("daemon: shared session failed liveness probe; reconnecting");
            self.invalidate().await;
            self.ensure_session().await;
        }
    }

    /// Probe the current shared connection once. Returns `true` when it is healthy
    /// **or** there is no session to probe (nothing to do); `false` only when a
    /// live-looking session failed the probe and should be re-established.
    async fn probe_once(&self) -> bool {
        // Snapshot the (cheap, Arc-backed) client so the probe doesn't hold the lock.
        let client = self.slot.read().await.client.clone();
        match client {
            Some(client) => client.probe_alive().await.is_ok(),
            None => true,
        }
    }
}

/// Re-report running games after reconnect.
fn resend_games_played(client: &SteamClient) {
    let client = client.clone();
    tokio::spawn(async move {
        let games = &aurelia::steam_client::playing::GAMES;
        if let Err(e) = games.lock().await.resend(&client).await {
            tracing::warn!("daemon: could not re-report games played: {e:#}");
        }
    });
}

/// Why the daemon's last restore failed.
pub async fn last_restore_error() -> Option<(ErrorKind, Option<Duration>, String)> {
    let state = DAEMON.get()?;
    let failure = state.slot.read().await.last_error.clone()?;
    Some((failure.kind, failure.retry_after, failure.reason))
}

/// Tell stand-in launches our socket.
pub fn publish_socket_path() {
    #[cfg(target_os = "linux")]
    {
        let path = std::path::PathBuf::from(transport::endpoint());
        aurelia::launch::steamworks_overlay::set_daemon_socket(path);
    }
}

/// Live client without a restore.
async fn current_client() -> Option<SteamClient> {
    DAEMON.get()?.slot.read().await.client.clone()
}

/// Daemon-side replacement for `restored_client()`: returns a client backed by the
/// shared connection (no logon) when a session exists, or an unauthenticated client
/// otherwise (so `authed_client()` then reports "not logged in" as usual).
pub async fn shared_restored_client() -> SteamClient {
    let state = init_state();
    state.ensure_session().await;
    let slot = state.slot.read().await;
    match slot.client.as_ref().and_then(|c| c.connection().cloned()) {
        Some(connection) => SteamClient::from_shared(connection),
        None => SteamClient::new().expect("SteamClient::new is infallible"),
    }
}

/// Every roster entry, own persona included.
pub async fn shared_full_roster() -> Vec<Friend> {
    let state = init_state();
    state.ensure_session().await;
    state.announce_and_await_names().await;
    let roster = state.roster.read().unwrap();
    roster.values().cloned().collect()
}

/// The daemon's shared friends list: every actual friend (`relationship == 3`) in the
/// roster cache, sorted by persona name (those without a name last) then steam id.
///
/// Ensures the shared session — and therefore the background watcher — is running, but
/// the roster is populated **asynchronously**: the watcher fills it as Steam pushes the
/// friends list and persona states over the connection. A call made immediately after
/// the daemon (re)establishes a session may therefore return an empty or partial list
/// until those broadcasts arrive; a slightly later call returns the full roster.
pub async fn shared_roster() -> Vec<Friend> {
    let mut friends: Vec<Friend> = shared_full_roster()
        .await
        .into_iter()
        .filter(Friend::is_friend)
        .collect();
    // Stable, predictable ordering for callers/CLI output: by name (unnamed entries —
    // personas not yet received — sort last), tie-broken by the always-present steam id.
    friends.sort_by(|a, b| match (&a.persona_name, &b.persona_name) {
        (Some(x), Some(y)) => x.cmp(y).then(a.steam_id.cmp(&b.steam_id)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.steam_id.cmp(&b.steam_id),
    });
    friends
}

/// Snapshot of the daemon's shared session, for `login --health` / `--reconnect`.
#[derive(Debug, Default)]
pub struct SessionStatus {
    pub authenticated: bool,
    pub account: Option<String>,
    pub steam_id: Option<u64>,
    /// Whether a browser web token is stored (`login --web-token`) — the
    /// web-surface commands work even when `authenticated` is false.
    pub web_token: bool,
}

async fn status_from_slot(slot: &Slot) -> SessionStatus {
    // Identity comes from the persisted session file, not only the live slot:
    // a web-token-only sign-in (`login --web-token`) has no CM session to hold
    // a client, but its account/SteamID must still be reported (drivers like
    // Heroic use `--health` to show who is signed in).
    let persisted = aurelia::core::config::load_session().await.ok();
    let account = persisted.as_ref().and_then(|s| s.account_name.clone());
    let persisted_steam_id = persisted.as_ref().and_then(|s| s.steam_id);
    let web_token = persisted
        .as_ref()
        .is_some_and(|s| s.web_token.as_ref().is_some_and(|t| !t.is_empty()));

    match &slot.client {
        Some(client) => SessionStatus {
            authenticated: true,
            account,
            steam_id: client.steam_id().or(persisted_steam_id),
            web_token,
        },
        None => SessionStatus {
            authenticated: false,
            account,
            steam_id: persisted_steam_id,
            web_token,
        },
    }
}

/// Report the shared session's health, (re)establishing it from the stored token if
/// that hasn't been tried yet — but never re-logging-on a session that is already up
/// or a token already known to be bad.
pub async fn session_status() -> SessionStatus {
    status_after(false).await
}

/// Force the shared session to be torn down and re-established from the stored token
/// (e.g. after the live connection dropped). Returns the resulting status.
pub async fn force_reconnect() -> SessionStatus {
    status_after(true).await
}

/// Optionally invalidate, then report health.
async fn status_after(invalidate: bool) -> SessionStatus {
    let state = init_state();
    if invalidate {
        state.invalidate().await;
    }
    state.ensure_session().await;
    let slot = state.slot.read().await;
    status_from_slot(&slot).await
}

/// After a `login`/`logout` command, refresh the shared session immediately so the
/// next request sees the new (or cleared) token without waiting on a file-mtime tick.
/// `login --health` (read-only) and `login --reconnect` (handles its own refresh) are
/// excluded so a status check never triggers a re-logon.
async fn maybe_refresh_after(argv: &[String]) {
    if argv.iter().any(|a| a == "--health" || a == "--reconnect") {
        return;
    }
    let touches_session = argv.iter().any(|a| a == "login" || a == "logout");
    if let Some(state) = DAEMON.get().filter(|_| touches_session) {
        state.invalidate().await;
        state.ensure_session().await;
    }
}

#[cfg(test)]
mod tests;
