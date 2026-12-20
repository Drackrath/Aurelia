//! Windows-DLL stand-in for Wine launches.
//!
//! See `docs/aureliaworks-windows-dll.md`.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use anyhow::{Context, Result, bail};

use crate::launch::error::{LaunchError, LaunchErrorKind};
use crate::launch::runners::CommandSpec;
use crate::launch::stand_in_lib::{HOST_INSTALL, verify};
use crate::launch::stand_in_pe::{HOST_EXE, PeArch};

pub use super::{DAEMON_TCP_ENV, TOKEN_ENV};
/// Stand-in log, as a Windows path.
pub const LOG_ENV: &str = "AURELIAWORKS_LOG";

/// Prefix folder holding the DLLs.
pub const PREFIX_DIR: &str = "drive_c/aureliaworks";
/// Same folder, as Windows sees it.
pub const PREFIX_DIR_WIN: &str = r"C:\aureliaworks";
/// Key `steam_api` reads.
pub const ACTIVE_PROCESS_KEY: &str = r"Software\Valve\Steam\ActiveProcess";

/// Message when no DLL is installed.
pub const MISSING_DLL: &str = "aureliaworks is on and this Wine launch needs the Windows \
     stand-in DLL, but none is installed; run `aurelia config aureliaworks --install`, or build \
     aureliaworks for x86_64-pc-windows-gnu (i686-pc-windows-gnu for 32-bit games, which the \
     releases lack) and pass it with `--path <steamclient.dll or checkout>`";

/// Which stand-in a launch uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavour {
    /// `steamclient.so` in the bwrap overlay.
    So,
    /// `steamclient(64).dll` in the prefix.
    Dll,
}

/// Program is a bare Wine binary.
pub fn is_wine_binary(program: &Path) -> bool {
    program
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| matches!(n, "wine" | "wine64" | "wine-preloader" | "wine64-preloader"))
}

/// Flavour for a Wine runner launch.
///
/// Proton and umu keep the `.so`.
pub fn wine_flavour(macos: bool, program: &Path) -> Flavour {
    if macos || is_wine_binary(program) {
        Flavour::Dll
    } else {
        Flavour::So
    }
}

/// Flavour of the configured Wine runner.
///
/// Ignores one-off `--proton` overrides.
pub fn configured_flavour(config: &crate::core::config::LauncherConfig, app_id: u32) -> Flavour {
    let macos = cfg!(target_os = "macos");
    let name = config
        .game_configs
        .get(&app_id)
        .and_then(|g| g.forced_proton_version.as_deref())
        .unwrap_or(&config.proton_version);
    let root = Path::new(&config.steam_library_path);
    let runner = crate::core::runner::resolve_runner(name, root);
    let program = crate::core::runner::build_runner_command(&runner)
        .map(|c| PathBuf::from(c.get_program()))
        .unwrap_or_default();
    wine_flavour(macos, &program)
}

/// Flavour for a spawn-ready command.
///
/// `None`: this runner gets no stand-in.
pub fn flavour_for(macos: bool, runner: &str, spec: &CommandSpec) -> Option<Flavour> {
    match runner {
        "Wine-TKG" => Some(wine_flavour(macos, &spec.program)),
        // Native macOS games stay excluded.
        "Native" if !macos => Some(Flavour::So),
        _ => None,
    }
}

/// Stand-in allowed for this target.
pub fn target_supported(macos: bool, windows_build: bool) -> bool {
    !macos || windows_build
}

/// Issued token, held per launch.
pub struct Lease {
    /// `127.0.0.1:<port>`.
    pub addr: String,
    /// 64 lowercase hex characters.
    pub token: String,
    /// Dropping it revokes the token.
    _hold: Box<dyn Send + Sync>,
}

impl Lease {
    /// Wrap an issued token.
    pub fn new(addr: String, token: String, hold: Box<dyn Send + Sync>) -> Self {
        Self {
            addr,
            token,
            _hold: hold,
        }
    }
}

impl std::fmt::Debug for Lease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the token.
        f.debug_struct("Lease").field("addr", &self.addr).finish()
    }
}

/// Future an issuer returns.
pub type LeaseFuture = Pin<Box<dyn Future<Output = Result<Lease>> + Send>>;
/// Asks the daemon for a token.
pub type Issuer = fn(u32) -> LeaseFuture;

static ISSUER: std::sync::OnceLock<Issuer> = std::sync::OnceLock::new();

/// Install the token issuer once.
pub fn set_token_issuer(issuer: Issuer) {
    let _ = ISSUER.set(issuer);
}

/// Token bound to `app_id`.
pub async fn issue_token(app_id: u32) -> Result<Lease> {
    let Some(issuer) = ISSUER.get() else {
        bail!("no Aurelia daemon to issue a stand-in token");
    };
    issuer(app_id).await
}

/// Installed Wine stand-in files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WineLibs {
    pub win64: Option<PathBuf>,
    pub win32: Option<PathBuf>,
    pub host: Option<PathBuf>,
}

/// Installed DLLs in `dir`, hash-checked.
pub fn resolve_wine_libs(dir: &Path) -> Result<WineLibs> {
    let pick = |rel: &str| Some(dir.join(rel)).filter(|p| p.is_file());
    let libs = WineLibs {
        win64: pick(&format!("win64/{}", PeArch::X86_64.dll_name())),
        win32: pick(&format!("win32/{}", PeArch::I386.dll_name())),
        host: pick(HOST_INSTALL),
    };
    if libs.win64.is_none() && libs.win32.is_none() {
        bail!("{MISSING_DLL} (looked in {})", dir.display());
    }
    for file in [&libs.win64, &libs.win32, &libs.host].into_iter().flatten() {
        verify(file)?;
    }
    Ok(libs)
}

/// Unix path as Wine's `Z:` drive.
pub fn dos_path(path: &Path) -> String {
    format!("Z:{}", path.to_string_lossy().replace('/', "\\"))
}

/// One registry value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegValue {
    Sz(String),
    Dword(u32),
    /// `hex...:` data, kept verbatim.
    Raw(String),
}

/// Unescape a `user.reg` string body.
fn unescape(body: &str) -> String {
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Parse one `"name"=data` line.
fn parse_value_line(line: &str) -> Option<(String, RegValue)> {
    let rest = line.strip_prefix('"')?;
    let mut name = String::new();
    let mut chars = rest.char_indices();
    let mut end = None;
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                if let Some((_, next)) = chars.next() {
                    name.push(next);
                }
            }
            '"' => {
                end = Some(i);
                break;
            }
            c => name.push(c),
        }
    }
    let data = rest.get(end? + 1..)?.strip_prefix('=')?;
    let value = if let Some(s) = data.strip_prefix('"') {
        RegValue::Sz(unescape(s.strip_suffix('"')?))
    } else if let Some(hex) = data.strip_prefix("dword:") {
        RegValue::Dword(u32::from_str_radix(hex.trim(), 16).ok()?)
    } else if data.starts_with("hex") {
        RegValue::Raw(data.to_string())
    } else {
        return None;
    };
    Some((name, value))
}

/// Values of `key` in `user.reg` text.
pub fn read_user_reg(text: &str, key: &str) -> HashMap<String, RegValue> {
    let wanted = key.to_ascii_lowercase().replace('\\', "\\\\");
    let mut out = HashMap::new();
    let mut inside = false;
    for line in text.lines() {
        if let Some(header) = line.strip_prefix('[') {
            let name = header.split(']').next().unwrap_or_default();
            inside = name.to_ascii_lowercase() == wanted;
            continue;
        }
        if inside && let Some((name, value)) = parse_value_line(line) {
            out.insert(name.to_ascii_lowercase(), value);
        }
    }
    out
}

/// Escape for a `.reg` string.
fn escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// REGEDIT4 file setting or deleting values.
///
/// `None` deletes the value.
pub fn reg_file(key: &str, values: &[(&str, Option<RegValue>)]) -> String {
    let mut out = format!("REGEDIT4\r\n\r\n[HKEY_CURRENT_USER\\{key}]\r\n");
    for (name, value) in values {
        let data = match value {
            None => "-".to_string(),
            Some(RegValue::Sz(s)) => format!("\"{}\"", escape(s)),
            Some(RegValue::Dword(d)) => format!("dword:{d:08x}"),
            Some(RegValue::Raw(raw)) => raw.clone(),
        };
        out.push_str(&format!("\"{}\"={data}\r\n", escape(name)));
    }
    out.push_str("\r\n");
    out
}

/// Values Aurelia sets per launch.
pub fn launch_values(libs: &WineLibs, account_id: Option<u32>) -> Vec<(&'static str, RegValue)> {
    let mut out = Vec::new();
    let win = |arch: PeArch| RegValue::Sz(format!(r"{PREFIX_DIR_WIN}\{}", arch.dll_name()));
    if libs.win32.is_some() {
        out.push(("SteamClientDll", win(PeArch::I386)));
    }
    if libs.win64.is_some() {
        out.push(("SteamClientDll64", win(PeArch::X86_64)));
    }
    out.push(("Universe", RegValue::Sz("Public".to_string())));
    if let Some(account) = account_id {
        out.push(("ActiveUser", RegValue::Dword(account)));
    }
    out
}

/// Previous values, `None` when absent.
pub fn restore_values(
    previous: &HashMap<String, RegValue>,
    set: &[(&'static str, RegValue)],
) -> Vec<(&'static str, Option<RegValue>)> {
    set.iter()
        .map(|(name, _)| (*name, previous.get(&name.to_ascii_lowercase()).cloned()))
        .collect()
}

/// Run the helper, then the game.
///
/// Bare Wine args: `[game.exe, args...]`.
pub fn wrap_with_host(args: &[String]) -> Option<Vec<String>> {
    let (game, rest) = args.split_first()?;
    // URL launches stay unwrapped.
    if game == "start" {
        return None;
    }
    let game = if game.starts_with('/') {
        dos_path(Path::new(game))
    } else {
        game.clone()
    };
    let host = format!(r"{PREFIX_DIR_WIN}\{HOST_EXE}");
    Some(
        [host, game]
            .into_iter()
            .chain(rest.iter().cloned())
            .collect(),
    )
}

/// Restores the registry after exit.
#[derive(Debug)]
pub struct Session {
    lease: Lease,
    program: PathBuf,
    env: HashMap<String, String>,
    restore_reg: PathBuf,
}

impl Session {
    /// Restore registry values, revoke token.
    pub async fn finish(self) {
        let Session {
            lease,
            program,
            env,
            restore_reg,
        } = self;
        if let Err(e) = run_regedit(&program, &env, &restore_reg).await {
            tracing::warn!("stand-in: could not restore the prefix registry: {e:#}");
        }
        drop(lease);
    }
}

/// `regedit /S`, bounded wait.
async fn run_regedit(program: &Path, env: &HashMap<String, String>, file: &Path) -> Result<()> {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let mut cmd = tokio::process::Command::new(program);
    cmd.arg("regedit")
        .arg("/S")
        .arg(format!(r"{PREFIX_DIR_WIN}\{name}"))
        .envs(env)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let status = tokio::time::timeout(std::time::Duration::from_secs(120), cmd.status())
        .await
        .context("regedit timed out")?
        .with_context(|| format!("cannot run {} regedit", program.display()))?;
    if !status.success() {
        bail!("regedit exited with {status}");
    }
    Ok(())
}

/// Copy the DLLs into the prefix.
pub fn copy_into_prefix(libs: &WineLibs, prefix: &Path) -> Result<PathBuf> {
    let dir = prefix.join(PREFIX_DIR);
    let files = [
        (&libs.win64, PeArch::X86_64.dll_name()),
        (&libs.win32, PeArch::I386.dll_name()),
        (&libs.host, HOST_EXE),
    ];
    for (src, name) in files {
        let dest = dir.join(name);
        match src {
            Some(src) => crate::launch::stand_in_lib::copy_atomic(src, &dest)?,
            // Stale copies would load.
            None => {
                let _ = std::fs::remove_file(&dest);
            }
        }
    }
    Ok(dir)
}

/// Everything a DLL launch needs.
pub struct Request<'a> {
    pub spec: &'a CommandSpec,
    pub libs: &'a WineLibs,
    pub account_id: Option<u32>,
    pub log: Option<&'a Path>,
    pub lease: Lease,
}

fn launch_error(e: anyhow::Error) -> LaunchError {
    LaunchError::new(LaunchErrorKind::Dependency, format!("{e:#}"))
}

/// Install, register, wrap the command.
pub async fn prepare(req: Request<'_>) -> Result<(CommandSpec, Session), LaunchError> {
    let Request {
        spec,
        libs,
        account_id,
        log,
        lease,
    } = req;
    let prefix = spec
        .env
        .get("WINEPREFIX")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| {
            LaunchError::new(
                LaunchErrorKind::Environment,
                "the stand-in DLL needs WINEPREFIX for this launch",
            )
        })?;
    let dir = copy_into_prefix(libs, &prefix).map_err(launch_error)?;
    let previous = std::fs::read_to_string(prefix.join("user.reg"))
        .map(|text| read_user_reg(&text, ACTIVE_PROCESS_KEY))
        .unwrap_or_default();
    let set = launch_values(libs, account_id);
    let apply: Vec<_> = set.iter().map(|(n, v)| (*n, Some(v.clone()))).collect();
    let apply_reg = dir.join("apply.reg");
    let restore_reg = dir.join("restore.reg");
    let write = |path: &Path, text: String| {
        std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
    };
    write(&apply_reg, reg_file(ACTIVE_PROCESS_KEY, &apply)).map_err(launch_error)?;
    let restore = restore_values(&previous, &set);
    write(&restore_reg, reg_file(ACTIVE_PROCESS_KEY, &restore)).map_err(launch_error)?;
    run_regedit(&spec.program, &spec.env, &apply_reg)
        .await
        .map_err(launch_error)?;

    let mut out = spec.clone();
    out.env.insert(DAEMON_TCP_ENV.into(), lease.addr.clone());
    out.env.insert(TOKEN_ENV.into(), lease.token.clone());
    crate::launch::stand_in_lib::add_steam_launch_env(&mut out.env);
    if let Some(log) = log {
        out.env.insert(LOG_ENV.into(), dos_path(log));
    }
    match libs.host.as_ref().and_then(|_| wrap_with_host(&spec.args)) {
        Some(args) => out.args = args,
        None => tracing::warn!(
            "stand-in: no {HOST_EXE} installed; games on old Steamworks SDKs need a live \
             ActiveProcess pid and may fail SteamAPI_Init"
        ),
    }
    let session = Session {
        lease,
        program: spec.program.clone(),
        env: spec.env.clone(),
        restore_reg,
    };
    Ok((out, session))
}

#[cfg(test)]
mod tests;
