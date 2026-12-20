//! Daemon server: accept forwarded commands and run them against the shared session.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use super::transport::{self, Listener};
use super::{Header, proto, steamworks};
use crate::app::output::{OutChunk, OutputCtx, Stream};

/// Number of forwarded commands currently running, so the upgrade watcher only
/// restarts the daemon while it is idle (never mid-request).
static INFLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Set once shutdown starts; refuses requests.
static DRAINING: AtomicBool = AtomicBool::new(false);

/// Unix seconds of last request activity.
static LAST_ACTIVITY: AtomicU64 = AtomicU64::new(0);

fn touch_activity() {
    LAST_ACTIVITY.store(aurelia::core::time::now_unix(), Ordering::SeqCst);
}

/// Increments [`INFLIGHT`] for its lifetime; decrements on drop (covers `?` early
/// returns in [`handle`]).
struct InflightGuard;

impl InflightGuard {
    fn new() -> Self {
        INFLIGHT.fetch_add(1, Ordering::SeqCst);
        touch_activity();
        Self
    }
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        INFLIGHT.fetch_sub(1, Ordering::SeqCst);
        touch_activity();
    }
}

/// `(mtime, len)` of the running executable, used to detect an on-disk upgrade.
///
/// After a rebuild replaces the binary, Linux reports `current_exe()` with a
/// ` (deleted)` suffix; stripping it makes the stat hit the *new* binary at the
/// original path, which is exactly the change this watcher exists to detect.
fn exe_signature() -> Option<(SystemTime, u64)> {
    let exe = std::env::current_exe().ok()?;
    let exe = match exe.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(stripped) => std::path::PathBuf::from(stripped),
        None => exe,
    };
    let meta = std::fs::metadata(&exe).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// Watch the daemon's own binary; when it changes on disk (an `aurelia` upgrade)
/// exit once idle so the next forwarded command auto-spawns a daemon running the
/// new code. Without this a long-lived daemon keeps serving stale code — e.g. it
/// would reject a newly added subcommand with "unrecognized subcommand".
async fn watch_for_upgrade(startup: Option<(SystemTime, u64)>) {
    let Some(startup) = startup else { return };
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let changed = exe_signature().is_some_and(|current| current != startup);
        // Detached moves outlive their request.
        if changed && INFLIGHT.load(Ordering::SeqCst) == 0 && unsafe_to_stop() == 0 {
            tracing::info!(
                "daemon: binary changed on disk; exiting so the next command starts a \
                 fresh daemon"
            );
            shut_down();
        }
    }
}

/// Clear marker and socket, then exit.
fn shut_down() -> ! {
    super::clear_daemon_info();
    transport::remove_endpoint();
    std::process::exit(0);
}

/// Idle timeout: env, else config.
async fn idle_timeout() -> Option<Duration> {
    let minutes = match std::env::var("AURELIA_DAEMON_IDLE_TIMEOUT") {
        Ok(v) => v.trim().parse::<u64>().ok(),
        Err(_) => aurelia::core::config::load_launcher_config()
            .await
            .ok()
            .map(|c| c.daemon_idle_timeout_mins),
    };
    minutes_to_timeout(minutes?)
}

/// Minutes to duration; 0 is off.
fn minutes_to_timeout(minutes: u64) -> Option<Duration> {
    (minutes > 0).then(|| Duration::from_secs(minutes.saturating_mul(60)))
}

/// Whether an idle daemon should exit.
fn idle_expired(last: u64, now: u64, timeout: Duration, busy: bool) -> bool {
    !busy && now.saturating_sub(last) >= timeout.as_secs()
}

/// Requests, installs or games still active.
fn busy() -> bool {
    INFLIGHT.load(Ordering::SeqCst) > 0
        || unsafe_to_stop() > 0
        || !aurelia::compat::running::list().is_empty()
}

/// Installs plus moves and swaps running.
fn unsafe_to_stop() -> usize {
    let installs = crate::app::commands::common::active_installs()
        .lock()
        .map_or(1, |map| map.len());
    installs + aurelia::core::shutdown::critical()
}

/// Whether a shutdown is under way.
pub(crate) fn draining() -> bool {
    DRAINING.load(Ordering::SeqCst)
}

/// What a drain still waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DrainStatus {
    /// Installs told to stop.
    pub(crate) installs: usize,
    /// Moves or swaps finishing first.
    pub(crate) critical: usize,
}

/// Stop at safe points, then exit.
///
/// Installs pause after their current chunk.
/// Moves and stage swaps finish first.
pub(crate) fn begin_drain() -> DrainStatus {
    let installs: Vec<_> = crate::app::commands::common::active_installs()
        .lock()
        .map(|map| map.values().cloned().collect())
        .unwrap_or_default();
    let status = DrainStatus {
        installs: installs.len(),
        critical: aurelia::core::shutdown::critical(),
    };
    if DRAINING.swap(true, Ordering::SeqCst) {
        return status;
    }
    tracing::info!(
        "daemon: shutting down after {} install(s) and {} move(s)",
        status.installs,
        status.critical
    );
    for state in installs {
        if let Ok(state) = state.read() {
            state.abort_signal.store(true, Ordering::SeqCst);
        }
    }
    tokio::spawn(async {
        // First sleep lets the reply out.
        loop {
            tokio::time::sleep(DRAIN_POLL).await;
            if unsafe_to_stop() == 0 {
                break;
            }
        }
        tracing::info!("daemon: safe to stop; exiting");
        shut_down();
    });
    status
}

/// How often a drain rechecks.
const DRAIN_POLL: Duration = Duration::from_millis(200);

/// Exit after the configured idle time.
async fn watch_for_idle() {
    let mut logged = None;
    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;
        // Re-read: config changes apply live.
        let timeout = idle_timeout().await;
        if timeout != logged {
            match timeout {
                Some(t) => tracing::info!("daemon: exits after {}s idle", t.as_secs()),
                None => tracing::info!("daemon: idle timeout off"),
            }
            logged = timeout;
        }
        let Some(timeout) = timeout else { continue };
        let busy = busy();
        if busy {
            touch_activity();
        }
        if idle_expired(
            LAST_ACTIVITY.load(Ordering::SeqCst),
            aurelia::core::time::now_unix(),
            timeout,
            busy,
        ) {
            tracing::info!("daemon: idle for {}s; exiting", timeout.as_secs());
            begin_drain();
            return;
        }
    }
}

/// Drain once the owner exits.
async fn watch_owner(pid: u32) {
    tracing::info!("daemon: exits with pid {pid}; idle timeout off");
    let exited = tokio::task::spawn_blocking(move || super::owner::wait_for_exit(pid))
        .await
        .unwrap_or(false);
    if exited {
        tracing::info!("daemon: owner {pid} exited; shutting down");
        begin_drain();
    } else {
        tracing::warn!("daemon: cannot watch pid {pid}; using idle timeout");
        watch_for_idle().await;
    }
}

/// Run the daemon: bind the local endpoint, then serve forwarded commands against
/// the shared session until killed. Never returns under normal operation.
///
/// Binding happens **before** the initial session restore so the daemon is reachable
/// immediately — the (possibly slow, or failing) logon runs in the background and
/// blocks only the first command that actually needs auth, not startup.
pub async fn run_server(owner_pid: Option<u32>) -> Result<()> {
    // Don't start a second daemon: if one is already listening, exit cleanly. This
    // also makes the thin-client auto-spawn race-safe (many clients may spawn at
    // once; the losers detect the winner and bow out).
    if transport::connect().await.is_ok() {
        tracing::info!("an aurelia daemon is already running; exiting");
        return Ok(());
    }

    let mut listener = match Listener::bind().await {
        Ok(listener) => listener,
        // Lost a bind race with a concurrently-started daemon — fine if one is up.
        Err(_) if transport::connect().await.is_ok() => {
            tracing::info!("another daemon won the bind race; exiting");
            return Ok(());
        }
        Err(e) => {
            return Err(e).with_context(|| {
                format!("failed to bind daemon endpoint {}", transport::endpoint())
            });
        }
    };
    tracing::info!("aurelia daemon listening on {}", transport::endpoint());
    super::publish_socket_path();
    // Windows DLLs connect here.
    match super::game_tcp::start().await {
        Ok(addr) => tracing::info!("stand-in DLL listener on {addr}"),
        Err(e) => tracing::warn!("daemon: no stand-in DLL listener: {e:#}"),
    }
    aurelia::launch::stand_in_dll::set_token_issuer(super::game_tcp::issue_game_token);

    // Record our version + pid so a differently-versioned thin client can detect the
    // mismatch and restart us instead of forwarding a command our CLI can't parse.
    super::write_daemon_info(owner_pid);

    // Establish the shared session in the background (one logon if a token exists),
    // then keep it alive: the liveness loop reconnects if the socket later dies.
    // Stable ID: respawns replace only us.
    if let Ok(dir) = aurelia::core::config::config_dir() {
        aurelia::steam_client::connection::use_stable_logon_id(&format!(
            "{}|{}",
            dir.display(),
            transport::endpoint()
        ));
    }
    let state = super::init_state();
    tokio::spawn(async move {
        state.ensure_session().await;
        auto_resume_installs().await;
        super::stage_sweep::sweep_loop().await;
    });
    tokio::spawn(async move { state.liveness_loop().await });

    // Self-restart on binary upgrade so the daemon never serves stale code.
    tokio::spawn(watch_for_upgrade(exe_signature()));
    touch_activity();
    match owner_pid {
        // Owner link replaces idle timeout
        Some(pid) => tokio::spawn(watch_owner(pid)),
        None => tokio::spawn(watch_for_idle()),
    };

    loop {
        match listener.next().await {
            Ok(stream) => {
                let peer_pid = transport::peer_pid(&stream);
                tokio::spawn(async move {
                    if let Err(e) = handle(stream, peer_pid).await {
                        tracing::warn!("daemon: request failed: {e:#}");
                    }
                });
            }
            Err(e) => tracing::warn!("daemon: accept error: {e:#}"),
        }
    }
}

/// Resume interrupted installs when configured.
async fn auto_resume_installs() {
    use aurelia::library::backlog;
    let auto = aurelia::core::config::load_launcher_config()
        .await
        .is_ok_and(|c| c.install_resume == backlog::InstallResume::Auto);
    if !auto {
        return;
    }
    super::stage_sweep::forget_steam_finished().await;
    let ids = match backlog::load() {
        Ok(entries) => backlog::auto_resumable(&entries),
        Err(e) => {
            tracing::warn!("daemon: install backlog unreadable: {e:#}");
            return;
        }
    };
    if ids.is_empty() {
        return;
    }
    tracing::info!(
        "daemon: auto-resuming {} interrupted install(s): {ids:?}",
        ids.len()
    );
    // Counts as busy for upgrade restarts.
    let _busy = InflightGuard::new();
    // No client: discard output, stdin at EOF.
    let (out_tx, _) = tokio::sync::mpsc::unbounded_channel();
    let (_, in_rx) = tokio::sync::mpsc::unbounded_channel();
    let resume = crate::app::commands::resume_entries(&ids, true, false, true);
    if let Err(e) = crate::app::output::scoped(OutputCtx::new(out_tx, in_rx, None), resume).await {
        tracing::warn!("daemon: auto-resume: {e:#}");
    }
}

/// The write half of a connection, shared between the exit-frame writer and the
/// background stdout/stderr pump.
use proto::SharedWriter;

/// Parse the argv header frame.
fn parse_header(channel: u8, payload: &[u8]) -> Result<Header> {
    anyhow::ensure!(channel == proto::C_HEADER, "expected a header frame first");
    let header: Header = serde_json::from_slice(payload).context("malformed request header")?;
    Ok(header)
}

/// Steamworks backend and push router.
type Steamworks = (
    std::sync::Arc<steamworks::DaemonBackend>,
    std::sync::Arc<steamworks::Router>,
);

/// Shared backend; starts the event pump.
fn steamworks_backend() -> &'static Steamworks {
    static SW: std::sync::OnceLock<Steamworks> = std::sync::OnceLock::new();
    SW.get_or_init(|| {
        let backend = std::sync::Arc::new(steamworks::DaemonBackend);
        let router = std::sync::Arc::new(steamworks::Router::default());
        tokio::spawn(steamworks::pump_events(backend.clone(), router.clone()));
        tokio::spawn(super::steamworks_link::pump_queues(backend.clone()));
        (backend, router)
    })
}

/// Serve one admitted game.
pub(super) async fn serve_game<R, W>(
    reader: R,
    writer: SharedWriter<W>,
    hello: &[u8],
    admit: steamworks::Admit,
) -> Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    // Game stays busy while connected.
    let _inflight = InflightGuard::new();
    let (backend, router) = steamworks_backend();
    steamworks::serve(
        reader,
        writer,
        hello,
        admit,
        backend.clone(),
        router.clone(),
    )
    .await
}

/// Router of connected games.
pub(crate) fn steamworks_router() -> std::sync::Arc<steamworks::Router> {
    steamworks_backend().1.clone()
}

/// New work is refused once draining.
fn refuse_while_draining(argv: &[String]) -> Option<String> {
    (draining() && !is_drain_argv(argv)).then(|| {
        "the aurelia daemon is shutting down; run the command again in a moment".to_string()
    })
}

/// Whether `argv` is `daemon drain`.
fn is_drain_argv(argv: &[String]) -> bool {
    use clap::Parser;
    crate::app::cli::Cli::try_parse_from(argv).is_ok_and(|cli| {
        matches!(
            cli.command,
            crate::app::cli::Command::Daemon {
                command: Some(crate::app::cli::DaemonCommand::Drain),
                ..
            }
        )
    })
}

/// Print a config-dir refusal; exit 2.
fn report_refusal(argv: &[String], message: &str) -> i32 {
    use clap::Parser;
    let json = crate::app::cli::Cli::try_parse_from(argv).is_ok_and(|c| c.json);
    if json {
        crate::app::commands::print_json_line(&serde_json::json!({
            "error": message,
            "type": aurelia::core::error::ErrorKind::InvalidInput,
        }));
    } else {
        crate::cli_eprintln!("Error: {message}");
    }
    2
}

/// Spawn the pump that forwards captured stdout/stderr chunks to the socket. Ends
/// when `out_tx` (held by the running command's [`OutputCtx`]) is dropped.
fn spawn_output_pump<W>(
    writer: SharedWriter<W>,
    mut out_rx: mpsc::UnboundedReceiver<OutChunk>,
) -> tokio::task::JoinHandle<()>
where
    W: AsyncWrite + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        while let Some(chunk) = out_rx.recv().await {
            let ch = match chunk.stream {
                Stream::Stdout => proto::C_STDOUT,
                Stream::Stderr => proto::C_STDERR,
            };
            if proto::send_frame(&writer, ch, &chunk.bytes).await.is_err() {
                break;
            }
        }
    })
}

/// Spawn the pump that forwards client stdin frames to the command's stdin.
///
/// The task returns only when the client's connection actually drops (socket closed
/// or errored) — the caller treats that as a disconnect and aborts the command. A
/// clean stdin-EOF frame instead just drops the stdin sender (signalling EOF to the
/// command) while the connection, and thus disconnect detection, stays live.
fn spawn_stdin_pump<R>(
    mut reader: R,
    in_tx: mpsc::UnboundedSender<Vec<u8>>,
) -> tokio::task::JoinHandle<()>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut in_tx = Some(in_tx);
        loop {
            match proto::read_frame(&mut reader).await {
                Ok(Some((proto::C_STDIN, data))) => {
                    // Once the command drops its stdin receiver, stop forwarding but
                    // keep watching the socket so a later disconnect is still caught.
                    if let Some(tx) = in_tx.as_ref()
                        && tx.send(data).is_err()
                    {
                        in_tx = None;
                    }
                }
                // Client is done sending stdin but stays connected: signal EOF to the
                // command by dropping the sender, and keep watching the socket.
                Ok(Some((proto::C_STDIN_EOF, _))) => in_tx = None,
                // Connection dropped — the client is gone.
                Ok(None) | Err(_) => break,
                Ok(Some(_)) => {} // ignore unexpected channels
            }
        }
    })
}

/// Whether this request also receives the daemon's own output: a verbose `play`,
/// where background session activity (reconnects, liveness) helps diagnose a launch.
fn watches_daemon(argv: &[String]) -> bool {
    use clap::Parser;

    crate::app::cli::Cli::try_parse_from(argv).is_ok_and(|cli| {
        cli.verbose > 0 && matches!(cli.command, crate::app::cli::Command::Play { .. })
    })
}

/// Build the request's output relay: the requester's `-v` count (parsed from its
/// argv) and a sink feeding the captured-output channel.
fn output_relay(
    argv: &[String],
    out_tx: &mpsc::UnboundedSender<OutChunk>,
) -> aurelia::logging::relay::Relay {
    use aurelia::logging::relay::{Relay, RelayStream};
    use clap::Parser;

    let verbosity = crate::app::cli::Cli::try_parse_from(argv).map_or(0, |cli| cli.verbose);
    let weak = out_tx.downgrade();
    Relay::new(
        verbosity,
        std::sync::Arc::new(move |stream, bytes: &[u8]| {
            if let Some(tx) = weak.upgrade() {
                let stream = match stream {
                    RelayStream::Stdout => Stream::Stdout,
                    RelayStream::Stderr => Stream::Stderr,
                };
                let _ = tx.send(OutChunk {
                    stream,
                    bytes: bytes.to_vec(),
                });
            }
        }),
    )
}

/// Handle one forwarded command: read the header, run it with stdio routed over the
/// socket, then send the exit code.
async fn handle<S>(stream: S, peer_pid: Option<u32>) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    // Count this request as in-flight so the upgrade watcher won't restart mid-run.
    let _inflight = InflightGuard::new();

    let (mut reader, writer) = proto::split_shared(stream);

    let (channel, payload) = proto::read_frame(&mut reader)
        .await?
        .context("client closed before sending a request header")?;
    if channel == proto::C_SW_HELLO {
        let admit = steamworks::Admit::Peer(peer_pid);
        return serve_game(reader, writer, &payload, admit).await;
    }
    if channel == proto::C_SW_LEASE {
        // Busy until the launch ends.
        return super::game_tcp::serve_lease(reader, writer, &payload).await;
    }
    let header = parse_header(channel, &payload)?;
    let argv = header.argv;
    // Client path canonicalized here too.
    let client_dir = header.config_dir.as_deref().map(transport::canonical);
    let refusal =
        super::config_dir_mismatch(client_dir.as_deref(), super::own_config_dir().as_deref())
            .or_else(|| refuse_while_draining(&argv));

    // Captured stdout/stderr → socket.
    let (out_tx, out_rx) = mpsc::unbounded_channel::<OutChunk>();
    let writer_task = spawn_output_pump(writer.clone(), out_rx);

    // Client stdin frames → the command's stdin.
    let (in_tx, in_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let mut reader_task = spawn_stdin_pump(reader, in_tx);

    // Tracing events and child process output → the same captured streams. The relay
    // holds only a weak sender so a game outliving the request can't keep `out_tx`
    // (and thus `writer_task`) alive.
    let relay = output_relay(&argv, &out_tx);
    // Held until this request ends (including the disconnect early return).
    let _daemon_watch =
        watches_daemon(&argv).then(|| aurelia::logging::relay::watch_daemon(relay.clone()));

    // Run the command with IO routed to this connection. Dropping `ctx` when the
    // scope ends closes `out_tx`, which ends `writer_task`.
    let ctx = OutputCtx::new(out_tx, in_rx, header.cwd);
    let refused = refusal.is_some();
    let run_argv = argv.clone();
    let run = async move {
        match refusal {
            Some(msg) => report_refusal(&run_argv, &msg),
            None => crate::app::run::run_argv(run_argv).await,
        }
    };
    let command = crate::app::output::scoped(ctx, aurelia::logging::relay::scoped(relay, run));
    tokio::pin!(command);

    // Run the command, but if the client's connection drops abort the command
    // instead of leaving it running — a cancelled QR login must actually stop
    // polling Steam.
    let code = tokio::select! {
        code = &mut command => code,
        _ = &mut reader_task => {
            tracing::info!("client disconnected; aborting in-flight command");
            return Ok(());
        }
    };

    // login/logout change the persisted token — adopt/clear the shared session now.
    if !refused {
        super::maybe_refresh_after(&argv).await;
    }

    // Drain all captured output before the exit frame, then stop the stdin pump.
    let _ = writer_task.await;
    reader_task.abort();

    let mut w = writer.lock().await;
    proto::write_frame(&mut *w, proto::C_EXIT, &code.to_be_bytes()).await?;
    let _ = w.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod idle_tests {
    use super::*;

    #[test]
    fn expires_only_when_idle_long_enough() {
        let timeout = Duration::from_secs(600);
        assert!(!idle_expired(1_000, 1_599, timeout, false));
        assert!(idle_expired(1_000, 1_600, timeout, false));
        assert!(!idle_expired(1_000, 9_999, timeout, true));
    }

    #[test]
    fn drain_argv_is_recognised() {
        let argv = |parts: &[&str]| parts.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        assert!(is_drain_argv(&argv(&["aurelia", "daemon", "drain"])));
        assert!(is_drain_argv(&argv(&[
            "aurelia", "--json", "daemon", "drain"
        ])));
        assert!(!is_drain_argv(&argv(&["aurelia", "daemon", "list"])));
        assert!(!is_drain_argv(&argv(&["aurelia", "list"])));
    }

    #[test]
    fn zero_minutes_disables_timeout() {
        assert_eq!(minutes_to_timeout(0), None);
        assert_eq!(minutes_to_timeout(5), Some(Duration::from_secs(300)));
    }

    #[test]
    fn config_without_idle_key_is_off() {
        let mut old =
            serde_json::to_value(aurelia::core::config::LauncherConfig::default()).unwrap();
        old.as_object_mut()
            .unwrap()
            .remove("daemon_idle_timeout_mins");
        let cfg: aurelia::core::config::LauncherConfig = serde_json::from_value(old).unwrap();
        assert_eq!(cfg.daemon_idle_timeout_mins, 0);
    }

    #[test]
    fn clock_going_backwards_never_expires() {
        assert!(!idle_expired(2_000, 1_000, Duration::from_secs(60), false));
    }
}
