//! Cross-cutting command helpers shared across command modules.

use crate::app::daemon;

use anyhow::{Context, Result, bail};
use aurelia::core::config::load_library_cache;
use aurelia::core::models::{DownloadProgress, DownloadProgressState, LibraryGame};
use aurelia::steam_client::SteamClient;
use std::io::Write;

pub(crate) use aurelia::core::fsutil::human_bytes;
pub(crate) use aurelia::core::locale::{resolve_steam_country, resolve_steam_language};
pub(crate) use aurelia::library::account::{
    find_game, load_library, load_licensed_library, merge_family_shared, require_licence,
    steam_by_default, steam_wanted,
};

use aurelia::library::install::InstallEvent;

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

/// Shared daemon session, else a fresh logon.
pub(crate) async fn restored_client() -> Result<SteamClient> {
    if daemon::in_daemon() {
        return Ok(daemon::shared_restored_client().await);
    }
    aurelia::session::restored_client().await
}

/// User argument to SteamID64, CM only.
pub(crate) async fn resolve_user_ident(client: &SteamClient, input: &str) -> Result<u64> {
    aurelia::session::resolve_user(client, input, async {
        if daemon::in_daemon() {
            Ok(daemon::shared_roster().await)
        } else {
            aurelia::session::collect_friends(client).await
        }
    })
    .await
}

/// Require an authenticated client, erroring out with a helpful message otherwise.
pub(crate) async fn authed_client() -> Result<SteamClient> {
    let client = restored_client().await?;
    // The daemon's restore failure explains why better than "not logged in".
    if !client.is_authenticated()
        && let Some((kind, retry_after, reason)) = daemon::last_restore_error().await
    {
        return Err(aurelia::session::restore_failed(kind, retry_after, &reason));
    }
    aurelia::session::require_auth(client)
}

/// Web session for the web-surface commands.
pub(crate) async fn web_access() -> Result<aurelia::web::web_session::WebSession> {
    aurelia::session::web_access(&restored_client().await?).await
}

/// What a want-Steam reason means.
pub(crate) fn steam_wanted_text(reason: &str) -> &'static str {
    match reason {
        "steamstub" => "SteamStub DRM",
        _ => "the Steamworks API",
    }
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

/// Renders progress events: text, or NDJSON on stderr.
///
/// In JSON mode the caller still prints the final result object afterward.
pub(crate) struct ProgressPrinter {
    json: bool,
    /// Last JSON event; the reporter repeats itself.
    last: Option<(u8, u64, u64)>,
    rate: RateTracker,
}

impl ProgressPrinter {
    pub(crate) fn new(json: bool) -> Self {
        Self {
            json,
            last: None,
            rate: RateTracker::new(),
        }
    }

    /// Render one progress update.
    pub(crate) fn progress(&mut self, p: &DownloadProgress) {
        match p.state {
            DownloadProgressState::Queued => {
                self.rate.reset();
                if self.json {
                    emit_progress_json("queued", p, 0.0, None, &mut self.last);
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
                let (speed, eta) = self.rate.sample(
                    p.bytes_downloaded.saturating_sub(p.reused_bytes),
                    p.total_bytes.saturating_sub(p.reused_bytes),
                );
                if self.json {
                    emit_progress_json(state, p, speed, eta, &mut self.last);
                } else {
                    print_progress(label, p, speed, eta);
                }
            }
            // The caller emits the terminal result object.
            DownloadProgressState::Completed if !self.json => cli_println!("\nDone."),
            DownloadProgressState::Failed if !self.json => cli_println!(),
            DownloadProgressState::Completed | DownloadProgressState::Failed => {}
        }
    }

    /// Render one install event.
    pub(crate) fn event(&mut self, event: InstallEvent) {
        match event {
            InstallEvent::Progress(p) => {
                self.progress(&p);
                if p.state == DownloadProgressState::Completed {
                    // A verify pass may follow.
                    *self = Self::new(self.json);
                }
            }
            _ if self.json => {}
            InstallEvent::PlatformSelected(platform) => {
                cli_println!("Auto-selected platform: {platform:?}");
            }
            InstallEvent::Resuming(entry) => {
                let name = if entry.name.is_empty() {
                    format!("app {}", entry.app_id)
                } else {
                    entry.name
                };
                cli_println!("Resuming {name} ({}) ...", entry.state.as_str());
            }
            InstallEvent::Message(message) => cli_println!("{message}"),
            InstallEvent::Warning(warning) => cli_eprintln!("Warning: {warning}"),
        }
    }
}

/// Render a progress stream until it ends.
pub(crate) async fn drive_progress(
    rx: tokio::sync::mpsc::Receiver<DownloadProgress>,
    json: bool,
) -> Result<()> {
    let mut printer = ProgressPrinter::new(json);
    aurelia::library::install::drive(rx, &mut |e| printer.event(e))
        .await
        .map(drop)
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
