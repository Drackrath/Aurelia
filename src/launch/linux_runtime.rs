//! Steam Linux Runtime containers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use steam_vdf_parser::Value;

use crate::launch::runners::CommandSpec;

/// One Steam Linux Runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    /// 1.0, old native games.
    Scout,
    /// 2.0, older Proton.
    Soldier,
    /// 3.0, current Proton.
    Sniper,
    /// 4.0, newest Proton.
    Steamrt4,
}

impl Runtime {
    pub const ALL: [Runtime; 4] = [
        Runtime::Scout,
        Runtime::Soldier,
        Runtime::Sniper,
        Runtime::Steamrt4,
    ];

    /// Steam app id.
    pub fn app_id(self) -> u32 {
        match self {
            Runtime::Scout => 1070560,
            Runtime::Soldier => 1391110,
            Runtime::Sniper => 1628350,
            Runtime::Steamrt4 => 4183110,
        }
    }

    /// Default `steamapps/common` folder.
    pub fn dir_name(self) -> &'static str {
        match self {
            Runtime::Scout => "SteamLinuxRuntime",
            Runtime::Soldier => "SteamLinuxRuntime_soldier",
            Runtime::Sniper => "SteamLinuxRuntime_sniper",
            Runtime::Steamrt4 => "SteamLinuxRuntime_4",
        }
    }

    /// Short name for output.
    pub fn name(self) -> &'static str {
        match self {
            Runtime::Scout => "scout",
            Runtime::Soldier => "soldier",
            Runtime::Sniper => "sniper",
            Runtime::Steamrt4 => "steamrt4",
        }
    }

    /// Steam's display name.
    pub fn display_name(self) -> &'static str {
        match self {
            Runtime::Scout => "Steam Linux Runtime 1.0 (scout)",
            Runtime::Soldier => "Steam Linux Runtime 2.0 (soldier)",
            Runtime::Sniper => "Steam Linux Runtime 3.0 (sniper)",
            Runtime::Steamrt4 => "Steam Linux Runtime 4.0",
        }
    }

    pub fn from_app_id(app_id: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.app_id() == app_id)
    }

    /// Runtimes this one needs installed.
    pub fn requires(self) -> &'static [Runtime] {
        match self {
            Runtime::Scout => &[Runtime::Scout, Runtime::Soldier],
            Runtime::Soldier => &[Runtime::Soldier],
            Runtime::Sniper => &[Runtime::Sniper],
            Runtime::Steamrt4 => &[Runtime::Steamrt4],
        }
    }

    /// File proving the install is usable.
    fn entry_file(self) -> &'static str {
        match self {
            Runtime::Scout => "scout-on-soldier-entry-point-v2",
            _ => "_v2-entry-point",
        }
    }
}

/// Runtime progress for the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeEvent {
    /// Download of a missing runtime began.
    Installing(Runtime),
    /// Download progress in bytes.
    Progress {
        runtime: Runtime,
        done: u64,
        total: u64,
    },
    Installed(Runtime),
    /// Download failed; launch continues.
    InstallFailed {
        runtime: Runtime,
        error: String,
    },
    /// The game runs in it.
    Applied(Runtime),
    /// Runs on the host instead.
    Host {
        /// See [`host_reason_text`].
        reason: &'static str,
    },
}

/// Why a launch skips the container.
pub fn host_reason_text(reason: &str) -> &'static str {
    match reason {
        "disabled" => "the container is turned off in config",
        "runner-not-proton" => "the runner is not a Proton build",
        "no-toolmanifest" => "the runner names no Steam runtime",
        "not-installed" => "the runtime is not installed",
        _ => "no container applies",
    }
}

/// Receives [`RuntimeEvent`]s.
pub type RuntimeEventFn = Arc<dyn Fn(RuntimeEvent) + Send + Sync>;

/// What a Steam tool name selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// Run inside this container.
    Container(Runtime),
    /// Run on the host.
    Host,
}

/// Map a Steam tool name or alias.
pub fn pick_from_tool(name: &str) -> Option<Pick> {
    let pick = match name.trim().to_ascii_lowercase().as_str() {
        "native" | "scout" | "steamlinuxruntime" | "steamlinuxruntime_scout" => {
            Pick::Container(Runtime::Scout)
        }
        "soldier" | "steamlinuxruntime_soldier" => Pick::Container(Runtime::Soldier),
        "sniper" | "steamlinuxruntime_sniper" => Pick::Container(Runtime::Sniper),
        "steamrt4" | "steamrt4-any" | "steamlinuxruntime_4" => Pick::Container(Runtime::Steamrt4),
        "legacysteamruntime" | "legacy_steam_runtime" | "scout_legacy" => Pick::Host,
        _ => return None,
    };
    Some(pick)
}

/// Per-game runtime choice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeChoice {
    /// Whatever Steam would use.
    #[default]
    Auto,
    /// No container.
    None,
    Scout,
    Soldier,
    Sniper,
    Steamrt4,
}

impl RuntimeChoice {
    /// Explicit pick, if any.
    pub fn pick(self) -> Option<Pick> {
        match self {
            RuntimeChoice::Auto => None,
            RuntimeChoice::None => Some(Pick::Host),
            RuntimeChoice::Scout => Some(Pick::Container(Runtime::Scout)),
            RuntimeChoice::Soldier => Some(Pick::Container(Runtime::Soldier)),
            RuntimeChoice::Sniper => Some(Pick::Container(Runtime::Sniper)),
            RuntimeChoice::Steamrt4 => Some(Pick::Container(Runtime::Steamrt4)),
        }
    }
}

/// App holding Steam's Linux tool mappings.
const STEAMPLAY_MANIFESTS_APP: u32 = 891390;

/// Steam's non-user mappings for one app.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SteamMappings {
    /// SteamPlay manifest list, priority 100.
    pub global: HashMap<u32, String>,
    /// The game's own appinfo, priority 90.
    pub own: Option<String>,
}

/// Steam's choice for a native game.
///
/// User, global, game's own, then scout.
pub fn steam_native_pick(
    app_id: u32,
    user_mappings: &[(u64, String)],
    steam: &SteamMappings,
) -> Pick {
    user_mappings
        .iter()
        .find(|(id, _)| *id == u64::from(app_id))
        .and_then(|(_, tool)| pick_from_tool(tool))
        .or_else(|| steam.global.get(&app_id).and_then(|t| pick_from_tool(t)))
        .or_else(|| steam.own.as_deref().and_then(pick_from_tool))
        .unwrap_or(Pick::Container(Runtime::Scout))
}

/// Case-insensitive child lookup.
fn child<'a, 'b>(value: &'a Value<'b>, key: &str) -> Option<&'a Value<'b>> {
    value
        .as_obj()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

/// Walk `keys` below `node`.
fn path<'a, 'b>(node: &'a Value<'b>, keys: &[&str]) -> Option<&'a Value<'b>> {
    keys.iter().try_fold(node, |node, key| child(node, key))
}

/// Linux `(app, tool)` pairs of a mapping block.
fn linux_tools<'a>(mappings: &'a Value<'_>) -> impl Iterator<Item = (&'a str, String)> + 'a {
    mappings
        .as_obj()
        .into_iter()
        .flatten()
        .filter_map(|(key, entry)| {
            let platform = child(entry, "platform").and_then(Value::as_str);
            if platform.is_some_and(|p| !p.eq_ignore_ascii_case("linux")) {
                return None;
            }
            let tool = child(entry, "tool")?.as_str()?.trim();
            (!tool.is_empty()).then(|| (key.as_ref(), tool.to_string()))
        })
}

/// Steam's mappings for `app_id` from `appinfo.vdf`.
pub fn steam_mappings_from_appinfo(bytes: &[u8], app_id: u32) -> SteamMappings {
    let Ok(vdf) = steam_vdf_parser::parse_appinfo(bytes) else {
        return SteamMappings::default();
    };
    let root = vdf.value();
    let global = path(
        root,
        &[
            &STEAMPLAY_MANIFESTS_APP.to_string(),
            "appinfo",
            "extended",
            "app_mappings",
        ],
    )
    .map(|m| {
        linux_tools(m)
            .filter_map(|(app, tool)| Some((app.parse().ok()?, tool)))
            .collect()
    })
    .unwrap_or_default();
    let own = path(
        root,
        &[&app_id.to_string(), "appinfo", "config", "app_mappings"],
    )
    .and_then(|m| linux_tools(m).map(|(_, tool)| tool).next());
    SteamMappings { global, own }
}

/// Steam's mappings, `None` without its cache.
fn steam_mappings_in(steam_root: &Path, app_id: u32) -> Option<SteamMappings> {
    let files = crate::core::appinfo::read_for_apps(steam_root, &[STEAMPLAY_MANIFESTS_APP, app_id]);
    files
        .iter()
        .map(|bytes| steam_mappings_from_appinfo(bytes, app_id))
        .reduce(|mut all, file| {
            all.global.extend(file.global);
            all.own = all.own.or(file.own);
            all
        })
}

/// Steam's choice, read from disk.
async fn load_steam_native_pick(app_id: u32) -> Pick {
    let mut user = Vec::new();
    let mut steam = None;
    for root in crate::library::steam_root_candidates() {
        if user.is_empty()
            && let Ok(raw) = tokio::fs::read_to_string(root.join("config/config.vdf")).await
        {
            user = crate::compat::mapping::mappings_from_config(&raw);
        }
        if steam.is_none() {
            steam = tokio::task::spawn_blocking(move || steam_mappings_in(&root, app_id))
                .await
                .ok()
                .flatten();
        }
    }
    steam_native_pick(app_id, &user, &steam.unwrap_or_default())
}

/// Where `play` runs a native game; `enabled` is the global switch.
pub async fn native_pick(choice: RuntimeChoice, enabled: bool, app_id: u32) -> Pick {
    if !cfg!(target_os = "linux") {
        return Pick::Host;
    }
    match choice.pick() {
        Some(pick) => pick,
        None if enabled => load_steam_native_pick(app_id).await,
        None => Pick::Host,
    }
}

/// Runtime a compat tool requires.
pub fn proton_runtime(proton_root: &Path) -> Option<Runtime> {
    let raw = std::fs::read_to_string(proton_root.join("toolmanifest.vdf")).ok()?;
    let vdf = steam_vdf_parser::parse_text(&raw).ok()?;
    let id = child(vdf.value(), "require_tool_appid")?.as_str()?;
    Runtime::from_app_id(id.trim().parse().ok()?)
}

/// Install folder of `runtime`, if usable.
pub fn locate(runtime: Runtime, libraries: &[PathBuf]) -> Option<PathBuf> {
    libraries.iter().find_map(|root| {
        let steamapps = root.join("steamapps");
        let manifest = steamapps.join(format!("appmanifest_{}.acf", runtime.app_id()));
        let name = std::fs::read_to_string(manifest)
            .ok()
            .and_then(|raw| crate::core::acf::parse_app_manifest(&raw).install_dir)
            .filter(|n| is_plain_name(n))
            .unwrap_or_else(|| runtime.dir_name().to_string());
        let dir = steamapps.join("common").join(name);
        dir.join(runtime.entry_file()).is_file().then_some(dir)
    })
}

/// A single normal path component.
fn is_plain_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(std::path::Component::Normal(_))) && parts.next().is_none()
}

/// A runtime found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    pub runtime: Runtime,
    /// Container's `_v2-entry-point`.
    pub entry_point: PathBuf,
    /// Scout's chained entry point.
    pub scout_entry: Option<PathBuf>,
    /// Folders the container must see.
    pub tool_dirs: Vec<PathBuf>,
}

/// The libraries to find `runtime` in: Steam's, or all with the drive probe
/// when Steam's lack it.
pub async fn libraries_for(runtime: Runtime) -> Vec<PathBuf> {
    crate::library::library_roots_holding(|libraries| locate_all(runtime, libraries).is_ok()).await
}

/// Find `runtime` and what it chains to.
pub fn locate_all(runtime: Runtime, libraries: &[PathBuf]) -> Result<Located, Runtime> {
    let mut dirs = Vec::new();
    for &needed in runtime.requires() {
        dirs.push(locate(needed, libraries).ok_or(needed)?);
    }
    let (entry_point, scout_entry) = match runtime {
        Runtime::Scout => (
            dirs[1].join("_v2-entry-point"),
            Some(dirs[0].join("scout-on-soldier-entry-point-v2")),
        ),
        _ => (dirs[0].join("_v2-entry-point"), None),
    };
    Ok(Located {
        runtime,
        entry_point,
        scout_entry,
        tool_dirs: dirs,
    })
}

/// Paths the container needs.
#[derive(Debug, Clone, Default)]
pub struct ContainerEnv {
    pub app_id: u32,
    pub install_dir: Option<PathBuf>,
    pub libraries: Vec<PathBuf>,
    /// Extra tool folders, e.g. Proton.
    pub extra_tools: Vec<PathBuf>,
    pub steam_root: Option<PathBuf>,
}

/// Wrap `spec` like Steam does.
pub fn wrap(spec: &mut CommandSpec, located: &Located, env: &ContainerEnv) {
    let mut args = vec!["--verb=waitforexitandrun".to_string(), "--".to_string()];
    if let Some(scout) = &located.scout_entry {
        args.push(scout.to_string_lossy().into_owned());
        args.push("--".to_string());
    }
    args.push(spec.program.to_string_lossy().into_owned());
    args.append(&mut spec.args);
    spec.args = args;
    spec.program = located.entry_point.clone();

    let join = |paths: &[PathBuf]| {
        paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(":")
    };
    let mut tools = env.extra_tools.clone();
    tools.extend(located.tool_dirs.iter().cloned());
    let libraries: Vec<PathBuf> = env.libraries.iter().map(|l| l.join("steamapps")).collect();
    let mut defaults = vec![
        ("STEAM_COMPAT_APP_ID", env.app_id.to_string()),
        ("STEAM_COMPAT_TOOL_PATHS", join(&tools)),
        ("STEAM_COMPAT_LIBRARY_PATHS", join(&libraries)),
    ];
    if let Some(dir) = &env.install_dir {
        defaults.push((
            "STEAM_COMPAT_INSTALL_PATH",
            dir.to_string_lossy().into_owned(),
        ));
    }
    if let Some(root) = &env.steam_root {
        defaults.push((
            "STEAM_COMPAT_CLIENT_INSTALL_PATH",
            root.to_string_lossy().into_owned(),
        ));
    }
    // Existing values win.
    for (key, value) in defaults {
        if !value.is_empty() {
            spec.env.entry(key.to_string()).or_insert(value);
        }
    }
}

#[cfg(test)]
mod tests;
