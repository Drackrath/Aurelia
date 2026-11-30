//! Host Steam client detection and control.

use anyhow::Result;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub fn setup_fake_steam_trap(config_dir: &Path) -> Result<PathBuf> {
    let trap_dir = config_dir.join("fake_env");
    std::fs::create_dir_all(&trap_dir)?;

    let dummy_script = "#!/bin/sh\nexit 0\n";

    let write_executable = |path: &Path| -> Result<()> {
        if path.exists() {
            return Ok(());
        }
        std::fs::write(path, dummy_script)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(path)?.permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(path, perms)?;
        }
        Ok(())
    };

    write_executable(&trap_dir.join("steam"))?;
    write_executable(&trap_dir.join("steam.sh"))?;

    Ok(trap_dir)
}

/// The host's real Steam client install directory, suitable as
/// `STEAM_COMPAT_CLIENT_INSTALL_PATH` so Proton's `lsteamclient` bridge can reach
/// the running Steam client (Steamworks online features, Family-Sharing licences).
/// `None` unless a client is installed.
pub fn host_steam_client_path() -> Option<PathBuf> {
    let root = crate::core::config::detect_steam_path()?;
    #[cfg(not(target_os = "windows"))]
    {
        let path_env = std::env::var_os("PATH");
        let flatpak_dirs = steam_flatpak_app_dirs();
        if !steam_client_installed(&root, path_env.as_deref(), &flatpak_dirs) {
            tracing::debug!(
                "no Steam client found for {}; ignoring host Steam",
                root.display()
            );
            return None;
        }
    }
    Some(root)
}

/// Flatpak app dirs for Valve's Steam.
pub fn steam_flatpak_app_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from(
        "/var/lib/flatpak/app/com.valvesoftware.Steam",
    )];
    if let Ok(home) = crate::core::config::home_dir() {
        dirs.push(home.join(".local/share/flatpak/app/com.valvesoftware.Steam"));
    }
    dirs
}

/// First executable named `name` on `path_env`.
pub fn find_on_path(name: &str, path_env: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path_env = path_env?;
    std::env::split_paths(path_env)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

/// Whether a real Steam client exists.
pub fn steam_client_installed(
    root: &Path,
    path_env: Option<&std::ffi::OsStr>,
    flatpak_dirs: &[PathBuf],
) -> bool {
    ["ubuntu12_32/steam", "steam.sh", "steam.exe"]
        .iter()
        .any(|rel| root.join(rel).is_file())
        || find_on_path("steam", path_env).is_some()
        || flatpak_dirs.iter().any(|d| d.is_dir())
}

/// Whether the host's Steam client is currently running. Checks `~/.steam/steam.pid`
/// first (the client writes its PID there), then falls back to scanning `/proc` for
/// the `steam` or `steamwebhelper` processes. Detection must be reliable: a
/// false negative would make [`ensure_steam_running`] run `steam` again, which only
/// brings the already-open client to the foreground (the opposite of `-silent`).
#[cfg(target_os = "linux")]
pub fn is_steam_running() -> bool {
    let pid_file = std::env::var("HOME")
        .ok()
        .map(|home| PathBuf::from(home).join(".steam/steam.pid"));
    steam_running_in(Path::new("/proc"), pid_file.as_deref())
}

/// Testable core of [`is_steam_running`].
#[cfg(target_os = "linux")]
fn steam_running_in(proc_root: &Path, pid_file: Option<&Path>) -> bool {
    // Pid file names the client.
    if let Some(pid) = pid_file
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|pid| pid.trim().parse::<u32>().ok())
        && proc_entry_is_live(&proc_root.join(pid.to_string()))
    {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(proc_root) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str() else { continue };
        if !pid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if let Ok(comm) = std::fs::read_to_string(entry.path().join("comm")) {
            let comm = comm.trim();
            if (comm == "steam" || comm == "steamwebhelper") && proc_entry_is_live(&entry.path()) {
                return true;
            }
        }
    }
    false
}

/// Existing, non-zombie `/proc/<pid>` entry.
#[cfg(target_os = "linux")]
fn proc_entry_is_live(proc_dir: &Path) -> bool {
    if !proc_dir.exists() {
        return false;
    }
    let Ok(status) = std::fs::read_to_string(proc_dir.join("status")) else {
        return true;
    };
    !status
        .lines()
        .find_map(|l| l.strip_prefix("State:"))
        .is_some_and(|state| state.trim_start().starts_with('Z'))
}

/// Whether this user's Steam client is running. Scans the process list because
/// `SteamPID` in `registry.vdf` lags startup and a second `steam_osx` overwrites it.
#[cfg(target_os = "macos")]
pub fn is_steam_running() -> bool {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let Ok(mut sys) = System::new() else {
        return false;
    };
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_user(UpdateKind::OnlyIfNotSet),
    );
    let uid = unsafe { libc::getuid() };
    steam_running_among(
        sys.processes()
            .values()
            .map(|p| (p.name(), p.user_id().map(|u| **u))),
        uid,
    )
}

/// Testable core of the macOS [`is_steam_running`]. `Steam Helper` exits with the
/// `steam_osx` client and launchd respawns `ipcserver` after every quit, so neither
/// counts.
#[cfg(target_os = "macos")]
fn steam_running_among<N: AsRef<std::ffi::OsStr>>(
    processes: impl IntoIterator<Item = (N, Option<u32>)>,
    uid: u32,
) -> bool {
    processes
        .into_iter()
        .any(|(name, owner)| name.as_ref() == "steam_osx" && owner == Some(uid))
}

#[cfg(target_os = "windows")]
pub fn is_steam_running() -> bool {
    false
}

/// Start the host's Steam client minimised to the tray (`steam -silent`) if it
/// isn't already running, so Steamworks/Family-Sharing has a client to talk to.
/// Fully detached (its own session, no stdio) so it outlives this launch and never
/// blocks it. Best-effort: a failure to start is logged, not fatal.
#[cfg(target_os = "linux")]
pub fn ensure_steam_running() {
    if is_steam_running() {
        tracing::info!("Steam client already running; not starting it");
        return;
    }
    tracing::info!("Steam client not running; starting `steam -silent` (tray)");
    match start_steam_detached(&["-silent"]) {
        Ok(()) => tracing::info!("Launched Steam client (-silent)"),
        Err(e) => tracing::warn!("could not start Steam client: {e:#}"),
    }
}

/// Flatpak app id of Valve's Steam.
pub const STEAM_FLATPAK_APP_ID: &str = "com.valvesoftware.Steam";

/// Program plus leading args starting Steam.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamLauncher {
    pub program: PathBuf,
    pub prefix_args: Vec<String>,
}

/// Sandboxed packaging of a Steam root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteamRootKind {
    Native,
    Flatpak,
    Snap,
}

/// Classifies a Steam root by path.
pub fn steam_root_kind(root: &Path) -> SteamRootKind {
    let check = |p: &Path| {
        let text = p.to_string_lossy();
        if text.contains(&format!("/.var/app/{STEAM_FLATPAK_APP_ID}/"))
            || text.ends_with(&format!("/.var/app/{STEAM_FLATPAK_APP_ID}"))
        {
            Some(SteamRootKind::Flatpak)
        } else if text.contains("/snap/steam/") {
            Some(SteamRootKind::Snap)
        } else {
            None
        }
    };
    check(root)
        .or_else(|| std::fs::canonicalize(root).ok().and_then(|c| check(&c)))
        .unwrap_or(SteamRootKind::Native)
}

/// Steam launcher; sandboxed roots skip `steam.sh`.
pub fn steam_launcher(
    path_env: Option<&std::ffi::OsStr>,
    root: Option<&Path>,
    flatpak_dirs: &[PathBuf],
) -> Option<SteamLauncher> {
    let kind = root.map_or(SteamRootKind::Native, steam_root_kind);
    let flatpak_run = || {
        let installed = kind == SteamRootKind::Flatpak || flatpak_dirs.iter().any(|d| d.is_dir());
        if !installed {
            return None;
        }
        find_on_path("flatpak", path_env).map(|program| SteamLauncher {
            program,
            prefix_args: vec!["run".into(), STEAM_FLATPAK_APP_ID.into()],
        })
    };
    // Live Flatpak root: use flatpak.
    if kind == SteamRootKind::Flatpak
        && let Some(launcher) = flatpak_run()
    {
        return Some(launcher);
    }
    if let Some(program) = find_on_path("steam", path_env) {
        return Some(SteamLauncher {
            program,
            prefix_args: Vec::new(),
        });
    }
    if kind == SteamRootKind::Native
        && let Some(script) = root
            .map(|r| r.join("steam.sh"))
            .filter(|script| script.is_file())
    {
        return Some(SteamLauncher {
            program: script,
            prefix_args: Vec::new(),
        });
    }
    flatpak_run()
}

/// Spawns Steam detached and reaps it.
#[cfg(target_os = "linux")]
pub fn start_steam_detached(args: &[&str]) -> Result<()> {
    let path_env = std::env::var_os("PATH");
    let root = crate::core::config::detect_steam_path();
    let flatpak_dirs = steam_flatpak_app_dirs();
    let Some(launcher) = steam_launcher(path_env.as_deref(), root.as_deref(), &flatpak_dirs) else {
        tracing::warn!("no usable Steam launcher found");
        anyhow::bail!("no `steam` on PATH, no host steam.sh and no Flatpak Steam");
    };
    let program = launcher.program;
    let mut cmd = std::process::Command::new(&program);
    cmd.args(&launcher.prefix_args)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // Own session; outlives the game.
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("could not start {}: {e}", program.display()))?;
    // Reap it; avoid daemon zombies.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Whether `loginusers.vdf` records an account Steam signs in on its own.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn loginusers_auto_login(text: &str) -> bool {
    let mut account = false;
    let mut auto_login = false;
    for line in text.lines() {
        let parts = crate::core::acf::extract_quoted_values(line.trim());
        match parts.as_slice() {
            // SteamID64 starts a new account block
            [id] if id.len() >= 17 && id.chars().all(|c| c.is_ascii_digit()) => {
                account = false;
                auto_login = false;
            }
            [key, value] if key.eq_ignore_ascii_case("AccountName") => {
                account = !value.is_empty();
            }
            [key, value]
                if key.eq_ignore_ascii_case("AutoLogin")
                    || key.eq_ignore_ascii_case("AllowAutoLogin") =>
            {
                auto_login = value == "1";
            }
            _ => {}
        }
        if account && auto_login {
            return true;
        }
    }
    false
}

/// Latest logged-on state in connection-log text.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn connection_log_logged_on(text: &str) -> Option<bool> {
    let mut state = None;
    for line in text.lines() {
        if line.contains("[Logged On") {
            state = Some(true);
        } else if line.contains("[Logged Off") {
            state = Some(false);
        }
    }
    state
}

/// Read the final `max_bytes` of a file.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn read_tail(path: &Path, max_bytes: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(max_bytes)))
        .ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Host Steam finished logging on.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn steam_is_logged_on() -> bool {
    let Some(root) = crate::core::config::detect_steam_path() else {
        return false;
    };
    let log = root.join("logs/connection_log.txt");
    let Some(text) = read_tail(&log, 64 * 1024) else {
        return false;
    };
    connection_log_logged_on(&text).unwrap_or(false)
}

#[cfg(target_os = "windows")]
pub fn steam_is_logged_on() -> bool {
    true
}

/// Wait until host Steam is logged on.
#[cfg(target_os = "linux")]
pub async fn wait_for_steam_logged_on(timeout: std::time::Duration) -> bool {
    let start = std::time::Instant::now();
    let mut announced = false;
    loop {
        if steam_is_logged_on() {
            return true;
        }
        if start.elapsed() >= timeout {
            return false;
        }
        if !announced {
            tracing::info!("waiting for host Steam to reach logged-on before launch");
            announced = true;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

#[cfg(not(target_os = "linux"))]
pub async fn wait_for_steam_logged_on(_timeout: std::time::Duration) -> bool {
    true
}

/// The in-Wine Steam client in the master prefix has an account signed in.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn master_steam_is_logged_on() -> bool {
    let Some(steam_exe) = get_master_steam_config().steam_exe else {
        return false;
    };
    let Some(steam_dir) = steam_exe.parent() else {
        return false;
    };
    let Some(text) = read_tail(&steam_dir.join("logs/connection_log.txt"), 64 * 1024) else {
        return false;
    };
    connection_log_logged_on(&text).unwrap_or(false)
}

#[cfg(target_os = "windows")]
pub fn master_steam_is_logged_on() -> bool {
    false
}

/// The master prefix remembers an account, so the client signs in without
/// asking. Works while Steam is closed, unlike the connection log.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn master_steam_has_saved_login() -> bool {
    let Some(steam_exe) = get_master_steam_config().steam_exe else {
        return false;
    };
    let Some(steam_dir) = steam_exe.parent() else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(steam_dir.join("config/loginusers.vdf")) else {
        return false;
    };
    loginusers_auto_login(&text)
}

#[cfg(target_os = "windows")]
pub fn master_steam_has_saved_login() -> bool {
    false
}

/// Steam's own cloud upload when a game it tracks exits. Steam begins an app upload
/// batch, and the server refuses it ("Too many pending") while one of our uploads is
/// open. Mark before the game starts, wait after it exits, then upload.
pub struct SteamExitSync {
    app_id: u32,
    /// `None` without a Steam install, so `wait` returns at once.
    logs: Option<SteamLogMarks>,
}

struct SteamLogMarks {
    gameprocess: LogMark,
    cloud: LogMark,
}

impl SteamExitSync {
    /// Marks the ends of Steam's logs. Call it before the game spawns.
    pub fn before_launch(app_id: u32) -> Self {
        let logs = crate::core::config::detect_steam_path().map(|root| {
            let dir = root.join("logs");
            SteamLogMarks {
                gameprocess: LogMark::at_end(dir.join("gameprocess_log.txt")),
                cloud: LogMark::at_end(dir.join("cloud_log.txt")),
            }
        });
        Self { app_id, logs }
    }

    /// Returns once Steam has no exit upload left to begin for this run. Returns at
    /// once when Steam never tracked the run, never fails, and waits at most 42 s.
    pub async fn wait(self) {
        let Some(logs) = self.logs else { return };
        let mut furthest = ExitSyncState::Untracked;
        let mut deadline = Instant::now();
        loop {
            let state = ExitSyncState::from_logs(
                &logs.gameprocess.appended(),
                &logs.cloud.appended(),
                self.app_id,
            );
            let Some(patience) = state.patience() else {
                if state == ExitSyncState::Done {
                    tracing::info!(appid = self.app_id, "Steam finished its own cloud sync");
                }
                return;
            };
            // Only forward progress moves the deadline, so a relaunch can't stretch it.
            if state > furthest {
                if furthest == ExitSyncState::Untracked {
                    tracing::info!(
                        appid = self.app_id,
                        "waiting for Steam's own cloud sync before uploading"
                    );
                }
                furthest = state;
                deadline = Instant::now() + patience;
            }
            if Instant::now() >= deadline {
                tracing::warn!(
                    appid = self.app_id,
                    ?state,
                    "Steam's cloud sync did not finish in time; uploading anyway"
                );
                return;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}

/// A Steam log and its length when the game launched.
struct LogMark {
    path: PathBuf,
    len: u64,
}

impl LogMark {
    fn at_end(path: PathBuf) -> Self {
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Self { path, len }
    }

    /// Text appended since the mark. A file shorter than the mark was rotated, so all
    /// of it is new. A missing or unreadable file reads as empty.
    fn appended(&self) -> String {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(mut f) = std::fs::File::open(&self.path) else {
            return String::new();
        };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let start = if len < self.len { 0 } else { self.len };
        let mut buf = Vec::new();
        if f.seek(SeekFrom::Start(start))
            .and_then(|_| f.read_to_end(&mut buf))
            .is_err()
        {
            return String::new();
        }
        String::from_utf8_lossy(&buf).into_owned()
    }
}

/// Where Steam is in one run's exit sync, in the order Steam moves through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ExitSyncState {
    Untracked,
    Playing,
    Exited,
    Uploading,
    Done,
}

impl ExitSyncState {
    fn from_logs(gameprocess: &str, cloud: &str, app_id: u32) -> Self {
        let tracked = format!("AppID {app_id} adding PID ");
        let removed = format!("Remove {app_id} from running list");
        let tag = format!("[AppID {app_id}] ");

        // A launcher can register and exit before the game does, so only the latest
        // exit counts.
        let mut seen_tracked = false;
        let mut exit_stamp = None;
        for (stamp, msg) in stamped_lines(gameprocess) {
            if msg.starts_with(&tracked) {
                seen_tracked = true;
                exit_stamp = None;
            } else if msg.trim_end() == removed {
                exit_stamp = Some(stamp);
            }
        }
        if !seen_tracked {
            return Self::Untracked;
        }
        let Some(exit_stamp) = exit_stamp else {
            return Self::Playing;
        };

        // Both logs use a fixed-width local stamp, so string order is time order.
        let mut started = false;
        for (stamp, rest) in stamped_lines(cloud) {
            if stamp < exit_stamp {
                continue;
            }
            let Some((_, msg)) = rest.split_once(&tag) else {
                continue;
            };
            if !started {
                started = is_upload_start(msg);
            } else if [
                "Upload complete",
                "Upload failed",
                "Failed sync for",
                "Job Canceled",
            ]
            .iter()
            .any(|end| msg.starts_with(end))
            {
                return Self::Done;
            }
        }
        if started {
            Self::Uploading
        } else {
            Self::Exited
        }
    }

    fn patience(self) -> Option<Duration> {
        match self {
            Self::Untracked | Self::Done => None,
            // Steam logs an exit about 2 s after the game's process ends.
            Self::Playing => Some(Duration::from_secs(10)),
            // Steam starts its upload in the second it logs the exit. A game without
            // Steam Cloud starts none.
            Self::Exited => Some(Duration::from_secs(2)),
            Self::Uploading => Some(Duration::from_secs(30)),
        }
    }
}

/// `(stamp, message)` of each `[YYYY-MM-DD HH:MM:SS] message` line. Other lines,
/// including a half-written last line, are skipped.
fn stamped_lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(|line| {
        let (stamp, msg) = line.strip_prefix('[')?.split_once("] ")?;
        (stamp.len() == "YYYY-MM-DD HH:MM:SS".len()).then_some((stamp, msg))
    })
}

/// `Starting sync (up,AC Exit,)`, `(AC Exit,Sync Disabled,)` or `(up,)`, but never a
/// download-only session.
fn is_upload_start(msg: &str) -> bool {
    msg.strip_prefix("Starting sync (")
        .and_then(|rest| rest.split_once(')'))
        .is_some_and(|(tags, _)| tags.split(',').any(|t| t == "up" || t == "AC Exit"))
}

#[derive(Debug, Clone)]
pub struct MasterSteamConfig {
    pub root_dir: PathBuf,    // e.g. ~/.config/Aurelia/master_steam_prefix
    pub wine_prefix: PathBuf, // e.g. root_dir or root_dir/pfx
    pub layout_kind: String,  // "root" or "pfx"
    pub steam_exe: Option<PathBuf>,
}

pub fn get_master_steam_config() -> MasterSteamConfig {
    let root_dir = crate::core::config::config_dir()
        .unwrap_or_default()
        .join("master_steam_prefix");

    // Layout detection: prefer /pfx if it exists, otherwise check root for drive_c
    let (wine_prefix, layout_kind) = if root_dir.join("pfx/drive_c").exists() {
        (root_dir.join("pfx"), "pfx".to_string())
    } else if root_dir.join("drive_c").exists() {
        (root_dir.clone(), "root".to_string())
    } else {
        // Default for new installs
        (root_dir.join("pfx"), "pfx".to_string())
    };

    let steam_exe = find_steam_exe_in_prefix(&wine_prefix);

    MasterSteamConfig {
        root_dir,
        wine_prefix,
        layout_kind,
        steam_exe,
    }
}

pub fn find_steam_exe_in_prefix(prefix: &Path) -> Option<PathBuf> {
    // Steam's own installer writes `Steam.exe` (capital S). Windows/Wine treat filenames
    // case-insensitively, but the underlying Linux filesystem does not — so a hardcoded
    // lowercase `steam.exe` misses a real install and (before this) made a *successful*
    // `steam-runtime install` report "no steam.exe appeared". Match the leaf
    // case-insensitively within each candidate Steam directory instead.
    let steam_dirs = [
        "drive_c/Program Files (x86)/Steam",
        "drive_c/Program Files/Steam",
    ];

    for rel_dir in steam_dirs {
        let dir = prefix.join(rel_dir);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case("steam.exe")
            {
                return Some(entry.path());
            }
        }
    }

    None
}

/// Detects the actual WINEPREFIX layout for the master Steam install.
/// Handles both master_steam_prefix/pfx/drive_c and master_steam_prefix/drive_c layouts.
pub fn resolve_master_wineprefix() -> PathBuf {
    get_master_steam_config().wine_prefix
}

#[cfg(test)]
mod tests;
