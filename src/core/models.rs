use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub enum SteamPrefixMode {
    #[default]
    Shared, // use master_steam_prefix WINEPREFIX directly
    PerGame, // copy/symlink Steam into game's own compatdata prefix
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum SteamWinePolicy {
    #[default]
    Auto,
    Enabled,
    Disabled,
}

/// Steam install the stand-in pairs with.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum StandInSteamInstall {
    /// In-Wine if installed, else host.
    #[default]
    Auto,
    /// Host Steam root and compatdata.
    Host,
    /// Aurelia's in-Wine Steam prefix.
    InWine,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SteamLaunchConfig {
    #[serde(default = "default_true")]
    pub no_browser: bool, // kill CEF/steamwebhelper entirely
    #[serde(default = "default_true")]
    pub no_friends_ui: bool, // no friends list window
    #[serde(default = "default_true")]
    pub no_overlay: bool, // no in-game overlay
    #[serde(default = "default_true")]
    pub no_chat_ui: bool, // no chat popups
    #[serde(default)]
    pub no_vr: bool, // no OpenVR/SteamVR
    #[serde(default)]
    pub big_picture: bool, // force Big Picture (lighter than desktop UI)
    /// Unknown keys, kept on save.
    #[serde(flatten)]
    pub extra: ExtraKeys,
}

/// Keys this build does not know.
pub type ExtraKeys = serde_json::Map<String, serde_json::Value>;

pub fn default_true() -> bool {
    true
}

impl Default for SteamLaunchConfig {
    fn default() -> Self {
        Self {
            no_browser: true,
            no_friends_ui: true,
            no_overlay: true,
            no_chat_ui: true,
            no_vr: false,
            big_picture: false,
            extra: ExtraKeys::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub enum GraphicsBackendPolicy {
    #[default]
    Auto,
    WineD3D,
    DXVK,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub enum D3D12ProviderPolicy {
    #[default]
    Auto,
    Vkd3dProton,
    Vkd3dWine,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GraphicsLayerConfig {
    #[serde(default)]
    pub dxvk_enabled: bool,
    #[serde(default)]
    pub vkd3d_proton_enabled: bool,
    #[serde(default)]
    pub vkd3d_enabled: bool,
    #[serde(default = "default_true")]
    pub nvapi_enabled: bool,
    #[serde(default)]
    pub graphics_backend_policy: GraphicsBackendPolicy,
    #[serde(default)]
    pub d3d12_policy: D3D12ProviderPolicy,
    #[serde(default)]
    pub use_symlinks_in_prefix: bool,
    #[serde(default)]
    pub custom_dxvk_path: Option<PathBuf>,
    #[serde(default)]
    pub custom_vkd3d_path: Option<PathBuf>,
    #[serde(default)]
    pub custom_vkd3d_proton_path: Option<PathBuf>,
    /// Unknown keys, kept on save.
    #[serde(flatten)]
    pub extra: ExtraKeys,
}

impl Default for GraphicsLayerConfig {
    fn default() -> Self {
        Self {
            dxvk_enabled: false,
            vkd3d_proton_enabled: false,
            vkd3d_enabled: false,
            nvapi_enabled: true,
            graphics_backend_policy: GraphicsBackendPolicy::Auto,
            d3d12_policy: D3D12ProviderPolicy::Auto,
            use_symlinks_in_prefix: false,
            custom_dxvk_path: None,
            custom_vkd3d_path: None,
            custom_vkd3d_proton_path: None,
            extra: ExtraKeys::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct UserAppConfig {
    /// Whether the launch options came from Steam's config (only applicable if
    /// `steam_launch_options_fallback` is set to `on`).
    #[serde(skip)]
    pub steam_launch_options: bool,
    pub launch_options: String, // e.g. "-novid -console"
    /// One launch's literal game arguments.
    #[serde(skip)]
    pub extra_args: Vec<String>,
    /// One launch's `--steam-mode host`.
    #[serde(skip)]
    pub wants_host_steam: bool,
    pub env_variables: HashMap<String, String>, // e.g. {"MANGOHUD": "1"}
    #[serde(default)]
    pub steam_wine_policy: SteamWinePolicy,
    #[serde(default)]
    pub steam_prefix_mode: SteamPrefixMode,
    /// Per-game stand-in install override.
    #[serde(default)]
    pub stand_in_steam_install: Option<StandInSteamInstall>,
    /// Skip the ownership ticket check.
    #[serde(default)]
    pub skip_ticket_check: bool,
    #[serde(default)]
    pub steam_launch_config: SteamLaunchConfig,
    #[serde(default)]
    pub graphics_layers: GraphicsLayerConfig,
    #[serde(default)]
    pub gpu_preference: Option<String>,
    pub hidden: bool,   // Future use
    pub favorite: bool, // Future use
    /// Unknown keys, kept on save.
    #[serde(flatten)]
    pub extra: ExtraKeys,
}

pub type UserConfigStore = HashMap<u32, UserAppConfig>;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SessionState {
    pub account_name: Option<String>,
    /// Public display (persona) name, for messages.
    #[serde(default)]
    pub persona_name: Option<String>,
    pub steam_id: Option<u64>,
    pub refresh_token: Option<crate::core::secret::Secret>,
    pub client_instance_id: Option<u64>,
    /// Web-scoped access token pasted from the browser (`login --web-token`).
    /// Enables the web-surface commands (inventory/wallet/listings) without a
    /// CM session; short-lived (expiry is inside the JWT). Not a refresh token.
    #[serde(default)]
    pub web_token: Option<crate::core::secret::Secret>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnedGame {
    pub app_id: u32,
    pub name: String,
    pub playtime_forever_minutes: u32,
    pub last_played: Option<u32>,
    #[serde(default)]
    pub local_manifest_ids: HashMap<u64, u64>,
    #[serde(default)]
    pub update_available: bool,
}

fn default_branch() -> String {
    "public".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryGame {
    pub app_id: u32,
    pub name: String,
    pub playtime_forever_minutes: Option<u32>,
    pub last_played: Option<u32>,
    pub is_installed: bool,
    pub install_path: Option<String>,
    #[serde(default)]
    pub local_manifest_ids: HashMap<u64, u64>,
    #[serde(default)]
    pub update_available: bool,
    /// Flagged update no download fixes.
    #[serde(default)]
    pub steam_config_mismatch: bool,
    #[serde(default)]
    pub update_queued: bool,
    #[serde(default = "default_branch")]
    pub active_branch: String,
    /// Whether the logged-in account holds a license for this game (it appears in
    /// the account's owned-games list). `false` means the game is accessible only
    /// via Family Sharing. Defaults to `true` for backwards compatibility.
    #[serde(default = "default_true")]
    pub is_owned: bool,
    /// Whether the game is installed locally but licensed to a different account
    /// (i.e. borrowed through Steam Family Sharing).
    #[serde(default)]
    pub is_family_shared: bool,
    /// Whether the game appears to require an online connection to play, inferred
    /// from its PICS store categories (online multiplayer with no single-player
    /// support). `None` means it hasn't been determined yet — this is only
    /// populated on demand (e.g. `aurelia list --online`) because it requires a
    /// per-app PICS fetch. See [`crate::steam_client::category_online_required`].
    #[serde(default)]
    pub online_required: Option<bool>,
    /// Platform whose depot is installed locally (`"windows"`, `"linux"` or
    /// `"macos"`), determined from the files on disk. `None` when the game isn't
    /// installed or the platform couldn't be determined. Lets a driver (e.g.
    /// Heroic) tell a native-Linux game (run directly) from a Windows game (run
    /// through Proton) without re-deriving it.
    #[serde(default)]
    pub platform: Option<String>,
    /// Whether the only local copy lives in the **Steam-Wine client's** own
    /// library (inside the master prefix) rather than Aurelia's library — i.e. it was
    /// installed through the in-Wine Steam client itself (the only route for
    /// Family-Shared titles Aurelia can't download). Such games are launched by
    /// handing them to the in-Wine Steam (`steam.exe -applaunch`), not the Proton
    /// pipeline. Defaults to `false`.
    #[serde(default)]
    pub from_windows_steam: bool,
    /// Installed bytes (`SizeOnDisk`); `None` when not installed.
    #[serde(default)]
    pub size_on_disk: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GameLibrary {
    pub games: Vec<LibraryGame>,
}

/// Per-DLC status for a base game, combining account ownership with the local
/// install/enable state recorded in the base game's appmanifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DlcState {
    pub app_id: u32,
    /// The account holds a license for this DLC (an app ownership ticket was issued).
    pub owned: bool,
    /// The DLC's content is present on disk (its depots are recorded in the base
    /// game's appmanifest, tagged with this DLC's appid).
    pub installed: bool,
    /// The DLC is listed in the base game's `DisabledDLC`, so Steam treats it as off.
    pub disabled: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ExecutableArchitecture {
    #[default]
    Unknown,
    X86,
    X86_64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum DepotPlatform {
    Linux,
    Windows,
    Macos,
}

impl DepotPlatform {
    /// Every platform, in detection order.
    pub const ALL: [Self; 3] = [Self::Windows, Self::Linux, Self::Macos];

    /// The platform's name in a depot `oslist`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Windows => "windows",
            Self::Macos => "macos",
        }
    }

    /// The platform [`as_str`](Self::as_str) names.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == name)
    }

    pub(crate) fn in_oslist(self, oslist: &str) -> bool {
        oslist.to_lowercase().contains(self.as_str())
    }

    /// The platform Aurelia runs on.
    pub const fn host() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

pub struct ManifestSelection {
    pub app_id: u32,
    pub depot_id: u32,
    pub manifest_id: u64,
    pub appinfo_vdf: String,
    /// Required game content must fail installation if its depot key is unavailable.
    pub required: bool,
    /// Pinned by the user to this manifest, as a downgrade does: never skipped.
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteamGuardReq {
    EmailCode { domain_hint: String },
    DeviceCode,
    DeviceConfirmation,
}

/// A progress event from the QR login flow, handed to the caller's callback.
#[derive(Debug, Clone, Copy)]
pub enum QrEvent<'a> {
    /// A challenge URL to render as a QR code — emitted initially and again each
    /// time Steam rotates or regenerates the code.
    Challenge(&'a str),
    /// The code was scanned in the Steam Mobile app; Steam is now awaiting the
    /// user's approval. Emitted once per session.
    Scanned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DownloadProgressState {
    #[default]
    Queued,
    Downloading,
    Verifying,
    /// Relocating an installed game's files between library folders.
    Moving,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DownloadProgress {
    pub state: DownloadProgressState,
    /// Bytes downloaded across the whole app (all depots).
    pub bytes_downloaded: u64,
    /// Total bytes for the whole app (all selected depots).
    pub total_bytes: u64,
    pub current_file: String,
    /// The depot currently being downloaded (0 when not applicable).
    pub depot_id: u32,
    /// Bytes downloaded for the current depot only.
    pub depot_bytes_downloaded: u64,
    /// Total bytes for the current depot only.
    pub depot_total_bytes: u64,
    /// Bytes reused from disk (resume).
    pub reused_bytes: u64,
    /// Bytes left to fetch from the network, when known up front.
    pub fetch_bytes: Option<u64>,
    /// `Failed` only: why, when known.
    pub error_kind: Option<crate::core::error::ErrorKind>,
}

impl DownloadProgress {
    /// Initial `Queued` message.
    pub fn queued(msg: impl Into<String>) -> Self {
        Self {
            state: DownloadProgressState::Queued,
            current_file: msg.into(),
            ..Default::default()
        }
    }

    /// Terminal `Completed` message.
    pub fn completed(msg: impl Into<String>) -> Self {
        Self {
            state: DownloadProgressState::Completed,
            bytes_downloaded: 1,
            total_bytes: 1,
            current_file: msg.into(),
            ..Default::default()
        }
    }

    /// Terminal `Failed` message.
    pub fn failed(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        Self {
            state: DownloadProgressState::Failed,
            error_kind: crate::core::error::message_kind(&msg),
            current_file: msg,
            ..Default::default()
        }
    }

    /// Terminal `Failed` for an error.
    pub fn failed_with(context: &str, err: &anyhow::Error) -> Self {
        let kind = crate::core::error::classify(err).kind;
        Self {
            state: DownloadProgressState::Failed,
            current_file: format!("{context}: {err:#}"),
            error_kind: (kind != crate::core::error::ErrorKind::Unknown).then_some(kind),
            ..Default::default()
        }
    }
}

#[derive(Clone, Default)]
pub struct DownloadState {
    pub is_downloading: bool,
    pub is_paused: bool,
    pub app_id: u32,
    pub app_name: String,
    /// Total bytes for the whole app (all selected depots).
    pub total_bytes: u64,
    /// Bytes downloaded across the whole app (all depots).
    pub downloaded_bytes: u64,
    /// Part of that reused from disk.
    pub reused_bytes: u64,
    /// Bytes left to fetch from the network, when known up front.
    pub fetch_bytes: Option<u64>,
    pub status_text: String,
    /// Depot currently being downloaded.
    pub depot_id: u32,
    /// Total bytes for the current depot.
    pub depot_total_bytes: u64,
    /// Bytes downloaded for the current depot.
    pub depot_downloaded_bytes: u64,
    pub abort_signal: Arc<AtomicBool>,
    /// Where the files land, once known.
    pub install_dir: Option<std::path::PathBuf>,
}

impl DownloadState {
    /// Reset counters for a new operation.
    pub fn begin(&mut self, app_id: u32, app_name: String, total_bytes: u64, status_text: String) {
        self.is_downloading = true;
        self.app_id = app_id;
        self.app_name = app_name;
        self.downloaded_bytes = 0;
        self.reused_bytes = 0;
        self.fetch_bytes = None;
        self.total_bytes = total_bytes;
        self.depot_id = 0;
        self.depot_downloaded_bytes = 0;
        self.depot_total_bytes = 0;
        self.status_text = status_text;
    }

    /// Mark the operation finished with `status_text`.
    pub fn finish(&mut self, status_text: &str) {
        self.is_downloading = false;
        self.status_text = status_text.to_string();
    }
}

/// Distinguishes a standalone Workshop item from a collection (a Workshop entry
/// whose "content" is a list of member item ids rather than downloadable files).
#[derive(Debug, Clone, Copy, serde::Serialize, PartialEq)]
pub enum WorkshopItemKind {
    Item,
    Collection,
}

/// Metadata for a single Steam Workshop published file, distilled from
/// `PublishedFile.GetDetails`. For SteamPipe-backed items `hcontent_file` is the
/// manifest gid used to download content; legacy UGC items instead expose a
/// `file_url`. Collections carry their member ids in `children` and have no
/// content of their own.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WorkshopItem {
    /// `publishedfileid`.
    pub id: u64,
    /// `consumer_appid` — the game this item belongs to.
    pub app_id: u32,
    /// The creator's SteamID64 (`creator`). Needed to address the item's comment
    /// thread; `0` if Steam didn't report it.
    pub creator: u64,
    pub title: String,
    /// SteamPipe manifest gid; `0` for legacy/collection entries.
    pub hcontent_file: u64,
    /// Legacy UGC download URL; empty when the item is SteamPipe-backed.
    pub file_url: String,
    pub file_size: u64,
    pub time_created: i64,
    pub time_updated: i64,
    pub kind: WorkshopItemKind,
    /// Collection members or required items.
    pub children: Vec<u64>,
    /// Main preview image URL; empty if none.
    pub preview_url: String,
    /// Additional preview image URLs (videos excluded).
    pub previews: Vec<String>,
    /// Plain-text summary (BBCode stripped).
    pub short_description: String,
    pub tags: Vec<String>,
    /// `creator` as a string (JS-safe).
    pub creator_id: String,
    /// Creator's persona name; empty if unresolved.
    pub creator_name: String,
    /// Current subscriber count.
    pub subscriptions: u32,
    /// Every subscription ever: the download count.
    pub lifetime_subscriptions: u32,
    pub favorited: u32,
    pub views: u32,
    pub votes_up: u32,
    pub votes_down: u32,
    /// Steam's vote score, `0.0..=1.0`.
    pub vote_score: f32,
    /// Flagged as possibly sexual or violent.
    pub mature: bool,
}

/// A Workshop item recorded as installed in `appworkshop_<appid>.acf` (local
/// on-disk state, independent of the live Steam metadata in [`WorkshopItem`]).
#[derive(Debug, Clone, serde::Serialize)]
pub struct WorkshopInstalledInfo {
    pub id: u64,
    /// The installed content manifest gid (`hcontent_file`). Comparing this to the
    /// item's current `hcontent_file` tells you whether an update is available.
    pub manifest_id: u64,
    pub size: u64,
    pub time_updated: i64,
}

/// A single comment on a Workshop item's comment thread.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WorkshopComment {
    /// `gidcomment` — the comment's unique id.
    pub id: u64,
    /// The author's SteamID64.
    pub author: u64,
    /// `author` as a string (JS-safe).
    pub author_id: String,
    /// Persona name; empty if unresolved.
    pub author_name: String,
    pub author_avatar: String,
    pub timestamp: i64,
    /// Raw BBCode.
    pub text: String,
    pub upvotes: i32,
}

/// One page of a Workshop item's comment thread.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WorkshopCommentPage {
    pub comments: Vec<WorkshopComment>,
    pub total: i32,
    pub can_post: bool,
}

/// A preview image or video of a Workshop item.
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct WorkshopMedia {
    /// `image` or `video`.
    pub kind: String,
    /// Image URL; empty for videos.
    pub url: String,
    /// YouTube id; empty for images.
    pub youtube_id: String,
}

/// One change-notes entry.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WorkshopChange {
    pub timestamp: i64,
    /// Raw BBCode.
    pub description: String,
}

/// An app/DLC the item relates to.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WorkshopAppRelation {
    pub app_id: u32,
    /// Steam's relationship code, passed through.
    pub relationship: u32,
}

/// Everything an item detail page shows.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WorkshopItemPage {
    pub item: WorkshopItem,
    /// Full description, raw BBCode.
    pub description: String,
    pub media: Vec<WorkshopMedia>,
    /// Items this one depends on.
    pub required_items: Vec<WorkshopItem>,
    /// Members, when this is a collection.
    pub collection_items: Vec<WorkshopItem>,
    pub app_relationships: Vec<WorkshopAppRelation>,
    /// `up`, `down`, or `None` if not voted.
    pub user_vote: Option<String>,
    pub favorited: bool,
    pub changes: Vec<WorkshopChange>,
    pub changes_total: u32,
    pub comments_total: i32,
}

/// One page of `PublishedFile.QueryFiles` results (browse/search). `next_cursor`
/// is fed back as the `cursor` for the following page; an empty/repeated cursor
/// means there are no more results.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WorkshopQueryPage {
    pub items: Vec<WorkshopItem>,
    /// Total matching items across all pages (as reported by Steam).
    pub total: u32,
    pub next_cursor: String,
}

#[cfg(test)]
mod tests;
