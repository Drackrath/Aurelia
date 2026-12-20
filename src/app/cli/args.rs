//! Value enums and their conversions.

use clap::ValueEnum;

use aurelia::core::models::DepotPlatform;

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum PlatformArg {
    Windows,
    Linux,
}

/// `move --unify` choices.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum UnifyArg {
    /// Keep the destination's copy.
    Destination,
    /// Keep this copy.
    Source,
}

impl From<UnifyArg> for aurelia::library::relocate::plan::Unify {
    fn from(arg: UnifyArg) -> Self {
        match arg {
            UnifyArg::Destination => Self::Destination,
            UnifyArg::Source => Self::Source,
        }
    }
}

/// `play --steam-mode` choices.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum SteamModeArg {
    /// The Steam-Wine client.
    Wine,
    /// Bridge to the host Steam client.
    Host,
    /// Standalone, no Steam client.
    None,
}

/// `proton anticheat` choices.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum AntiCheatArg {
    /// Proton EasyAntiCheat Runtime.
    Eac,
    /// Proton BattlEye Runtime.
    Battleye,
}

/// Choices for on/off settings.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum OnOffArg {
    /// Enable the setting.
    On,
    /// Disable the setting.
    Off,
}

/// Steam install for stand-in launches.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum StandInInstallArg {
    /// Host Steam compatdata and root.
    Host,
    /// Aurelia's in-Wine Steam prefix.
    InWine,
    /// In-Wine if installed, else host.
    Auto,
}

impl From<StandInInstallArg> for aurelia::core::models::StandInSteamInstall {
    fn from(value: StandInInstallArg) -> Self {
        match value {
            StandInInstallArg::Host => Self::Host,
            StandInInstallArg::InWine => Self::InWine,
            StandInInstallArg::Auto => Self::Auto,
        }
    }
}

/// `aureliaworks` modes.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum StandInModeArg {
    /// Always use the stand-in.
    On,
    /// Never use the stand-in.
    Off,
    /// Stand-in only while Steam is down.
    Auto,
}

/// `config shader-precache` choices.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum ShaderPrecacheArg {
    /// Replay pipelines before launch.
    Auto,
    /// Leave shaders to the game.
    Off,
}

impl From<ShaderPrecacheArg> for aurelia::launch::shaders::ShaderPrecache {
    fn from(value: ShaderPrecacheArg) -> Self {
        match value {
            ShaderPrecacheArg::Auto => Self::Auto,
            ShaderPrecacheArg::Off => Self::Off,
        }
    }
}

/// kbit/s or `off`/`unlimited`.
pub(crate) fn parse_download_limit(raw: &str) -> Result<u64, String> {
    let value = raw.trim();
    if ["off", "none", "unlimited"]
        .iter()
        .any(|w| value.eq_ignore_ascii_case(w))
    {
        return Ok(0);
    }
    value
        .parse::<u64>()
        .map_err(|_| format!("`{raw}` is not a number of kbit/s or `off`"))
}

/// Minutes or `off`/`never`.
pub(crate) fn parse_idle_minutes(raw: &str) -> Result<u64, String> {
    let value = raw.trim();
    if ["off", "none", "never"]
        .iter()
        .any(|w| value.eq_ignore_ascii_case(w))
    {
        return Ok(0);
    }
    value
        .parse::<u64>()
        .map_err(|_| format!("`{raw}` is not a number of minutes or `off`"))
}

/// `config platform-switch-install` choices.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum PlatformSwitchInstallArg {
    /// Download on the next `play`.
    Play,
    /// Download when the platform is set.
    Switch,
}

impl From<PlatformSwitchInstallArg> for aurelia::core::config::PlatformSwitchInstall {
    fn from(value: PlatformSwitchInstallArg) -> Self {
        match value {
            PlatformSwitchInstallArg::Play => Self::Play,
            PlatformSwitchInstallArg::Switch => Self::Switch,
        }
    }
}

/// `config install-resume` choices.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum InstallResumeArg {
    /// Wait for `install resume`.
    Manual,
    /// Daemon resumes interrupted installs.
    Auto,
}

impl From<InstallResumeArg> for aurelia::library::backlog::InstallResume {
    fn from(value: InstallResumeArg) -> Self {
        match value {
            InstallResumeArg::Manual => Self::Manual,
            InstallResumeArg::Auto => Self::Auto,
        }
    }
}

/// `config update-staging` choices.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum UpdateStagingArg {
    /// Stage; in place when out of room.
    Auto,
    /// Always stage beside the install.
    Stage,
    /// Overwrite the install, Steam closed.
    InPlace,
}

impl From<UpdateStagingArg> for aurelia::core::config::UpdateStaging {
    fn from(value: UpdateStagingArg) -> Self {
        match value {
            UpdateStagingArg::Auto => Self::Auto,
            UpdateStagingArg::Stage => Self::Stage,
            UpdateStagingArg::InPlace => Self::InPlace,
        }
    }
}

/// `--linux-runtime`: per-game Steam Linux Runtime.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum LinuxRuntimeArg {
    /// What Steam would use (default).
    Auto,
    /// No container; run on the host.
    None,
    /// Steam Linux Runtime 1.0 (scout).
    Scout,
    /// Steam Linux Runtime 2.0 (soldier).
    Soldier,
    /// Steam Linux Runtime 3.0 (sniper).
    Sniper,
    /// Steam Linux Runtime 4.0.
    Steamrt4,
}

impl From<LinuxRuntimeArg> for aurelia::launch::linux_runtime::RuntimeChoice {
    fn from(value: LinuxRuntimeArg) -> Self {
        use aurelia::launch::linux_runtime::RuntimeChoice;
        match value {
            LinuxRuntimeArg::Auto => RuntimeChoice::Auto,
            LinuxRuntimeArg::None => RuntimeChoice::None,
            LinuxRuntimeArg::Scout => RuntimeChoice::Scout,
            LinuxRuntimeArg::Soldier => RuntimeChoice::Soldier,
            LinuxRuntimeArg::Sniper => RuntimeChoice::Sniper,
            LinuxRuntimeArg::Steamrt4 => RuntimeChoice::Steamrt4,
        }
    }
}

/// `--steam-wine auto|on|off`: per-game policy for the Steam-Wine client
/// (background Windows Steam in Wine).
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum SteamWineArg {
    /// Default behavior (currently off).
    Auto,
    /// Start the master Steam client in Wine for this game's Steamworks/DRM handshake.
    On,
    /// Never use the Steam-Wine client for this game.
    Off,
}

impl From<SteamWineArg> for aurelia::core::models::SteamWinePolicy {
    fn from(value: SteamWineArg) -> Self {
        use aurelia::core::models::SteamWinePolicy;
        match value {
            SteamWineArg::Auto => SteamWinePolicy::Auto,
            SteamWineArg::On => SteamWinePolicy::Enabled,
            SteamWineArg::Off => SteamWinePolicy::Disabled,
        }
    }
}

/// `config game --cloud-sync` choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum CloudSyncArg {
    /// Follow `config cloud-sync`.
    Auto,
    /// Sync around `play`.
    On,
    /// Never sync around `play`.
    Off,
}

impl CloudSyncArg {
    /// Per-game override; `None` follows global.
    pub(crate) fn as_override(self) -> Option<bool> {
        match self {
            CloudSyncArg::Auto => None,
            CloudSyncArg::On => Some(true),
            CloudSyncArg::Off => Some(false),
        }
    }
}

/// `--steam-prefix-mode shared|per-game`: how the master Steam prefix backs a game.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum SteamPrefixModeArg {
    /// Run the game in the master Steam prefix directly.
    Shared,
    /// Copy/symlink Steam into the game's own prefix.
    PerGame,
}

impl From<SteamPrefixModeArg> for aurelia::core::models::SteamPrefixMode {
    fn from(value: SteamPrefixModeArg) -> Self {
        use aurelia::core::models::SteamPrefixMode;
        match value {
            SteamPrefixModeArg::Shared => SteamPrefixMode::Shared,
            SteamPrefixModeArg::PerGame => SteamPrefixMode::PerGame,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum ChatPresenceArg {
    Online,
    Offline,
}

impl From<ChatPresenceArg> for aurelia::core::config::ChatPresence {
    fn from(value: ChatPresenceArg) -> Self {
        match value {
            ChatPresenceArg::Online => aurelia::core::config::ChatPresence::Online,
            ChatPresenceArg::Offline => aurelia::core::config::ChatPresence::Offline,
        }
    }
}

/// Which side wins when `cloud sync` finds a diverged save.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum CloudResolve {
    /// Overwrite the local copy with the cloud copy.
    Cloud,
    /// Overwrite the cloud copy with the local copy.
    Local,
}

impl From<CloudResolve> for aurelia::library::cloud_sync::ConflictPolicy {
    fn from(value: CloudResolve) -> Self {
        match value {
            CloudResolve::Cloud => aurelia::library::cloud_sync::ConflictPolicy::TakeCloud,
            CloudResolve::Local => aurelia::library::cloud_sync::ConflictPolicy::TakeLocal,
        }
    }
}

/// Sort order for `workshop browse`, mapped to an `EPublishedFileQueryType`.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum WorkshopSort {
    /// Trending now (default).
    Trend,
    /// Highest rated overall.
    Popular,
    /// Most recently published.
    Recent,
    /// Most recently updated.
    Updated,
    /// Most subscribed.
    Subscriptions,
    /// Best text-search relevance (use with `--search`).
    Text,
}

/// Who may see a Workshop item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum VisibilityArg {
    Public,
    Friends,
    Private,
    Unlisted,
}

impl VisibilityArg {
    /// Steam's number for it.
    pub(crate) fn number(self) -> u32 {
        match self {
            VisibilityArg::Public => 0,
            VisibilityArg::Friends => 1,
            VisibilityArg::Private => 2,
            VisibilityArg::Unlisted => 3,
        }
    }
}

impl WorkshopSort {
    pub(crate) fn query_type(self) -> u32 {
        match self {
            WorkshopSort::Trend => 3,
            WorkshopSort::Popular => 0,
            WorkshopSort::Recent => 1,
            WorkshopSort::Updated => 21,
            WorkshopSort::Subscriptions => 9,
            WorkshopSort::Text => 12,
        }
    }
}

/// Thumbs-up/down for `workshop rate`.
#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum VoteArg {
    Up,
    Down,
}

impl From<PlatformArg> for DepotPlatform {
    fn from(value: PlatformArg) -> Self {
        match value {
            PlatformArg::Windows => DepotPlatform::Windows,
            PlatformArg::Linux => DepotPlatform::Linux,
        }
    }
}
