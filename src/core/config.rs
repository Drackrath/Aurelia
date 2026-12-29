use crate::core::models::{ExtraKeys, OwnedGame, SessionState, SteamPrefixMode, UserConfigStore};
use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::fs;

mod edit;
pub use edit::*;

/// Serialize `value` as pretty JSON and write it to `path`, creating the parent
/// directory first. Shared by the `save_*` helpers so the create-dir / serialize /
/// write / error-context sequence lives in one place.
async fn write_json_pretty<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let body = serde_json::to_string_pretty(value)?;
    crate::core::atomic::write_atomic_async(path.to_path_buf(), body.into_bytes(), false).await
}

/// Owner-only [`write_json_pretty`] for secrets.
async fn write_json_private<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let body = serde_json::to_string_pretty(value)?;
    crate::core::atomic::write_atomic_async(path.to_path_buf(), body.into_bytes(), true).await
}

/// Read `path` and parse it as JSON into `T`. Shared by the `load_*` helpers so the
/// read / parse / error-context sequence lives in one place. Callers handle the
/// missing-file fallback themselves, since each returns a different default.
async fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let raw = fs::read_to_string(path)
        .await
        .with_context(|| format!("failed reading {}", path.display()))?;
    serde_json::from_str(&raw).with_context(|| format!("failed parsing {}", path.display()))
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct GameConfig {
    pub forced_proton_version: Option<String>,
    pub platform_preference: Option<String>,
    /// Which launch backend this game uses. `Auto` (default) keeps Aurelia's normal
    /// native-vs-Proton selection; `Luxtorpeda` routes the game through the optional
    /// luxtorpeda native-engine plugin (Linux only, requires `luxtorpeda_enabled`).
    #[serde(default)]
    pub runner: GameRunner,
    /// Per-game launch script path. When set (and not overridden/bypassed at launch),
    /// Aurelia wraps the resolved launch command with this script. Takes precedence
    /// over the auto-detected `<script_dir>/<app_id>.sh|bat`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_script: Option<String>,
    /// Depot → manifest ids this game is pinned to (recorded when the game is
    /// downgraded or pinned). Used to display what an update lock is holding the
    /// game at; empty when the game isn't pinned.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub pinned_manifests: HashMap<u32, u64>,
    /// Whether Aurelia's update commands are locked for this game. A pinned game is
    /// not upgraded by `update` / `check-updates` (which report it as pinned).
    #[serde(default)]
    pub pinned: bool,
    /// Overrides `enable_cloud_sync` for `play`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_sync: Option<bool>,
    /// Custom compatdata folder; prefix is `<dir>/pfx`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix_dir: Option<PathBuf>,
    /// Steam Linux Runtime for this game.
    #[serde(default, skip_serializing_if = "is_auto_runtime")]
    pub linux_runtime: crate::launch::linux_runtime::RuntimeChoice,
    /// Unknown keys, kept on save.
    #[serde(flatten)]
    pub extra: ExtraKeys,
}

/// Skip serializing the default choice.
fn is_auto_runtime(choice: &crate::launch::linux_runtime::RuntimeChoice) -> bool {
    *choice == crate::launch::linux_runtime::RuntimeChoice::Auto
}

/// Per-game launch backend selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum GameRunner {
    /// Aurelia's normal selection (native Linux executable, or Proton/Wine for Windows).
    #[default]
    Auto,
    /// Route through the luxtorpeda native-engine plugin.
    Luxtorpeda,
    /// Route through the umu-launcher plugin (Proton via umu; Linux only, requires `umu_enabled`).
    Umu,
}

/// Network proxy settings applied to all of Aurelia's HTTP(S) traffic: the Steam
/// Community/store/market web endpoints, depot content downloads (steam-cdn), and the
/// GitHub/Codeberg release lookups used by the Proton/plugin managers. Empty by default
/// (a direct connection). See [`crate::core::net`] for how these are applied.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ProxyConfig {
    /// Proxy URL for all HTTP(S) requests, e.g. `http://host:8080`,
    /// `http://user:pass@host:8080`, or `socks5://host:1080`. `None` = direct.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Comma-separated hosts/domains that bypass the proxy (`NO_PROXY` semantics),
    /// e.g. `localhost,127.0.0.1,.internal`. `None` = no exceptions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_proxy: Option<String>,
    /// Unknown keys, kept on save.
    #[serde(flatten)]
    pub extra: ExtraKeys,
}

/// Steam presence the session daemon
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ChatPresence {
    #[default]
    Offline,
    Online,
}

impl ChatPresence {
    /// The raw EPersonaState
    pub fn persona_state(self) -> u32 {
        match self {
            ChatPresence::Offline => 7,
            ChatPresence::Online => 1,
        }
    }
}

/// `config platform-switch-install` modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformSwitchInstall {
    /// Download on the next `play`.
    #[default]
    Play,
    /// Download when the platform is set.
    Switch,
}

/// `config update-staging` modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStaging {
    /// Stage; in place when out of room.
    #[default]
    Auto,
    /// Always stage beside the install.
    Stage,
    /// Overwrite the install, Steam closed.
    InPlace,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LauncherConfig {
    pub steam_library_path: String,
    pub proton_version: String,
    // (default: offline).
    #[serde(default)]
    pub chat_presence: ChatPresence,
    #[serde(default)]
    pub steam_wine_runner: PathBuf,
    #[serde(default)]
    pub steam_prefix_mode: SteamPrefixMode,
    pub enable_cloud_sync: bool,
    #[serde(default)]
    pub use_shared_compat_data: bool,
    #[serde(default = "crate::core::models::default_true")]
    pub windows_steam_discovery_enabled: bool,
    #[serde(default)]
    pub preferred_launch_options: HashMap<u32, String>,
    #[serde(default)]
    pub game_configs: HashMap<u32, GameConfig>,
    /// Master toggle for the optional luxtorpeda native-engine plugin. When `false`
    /// (default) nothing is ever downloaded and no game is routed through luxtorpeda.
    #[serde(default)]
    pub luxtorpeda_enabled: bool,
    /// Path to an externally-managed luxtorpeda install (a directory containing, or holding
    /// a subdirectory with, `toolmanifest.vdf`). When set, Aurelia uses this install and
    /// never downloads its own managed copy. `None` (default) uses the on-the-fly download.
    #[serde(default)]
    pub luxtorpeda_path: Option<String>,
    /// Master toggle for the optional umu-launcher plugin. When `false` (default)
    /// nothing is ever downloaded and no game is routed through umu.
    #[serde(default)]
    pub umu_enabled: bool,
    /// Path to an externally-managed umu install (a directory containing `umu-run`, or the
    /// `umu-run` binary itself). When set, Aurelia uses this install and never downloads its
    /// own managed copy. `None` (default) uses the on-the-fly download.
    #[serde(default)]
    pub umu_path: Option<String>,
    /// Persistent default Steam API language *name* (e.g. "german") used by
    /// `aurelia achievements` when `--lang` is not given. `None` = use "english".
    #[serde(default)]
    pub language: Option<String>,
    /// Store country code for prices (`None` = locale/US).
    #[serde(default)]
    pub country: Option<String>,
    /// Network proxy for all HTTP(S) communication. Empty by default (a direct
    /// connection). Applied process-wide at startup; see [`crate::core::net`].
    #[serde(default)]
    pub proxy: ProxyConfig,
    /// Global default Steam-integration policy for game launches, applied when a
    /// game's own `steam_wine_policy` is `Auto`. `Auto` (default) prefers the host
    /// Steam client and falls back to the Steam-Wine client when `--steam` is used
    /// and no host Steam is installed; `Enabled` always uses the Steam-Wine client;
    /// `Disabled` never does. Set with `aurelia config steam-wine-policy`.
    #[serde(default)]
    pub steam_wine_policy: crate::core::models::SteamWinePolicy,
    /// Whether the daemon resumes interrupted installs on start.
    #[serde(default)]
    pub install_resume: crate::library::backlog::InstallResume,
    /// When a newly pinned platform downloads.
    #[serde(default)]
    pub platform_switch_install: PlatformSwitchInstall,
    /// Where updates download.
    #[serde(default)]
    pub update_staging: UpdateStaging,
    /// Vulkan shader pre-caching before launch.
    #[serde(default)]
    pub shader_precache: crate::launch::shaders::ShaderPrecache,
    /// Hide launch options not installed.
    #[serde(default = "crate::core::models::default_true")]
    pub hide_uninstalled_launch_options: bool,
    /// Fallback to Steam local launch options (if any) when Aurelia does not
    /// have any launch options set for a game.
    #[serde(default = "crate::core::models::default_true")]
    pub steam_launch_options_fallback: bool,
    /// Auto-install Proton anti-cheat runtimes.
    #[serde(default = "crate::core::models::default_true")]
    pub anticheat_auto_install: bool,
    /// Run games in Steam Linux Runtimes.
    #[serde(default = "crate::core::models::default_true")]
    pub linux_runtime: bool,
    /// Auto-install missing Steam Linux Runtimes.
    #[serde(default = "crate::core::models::default_true")]
    pub linux_runtime_auto_install: bool,
    /// Opt-in gate for experimental features. Off by default. Currently gates the
    /// browser/OpenID identity check (`login --openid`) and web-token auth
    /// (`login --web-token`), which prove identity / enable web-surface commands
    /// but cannot create the full client session that library/install/launch need.
    /// Enable with `aurelia config experimental true` or `AURELIA_EXPERIMENTAL=1`.
    #[serde(default)]
    pub experimental: bool,
    /// Keep `session.json` encrypted with the OS-keyring key.
    /// Enabled automatically by the first successful login.
    #[serde(default)]
    pub encrypt_session: bool,
    /// Max seconds `user` waits for status.
    #[serde(default = "default_persona_wait_secs")]
    pub persona_wait_secs: u64,
    /// Global download limit in kbit/s; 0 is unlimited.
    #[serde(default)]
    pub download_limit_kbit: u64,
    /// Launch games with stand-in steamclient.so.
    #[serde(default, alias = "steamworks_client")]
    pub aureliaworks: bool,
    /// Stand-in only while Steam is down.
    #[serde(default, alias = "steamworks_client_auto")]
    pub aureliaworks_auto: bool,
    /// Steam install stand-in launches use.
    #[serde(default, alias = "steamworks_steam_install")]
    pub aureliaworks_steam_install: crate::core::models::StandInSteamInstall,
    /// Refuse stand-in launches without a ticket.
    #[serde(
        default = "crate::core::models::default_true",
        alias = "steamworks_ticket_check"
    )]
    pub aureliaworks_ticket_check: bool,
    /// Stand-in library file or directory.
    #[serde(default, alias = "steamworks_client_path")]
    pub aureliaworks_path: Option<String>,
    /// Anti-cheat games allowed with stand-in.
    #[serde(default, alias = "steamworks_allowed_protected")]
    pub aureliaworks_allowed_protected: Vec<u32>,
    /// Stand-in games may write Cloud files.
    #[serde(
        default = "crate::core::models::default_true",
        alias = "steamworks_cloud_write"
    )]
    pub aureliaworks_cloud_write: bool,
    /// Games may store stats, achievements.
    #[serde(
        default = "crate::core::models::default_true",
        alias = "steamworks_stats_writes"
    )]
    pub aureliaworks_stats_writes: bool,
    /// Games may create, edit Workshop items.
    #[serde(
        default = "crate::core::models::default_true",
        alias = "steamworks_workshop_publish"
    )]
    pub aureliaworks_workshop_publish: bool,
    /// Steam cell id to download from; 0 automatic.
    #[serde(default)]
    pub download_region: u32,
    /// Seconds a DLC list stays cached.
    #[serde(default = "default_dlc_list_cache_secs")]
    pub dlc_list_cache_secs: u64,
    /// Seconds DLC ownership stays cached.
    #[serde(default = "default_dlc_owned_cache_secs")]
    pub dlc_owned_cache_secs: u64,
    /// Idle minutes before daemon exits; 0 off.
    #[serde(default)]
    pub daemon_idle_timeout_mins: u64,
    /// Unknown keys, kept on save.
    #[serde(flatten)]
    pub extra: ExtraKeys,
}

/// kbit/s to bytes/s.
pub fn kbit_to_bytes(kbit: u64) -> u64 {
    kbit.saturating_mul(1000) / 8
}

/// Default `persona_wait_secs`.
pub const DEFAULT_PERSONA_WAIT_SECS: u64 = 30;

fn default_persona_wait_secs() -> u64 {
    DEFAULT_PERSONA_WAIT_SECS
}

fn default_dlc_list_cache_secs() -> u64 {
    DLC_LIST_TTL_SECS
}

fn default_dlc_owned_cache_secs() -> u64 {
    DLC_OWNED_TTL_SECS
}

impl LauncherConfig {
    /// Whether `play` syncs this game.
    pub fn cloud_sync_enabled(&self, app_id: u32) -> bool {
        self.game_configs
            .get(&app_id)
            .and_then(|g| g.cloud_sync)
            .unwrap_or(self.enable_cloud_sync)
    }

    /// Custom compatdata folder, if set.
    pub fn prefix_dir(&self, app_id: u32) -> Option<&Path> {
        self.game_configs
            .get(&app_id)
            .and_then(|g| g.prefix_dir.as_deref())
    }

    /// Cell to download from, given Steam's pick.
    pub fn download_cell(&self, automatic: u32) -> u32 {
        match self.download_region {
            0 => automatic,
            cell => cell,
        }
    }

    /// Download limit in bytes/s; 0 is unlimited.
    pub fn download_limit_bytes(&self) -> u64 {
        kbit_to_bytes(self.download_limit_kbit)
    }

    pub async fn load() -> Result<Self> {
        load_launcher_config().await
    }

    pub async fn save(&self) -> Result<()> {
        save_launcher_config(self).await
    }
}

impl Default for LauncherConfig {
    fn default() -> Self {
        let steam_library_path = detect_steam_path()
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_else(|| {
                home_dir()
                    .map(|home| home.join("Games").join("Aurelia"))
                    .unwrap_or_else(|_| PathBuf::from("~/Games/Aurelia"))
                    .to_string_lossy()
                    .into_owned()
            });

        Self {
            steam_library_path,
            proton_version: "experimental".to_string(),
            chat_presence: ChatPresence::default(),
            steam_wine_runner: PathBuf::new(),
            steam_prefix_mode: SteamPrefixMode::default(),
            enable_cloud_sync: true,
            use_shared_compat_data: false,
            windows_steam_discovery_enabled: true,
            preferred_launch_options: HashMap::new(),
            game_configs: HashMap::new(),
            luxtorpeda_enabled: false,
            luxtorpeda_path: None,
            umu_enabled: false,
            umu_path: None,
            language: None,
            country: None,
            proxy: ProxyConfig::default(),
            steam_wine_policy: crate::core::models::SteamWinePolicy::default(),
            install_resume: crate::library::backlog::InstallResume::default(),
            platform_switch_install: PlatformSwitchInstall::default(),
            update_staging: UpdateStaging::default(),
            shader_precache: crate::launch::shaders::ShaderPrecache::default(),
            hide_uninstalled_launch_options: true,
            steam_launch_options_fallback: true,
            anticheat_auto_install: true,
            linux_runtime: true,
            linux_runtime_auto_install: true,
            experimental: false,
            encrypt_session: false,
            persona_wait_secs: DEFAULT_PERSONA_WAIT_SECS,
            download_limit_kbit: 0,
            aureliaworks: false,
            aureliaworks_auto: false,
            aureliaworks_steam_install: Default::default(),
            aureliaworks_ticket_check: true,
            aureliaworks_path: None,
            aureliaworks_allowed_protected: Vec::new(),
            aureliaworks_cloud_write: true,
            aureliaworks_stats_writes: true,
            aureliaworks_workshop_publish: true,
            download_region: 0,
            dlc_list_cache_secs: DLC_LIST_TTL_SECS,
            dlc_owned_cache_secs: DLC_OWNED_TTL_SECS,
            daemon_idle_timeout_mins: 0,
            extra: ExtraKeys::new(),
        }
    }
}

/// Whether experimental features are enabled: the `experimental` config toggle,
/// or the `AURELIA_EXPERIMENTAL` environment variable set to a truthy value
/// (anything other than empty, `0`, or `false`). The env var lets a driver or a
/// one-off invocation opt in without persisting the setting.
pub async fn experimental_enabled() -> bool {
    if experimental_env_override() {
        return true;
    }
    load_launcher_config()
        .await
        .map(|config| config.experimental)
        .unwrap_or(false)
}

/// Whether `AURELIA_EXPERIMENTAL` turns them on.
pub fn experimental_env_override() -> bool {
    std::env::var_os("AURELIA_EXPERIMENTAL").is_some_and(|value| {
        let value = value.to_string_lossy();
        let value = value.trim();
        !value.is_empty()
            && !value.eq_ignore_ascii_case("0")
            && !value.eq_ignore_ascii_case("false")
    })
}

pub fn detect_steam_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let candidates = [PathBuf::from(r"C:\Program Files (x86)\Steam")];
        candidates.into_iter().find(|path| path.exists())
    }

    #[cfg(not(target_os = "windows"))]
    {
        let home = std::env::var("HOME").ok()?;
        // Legacy order first, then Flatpak/Snap.
        let mut candidates = vec![
            PathBuf::from(&home).join(".steam/steam"),
            PathBuf::from(&home).join(".local/share/Steam"),
            PathBuf::from(&home).join(".steam/root"),
        ];
        candidates.extend(crate::library::steam_root_candidates());
        pick_steam_root(&candidates)
    }
}

/// Newest `loginusers.vdf` root, else first existing.
pub fn pick_steam_root(candidates: &[PathBuf]) -> Option<PathBuf> {
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut first: Option<PathBuf> = None;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for path in candidates {
        if !path.exists() {
            continue;
        }
        // Symlinked roots count once.
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        if seen.contains(&canonical) {
            continue;
        }
        seen.push(canonical);
        if first.is_none() {
            first = Some(path.clone());
        }
        let modified = std::fs::metadata(path.join("config/loginusers.vdf"))
            .and_then(|m| m.modified())
            .ok();
        if let Some(modified) = modified
            && best.as_ref().is_none_or(|(t, _)| modified > *t)
        {
            best = Some((modified, path.clone()));
        }
    }
    best.map(|(_, p)| p).or(first)
}

/// Resolve the user's home directory in a cross-platform way.
///
/// On Unix this is `HOME`; on Windows that variable is normally unset, so we
/// fall back to `USERPROFILE` (and finally `HOMEDRIVE`+`HOMEPATH`).
pub fn home_dir() -> Result<PathBuf> {
    let from = |var: &str| std::env::var_os(var).filter(|v| !v.is_empty());

    if let Some(home) = from("HOME").or_else(|| from("USERPROFILE")) {
        return Ok(PathBuf::from(home));
    }

    if let (Some(drive), Some(path)) = (from("HOMEDRIVE"), from("HOMEPATH")) {
        let mut combined = PathBuf::from(drive);
        combined.push(path);
        return Ok(combined);
    }

    anyhow::bail!(
        "could not determine home directory (none of HOME, USERPROFILE, or HOMEDRIVE/HOMEPATH are set)"
    )
}

pub fn config_dir() -> Result<PathBuf> {
    // embedding driver
    if let Some(dir) = std::env::var_os("AURELIA_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    // Lib tests: throwaway dir. Bin tests excluded.
    #[cfg(test)]
    {
        static TEST_DIR: std::sync::LazyLock<PathBuf> =
            std::sync::LazyLock::new(|| tempfile::tempdir().expect("test config dir").keep());
        Ok(TEST_DIR.clone())
    }
    #[cfg(not(test))]
    resolve_config_dir(std::env::var_os("XDG_CONFIG_HOME"), home_config_dir())
}

/// `~/.config/Aurelia`, ignoring `XDG_CONFIG_HOME`.
pub fn home_config_dir() -> Result<PathBuf> {
    // Per component: no mixed Windows separators.
    Ok(home_dir()?.join(".config").join("Aurelia"))
}

/// XDG dir, unless only `~/.config/Aurelia` exists.
fn resolve_config_dir(
    xdg: Option<std::ffi::OsString>,
    home_config: Result<PathBuf>,
) -> Result<PathBuf> {
    // The spec ignores relative paths.
    let Some(xdg) = xdg.map(PathBuf::from).filter(|p| p.is_absolute()) else {
        return home_config;
    };
    let dir = xdg.join("Aurelia");
    match home_config {
        // Keep existing sessions and prefixes.
        Ok(old) if !dir.exists() && old.is_dir() => Ok(old),
        _ => Ok(dir),
    }
}

pub async fn ensure_config_dirs() -> Result<()> {
    let config = config_dir()?;
    fs::create_dir_all(&config).await?;
    let images = opensteam_image_cache_dir()?;
    fs::create_dir_all(&images).await?;
    Ok(())
}

pub fn opensteam_image_cache_dir() -> Result<PathBuf> {
    Ok(config_dir()?.join("images"))
}

pub fn data_dir() -> Result<PathBuf> {
    config_dir()
}

/// Stored session (`session.json`) path.
pub fn session_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("session.json"))
}

pub async fn load_session() -> Result<SessionState> {
    let session_path = session_path()?;
    if !session_path.exists() {
        return Ok(SessionState::default());
    }
    let raw = fs::read_to_string(&session_path)
        .await
        .with_context(|| format!("failed reading {}", session_path.display()))?;
    // Encrypted sessions decrypt on the fly.
    if let Some(envelope) = crate::core::session_crypto::EncryptedSession::from_json(&raw) {
        // Keyring-keyed: automatic, never prompts.
        let key = tokio::task::spawn_blocking(crate::core::session_crypto::keyring_secret)
            .await
            .ok()
            .flatten()
            .context(
                "session.json is keyed to the OS keyring, which is unavailable — \
                 unlock the keyring, or run `aurelia logout` and then `aurelia login`",
            )?;
        let plain = crate::core::session_crypto::decrypt(&envelope, &key)?;
        return serde_json::from_slice(&plain)
            .with_context(|| format!("failed parsing decrypted {}", session_path.display()));
    }
    serde_json::from_str(&raw).with_context(|| format!("failed parsing {}", session_path.display()))
}

/// Whether saves must encrypt the session.
///
/// True once a login enabled encryption, or when the file on disk is
/// already an encrypted envelope — an existing encrypted session is never
/// silently rewritten as plaintext.
async fn session_encryption_active(session_path: &Path) -> bool {
    if let Ok(config) = load_launcher_config().await
        && config.encrypt_session
    {
        return true;
    }
    session_file_encrypted(session_path).await
}

/// Whether session.json is an encrypted envelope.
async fn session_file_encrypted(session_path: &Path) -> bool {
    match fs::read_to_string(session_path).await {
        Ok(raw) => crate::core::session_crypto::EncryptedSession::from_json(&raw).is_some(),
        Err(_) => false,
    }
}

pub async fn save_session(session: &SessionState) -> Result<()> {
    let session_path = session_path()?;
    let encrypt = session_encryption_active(&session_path).await;
    let key = if encrypt {
        // Automatic OS-keyring key; created on demand, never prompts.
        tokio::task::spawn_blocking(crate::core::session_crypto::keyring_secret_or_create)
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    save_session_to(&session_path, session, encrypt, key).await
}

/// Write the session, never downgrading encryption.
pub(crate) async fn save_session_to(
    session_path: &Path,
    session: &SessionState,
    encrypt: bool,
    key: Option<String>,
) -> Result<()> {
    if !encrypt {
        return write_json_private(session_path, session).await;
    }
    match key {
        Some(key) => {
            let plain = serde_json::to_vec(session)?;
            let mut envelope = crate::core::session_crypto::encrypt(&plain, &key)?;
            envelope.keyring = true;
            // Display hint, readable without the key.
            envelope.display_name = session
                .persona_name
                .clone()
                .or_else(|| session.account_name.clone());
            write_json_private(session_path, &envelope).await
        }
        None if session_file_encrypted(session_path).await => {
            // Keep the encrypted file untouched.
            anyhow::bail!(
                "the OS keyring is unavailable; session.json was left encrypted \
                 and this session change was not saved — unlock the keyring, or \
                 run `aurelia logout` and then `aurelia login`"
            )
        }
        None => {
            tracing::warn!(
                "no OS keyring available; session.json stays plaintext \
                 (owner-only permissions)"
            );
            write_json_private(session_path, session).await
        }
    }
}

pub async fn delete_session() -> Result<()> {
    let session_path = session_path()?;
    if session_path.exists() {
        fs::remove_file(session_path).await?;
    }
    Ok(())
}

/// Load `config.json`.
///
/// A *missing* config is not an error: it yields defaults with the Steam library
/// auto-detected. So an `Err` here always means the file exists but could not be read
/// or parsed — never "you have no config yet". Callers must therefore propagate it
/// rather than falling back to defaults: doing so would silently discard every setting
/// the user has, and any caller that then saves would write those defaults straight
/// over the file it failed to read.
pub async fn load_launcher_config() -> Result<LauncherConfig> {
    let dir = config_dir()?;
    let path = dir.join("config.json");
    if !path.exists() {
        let mut config = LauncherConfig::default();
        if let Some(detected) = detect_steam_path() {
            config.steam_library_path = detected.to_string_lossy().to_string();
        }
        return Ok(config);
    }
    let context = || {
        format!(
            "invalid launcher config — fix the JSON in {}, or delete it to regenerate defaults",
            path.display()
        )
    };
    let raw = fs::read_to_string(&path)
        .await
        .with_context(|| format!("failed reading {}", path.display()))
        .with_context(context)?;
    let mut config = parse_launcher_config(&raw)
        .with_context(|| format!("failed parsing {}", path.display()))
        .with_context(context)?;
    remap_stand_in_path(&mut config, &dir);
    Ok(config)
}

/// Renamed keys: (new, old).
const RENAMED_KEYS: &[(&str, &str)] = &[
    ("aureliaworks", "steamworks_client"),
    ("aureliaworks_auto", "steamworks_client_auto"),
    ("aureliaworks_steam_install", "steamworks_steam_install"),
    ("aureliaworks_ticket_check", "steamworks_ticket_check"),
    ("aureliaworks_path", "steamworks_client_path"),
    (
        "aureliaworks_allowed_protected",
        "steamworks_allowed_protected",
    ),
    ("aureliaworks_cloud_write", "steamworks_cloud_write"),
    ("aureliaworks_stats_writes", "steamworks_stats_writes"),
    (
        "aureliaworks_workshop_publish",
        "steamworks_workshop_publish",
    ),
];

/// Parses config JSON; new keys win.
pub fn parse_launcher_config(raw: &str) -> serde_json::Result<LauncherConfig> {
    let mut value: serde_json::Value = serde_json::from_str(raw)?;
    if let Some(obj) = value.as_object_mut() {
        for (new, old) in RENAMED_KEYS {
            // Both present: alias would clash.
            if obj.contains_key(*new) {
                obj.remove(*old);
            }
        }
    }
    serde_json::from_value(value)
}

/// Old install path, after the move.
pub fn remap_stand_in_path(config: &mut LauncherConfig, base: &Path) {
    let Some(path) = config.aureliaworks_path.as_deref().map(PathBuf::from) else {
        return;
    };
    let old = base.join("steamworks");
    let new = base.join("aureliaworks");
    if let Ok(rest) = path.strip_prefix(&old)
        && (!old.exists() || new.exists())
    {
        let moved = new.join(rest);
        config.aureliaworks_path = Some(moved.to_string_lossy().into_owned());
    }
}

pub async fn save_launcher_config(config: &LauncherConfig) -> Result<()> {
    let path = config_dir()?.join("config.json");
    write_json_pretty(&path, config).await
}

/// Synchronously read just the proxy settings from `config.json`. Used at process
/// startup — before the async runtime and worker threads exist — to install the proxy
/// environment variables (see [`crate::core::net::install_proxy_env`]), which is why it
/// can't use the async loader. Returns the default (direct connection) on a missing,
/// unreadable, or unparseable config.
pub fn load_proxy_config_blocking() -> ProxyConfig {
    let Ok(path) = config_dir().map(|dir| dir.join("config.json")) else {
        return ProxyConfig::default();
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return ProxyConfig::default();
    };
    parse_launcher_config(&raw)
        .map(|config| config.proxy)
        .unwrap_or_default()
}

/// Pin a game to `manifests` (depot → manifest ids), locking Aurelia's update
/// commands for it. Preserves the game's other `GameConfig` fields.
pub async fn set_game_pin(app_id: u32, manifests: HashMap<u32, u64>) -> Result<()> {
    let mut cfg = load_launcher_config().await?;
    let gc = cfg.game_configs.entry(app_id).or_default();
    gc.pinned = true;
    gc.pinned_manifests = manifests;
    save_launcher_config(&cfg).await
}

/// Clear a game's version pin (unlock Aurelia's update commands). No-op if the
/// game was never pinned.
pub async fn clear_game_pin(app_id: u32) -> Result<()> {
    let mut cfg = load_launcher_config().await?;
    if let Some(gc) = cfg.game_configs.get_mut(&app_id) {
        gc.pinned = false;
        gc.pinned_manifests.clear();
    }
    save_launcher_config(&cfg).await
}

/// Return `(pinned, pinned_manifests)` for a game, reading the launcher config.
/// `(false, empty)` when the game has no pin (or the config can't be read).
pub async fn game_pin_state(app_id: u32) -> (bool, HashMap<u32, u64>) {
    match load_launcher_config().await {
        Ok(cfg) => cfg
            .game_configs
            .get(&app_id)
            .map(|gc| (gc.pinned, gc.pinned_manifests.clone()))
            .unwrap_or((false, HashMap::new())),
        Err(_) => (false, HashMap::new()),
    }
}

pub fn library_cache_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("library_cache.json"))
}

/// Steam Guard machine tokens, owner-only.
pub fn guard_data_path() -> Result<PathBuf> {
    let path = config_dir()?.join("machine_tokens.json");
    let legacy = directories::ProjectDirs::from("", "steam-vent", "steam-vent")
        .map(|dirs| dirs.cache_dir().join("machine_tokens.json"));
    if let Some(Err(e)) = legacy.map(|legacy| migrate_guard_data(&path, &legacy)) {
        tracing::warn!("could not move Steam Guard data: {e:#}");
    }
    Ok(path)
}

/// Copy legacy tokens once, lock both.
pub(crate) fn migrate_guard_data(path: &Path, legacy: &Path) -> Result<()> {
    if path.exists() {
        return Ok(());
    }
    if !legacy.exists() {
        // Precreate owner-only; writes keep mode.
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        return crate::core::atomic::write_private(path, b"{}");
    }
    let raw =
        std::fs::read(legacy).with_context(|| format!("failed reading {}", legacy.display()))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::core::atomic::write_private(path, &raw)?;
    // Shared steam-vent file; keep, but private.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(legacy, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Owned games plus whose list it is.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct LibraryCache {
    pub steam_id: Option<u64>,
    pub games: Vec<OwnedGame>,
}

pub async fn save_library_cache(owned_games: &[OwnedGame], steam_id: Option<u64>) -> Result<()> {
    #[derive(Serialize)]
    struct Out<'a> {
        steam_id: Option<u64>,
        games: &'a [OwnedGame],
    }
    let out = Out {
        steam_id,
        games: owned_games,
    };
    write_json_pretty(&library_cache_path()?, &out).await
}

/// Cached library with its owner, if any.
pub async fn read_library_cache() -> Result<LibraryCache> {
    read_library_cache_at(&library_cache_path()?).await
}

pub(crate) async fn read_library_cache_at(path: &Path) -> Result<LibraryCache> {
    if !path.exists() {
        return Ok(LibraryCache::default());
    }
    if let Some(cache) = convert_bare_library_cache(path).await {
        return Ok(cache);
    }
    read_json(path).await
}

/// v0.2.5 bare array, owner unknown.
async fn convert_bare_library_cache(path: &Path) -> Option<LibraryCache> {
    let raw = fs::read_to_string(path).await.ok()?;
    if !raw.trim_start().starts_with('[') {
        return None;
    }
    let games: Vec<OwnedGame> = serde_json::from_str(&raw).ok()?;
    let cache = LibraryCache {
        steam_id: None,
        games,
    };
    if let Err(e) = write_json_pretty(path, &cache).await {
        tracing::warn!("could not convert {}: {e:#}", path.display());
    }
    Some(cache)
}

impl LibraryCache {
    /// Games, only when `steam_id` owns them.
    pub fn games_for(self, steam_id: Option<u64>) -> Vec<OwnedGame> {
        match steam_id {
            Some(id) if self.steam_id == Some(id) => self.games,
            _ => Vec::new(),
        }
    }
}

/// Cached games of any owner (display only).
pub async fn load_library_cache() -> Result<Vec<OwnedGame>> {
    Ok(read_library_cache().await?.games)
}

/// Cached games, only if `steam_id` wrote them.
pub async fn load_library_cache_for(steam_id: Option<u64>) -> Vec<OwnedGame> {
    read_library_cache()
        .await
        .map(|cache| cache.games_for(steam_id))
        .unwrap_or_default()
}

/// Default lifetime of a cached `aurelia info` record before it is re-fetched
/// from Steam. Store metadata is effectively static for hours, while drivers like
/// Heroic call `info` repeatedly; caching it collapses those into one Steam CM
/// logon + StoreBrowse/PICS round-trip per app per window. Override (in seconds)
/// with `AURELIA_INFO_CACHE_TTL` — `0` disables the cache.
const INFO_CACHE_DEFAULT_TTL_SECS: u64 = 6 * 60 * 60;

/// The configured `info` cache TTL (`INFO_CACHE_DEFAULT_TTL_SECS` unless
/// `AURELIA_INFO_CACHE_TTL` overrides it).
pub fn info_cache_ttl() -> std::time::Duration {
    let secs = std::env::var("AURELIA_INFO_CACHE_TTL")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(INFO_CACHE_DEFAULT_TTL_SECS);
    std::time::Duration::from_secs(secs)
}

/// A cached `aurelia info` result: the StoreBrowse metadata plus resolved DLC
/// `(app_id, name)` pairs, stamped with the unix time it was fetched so a reader
/// can honour a TTL.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedAppInfo {
    pub fetched_at: u64,
    pub details: crate::steam_client::StoreAppInfo,
    pub dlc: Vec<(u32, Option<String>)>,
}

fn info_cache_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("info_cache"))
}

/// Per-app, per-language cache file. One file per `(app id, language)` (rather
/// than a shared map) so concurrent Aurelia invocations for different apps — or
/// the same app in different languages — never clobber each other. The language
/// is sanitized to keep it safe as a filename component.
fn info_cache_path(app_id: u32, language: &str, country: &str) -> Result<PathBuf> {
    let sanitize = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect()
    };
    let (lang, cc) = (sanitize(language), sanitize(country));
    Ok(info_cache_dir()?.join(format!("{app_id}.{lang}.{cc}.json")))
}

use crate::core::time::now_unix;

/// Load a cached `info` record for `app_id` if one exists and is still within
/// `ttl`. Returns `None` on a miss, a stale entry, or any read/parse error, so the
/// caller falls through to a fresh fetch. A zero `ttl` always misses.
pub async fn load_info_cache(
    app_id: u32,
    language: &str,
    country: &str,
    ttl: std::time::Duration,
) -> Option<CachedAppInfo> {
    if ttl.is_zero() {
        return None;
    }
    let path = info_cache_path(app_id, language, country).ok()?;
    let raw = fs::read_to_string(&path).await.ok()?;
    let cached: CachedAppInfo = serde_json::from_str(&raw).ok()?;
    let age = now_unix().saturating_sub(cached.fetched_at);
    (age <= ttl.as_secs()).then_some(cached)
}

/// Persist an `info` record for `app_id`, stamped with the current time.
pub async fn save_info_cache(
    app_id: u32,
    language: &str,
    country: &str,
    details: &crate::steam_client::StoreAppInfo,
    dlc: &[(u32, Option<String>)],
) -> Result<()> {
    let record = CachedAppInfo {
        fetched_at: now_unix(),
        details: details.clone(),
        dlc: dlc.to_vec(),
    };
    write_json_pretty(&info_cache_path(app_id, language, country)?, &record).await
}

/// Default DLC list cache seconds.
pub const DLC_LIST_TTL_SECS: u64 = 24 * 3600;
/// Default seconds DLC ownership stays fresh.
pub const DLC_OWNED_TTL_SECS: u64 = 3600;
/// Pause after Steam throttled ownership checks.
pub const DLC_OWNED_BACKOFF_SECS: u64 = 600;

/// Cached DLC result, minus local state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CachedDlcList {
    /// When ids and store were fetched.
    pub fetched_at: u64,
    pub dlc_ids: Vec<u32>,
    pub store: Vec<crate::steam_client::StoreAppInfo>,
    /// When ownership was checked.
    pub owned_at: u64,
    pub owned: Vec<u32>,
    /// No ownership checks before this time.
    #[serde(default)]
    pub retry_after: u64,
    /// Account the ownership set belongs to.
    #[serde(default)]
    pub steam_id: Option<u64>,
    /// Licence list behind `owned`.
    #[serde(default)]
    pub licence_fingerprint: Option<u64>,
}

/// DLC cache parts to fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DlcRefresh {
    pub list: bool,
    pub owned: bool,
}

impl CachedDlcList {
    /// Stale parts at `now`.
    pub fn refresh_needed(&self, now: u64, list_ttl: u64, owned_ttl: u64) -> DlcRefresh {
        // TTL 0 means always fetch.
        let list = now.saturating_sub(self.fetched_at) >= list_ttl;
        // New ids need fresh ownership.
        let owned = list || self.owned_at == 0 || now.saturating_sub(self.owned_at) >= owned_ttl;
        DlcRefresh { list, owned }
    }

    /// Drop ownership cached for another account.
    pub fn bind_account(&mut self, steam_id: Option<u64>) {
        if self.steam_id != steam_id {
            self.owned.clear();
            self.owned_at = 0;
            self.steam_id = steam_id;
        }
    }

    /// Newer licence list: ownership is stale.
    pub fn bind_licences(&mut self, live: Option<u64>) {
        if live.is_some() && self.licence_fingerprint != live {
            self.owned_at = 0;
        }
    }

    /// Steam throttled us recently; don't ask.
    pub fn ownership_paused(&self, now: u64) -> bool {
        now < self.retry_after
    }
}

fn dlc_cache_path(app_id: u32, language: &str, country: &str) -> Result<PathBuf> {
    let info = info_cache_path(app_id, language, country)?;
    let name = info
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(info_cache_dir()?.join("dlc").join(name))
}

/// Cached DLC list, any age.
pub async fn load_dlc_cache(app_id: u32, language: &str, country: &str) -> Option<CachedDlcList> {
    let path = dlc_cache_path(app_id, language, country).ok()?;
    let raw = fs::read_to_string(&path).await.ok()?;
    serde_json::from_str(&raw).ok()
}

/// Persist a DLC list for `app_id`.
pub async fn save_dlc_cache(
    app_id: u32,
    language: &str,
    country: &str,
    record: &CachedDlcList,
) -> Result<()> {
    write_json_pretty(&dlc_cache_path(app_id, language, country)?, record).await
}

/// Seconds cached library art stays fresh.
pub const ART_CACHE_TTL_SECS: u64 = 14 * 24 * 3600;

/// Store artwork of one app.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CachedArt {
    pub fetched_at: u64,
    /// `None`: store has no hashed art.
    pub assets: Option<crate::steam_client::StoreAppAssets>,
    /// Store app type, e.g. "Soundtrack".
    #[serde(default)]
    pub app_type: Option<String>,
    /// `None`: not in the reply.
    #[serde(default)]
    pub status: Option<crate::steam_client::StoreStatus>,
    /// Entry layout; older ones refetch.
    #[serde(default)]
    pub version: u32,
}

/// Current art cache entry layout.
pub const ART_CACHE_VERSION: u32 = 3;

impl CachedArt {
    /// Expired, or an older layout.
    pub fn is_stale(&self, now: u64, ttl: u64) -> bool {
        self.version < ART_CACHE_VERSION || now.saturating_sub(self.fetched_at) >= ttl
    }

    /// "Removed" or "Delisted", if so.
    pub fn availability_label(&self) -> Option<&'static str> {
        self.status.as_ref().and_then(|s| s.availability_label())
    }
}

fn art_cache_path() -> Result<PathBuf> {
    Ok(info_cache_dir()?.join("art_cache.json"))
}

/// Library art cache; empty if unreadable.
pub async fn load_art_cache() -> HashMap<u32, CachedArt> {
    let Ok(path) = art_cache_path() else {
        return HashMap::new();
    };
    let Ok(raw) = fs::read_to_string(&path).await else {
        return HashMap::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Persist the library art cache.
pub async fn save_art_cache(cache: &HashMap<u32, CachedArt>) -> Result<()> {
    write_json_pretty(&art_cache_path()?, cache).await
}

fn tag_name_cache_path(language: &str) -> Result<PathBuf> {
    let lang: String = language
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    Ok(data_dir()?.join(format!("tag_names.{lang}.json")))
}

/// Cached tag names for `language`; empty on miss.
pub async fn load_tag_name_cache(language: &str) -> std::collections::HashMap<u32, String> {
    let Ok(path) = tag_name_cache_path(language) else {
        return Default::default();
    };
    read_json(&path).await.unwrap_or_default()
}

/// Persist tag names for `language`.
pub async fn save_tag_name_cache(
    language: &str,
    names: &std::collections::HashMap<u32, String>,
) -> Result<()> {
    write_json_pretty(&tag_name_cache_path(language)?, names).await
}

/// Load the per-game user config store (`user_apps.json`).
///
/// A *missing* file is not an error — it yields an empty store. So an `Err` here always
/// means the file exists but could not be parsed, and callers must propagate it rather
/// than falling back to an empty store: silently dropping every per-game setting (launch
/// options, env vars, the Steam-Wine policy) on one typo is exactly the footgun this
/// avoids. See the same contract on [`load_launcher_config`].
pub async fn load_user_configs() -> Result<UserConfigStore> {
    load_user_configs_at(&config_dir()?.join("user_apps.json")).await
}

pub(crate) async fn load_user_configs_at(path: &Path) -> Result<UserConfigStore> {
    if !path.exists() {
        return Ok(UserConfigStore::new());
    }
    read_json(path).await.with_context(|| {
        format!(
            "invalid per-game config — fix the JSON in {}, or delete it to start fresh",
            path.display()
        )
    })
}

pub async fn save_user_configs(configs: &UserConfigStore) -> Result<()> {
    let path = config_dir()?.join("user_apps.json");
    write_json_pretty(&path, configs).await
}

#[cfg(test)]
mod tests;
