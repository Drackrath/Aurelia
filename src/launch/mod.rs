pub mod context;
pub mod diagnostics;
pub mod dll_provider_resolver;
pub mod error;
pub mod fixups;
pub mod game_process;
pub mod join;
pub mod launch_script;
pub mod linux_runtime;
pub mod pipeline;
pub mod play;
pub mod runners;
pub mod shaders;
pub mod stages;
pub mod stand_in_auto;
pub mod stand_in_dll;
pub mod stand_in_download;
pub mod stand_in_guard;
pub mod stand_in_install;
pub mod stand_in_lib;
pub mod stand_in_pe;
pub mod stand_in_setup;
#[cfg(target_os = "linux")]
pub mod steamworks_overlay;

/// `GetLaunchCommandLine` answer for joins.
pub const LAUNCH_COMMAND_LINE_ENV: &str = "AURELIA_LAUNCH_COMMAND_LINE";
/// Daemon `127.0.0.1:<port>` for the DLL.
pub const DAEMON_TCP_ENV: &str = "AURELIAWORKS_DAEMON_TCP";
/// Hex token the DLL sends first.
pub const TOKEN_ENV: &str = "AURELIAWORKS_TOKEN";
pub mod summary;
pub mod targets;
pub mod validators;

use crate::core::config::{LauncherConfig, config_dir};
use crate::core::steam_host::MasterSteamConfig;
use crate::steam_client::SteamClient;
use anyhow::{Context, Result, anyhow};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Kill processes holding `wine_prefix`.
fn stop_prefix_processes(wine_prefix: &Path) {
    SteamClient::kill_steam_in_prefix(wine_prefix);
    #[cfg(unix)]
    SteamClient::kill_wine_processes_in_prefix(wine_prefix, true);
}

/// Resolve the runner's wine binary, failing on platforms that can't run it.
fn resolve_runtime_wine(config: &LauncherConfig) -> Result<PathBuf> {
    crate::core::runner::ensure_steam_wine_supported()?;
    let runner_name = config.steam_wine_runner.to_string_lossy();
    let library_root = PathBuf::from(&config.steam_library_path);
    crate::core::runner::resolve_steam_wine_wine(&runner_name, &library_root)
}

/// Installed `steam.exe` or install-first error.
fn require_steam_exe(steam_cfg: &MasterSteamConfig) -> Result<PathBuf> {
    steam_cfg.steam_exe.clone().ok_or_else(|| {
        anyhow!(
            "the Steam-Wine client is not installed yet (no steam.exe under {}). \
             Run `aurelia steam-wine install` first.",
            steam_cfg.wine_prefix.display()
        )
    })
}

/// Ensure Steam is installed into the master Windows prefix, then start it.
///
/// Two distinct phases with very different process semantics:
///
/// 1. If `steam.exe` is absent, run `SteamSetup.exe` **synchronously** under a bare
///    wine and verify it actually produced `steam.exe`. The installer is a bounded
///    job, so we wait on it and surface its exit code.
/// 2. Launch `steam.exe` **detached** — that is the long-running background Steam
///    client and must not block the caller.
pub async fn install_master_steam(config: &LauncherConfig) -> Result<()> {
    let base_dir = config_dir()?;
    let steam_cfg = crate::core::steam_host::get_master_steam_config();

    // Resolve the runner FIRST: a misconfigured runner must fail before we spend a
    // download on an installer we have no way to execute.
    let wine = resolve_runtime_wine(config)?;

    tracing::info!("Unified Master Steam resolution:");
    tracing::info!("  - Root Dir: {}", steam_cfg.root_dir.display());
    tracing::info!("  - Wine Prefix: {}", steam_cfg.wine_prefix.display());
    tracing::info!("  - Layout Kind: {}", steam_cfg.layout_kind);
    tracing::info!("  - Wine Binary: {}", wine.display());

    let steam_exe = match steam_cfg.steam_exe.clone() {
        Some(exe) => {
            tracing::info!("  - Steam Exe: {} (already installed)", exe.display());
            exe
        }
        None => {
            tracing::info!("  - Steam Exe: NOT FOUND (running installer)");
            run_steam_installer(&wine, &steam_cfg, &base_dir).await?
        }
    };

    // Bare-wine prefixes miss the runner's dxvk/vkd3d PE libs the Steam CEF UI
    // needs (see ensure_steam_wine_prefix_libs) — sync them before launching.
    crate::core::runner::ensure_steam_wine_prefix_libs(&wine, &steam_cfg.wine_prefix);
    if !config.steam_library_path.is_empty() {
        register_library_root_in_master_steam(&steam_cfg, Path::new(&config.steam_library_path));
    }

    launch_master_steam(&wine, &steam_exe, &steam_cfg, &base_dir)
}

/// Download (if needed) and run `SteamSetup.exe` to completion under `wine`.
/// Returns the path to the installed `steam.exe`.
async fn run_steam_installer(
    wine: &Path,
    steam_cfg: &MasterSteamConfig,
    base_dir: &Path,
) -> Result<PathBuf> {
    let runtimes_dir = base_dir.join("runtimes");
    std::fs::create_dir_all(&runtimes_dir)?;
    let setup_exe = runtimes_dir.join("SteamSetup.exe");
    ensure_steam_setup(&setup_exe).await?;

    // Create the WINEPREFIX ourselves before invoking the installer. On a fresh
    // install the `pfx` layout points WINEPREFIX at `root_dir/pfx`, whose parent
    // does not exist yet; SteamSetup.exe then ran against a missing prefix and users
    // had to `mkdir -p .../master_steam_prefix/pfx` by hand first (issue #2).
    std::fs::create_dir_all(&steam_cfg.wine_prefix).with_context(|| {
        format!(
            "Failed to create master Steam prefix at {}",
            steam_cfg.wine_prefix.display()
        )
    })?;

    let mut cmd = Command::new(wine);
    cmd.arg(&setup_exe);
    // `/S` is the NSIS silent-install switch. Without it SteamSetup.exe opens its
    // interactive wizard and waits for a human, so an `install` on a headless or
    // unattended machine simply never completes.
    cmd.arg("/S");
    // Keep the installer's Wine `fixme:`/NSIS chatter off the terminal by default;
    // apply_install_diagnostics redirects it to a log file when diagnostics are on.
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::null());
    apply_master_steam_env(&mut cmd, steam_cfg, base_dir)?;
    apply_install_diagnostics(&mut cmd, base_dir);

    tracing::info!("Running Steam installer: {:?}", cmd);

    // Wait for the installer: it is a bounded job, unlike background Steam. The old
    // code spawned it detached and dropped the child, so a wine that died on startup
    // still reported "install started" and left the caller with no diagnostics.
    let status = tokio::process::Command::from(cmd)
        .status()
        .await
        .with_context(|| format!("Failed to run Steam installer under {}", wine.display()))?;

    if !status.success() {
        return Err(anyhow!(
            "SteamSetup.exe failed under {} (exit status: {status}). \
             Re-run with AURELIA_DIAGNOSE_INSTALL=1 to capture a wine debug log.",
            wine.display()
        ));
    }

    // Re-probe rather than trusting the exit code: NSIS happily returns 0 when it
    // silently declines to install anything.
    crate::core::steam_host::get_master_steam_config()
        .steam_exe
        .ok_or_else(|| {
            anyhow!(
                "SteamSetup.exe exited successfully but no steam.exe appeared under {}. \
                 Re-run with AURELIA_DIAGNOSE_INSTALL=1 to capture a wine debug log.",
                steam_cfg.wine_prefix.display()
            )
        })
}

/// Start the background Steam client detached. It is long-running by design, so the
/// caller must not wait on it.
fn launch_master_steam(
    wine: &Path,
    steam_exe: &Path,
    steam_cfg: &MasterSteamConfig,
    base_dir: &Path,
) -> Result<()> {
    let mut cmd = Command::new(wine);
    cmd.arg(steam_exe);
    // Steam *client* flags tuned for running under Wine. Steam's CEF UI
    // (steamwebhelper) is fragile under Wine: with GPU/sandbox left on it flashes
    // the "Steam is updating" bootstrapper and then vanishes instead of showing the
    // login window. These are the same flags the in-Wine background Steam uses for
    // game launches, minus `-silent` (here we WANT the UI so the user can sign in).
    cmd.arg("-tcp");
    cmd.arg("-noreactlogin");
    cmd.arg("-cef-disable-gpu");
    cmd.arg("-cef-disable-sandbox");
    cmd.arg("-cef-disable-gpu-compositing");
    // Silence the background client's very chatty stdout/stderr (Wine `fixme:` spam
    // + Steam bootstrapper logging) so it doesn't clutter the terminal — this is a
    // detached GUI process, its console output is noise. `apply_install_diagnostics`
    // redirects both to a log file instead when AURELIA_DIAGNOSE_INSTALL=1.
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::null());
    apply_master_steam_env(&mut cmd, steam_cfg, base_dir)?;
    apply_install_diagnostics(&mut cmd, base_dir);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own session so the background Steam client outlives this command.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }

    tracing::info!("Launching Master Steam: {:?}", cmd);
    let _child = cmd
        .spawn()
        .context("Failed to spawn master steam process")?;
    Ok(())
}

/// Environment shared by the installer and the background Steam client.
fn apply_master_steam_env(
    cmd: &mut Command,
    steam_cfg: &MasterSteamConfig,
    base_dir: &Path,
) -> Result<()> {
    cmd.env("WINEPREFIX", &steam_cfg.wine_prefix);
    cmd.env("STEAM_COMPAT_DATA_PATH", &steam_cfg.root_dir);
    cmd.env("WINEPATH", "C:\\Program Files (x86)\\Steam");

    let fake_env = crate::core::steam_host::setup_fake_steam_trap(base_dir)?;
    cmd.env("STEAM_COMPAT_CLIENT_INSTALL_PATH", &fake_env);
    cmd.env("WINEDLLOVERRIDES", "vstdlib_s=n;tier0_s=n;steamclient=n;steamclient64=n;steam_api=n;steam_api64=n;lsteamclient=");

    // Forward the display environment so the Steam client can actually draw a window.
    // XAUTHORITY is essential on X servers that use cookie authentication (most modern
    // desktops place the cookie under $XDG_RUNTIME_DIR, not ~/.Xauthority): without it
    // Wine's winex11 driver can't authenticate to the X server and Steam runs
    // *invisibly* even though DISPLAY is set — so `steam-wine login` shows no window.
    for var in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "XAUTHORITY",
    ] {
        if let Ok(value) = std::env::var(var) {
            cmd.env(var, value);
        }
    }
    Ok(())
}

/// Opt-in Steam-Wine install diagnostics.
///
/// When `AURELIA_DIAGNOSE_INSTALL=1` the install/repair flow runs with verbose
/// WINEDEBUG channels (setupapi/file/module) that surface the file-copy and
/// DLL-registration failures typical of a broken Steam install, and its stdout/stderr
/// are captured to a timestamped log file under `config_dir()/logs`, the same root the
/// launch pipeline uses. This path is ISOLATED to master-Steam install/repair and never
/// touches normal game launches. With the var unset, behavior is unchanged.
fn apply_install_diagnostics(cmd: &mut Command, base_dir: &Path) {
    if std::env::var("AURELIA_DIAGNOSE_INSTALL").as_deref() != Ok("1") {
        return;
    }
    let logs_dir = base_dir.join("logs");
    if let Err(e) = std::fs::create_dir_all(&logs_dir) {
        tracing::warn!(
            "AURELIA_DIAGNOSE_INSTALL set but could not create log dir {}: {}",
            logs_dir.display(),
            e
        );
        return;
    }
    let stamp = crate::core::time::now_unix();
    let log_path = logs_dir.join(format!("steam_wine_install_{stamp}.log"));
    match std::fs::File::create(&log_path) {
        Ok(file) => {
            cmd.env("WINEDEBUG", "+setupapi,+file,+module");
            if let Ok(err_file) = file.try_clone() {
                cmd.stderr(std::process::Stdio::from(err_file));
            }
            cmd.stdout(std::process::Stdio::from(file));
            tracing::info!(
                "AURELIA_DIAGNOSE_INSTALL=1: capturing Steam-Wine install diagnostics to {}",
                log_path.display()
            );
        }
        Err(e) => tracing::warn!(
            "AURELIA_DIAGNOSE_INSTALL set but could not create diagnostic log {}: {}",
            log_path.display(),
            e
        ),
    }
}

/// Repair the master Windows-Steam prefix: stop anything holding it, snapshot the
/// current prefix to a timestamped `.bak-<unix>`, then re-run the installer into a
/// fresh prefix.
///
/// Like [`install_master_steam`], this needs a configured `steam_wine_runner`
/// to drive the installer under a bare wine. The runner is validated up front so
/// the destructive backup step never runs when the reinstall would fail anyway.
pub async fn repair_master_steam(config: &LauncherConfig) -> Result<()> {
    // Before the backup: the reinstall can't run here, so don't move the prefix.
    crate::core::runner::ensure_steam_wine_supported()?;
    if config.steam_wine_runner.as_os_str().is_empty() {
        return Err(anyhow!(
            "{}",
            crate::core::runner::steam_wine_runner_unset_msg("repairing")
        ));
    }

    let steam_cfg = crate::core::steam_host::get_master_steam_config();

    // 1. Kill any master-Steam / game processes still holding the prefix so the
    //    directory can be moved safely. Reuse the existing prefix-scoped killers
    //    rather than inventing a new mechanism. `kill_steam_in_prefix` is
    //    cross-platform (a no-op on Windows); the broader wine sweep is unix-only.
    tracing::info!(
        "Repair: stopping any processes holding the master prefix {}",
        steam_cfg.wine_prefix.display()
    );
    stop_prefix_processes(&steam_cfg.wine_prefix);

    // 2. Snapshot; never delete older backups.
    if steam_cfg.wine_prefix.exists() {
        let mut bak = steam_cfg.wine_prefix.clone().into_os_string();
        bak.push(format!(".bak-{}", crate::core::time::now_unix()));
        let bak = PathBuf::from(bak);
        if bak.exists() {
            return Err(anyhow!(
                "backup {} already exists; retry shortly",
                bak.display()
            ));
        }
        tracing::info!(
            "Repair: backing up {} -> {}",
            steam_cfg.wine_prefix.display(),
            bak.display()
        );
        std::fs::rename(&steam_cfg.wine_prefix, &bak)
            .with_context(|| format!("failed backing up master prefix to {}", bak.display()))?;
    } else {
        tracing::info!(
            "Repair: no existing master prefix at {} — nothing to back up",
            steam_cfg.wine_prefix.display()
        );
    }

    // 3. Re-run the installer into the now-clean prefix.
    install_master_steam(config).await
}

/// Stop the Windows Steam client running in the master prefix — kill its whole Wine
/// session without removing anything. Use to shut down a Steam started by
/// `steam-wine login` or one left running by a game launch. Returns whether a
/// Steam client was actually running.
pub fn stop_master_steam() -> bool {
    let steam_cfg = crate::core::steam_host::get_master_steam_config();
    let was_running = SteamClient::is_steam_running_in_prefix(&steam_cfg.wine_prefix);
    stop_prefix_processes(&steam_cfg.wine_prefix);
    was_running
}

/// Remove the master Windows Steam prefix entirely — the opposite of
/// [`install_master_steam`]. Stops any Steam still running in the prefix first (so no
/// files are held open), then deletes the whole master Steam root (the prefix **and**
/// every `.bak-*` a previous [`repair_master_steam`] left). A no-op if nothing is
/// installed. Unlike `repair`, this keeps no backup — it's the clean-slate path for a
/// corrupted install.
pub async fn uninstall_master_steam() -> Result<()> {
    let steam_cfg = crate::core::steam_host::get_master_steam_config();

    stop_prefix_processes(&steam_cfg.wine_prefix);
    // Give the wineserver a moment to release open file handles before deletion.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    if steam_cfg.root_dir.exists() {
        std::fs::remove_dir_all(&steam_cfg.root_dir).with_context(|| {
            format!(
                "failed to remove the master Steam prefix at {}",
                steam_cfg.root_dir.display()
            )
        })?;
    }
    Ok(())
}

/// (Re-)start the master Steam client **interactively** so the user can sign in —
/// e.g. after the in-prefix Steam session expired. Unlike a game launch (which starts
/// Steam `-silent`), this brings up the client UI. Any Steam already running in the
/// master prefix is stopped first so a real login window appears instead of the
/// request re-attaching to a silent background instance.
///
/// The in-Wine Steam client keeps its **own** login state in the master prefix,
/// independent of `aurelia login`; this is how you refresh it without reinstalling.
pub async fn relogin_master_steam(config: &LauncherConfig) -> Result<()> {
    let base_dir = config_dir()?;
    let steam_cfg = crate::core::steam_host::get_master_steam_config();

    let steam_exe = require_steam_exe(&steam_cfg)?;

    let wine = resolve_runtime_wine(config)?;

    // Stop any running (typically `-silent`) in-prefix Steam so the login UI opens.
    stop_prefix_processes(&steam_cfg.wine_prefix);

    // The CEF login UI needs the runner's dxvk/vkd3d PE libs in the prefix (a
    // bare-wine prefix misses them and the UI crash-loops invisibly).
    crate::core::runner::ensure_steam_wine_prefix_libs(&wine, &steam_cfg.wine_prefix);
    if !config.steam_library_path.is_empty() {
        register_library_root_in_master_steam(&steam_cfg, Path::new(&config.steam_library_path));
    }

    launch_master_steam(&wine, &steam_exe, &steam_cfg, &base_dir)
}

/// Launch a game that lives **only** in the Steam-Wine client's own library by
/// handing it to the in-Wine Steam client (`steam.exe -applaunch <app_id>`) — exactly
/// how launching it from the in-Wine Steam GUI works.
///
/// Such a game (installed *through* the in-Wine Steam itself — the only route for
/// Family-Shared titles Aurelia cannot download) can't be cold-launched through the
/// Proton pipeline: its Steamworks handshake fails because it expects the full Steam
/// context the running client sets up (registry `ActiveProcess`, a live client to load
/// `steamclient64.dll` against, etc.). Handing it to the running in-Wine Steam gives it
/// exactly that.
///
/// The game then runs as a child of the in-Wine Steam **inside the master prefix**, so
/// Aurelia does not own or track the process directly. We ensure the client is up,
/// dispatch the launch, then (best-effort) block until the game exits so the caller's
/// "Launching…/Finished" flow stays meaningful.
/// Make the in-Wine Steam client aware of the library a host-installed game lives
/// in, so `steam.exe -applaunch` can find its appmanifest. Games installed *into*
/// the master Steam library are already visible.
fn register_library_root_in_master_steam(
    steam_cfg: &MasterSteamConfig,
    library_root: &Path,
) -> bool {
    let Some(steam_exe) = steam_cfg.steam_exe.as_ref() else {
        return false;
    };
    let Some(steam_dir) = steam_exe.parent() else {
        return false;
    };
    if library_root.starts_with(&steam_cfg.wine_prefix) {
        return false;
    }

    let steamapps = steam_dir.join("steamapps");
    let vdf_path = steamapps.join("libraryfolders.vdf");
    let wine_library = format!("Z:{}", library_root.to_string_lossy().replace('/', "\\"));
    let escaped = wine_library.replace('\\', "\\\\").replace('"', "\\\"");

    let existing = std::fs::read_to_string(&vdf_path).unwrap_or_default();
    if existing.contains(&format!("\"{escaped}\"")) {
        return false;
    }

    let entry = |index: u32| {
        format!(
            "\n\t\"{index}\"\n\t{{\n\t\t\"path\"\t\t\"{escaped}\"\n\t\t\"label\"\t\t\"\"\n\t}}\n"
        )
    };
    let text = if existing.trim().is_empty() {
        format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t\t\"label\"\t\t\"\"\n\t}}\n{}\t\n}}\n",
            entry(1)
        )
    } else {
        let mut depth = 0i32;
        let mut next = 1u32;
        for line in existing.lines() {
            let trimmed = line.trim();
            if depth == 1
                && let Some(key) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
                && let Ok(index) = key.parse::<u32>()
            {
                next = next.max(index + 1);
            }
            depth += trimmed.matches('{').count() as i32;
            depth -= trimmed.matches('}').count() as i32;
        }
        let pos = existing.rfind('}').unwrap_or(existing.len());
        format!("{}{}{}", &existing[..pos], entry(next), &existing[pos..])
    };

    if let Err(error) = std::fs::create_dir_all(&steamapps)
        .map_err(anyhow::Error::from)
        .and_then(|()| crate::core::atomic::write_atomic(&vdf_path, text.as_bytes()))
    {
        tracing::warn!(
            "could not register {} in the in-Wine Steam library folders: {error:#}",
            library_root.display()
        );
        false
    } else {
        tracing::info!(
            "registered {} in the in-Wine Steam library folders ({})",
            library_root.display(),
            vdf_path.display()
        );
        true
    }
}

/// Register the library containing `install_path` in the in-Wine Steam client.
fn register_library_in_master_steam(steam_cfg: &MasterSteamConfig, install_path: &Path) -> bool {
    let Some(library_root) = install_path.ancestors().find_map(|path| {
        (path.file_name().and_then(|name| name.to_str()) == Some("steamapps"))
            .then(|| path.parent())
            .flatten()
    }) else {
        return false;
    };
    register_library_root_in_master_steam(steam_cfg, library_root)
}

pub async fn launch_game_via_master_steam(
    config: &LauncherConfig,
    app_id: u32,
    install_path: &Path,
    timeout: std::time::Duration,
    on_status: Option<&(dyn Fn(&str) + Send + Sync)>,
) -> Result<()> {
    let base_dir = config_dir()?;
    let steam_cfg = crate::core::steam_host::get_master_steam_config();
    let steam_exe = require_steam_exe(&steam_cfg)?;

    let mut registered = register_library_in_master_steam(&steam_cfg, install_path);
    if !config.steam_library_path.is_empty() {
        registered |= register_library_root_in_master_steam(
            &steam_cfg,
            Path::new(&config.steam_library_path),
        );
    }

    let wine = resolve_runtime_wine(config)?;

    // The in-Wine Steam CEF UI and the game's DXVK both need the runner's PE libs in
    // the prefix (a bare-wine prefix misses them).
    crate::core::runner::ensure_steam_wine_prefix_libs(&wine, &steam_cfg.wine_prefix);

    // The in-Wine Steam client must be up to authorise the launch and serve DRM. If it
    // isn't, start it silently and wait for it to come up before dispatching.
    let mut running = SteamClient::is_steam_running_in_prefix(&steam_cfg.wine_prefix);
    if registered && running {
        tracing::info!("a new Steam library was registered; restarting the in-Wine Steam client");
        stop_prefix_processes(&steam_cfg.wine_prefix);
        running = false;
    }
    if !running {
        tracing::info!("in-Wine Steam not running; starting it before -applaunch");
        launch_master_steam(&wine, &steam_exe, &steam_cfg, &base_dir)?;
        let mut ready = false;
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            if SteamClient::is_steam_running_in_prefix(&steam_cfg.wine_prefix) {
                ready = true;
                break;
            }
        }
        if !ready {
            return Err(anyhow!(
                "the in-Wine Steam client did not come up in time — sign in first with \
                 `aurelia steam-wine login`, then retry"
            ));
        }
        // A freshly-started client needs a moment more before it can service launches.
        tokio::time::sleep(std::time::Duration::from_secs(6)).await;
    }

    // Dispatch the launch through the in-Wine Steam. With a client already running this
    // forwards the request to it and returns quickly; the game starts as its child.
    let mut cmd = Command::new(&wine);
    cmd.arg(&steam_exe);
    cmd.arg("-applaunch");
    cmd.arg(app_id.to_string());
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::null());
    apply_master_steam_env(&mut cmd, &steam_cfg, &base_dir)?;
    cmd.spawn()
        .context("failed to dispatch -applaunch to the in-Wine Steam")?;

    // Identify the game by its install-dir basename (the manifest `installdir`), which
    // shows up in the running game's cmdline as `…\common\<installdir>\…exe`.
    let Some(installdir) = install_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
    else {
        return Ok(());
    };

    // Shader processing doesn't use the timeout.
    let prefix = steam_cfg.wine_prefix.clone();
    wait_for_launch(
        timeout,
        std::time::Duration::from_secs(1),
        || SteamClient::is_game_running_in_prefix(&prefix, &installdir),
        || SteamClient::is_shader_processing_in_prefix(&prefix),
        |message| {
            if let Some(cb) = on_status {
                cb(message);
            }
        },
    )
    .await
    .map_err(|waited| {
        anyhow!(crate::core::error::TypedError::new(
            crate::core::error::ErrorKind::Timeout,
            format!(
                "app {app_id} did not start within {}s of -applaunch; the in-Wine Steam may \
                 be updating it or showing a prompt (check its window), or raise \
                 --launch-timeout",
                waited.as_secs()
            ),
        ))
    })?;
    while SteamClient::is_game_running_in_prefix(&steam_cfg.wine_prefix, &installdir) {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    Ok(())
}

/// Wait until `game_running`, pausing during shaders.
///
/// `Err` carries the time counted against `timeout`.
pub(crate) async fn wait_for_launch(
    timeout: std::time::Duration,
    poll: std::time::Duration,
    mut game_running: impl FnMut() -> bool,
    mut shaders_busy: impl FnMut() -> bool,
    status: impl Fn(&str),
) -> std::result::Result<(), std::time::Duration> {
    let mut waited = std::time::Duration::ZERO;
    let mut processing = false;
    loop {
        tokio::time::sleep(poll).await;
        if game_running() {
            return Ok(());
        }
        if shaders_busy() {
            if !processing {
                status(
                    "The in-Wine Steam is processing Vulkan shaders; waiting for it to finish ...",
                );
                processing = true;
            }
            continue;
        }
        if processing {
            processing = false;
            status("Shader processing finished; waiting for the game to start ...");
        }
        waited += poll;
        if waited >= timeout {
            return Err(waited);
        }
    }
}

/// True when `path` looks like a real Windows executable.
///
/// PE binaries open with the `MZ` DOS header. The previous code only checked
/// `exists()`, so a CDN error page or a download interrupted midway was cached as
/// `SteamSetup.exe` and reused forever — every later install would "succeed" at the
/// download step and then hand wine a file it could not execute.
pub fn is_valid_setup_exe(path: &Path) -> bool {
    use std::io::Read;
    let mut header = [0u8; 2];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_ok()
        && &header == b"MZ"
}

/// Download `SteamSetup.exe` unless a valid one is already cached.
async fn ensure_steam_setup(path: &Path) -> Result<()> {
    if is_valid_setup_exe(path) {
        tracing::info!("Using cached SteamSetup.exe at {}", path.display());
        return Ok(());
    }
    if path.exists() {
        tracing::warn!(
            "Cached {} is not a valid Windows executable — re-downloading",
            path.display()
        );
    }
    download_steam_setup(path).await
}

async fn download_steam_setup(path: &Path) -> Result<()> {
    tracing::info!("Downloading SteamSetup.exe...");
    let url = "https://cdn.akamai.steamstatic.com/client/installer/SteamSetup.exe";
    let bytes = reqwest::get(url)
        .await
        .context("Failed to reach the Steam CDN to download SteamSetup.exe")?
        .error_for_status()
        .context("Steam CDN rejected the SteamSetup.exe download")?
        .bytes()
        .await
        .context("Failed to read the SteamSetup.exe response body")?;

    if bytes.len() < 2 || &bytes[..2] != b"MZ" {
        return Err(anyhow!(
            "Downloaded SteamSetup.exe is not a Windows executable ({} bytes from {url})",
            bytes.len()
        ));
    }

    // Write to a temp file and rename, so an interrupted write can never leave a
    // truncated SteamSetup.exe behind.
    let tmp = path.with_extension("exe.part");
    std::fs::write(&tmp, &bytes).with_context(|| format!("failed writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| {
        format!(
            "failed moving {} into place at {}",
            tmp.display(),
            path.display()
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests;
