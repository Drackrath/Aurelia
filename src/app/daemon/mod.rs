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
//! - The shared session lives in [`aurelia::host`]; [`shared_restored_client`] hands
//!   each request a cheap client over the one live connection.

pub mod client;
mod owner;
mod server;

use serde::{Deserialize, Serialize};

use aurelia::host::transport;
pub use aurelia::host::{
    LauncherCommand, attach_launcher, decide_microtxn, detach_launcher, force_reconnect,
    is_running as in_daemon, join_running_game, last_restore_error, launcher_command,
    publish_socket_path, session_status, shared_restored_client, shared_roster,
};
pub use server::run_server;
pub(crate) use server::{begin_drain, return_big_buffers};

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

/// After a `login`/`logout` command, refresh the shared session immediately so the
/// next request sees the new (or cleared) token without waiting on a file-mtime tick.
/// `login --health` (read-only) and `login --reconnect` (handles its own refresh) are
/// excluded so a status check never triggers a re-logon.
async fn maybe_refresh_after(argv: &[String]) {
    if argv.iter().any(|a| a == "--health" || a == "--reconnect") {
        return;
    }
    let touches_session = argv.iter().any(|a| a == "login" || a == "logout");
    if touches_session {
        aurelia::host::refresh_session().await;
    }
}

#[cfg(test)]
mod tests;
