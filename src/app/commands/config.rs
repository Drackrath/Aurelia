//! `config` command handlers.

use crate::app::cli::*;
use crate::app::commands::common::*;
use crate::app::output::table::Table;

use anyhow::{Context, Result};
use aurelia::core::config::load_launcher_config;
use aurelia::core::config::save_launcher_config;

pub(crate) async fn cmd_config_show(_json: bool) -> Result<()> {
    // The launcher configuration is structured data; it always renders as JSON.
    let config = load_launcher_config().await?;
    print_json(&config);
    Ok(())
}

/// Load config; optionally mutate, save.
async fn view_or_set<T>(
    value: Option<T>,
    mutate: impl FnOnce(&mut aurelia::core::config::LauncherConfig, T),
) -> Result<(aurelia::core::config::LauncherConfig, bool)> {
    let mut config = load_launcher_config().await?;
    let changed = value.is_some();
    if let Some(v) = value {
        mutate(&mut config, v);
        save_launcher_config(&config).await?;
    }
    Ok((config, changed))
}

/// `config presence [online|offline]`: view or set the presence the daemon
/// announces for friends/chat. `offline` is an invisible presence — you appear
/// offline to friends but still sync your friends list and receive chat.
pub(crate) async fn cmd_config_presence(mode: Option<ChatPresenceArg>, json: bool) -> Result<()> {
    use aurelia::core::config::ChatPresence;
    let (config, changed) = view_or_set(mode, |c, m| c.chat_presence = m.into()).await?;
    let current = match config.chat_presence {
        ChatPresence::Online => "online",
        ChatPresence::Offline => "offline",
    };
    if json {
        print_json(&serde_json::json!({ "chat_presence": current }));
    } else {
        cli_println!("Chat presence: {current}");
        if changed {
            cli_println!(
                "Restart the session daemon for this to take effect (`aurelia daemon stop` or `aurelia kill`)."
            );
        }
    }
    Ok(())
}

/// `config language [<name>]`: view or set the default Steam API language name
/// used by `aurelia achievements` when `--lang` is not given. Pass an empty
/// value to clear it (falling back to English).
pub(crate) async fn cmd_config_language(lang: Option<String>, json: bool) -> Result<()> {
    let (config, changed) = view_or_set(lang, |c, lang| {
        let value = lang.trim().to_ascii_lowercase();
        c.language = if value.is_empty() { None } else { Some(value) };
    })
    .await?;
    let current = config.language.as_deref();
    if json {
        print_json(&serde_json::json!({ "language": current }));
    } else {
        match current {
            Some(lang) => cli_println!("Language: {lang}"),
            None => cli_println!("Language: english (default)"),
        }
        if changed {
            cli_println!("Saved.");
        }
    }
    Ok(())
}

/// View or set persona wait.
pub(crate) async fn cmd_config_persona_wait(seconds: Option<u64>, json: bool) -> Result<()> {
    let (config, changed) = view_or_set(seconds, |c, s| c.persona_wait_secs = s).await?;
    let current = config.persona_wait_secs;
    if json {
        print_json(&serde_json::json!({ "persona_wait_secs": current }));
    } else {
        cli_println!("Persona wait: {current}s");
        if changed {
            cli_println!("Saved.");
        }
    }
    Ok(())
}

/// View or set DLC cache times.
pub(crate) async fn cmd_config_dlc_cache(
    list: Option<u64>,
    owned: Option<u64>,
    json: bool,
) -> Result<()> {
    let value = (list.is_some() || owned.is_some()).then_some((list, owned));
    let (config, changed) = view_or_set(value, |c, (list, owned)| {
        if let Some(secs) = list {
            c.dlc_list_cache_secs = secs;
        }
        if let Some(secs) = owned {
            c.dlc_owned_cache_secs = secs;
        }
    })
    .await?;
    let (list, owned) = (config.dlc_list_cache_secs, config.dlc_owned_cache_secs);
    if json {
        print_json(&serde_json::json!({
            "dlc_list_cache_secs": list,
            "dlc_owned_cache_secs": owned,
        }));
    } else {
        cli_println!("DLC list cache: {list}s");
        cli_println!("DLC ownership cache: {owned}s");
        if changed {
            cli_println!("Saved.");
        }
    }
    Ok(())
}

/// View or set the price country.
pub(crate) async fn cmd_config_country(country: Option<String>, json: bool) -> Result<()> {
    use aurelia::core::error::{ErrorKind, TypedError};
    use aurelia::core::locale::normalize_country;
    let value = match country {
        None => None,
        Some(raw) if raw.trim().is_empty() => Some(None),
        Some(raw) => Some(Some(normalize_country(&raw).ok_or_else(|| {
            TypedError::new(
                ErrorKind::InvalidInput,
                format!("invalid country code `{raw}` — use a two-letter ISO code like US or DE"),
            )
        })?)),
    };
    let (config, changed) = view_or_set(value, |c, cc| c.country = cc).await?;
    let current = config.country.as_deref();
    if json {
        print_json(&serde_json::json!({ "country": current }));
    } else {
        match current {
            Some(cc) => cli_println!("Country: {cc}"),
            None => cli_println!("Country: auto (system locale, else US)"),
        }
        if changed {
            cli_println!("Saved.");
        }
    }
    Ok(())
}

/// `config experimental [true|false]`: view or set the experimental-features gate
/// that unlocks `login --openid` and `login --web-token`. See [`ConfigCommand::Experimental`].
pub(crate) async fn cmd_config_experimental(enabled: Option<bool>, json: bool) -> Result<()> {
    let (config, changed) = view_or_set(enabled, |c, value| c.experimental = value).await?;
    // The env var forces experimental on for a single run regardless of the file.
    let env_override = std::env::var_os("AURELIA_EXPERIMENTAL").is_some_and(|v| {
        let v = v.to_string_lossy();
        let v = v.trim();
        !v.is_empty() && !v.eq_ignore_ascii_case("0") && !v.eq_ignore_ascii_case("false")
    });
    let effective = config.experimental || env_override;

    if json {
        print_json(&serde_json::json!({
            "experimental": config.experimental,
            "env_override": env_override,
            "effective": effective,
        }));
    } else {
        cli_println!(
            "Experimental features: {}",
            if config.experimental {
                "enabled"
            } else {
                "disabled"
            }
        );
        if env_override && !config.experimental {
            cli_println!("(AURELIA_EXPERIMENTAL is set — enabled for this run regardless)");
        }
        cli_println!("Gates: login --openid, login --web-token");
        if changed {
            cli_println!("Saved.");
        }
    }
    Ok(())
}

/// `config proxy [<url>] [--no-proxy <list>] [--clear]`: view or set the network
/// proxy used for all HTTP(S) communication (Steam web endpoints, depot downloads, and
/// Proton/plugin release lookups). With no arguments, prints the current setting.
pub(crate) async fn cmd_config_proxy(
    url: Option<String>,
    no_proxy: Option<String>,
    clear: bool,
    json: bool,
) -> Result<()> {
    use aurelia::core::net::validate_proxy_url;

    let mut config = load_launcher_config().await?;
    let changed = clear || url.is_some() || no_proxy.is_some();

    if clear {
        config.proxy.url = None;
        config.proxy.no_proxy = None;
    } else {
        if let Some(url) = url {
            let value = url.trim();
            if value.is_empty() {
                config.proxy.url = None;
            } else {
                validate_proxy_url(value)?;
                config.proxy.url = Some(value.to_string());
            }
        }
        if let Some(no_proxy) = no_proxy {
            let value = no_proxy.trim();
            config.proxy.no_proxy = (!value.is_empty()).then(|| value.to_string());
        }
    }

    if changed {
        save_launcher_config(&config)
            .await
            .context("failed saving proxy config")?;
    }

    if json {
        print_json(&serde_json::json!({
            "url": config.proxy.url,
            "no_proxy": config.proxy.no_proxy,
        }));
    } else {
        match config.proxy.url.as_deref() {
            Some(url) => cli_println!("Proxy: {url}"),
            None => cli_println!("Proxy: (none — direct connection)"),
        }
        if let Some(no_proxy) = config.proxy.no_proxy.as_deref() {
            cli_println!("Bypass: {no_proxy}");
        }
        if changed {
            cli_println!(
                "Saved. Takes effect on the next command; restart the session daemon (`aurelia daemon stop`) to apply it there."
            );
        }
    }
    Ok(())
}

/// `config steam-wine-runner [<name>]`: view or set the Wine/Proton runner that
/// hosts the Steam-Wine client (`steam-wine install`/`repair`). Pass an empty
/// string to clear it. On set, the value is resolved against the installed runtimes so
/// a typo is caught immediately rather than at install time.
pub(crate) async fn cmd_config_steam_wine_runner(runner: Option<String>, json: bool) -> Result<()> {
    use std::path::PathBuf;

    let mut config = load_launcher_config().await?;
    let changed = runner.is_some();

    if let Some(runner) = runner {
        let value = runner.trim();
        config.steam_wine_runner = PathBuf::from(value);
        save_launcher_config(&config).await?;
    }

    let current = config.steam_wine_runner.to_string_lossy().to_string();
    let configured = !current.is_empty();

    // Soft validation: resolve the saved name to a bare Wine binary so the user learns
    // now (not at install time) whether it points at something usable. `resolve_steam_
    // runtime_wine` resolves quietly (no stray log) and returns Err when the name matches
    // no installed runtime — mirroring how `proton default` warns on an uninstalled pick.
    let library_root = PathBuf::from(&config.steam_library_path);
    let resolved = if configured {
        aurelia::core::runner::resolve_steam_wine_wine(&current, &library_root).ok()
    } else {
        None
    };

    if json {
        print_json(&serde_json::json!({
            "steam_wine_runner": configured.then(|| current.clone()),
            "resolved_wine": resolved.as_ref().map(|p: &PathBuf| p.display().to_string()),
            "steam_wine_supported": aurelia::core::runner::STEAM_WINE_SUPPORTED,
        }));
        return Ok(());
    }
    if !aurelia::core::runner::STEAM_WINE_SUPPORTED {
        cli_eprintln!(
            "Note: {}",
            aurelia::core::runner::steam_wine_unsupported_msg()
        );
    }

    match (configured, &resolved) {
        (false, _) => {
            cli_println!("Steam-Wine runner: (unset)");
            cli_println!(
                "Set one with `aurelia config steam-wine-runner <NAME>` — see \
                 `aurelia proton list` for installed runtime names (e.g. GE-Proton9-20)."
            );
        }
        (true, Some(wine)) => {
            cli_println!("Steam-Wine runner: {current}");
            cli_println!("Resolves to bare Wine   : {}", wine.display());
        }
        (true, None) => {
            cli_println!("Steam-Wine runner: {current}");
            cli_eprintln!(
                "Warning: '{current}' does not resolve to an installed Wine/Proton runtime yet. \
                 Install it (`aurelia proton install {current}`) or pick another — \
                 see `aurelia proton list`."
            );
        }
    }
    if changed {
        cli_println!("Saved.");
    }
    Ok(())
}

/// `config steam-wine-policy [auto|on|off]`: view or set the global default
/// Steam-integration policy applied when a game's own policy is `auto`. Governs how
/// `aurelia play --steam` provides Steam DRM/Steamworks (host client vs the Steam-Wine
/// client). See [`crate::app::cli::ConfigCommand::SteamWinePolicy`].
/// `config shader-precache [auto|off]`.
pub(crate) async fn cmd_config_shader_precache(
    mode: Option<ShaderPrecacheArg>,
    json: bool,
) -> Result<()> {
    use aurelia::launch::shaders::ShaderPrecache;
    let (config, changed) = view_or_set(mode, |c, m| c.shader_precache = m.into()).await?;
    if json {
        print_json(&serde_json::json!({ "shader_precache": config.shader_precache }));
        return Ok(());
    }
    let label = match config.shader_precache {
        ShaderPrecache::Auto => {
            "auto (replay the Steam pipeline cache before launch and share Steam's shader caches)"
        }
        ShaderPrecache::Off => "off (shaders compile while the game runs)",
    };
    cli_println!("Shader pre-caching: {label}");
    if changed {
        cli_println!("Saved. Applies to the next launch.");
    }
    Ok(())
}

/// `config hide-uninstalled-launch-options [on|off]`.
pub(crate) async fn cmd_config_hide_uninstalled_launch_options(
    mode: Option<OnOffArg>,
    json: bool,
) -> Result<()> {
    let (config, changed) = view_or_set(mode, |c, m| {
        c.hide_uninstalled_launch_options = matches!(m, OnOffArg::On);
    })
    .await?;
    if json {
        print_json(&serde_json::json!({
            "hide_uninstalled_launch_options": config.hide_uninstalled_launch_options
        }));
        return Ok(());
    }
    let label = if config.hide_uninstalled_launch_options {
        "on (`launch-options` lists only installed entries of installed games)"
    } else {
        "off (`launch-options` lists every entry; `play` refuses ones not installed)"
    };
    cli_println!("Hide uninstalled launch options: {label}");
    if changed {
        cli_println!("Saved.");
    }
    Ok(())
}

/// `config steam-launch-options-fallback [on|off]`.
pub(crate) async fn cmd_config_steam_launch_options_fallback(
    mode: Option<OnOffArg>,
    json: bool,
) -> Result<()> {
    let (config, changed) = view_or_set(mode, |c, m| {
        c.steam_launch_options_fallback = matches!(m, OnOffArg::On);
    })
    .await?;
    if json {
        print_json(&serde_json::json!({
            "steam_launch_options_fallback": config.steam_launch_options_fallback
        }));
        return Ok(());
    }
    let label = if config.steam_launch_options_fallback {
        "on (When Aurelia has no launch options set for a game, fallback to Steam local launch options (if any).)"
    } else {
        "off (Steam local launch options will be ignored completely.)"
    };
    cli_println!("Steam launch options fallback: {label}");
    if changed {
        cli_println!("Saved.");
    }
    Ok(())
}

/// `config cloud-sync [on|off]`.
pub(crate) async fn cmd_config_cloud_sync(mode: Option<OnOffArg>, json: bool) -> Result<()> {
    let (config, changed) = view_or_set(mode, |c, m| {
        c.enable_cloud_sync = matches!(m, OnOffArg::On);
    })
    .await?;
    let overrides: std::collections::BTreeMap<u32, bool> = config
        .game_configs
        .iter()
        .filter_map(|(id, g)| g.cloud_sync.map(|on| (*id, on)))
        .collect();
    if json {
        print_json(&serde_json::json!({
            "enable_cloud_sync": config.enable_cloud_sync,
            "game_overrides": overrides,
        }));
        return Ok(());
    }
    let label = if config.enable_cloud_sync {
        "on (`play` syncs Steam Cloud saves down before and up after the game)"
    } else {
        "off (`play` leaves Steam Cloud alone; `cloud sync` still works)"
    };
    cli_println!("Cloud sync on play: {label}");
    for (id, on) in &overrides {
        cli_println!("  App {id}: {} (per-game)", if *on { "on" } else { "off" });
    }
    if changed {
        cli_println!("Saved. Applies to the next launch.");
    }
    Ok(())
}

/// `config anticheat-auto-install [on|off]`.
pub(crate) async fn cmd_config_anticheat_auto_install(
    mode: Option<OnOffArg>,
    json: bool,
) -> Result<()> {
    let (config, changed) = view_or_set(mode, |c, m| {
        c.anticheat_auto_install = matches!(m, OnOffArg::On);
    })
    .await?;
    if json {
        print_json(&serde_json::json!({
            "anticheat_auto_install": config.anticheat_auto_install
        }));
        return Ok(());
    }
    let label = if config.anticheat_auto_install {
        "on (`play` installs a missing EAC/BattlEye runtime before a Proton launch)"
    } else {
        "off (install runtimes with `aurelia proton anticheat eac|battleye`)"
    };
    cli_println!("Anti-cheat runtime auto-install: {label}");
    if changed {
        cli_println!("Saved. Applies to the next launch.");
    }
    Ok(())
}

/// JSON name of a pick.
fn pick_name(pick: aurelia::launch::linux_runtime::Pick) -> &'static str {
    match pick {
        aurelia::launch::linux_runtime::Pick::Container(runtime) => runtime.name(),
        aurelia::launch::linux_runtime::Pick::Host => "none",
    }
}

/// Effective runtime for `config game`.
fn linux_runtime_label(
    cfg: &aurelia::core::config::LauncherConfig,
    app_id: u32,
    pick: aurelia::launch::linux_runtime::Pick,
) -> String {
    use aurelia::launch::linux_runtime::{Pick, RuntimeChoice};
    let choice = cfg
        .game_configs
        .get(&app_id)
        .map(|g| g.linux_runtime)
        .unwrap_or_default();
    let name = match pick {
        Pick::Container(runtime) => runtime.display_name().to_string(),
        Pick::Host => "host, no container".to_string(),
    };
    match choice {
        RuntimeChoice::Auto if !cfg.linux_runtime => "auto (off, from global)".to_string(),
        RuntimeChoice::Auto => format!("auto (native: {name}; Proton: its own)"),
        _ => name,
    }
}

/// `config linux-runtime [on|off]`.
pub(crate) async fn cmd_config_linux_runtime(mode: Option<OnOffArg>, json: bool) -> Result<()> {
    let (config, changed) = view_or_set(mode, |c, m| {
        c.linux_runtime = matches!(m, OnOffArg::On);
    })
    .await?;
    if json {
        print_json(&serde_json::json!({ "linux_runtime": config.linux_runtime }));
        return Ok(());
    }
    let label = if config.linux_runtime {
        "on (games run in the Steam Linux Runtime Steam would use)"
    } else {
        "off (games run on the host unless a game sets --linux-runtime)"
    };
    cli_println!("Steam Linux Runtime: {label}");
    if changed {
        cli_println!("Saved. Applies to the next launch.");
    }
    Ok(())
}

/// `config linux-runtime-auto-install [on|off]`.
pub(crate) async fn cmd_config_linux_runtime_auto_install(
    mode: Option<OnOffArg>,
    json: bool,
) -> Result<()> {
    let (config, changed) = view_or_set(mode, |c, m| {
        c.linux_runtime_auto_install = matches!(m, OnOffArg::On);
    })
    .await?;
    if json {
        print_json(&serde_json::json!({
            "linux_runtime_auto_install": config.linux_runtime_auto_install
        }));
        return Ok(());
    }
    let label = if config.linux_runtime_auto_install {
        "on (`play` installs a missing Steam Linux Runtime first)"
    } else {
        "off (a missing runtime means running on the host)"
    };
    cli_println!("Steam Linux Runtime auto-install: {label}");
    if changed {
        cli_println!("Saved. Applies to the next launch.");
    }
    Ok(())
}

/// `config aureliaworks` arguments.
pub(crate) struct AureliaworksArgs {
    pub mode: Option<StandInModeArg>,
    pub path: Option<String>,
    pub install: bool,
    pub stats_writes: Option<OnOffArg>,
    pub allow: Option<u32>,
    pub disallow: Option<u32>,
    pub cloud_write: Option<OnOffArg>,
    pub workshop_publish: Option<OnOffArg>,
    pub steam_install: Option<StandInInstallArg>,
    pub ticket_check: Option<OnOffArg>,
    pub yes: bool,
}

/// `config aureliaworks [on|off] [--path|--install]`.
pub(crate) async fn cmd_config_aureliaworks(args: AureliaworksArgs, json: bool) -> Result<()> {
    // Move an old install folder first.
    let _ = steamworks_default_dir();
    if let Some(app_id) = args.allow {
        let prompt = aurelia::launch::stand_in_guard::allow_prompt(app_id);
        confirm_write("allow an anti-cheat game", &prompt, args.yes, json)?;
    }
    let AureliaworksArgs {
        mode,
        path,
        install,
        stats_writes,
        allow,
        disallow,
        cloud_write,
        workshop_publish,
        steam_install,
        ticket_check,
        ..
    } = args;
    let any = steam_install.is_some()
        || ticket_check.is_some()
        || mode.is_some()
        || path.is_some()
        || install
        || stats_writes.is_some()
        || allow.is_some()
        || disallow.is_some()
        || cloud_write.is_some()
        || workshop_publish.is_some();
    // Install first; never save broken paths.
    let (installed, release) = match path.as_deref().map(str::trim) {
        Some(p) if !p.is_empty() => (Some(install_stand_in(p)?), None),
        _ if install => {
            let done = download_stand_in(json).await?;
            (Some(done.files), Some(done.tag))
        }
        _ => (None, None),
    };
    let reset_path = path.as_deref().is_some_and(|p| p.trim().is_empty());
    if matches!(mode, Some(StandInModeArg::On | StandInModeArg::Auto)) {
        ensure_stand_in_installed(installed.is_some() || reset_path).await?;
    }
    let path_change = installed.is_some() || reset_path;
    let change = any.then_some((
        mode,
        path_change,
        stats_writes,
        allow,
        disallow,
        cloud_write,
        (workshop_publish, steam_install, ticket_check),
    ));
    let (config, changed) = view_or_set(
        change,
        |c, (mode, path, writes, allow, disallow, cloud_write, (publish, install, check))| {
            if let Some(check) = check {
                c.aureliaworks_ticket_check = matches!(check, OnOffArg::On);
            }
            if let Some(install) = install {
                c.aureliaworks_steam_install = install.into();
            }
            if let Some(mode) = mode {
                c.aureliaworks = matches!(mode, StandInModeArg::On);
                c.aureliaworks_auto = matches!(mode, StandInModeArg::Auto);
            }
            if let Some(writes) = writes {
                c.aureliaworks_stats_writes = matches!(writes, OnOffArg::On);
            }
            // Aurelia's own directory again.
            if path {
                c.aureliaworks_path = None;
            }
            let allowed = &mut c.aureliaworks_allowed_protected;
            if let Some(id) = allow.filter(|id| !allowed.contains(id)) {
                allowed.push(id);
                allowed.sort_unstable();
            }
            if let Some(id) = disallow {
                allowed.retain(|a| *a != id);
            }
            if let Some(cloud_write) = cloud_write {
                c.aureliaworks_cloud_write = matches!(cloud_write, OnOffArg::On);
            }
            if let Some(publish) = publish {
                c.aureliaworks_workshop_publish = matches!(publish, OnOffArg::On);
            }
        },
    )
    .await?;
    let default_dir = steamworks_default_dir();
    let effective_path = config
        .aureliaworks_path
        .clone()
        .or_else(|| default_dir.clone());
    let warning = aurelia::launch::stand_in_guard::switched_off_warning(&config);
    // Only Aurelia's own folder has releases.
    let installed_release = default_dir
        .as_deref()
        .filter(|_| config.aureliaworks_path.is_none())
        .and_then(|d| aurelia::launch::stand_in_download::installed_release(d.as_ref()));
    if json {
        let update = match default_dir.as_deref() {
            Some(dir) => {
                aurelia::launch::stand_in_download::check_update(
                    dir.as_ref(),
                    installed_release.as_deref(),
                )
                .await
            }
            None => Default::default(),
        };
        print_json(&serde_json::json!({
            "aureliaworks": config.aureliaworks,
            "aureliaworks_mode": stand_in_mode_name(&config),
            "aureliaworks_path": config.aureliaworks_path,
            "effective_path": effective_path,
            "installed": installed.as_ref().map(|i| serde_json::json!({
                "sdk64": i.sdk64,
                "sdk32": i.sdk32,
                "win64": i.win64,
                "win32": i.win32,
                "host": i.host,
            })),
            "release": release,
            "installed_release": installed_release,
            "latest_release": update.latest,
            "update_available": update.available,
            "update_check_error": update.error,
            "aureliaworks_allowed_protected": config.aureliaworks_allowed_protected,
            "aureliaworks_cloud_write": config.aureliaworks_cloud_write,
            "aureliaworks_stats_writes": config.aureliaworks_stats_writes,
            "aureliaworks_workshop_publish": config.aureliaworks_workshop_publish,
            "aureliaworks_steam_install": config.aureliaworks_steam_install,
            "aureliaworks_ticket_check": config.aureliaworks_ticket_check,
            "warning": warning,
        }));
        return Ok(());
    }
    let label = match stand_in_mode_name(&config) {
        "on" => "on (`play` loads the stand-in steamclient.so in a private namespace)",
        "auto" => "auto (stand-in only while Valve's Steam client is not running)",
        _ => "off",
    };
    cli_println!("Stand-in steamclient.so: {label}");
    cli_println!(
        "Steam install: {}",
        steam_install_label(config.aureliaworks_steam_install)
    );
    let check = if config.aureliaworks_ticket_check {
        "on (stand-in launches need an ownership ticket from Steam)"
    } else {
        "off"
    };
    cli_println!("Ticket check: {check}");
    if let Some(tag) = &installed_release {
        cli_println!("Installed release: {tag}");
    }
    if let Some(i) = &installed {
        let show = |p: &Option<std::path::PathBuf>| {
            p.as_ref()
                .map_or("none".to_string(), |p| p.display().to_string())
        };
        cli_println!("Installed 64-bit: {}", show(&i.sdk64));
        cli_println!("Installed 32-bit: {}", show(&i.sdk32));
        if i.win64.is_some() || i.win32.is_some() || i.host.is_some() {
            cli_println!("Installed Wine 64-bit DLL: {}", show(&i.win64));
            cli_println!("Installed Wine 32-bit DLL: {}", show(&i.win32));
            cli_println!("Installed Wine helper: {}", show(&i.host));
        }
        cli_println!(
            "Checked: ELF/PE architecture and {} export OK",
            aurelia::launch::stand_in_lib::ENTRY_SYMBOL
        );
        if stand_in_mode_name(&config) == "off" {
            cli_println!("Turn it on with `aurelia config aureliaworks on` (or `auto`).");
        }
    }
    if let Some(path) = effective_path {
        cli_println!("Path: {path}");
    }
    let writes = if config.aureliaworks_stats_writes {
        "on (games may store stats and unlock achievements)"
    } else {
        "off (games read stats only)"
    };
    cli_println!("Stats writes: {writes}");
    let publish = if config.aureliaworks_workshop_publish {
        "on (games may create and edit Workshop items)"
    } else {
        "off"
    };
    cli_println!("Workshop publishing: {publish}");
    let cloud = if config.aureliaworks_cloud_write {
        "on (games may write and delete their Cloud files)"
    } else {
        "off (games read Cloud files only)"
    };
    cli_println!("Cloud writes: {cloud}");
    if !config.aureliaworks_allowed_protected.is_empty() {
        let ids: Vec<String> = config
            .aureliaworks_allowed_protected
            .iter()
            .map(u32::to_string)
            .collect();
        cli_println!("Anti-cheat games allowed: {}", ids.join(", "));
    }
    if let Some(warning) = warning {
        cli_eprintln!("Warning: {warning}");
    }
    if changed {
        cli_println!("Saved. Applies to the next launch.");
    }
    Ok(())
}

/// `host`, `in-wine` or `auto`.
pub(crate) fn steam_install_label(v: aurelia::core::models::StandInSteamInstall) -> &'static str {
    use aurelia::core::models::StandInSteamInstall as S;
    match v {
        S::Auto => "auto (in-Wine Steam if installed, else host Steam)",
        S::Host => "host (host Steam compatdata; Proton installs its steamclient files)",
        S::InWine => "in-wine (Aurelia's in-Wine Steam prefix, DLLs shadowed per launch)",
    }
}

/// `on`, `off` or `auto`.
pub(crate) fn stand_in_mode_name(config: &aurelia::core::config::LauncherConfig) -> &'static str {
    if config.aureliaworks {
        "on"
    } else if config.aureliaworks_auto {
        "auto"
    } else {
        "off"
    }
}

/// Resolves, checks, copies `input`.
fn install_stand_in(input: &str) -> Result<aurelia::launch::stand_in_lib::Resolved> {
    use aurelia::launch::stand_in_lib;
    let dir = steamworks_default_dir().ok_or_else(|| anyhow::anyhow!(STAND_IN_UNSUPPORTED))?;
    // Client cwd, not the daemon's.
    let cwd = crate::app::output::user_path(std::path::Path::new("."));
    let home = aurelia::core::config::home_dir()?;
    let mut found = stand_in_lib::resolve(input, &cwd, &home)?;
    if !cfg!(target_os = "linux") {
        // macOS runs only Wine games.
        found.sdk64 = None;
        found.sdk32 = None;
        if found.win64.is_none() && found.win32.is_none() {
            anyhow::bail!(
                "no Windows steamclient DLL in {input}; on this OS the stand-in is the DLL \
                 (build aureliaworks for x86_64-pc-windows-gnu)"
            );
        }
    }
    let installed = stand_in_lib::install(&found, std::path::Path::new(&dir))?;
    aurelia::launch::stand_in_download::forget_release(std::path::Path::new(&dir))?;
    Ok(installed)
}

/// Installs the latest aureliaworks release.
async fn download_stand_in(json: bool) -> Result<aurelia::launch::stand_in_download::Installed> {
    let dir = steamworks_default_dir().ok_or_else(|| anyhow::anyhow!(STAND_IN_UNSUPPORTED))?;
    if !json {
        cli_println!("Downloading aureliaworks ...");
    }
    let mut on_progress = byte_progress_printer(json);
    let done = aurelia::launch::stand_in_download::install_latest(
        std::path::Path::new(&dir),
        &mut on_progress,
    )
    .await;
    if !json {
        // Ends the progress line.
        cli_println!();
    }
    done
}

/// Error off Linux and macOS.
const STAND_IN_UNSUPPORTED: &str =
    "the aureliaworks stand-in runs on Linux, and on macOS for Wine games";

/// `on` needs an installed library.
async fn ensure_stand_in_installed(default_dir: bool) -> Result<()> {
    let config = load_launcher_config().await?;
    let dir = match default_dir {
        false => aurelia::launch::stand_in_lib::configured_client_dir(&config)
            .map(|d| d.to_string_lossy().into_owned()),
        true => steamworks_default_dir(),
    }
    .ok_or_else(|| anyhow::anyhow!(STAND_IN_UNSUPPORTED))?;
    let dir_path = std::path::Path::new(&dir);
    let dll = aurelia::launch::stand_in_dll::resolve_wine_libs(dir_path).is_ok();
    #[cfg(target_os = "linux")]
    let so = aurelia::launch::steamworks_overlay::resolve_client_libs(dir_path).is_ok();
    #[cfg(not(target_os = "linux"))]
    let so = false;
    if !so && !dll {
        anyhow::bail!(
            "no stand-in is installed in {dir}; add `--install` to download the latest release, \
             or pass your own build with `--path <libsteamclient.so, steamclient.dll or \
             checkout>`"
        );
    }
    Ok(())
}

/// Default stand-in directory, Linux and macOS.
fn steamworks_default_dir() -> Option<String> {
    if !aurelia::launch::stand_in_guard::os_supported() {
        return None;
    }
    aurelia::launch::stand_in_lib::default_client_dir().map(|d| d.to_string_lossy().into_owned())
}

/// Human form of a kbit/s limit.
pub(crate) fn describe_download_limit(kbit: u64) -> String {
    if kbit == 0 {
        return "unlimited".to_string();
    }
    let bytes = aurelia::core::config::kbit_to_bytes(kbit);
    let rate = if bytes >= 1_000_000 {
        format!("{:.1} MB/s", bytes as f64 / 1_000_000.0)
    } else {
        format!("{:.1} kB/s", bytes as f64 / 1_000.0)
    };
    format!("{kbit} kbit/s ({rate})")
}

/// `config download-limit [<kbit/s>|off]`.
pub(crate) async fn cmd_config_download_limit(kbit: Option<u64>, json: bool) -> Result<()> {
    let (config, changed) = view_or_set(kbit, |c, k| c.download_limit_kbit = k).await?;
    let current = config.download_limit_kbit;
    if json {
        print_json(&serde_json::json!({ "download_limit_kbit": current }));
        return Ok(());
    }
    cli_println!("Download limit: {}", describe_download_limit(current));
    if changed {
        cli_println!("Saved. Running downloads follow within a few seconds.");
    }
    Ok(())
}

/// Cell id for the given words; 0 is automatic.
pub(crate) fn parse_download_region(words: &[String]) -> Result<u32> {
    let query = words.join(" ");
    if query.trim().eq_ignore_ascii_case("auto") {
        return Ok(0);
    }
    aurelia::core::regions::find(&query)
        .map(|r| r.id)
        .map_err(|e| anyhow::anyhow!("{e}; see `aurelia config download-region --list`"))
}

/// JSON form of a download region.
fn region_json(region: &aurelia::core::regions::Region) -> serde_json::Value {
    serde_json::json!({
        "id": region.id,
        "key": region.key,
        "name": region.name(),
        "region": region.area(),
        "city": region.city(),
    })
}

/// JSON for a cell, listed or not.
fn cell_json(cell: u32) -> serde_json::Value {
    aurelia::core::regions::by_id(cell)
        .map_or_else(|| serde_json::json!({ "id": cell }), region_json)
}

/// Readable name for a cell.
fn cell_label(cell: u32) -> String {
    match aurelia::core::regions::by_id(cell) {
        Some(region) => format!("{} ({})", region.name(), region.key),
        None => format!("unknown region {cell}"),
    }
}

/// Setting text; `automatic` is Steam's pick.
pub(crate) fn describe_download_region(current: u32, automatic: Option<u32>) -> String {
    match (current, automatic) {
        (0, Some(cell)) => format!("auto, currently {}", cell_label(cell)),
        (0, None) => "auto (Steam picks it at login; no Steam session now)".to_string(),
        (cell, _) => cell_label(cell),
    }
}

/// `config download-region [<region>|auto] [--list]`.
pub(crate) async fn cmd_config_download_region(
    words: &[String],
    list: bool,
    json: bool,
) -> Result<()> {
    use aurelia::core::regions::REGIONS;
    let wanted = (!words.is_empty())
        .then(|| parse_download_region(words))
        .transpose()?;
    let (config, changed) = view_or_set(wanted, |c, id| c.download_region = id).await?;
    let current = config.download_region;
    // Pinned regions need no session.
    let automatic = if current == 0 || list {
        restored_client().await.ok().and_then(|c| c.cell_id())
    } else {
        None
    };
    if json {
        let mut out = serde_json::json!({
            "download_region": (current != 0).then(|| cell_json(current)),
        });
        if current == 0 || list {
            out["automatic_region"] = automatic.map(cell_json).into();
        }
        if list {
            out["regions"] = REGIONS.iter().map(region_json).collect();
        }
        print_json(&out);
        return Ok(());
    }
    if list {
        let mut table = Table::new()
            .right("Id")
            .left("Key")
            .left("Region")
            .left("City")
            .left("Selected");
        for region in REGIONS {
            let mark = if region.id == current {
                "*"
            } else if current == 0 && automatic == Some(region.id) {
                "auto"
            } else {
                ""
            };
            table.row([
                region.id.to_string(),
                region.key.to_string(),
                region.area(),
                region.city().unwrap_or_default(),
                mark.to_string(),
            ]);
        }
        table.print();
        return Ok(());
    }
    cli_println!(
        "Download region: {}",
        describe_download_region(current, automatic)
    );
    if changed {
        cli_println!("Saved. Applies to the next download.");
    }
    Ok(())
}

/// Idle timeout as text.
pub(crate) fn describe_idle_timeout(minutes: u64) -> String {
    match minutes {
        0 => "off (the daemon runs until `aurelia daemon stop`)".to_string(),
        1 => "1 minute".to_string(),
        n => format!("{n} minutes"),
    }
}

/// `config daemon-idle-timeout [<minutes>|off]`.
pub(crate) async fn cmd_config_daemon_idle_timeout(minutes: Option<u64>, json: bool) -> Result<()> {
    let (config, changed) = view_or_set(minutes, |c, m| c.daemon_idle_timeout_mins = m).await?;
    let current = config.daemon_idle_timeout_mins;
    if json {
        print_json(&serde_json::json!({ "daemon_idle_timeout_mins": current }));
        return Ok(());
    }
    cli_println!("Daemon idle timeout: {}", describe_idle_timeout(current));
    if changed {
        cli_println!("Saved. A running daemon follows within a minute.");
    }
    Ok(())
}

/// `config update-staging [auto|stage|in-place]`.
pub(crate) async fn cmd_config_update_staging(
    mode: Option<UpdateStagingArg>,
    json: bool,
) -> Result<()> {
    use aurelia::core::config::UpdateStaging;
    let (config, changed) = view_or_set(mode, |c, m| c.update_staging = m.into()).await?;
    // CLI spelling, not stored one.
    let name = match config.update_staging {
        UpdateStaging::Auto => "auto",
        UpdateStaging::Stage => "stage",
        UpdateStaging::InPlace => "in-place",
    };
    if json {
        print_json(&serde_json::json!({ "update_staging": name }));
        return Ok(());
    }
    let label = match config.update_staging {
        UpdateStaging::Auto => {
            "auto (stage beside the install while Steam runs; update in place when out of room)"
        }
        UpdateStaging::Stage => "stage (always stage beside the install while Steam runs)",
        UpdateStaging::InPlace => {
            "in-place (overwrite the install; Steam stays closed for the whole download)"
        }
    };
    cli_println!("Update staging: {label}");
    if changed {
        cli_println!("Saved.");
    }
    Ok(())
}

/// `config platform-switch-install [play|switch]`.
pub(crate) async fn cmd_config_platform_switch_install(
    mode: Option<PlatformSwitchInstallArg>,
    json: bool,
) -> Result<()> {
    use aurelia::core::config::PlatformSwitchInstall;
    let (config, changed) = view_or_set(mode, |c, m| c.platform_switch_install = m.into()).await?;
    if json {
        print_json(&serde_json::json!({
            "platform_switch_install": config.platform_switch_install
        }));
        return Ok(());
    }
    let label = match config.platform_switch_install {
        PlatformSwitchInstall::Play => {
            "play (a switched platform downloads on the next `aurelia play`)"
        }
        PlatformSwitchInstall::Switch => {
            "switch (a switched platform downloads when `config game --platform` sets it)"
        }
    };
    cli_println!("Platform switch install: {label}");
    if changed {
        cli_println!("Saved.");
    }
    Ok(())
}

/// `config install-resume [manual|auto]`.
pub(crate) async fn cmd_config_install_resume(
    mode: Option<InstallResumeArg>,
    json: bool,
) -> Result<()> {
    use aurelia::library::backlog::InstallResume;
    let (config, changed) = view_or_set(mode, |c, m| c.install_resume = m.into()).await?;
    if json {
        print_json(&serde_json::json!({ "install_resume": config.install_resume }));
        return Ok(());
    }
    let label = match config.install_resume {
        InstallResume::Manual => "manual (backlog installs wait for `aurelia install resume`)",
        InstallResume::Auto => {
            "auto (the daemon resumes interrupted installs when it starts; paused and stopped ones wait)"
        }
    };
    cli_println!("Install resume: {label}");
    if changed {
        cli_println!("Saved. Applies the next time the daemon starts.");
    }
    Ok(())
}

pub(crate) async fn cmd_config_steam_wine_policy(
    policy: Option<SteamWineArg>,
    json: bool,
) -> Result<()> {
    use aurelia::core::models::SteamWinePolicy;

    let (config, changed) = view_or_set(policy, |c, arg| c.steam_wine_policy = arg.into()).await?;

    let label = match config.steam_wine_policy {
        SteamWinePolicy::Auto => {
            "auto (host Steam preferred; Steam-Wine client used under --steam when no host Steam)"
        }
        SteamWinePolicy::Enabled => "on (always use the Steam-Wine client)",
        SteamWinePolicy::Disabled => "off (host Steam only; never the Steam-Wine client)",
    };
    if json {
        print_json(&serde_json::json!({
            "steam_wine_policy": config.steam_wine_policy,
        }));
    } else {
        cli_println!("Steam-Wine policy (global default): {label}");
        if changed {
            cli_println!("Saved. Applies to games whose own policy is `auto`.");
        }
        if config.steam_wine_policy == SteamWinePolicy::Enabled
            && !aurelia::core::runner::STEAM_WINE_SUPPORTED
        {
            cli_eprintln!(
                "Note: {}",
                aurelia::core::runner::steam_wine_unsupported_msg()
            );
        }
    }
    Ok(())
}

/// `config protons`: list the Proton/Wine runtimes actually installed on disk.
/// Shares discovery with `proton list --installed` (no hardcoded placeholders).
pub(crate) async fn cmd_config_protons(json: bool) -> Result<()> {
    let cfg = load_launcher_config().await?;
    let installed =
        aurelia::compat::proton::list_installed(std::path::Path::new(&cfg.steam_library_path));
    let steam: Vec<&str> = installed
        .iter()
        .filter(|i| i.location == "steam")
        .map(|i| i.name.as_str())
        .collect();
    let custom: Vec<&str> = installed
        .iter()
        .filter(|i| i.location == "custom")
        .map(|i| i.name.as_str())
        .collect();

    if json {
        print_json(&serde_json::json!({
            "steam": steam,
            "custom": custom,
            "default": cfg.proton_version,
        }));
        return Ok(());
    }

    if installed.is_empty() {
        cli_println!("No Proton/Wine runtimes installed.");
        cli_println!(
            "Install one with `aurelia proton install <NAME>` (see `aurelia proton list`)."
        );
        return Ok(());
    }
    if !steam.is_empty() {
        cli_println!("Steam runtimes:");
        for s in &steam {
            cli_println!("  {s}");
        }
    }
    if !custom.is_empty() {
        cli_println!("Custom (compatibilitytools.d):");
        for c in &custom {
            cli_println!("  {c}");
        }
    }
    Ok(())
}

/// `config clear-games`: reset every game's per-game settings (both stores).
pub(crate) async fn cmd_config_clear_games(yes: bool, json: bool) -> Result<()> {
    let mut cfg = load_launcher_config().await?;
    let mut user_configs = aurelia::core::config::load_user_configs().await?;
    let ids: std::collections::BTreeSet<u32> = cfg
        .game_configs
        .keys()
        .chain(user_configs.keys())
        .copied()
        .collect();
    if ids.is_empty() {
        if json {
            print_json(&serde_json::json!({ "cleared": 0 }));
        } else {
            cli_println!("No per-game settings to clear.");
        }
        return Ok(());
    }
    crate::app::commands::common::confirm_write(
        "clear",
        &format!(
            "About to reset the per-game settings of {} game(s) to defaults. Continue? [y/N] ",
            ids.len()
        ),
        yes,
        json,
    )?;
    cfg.game_configs.clear();
    user_configs.clear();
    cfg.save().await.context("failed saving game config")?;
    aurelia::core::config::save_user_configs(&user_configs)
        .await
        .context("failed saving per-game config")?;
    if json {
        print_json(&serde_json::json!({ "cleared": ids.len() }));
    } else {
        cli_println!("Cleared the per-game settings of {} game(s).", ids.len());
    }
    Ok(())
}

/// Which platform payloads are installed: (linux, windows).
async fn installed_platform_set(app_id: u32) -> Option<(bool, bool)> {
    let installed = aurelia::library::scan_installed_app_info().await.ok()?;
    let info = installed.get(&app_id)?;
    crate::app::commands::library::detect_installed_platform_set(
        &info.install_path.to_string_lossy(),
    )
}

/// Absolute, tidied form of a `--prefix` dir.
fn absolute_prefix_dir(dir: std::path::PathBuf) -> Result<std::path::PathBuf> {
    use std::path::Component;
    if dir.as_os_str().is_empty() {
        anyhow::bail!("--prefix needs a directory");
    }
    // Client cwd when run via daemon.
    let full = crate::app::output::user_path(&dir);
    let mut out = std::path::PathBuf::new();
    for part in full.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    if !out.is_absolute() {
        anyhow::bail!("--prefix needs an absolute directory");
    }
    Ok(out)
}

/// Drop all-default entries; report real changes.
fn settle_entry<T: Default + PartialEq>(
    store: &mut std::collections::HashMap<u32, T>,
    app_id: u32,
    before: Option<T>,
) -> bool {
    if store.get(&app_id).is_some_and(|e| *e == T::default()) {
        store.remove(&app_id);
    }
    store.get(&app_id) != before.as_ref()
}

/// `config game`: view or set a game's per-game launch settings.
pub(crate) async fn cmd_config_game(args: GameConfigArgs, json: bool) -> Result<()> {
    let GameConfigArgs {
        app_id,
        proton,
        clear_proton,
        platform,
        no_platform,
        clear,
        native_engine,
        no_native_engine,
        umu,
        no_umu,
        launch_script,
        no_launch_script,
        steam_wine,
        steam_prefix_mode,
        launch_options,
        no_launch_options,
        cloud_sync,
        prefix,
        no_prefix,
        linux_runtime,
        steam_install,
    } = args;
    let prefix = prefix.map(absolute_prefix_dir).transpose()?;
    if let Some(line) = &launch_options {
        aurelia::launch::stages::user_launch_options::parse_launch_options(line)
            .map_err(|e| anyhow::anyhow!("invalid --launch-options {line:?}: {e}"))?;
    }
    use aurelia::core::config::GameRunner;
    use aurelia::core::models::{SteamPrefixMode, SteamWinePolicy};

    // Saved anyway (a shared config may also be used on Linux), but say so.
    if !json && !aurelia::core::runner::PROTON_SUPPORTED {
        let linux_only: Vec<&str> = [
            (proton.is_some(), "--proton"),
            (
                matches!(platform, Some(PlatformArg::Linux)),
                "--platform linux",
            ),
            (native_engine, "--native-engine"),
            (umu, "--umu"),
            (
                matches!(steam_wine, Some(SteamWineArg::On)),
                "--steam-wine on",
            ),
            (steam_prefix_mode.is_some(), "--steam-prefix-mode"),
            (prefix.is_some(), "--prefix"),
        ]
        .into_iter()
        .filter_map(|(used, flag)| used.then_some(flag))
        .collect();
        if !linux_only.is_empty() {
            cli_eprintln!(
                "Note: saved {}, but these only take effect on Linux, not on {}.",
                linux_only.join(", "),
                std::env::consts::OS
            );
        }
    }

    // The Steam-Wine knobs live in a separate per-game store (user_apps.json) from the
    // GameConfig fields above (config.json). Update whichever store each flag targets.
    let mut cfg = load_launcher_config().await?;
    let mut user_configs = if cfg.steam_launch_options_fallback {
        aurelia::library::local_library::scan_for_local_launch_options().await?
    } else {
        aurelia::core::config::load_user_configs().await?
    };
    let user_before = user_configs.get(&app_id).cloned();
    if clear {
        user_configs.remove(&app_id);
    } else {
        let ua = user_configs.entry(app_id).or_default();
        if let Some(sr) = steam_wine {
            ua.steam_wine_policy = sr.into();
        }
        if let Some(pm) = steam_prefix_mode {
            ua.steam_prefix_mode = pm.into();
        }
        if let Some(si) = steam_install {
            ua.stand_in_steam_install = Some(si.into());
        }
        if no_launch_options {
            ua.launch_options.clear();
        } else if let Some(line) = launch_options {
            ua.launch_options = line.trim().to_string();
        }
    }
    let user_changed = settle_entry(&mut user_configs, app_id, user_before);
    if user_changed {
        aurelia::core::config::save_user_configs(&user_configs)
            .await
            .context("failed saving per-game config")?;
    }

    let before = cfg.game_configs.get(&app_id).cloned();
    if clear {
        cfg.game_configs.remove(&app_id);
    } else {
        let entry = cfg.game_configs.entry(app_id).or_default();
        if clear_proton {
            entry.forced_proton_version = None;
        } else if let Some(p) = proton {
            entry.forced_proton_version = Some(p);
        }
        if no_platform {
            entry.platform_preference = None;
        } else if let Some(pl) = platform {
            entry.platform_preference = Some(
                match pl {
                    PlatformArg::Windows => "windows",
                    PlatformArg::Linux => "linux",
                }
                .to_string(),
            );
        }
        if native_engine {
            entry.runner = GameRunner::Luxtorpeda;
        } else if no_native_engine {
            entry.runner = GameRunner::Auto;
        } else if umu {
            entry.runner = GameRunner::Umu;
        } else if no_umu {
            entry.runner = GameRunner::Auto;
        }
        if no_launch_script {
            entry.launch_script = None;
        } else if let Some(s) = launch_script {
            entry.launch_script = Some(s.to_string_lossy().to_string());
        }
        if let Some(mode) = cloud_sync {
            entry.cloud_sync = mode.as_override();
        }
        if no_prefix {
            entry.prefix_dir = None;
        } else if let Some(dir) = prefix {
            entry.prefix_dir = Some(dir);
        }
        if let Some(choice) = linux_runtime {
            entry.linux_runtime = choice.into();
        }
    }
    let changed = settle_entry(&mut cfg.game_configs, app_id, before);
    if changed {
        cfg.save().await.context("failed saving game config")?;
    }
    // `platform-switch-install switch`: fetch it now.
    let install_now = platform.is_some()
        && cfg.platform_switch_install == aurelia::core::config::PlatformSwitchInstall::Switch;
    let platform_installed = if install_now {
        crate::app::commands::launch::install_pinned_now(app_id, json)
            .await
            .context("the platform is saved, but its build could not be installed")?
    } else {
        false
    };

    let entry = cfg.game_configs.get(&app_id).cloned().unwrap_or_default();
    let ua = user_configs.get(&app_id).cloned().unwrap_or_default();
    let platforms = installed_platform_set(app_id).await;
    let platform_resolved = match platforms {
        Some((true, true)) => "linux + windows installed",
        Some((true, false)) => "linux",
        Some((false, true)) => "windows",
        Some((false, false)) => "no recognizable payload",
        None => "unknown until installed",
    };
    let runner_label = match entry.runner {
        GameRunner::Auto => match (platforms, entry.platform_preference.as_deref()) {
            (Some((true, true)), Some("linux")) => "auto (Native, by linux preference)",
            (Some((true, true)), Some("windows")) => {
                "auto (Proton via Wine-TKG, by windows preference)"
            }
            (Some((true, true)), _) => "auto (Native or Proton, no platform preference)",
            (Some((true, false)), _) => "auto (Native)",
            (Some((false, true)), _) => "auto (Proton via Wine-TKG)",
            _ => "auto (resolved at launch)",
        }
        .to_string(),
        GameRunner::Luxtorpeda => "luxtorpeda (native engine)".to_string(),
        GameRunner::Umu => "umu (Proton via umu-launcher)".to_string(),
    };
    let steam_wine_label = match ua.steam_wine_policy {
        SteamWinePolicy::Auto => match cfg.steam_wine_policy {
            SteamWinePolicy::Enabled => "auto (on, from global)".to_string(),
            SteamWinePolicy::Disabled => "auto (off, from global)".to_string(),
            SteamWinePolicy::Auto => {
                "auto (global auto: bridges host Steam if running, else standalone)".to_string()
            }
        },
        SteamWinePolicy::Enabled => "on".to_string(),
        SteamWinePolicy::Disabled => "off".to_string(),
    };
    let cloud_sync_effective = cfg.cloud_sync_enabled(app_id);
    let on_off = |on: bool| if on { "on" } else { "off" };
    let cloud_sync_label = match entry.cloud_sync {
        Some(on) => on_off(on).to_string(),
        None => format!("auto ({}, from global)", on_off(cloud_sync_effective)),
    };
    let wine_prefix = aurelia::core::paths::proton_compat_prefix(&cfg, app_id, None);
    let runtime_pick =
        aurelia::launch::linux_runtime::native_pick(entry.linux_runtime, cfg.linux_runtime, app_id)
            .await;
    // CLI spellings, not stored ones.
    let steam_wine_name = match ua.steam_wine_policy {
        SteamWinePolicy::Auto => "auto",
        SteamWinePolicy::Enabled => "on",
        SteamWinePolicy::Disabled => "off",
    };
    let prefix_mode_label = match ua.steam_prefix_mode {
        SteamPrefixMode::Shared => "shared",
        SteamPrefixMode::PerGame => "per-game",
    };
    if json {
        print_json(&serde_json::json!({
            "app_id": app_id,
            "forced_proton_version": entry.forced_proton_version,
            "platform_preference": entry.platform_preference,
            "platform_installed": platform_installed,
            "runner": entry.runner,
            "launch_script": entry.launch_script,
            "steam_wine_policy": steam_wine_name,
            "steam_prefix_mode": prefix_mode_label,
            "stand_in_steam_install": ua.stand_in_steam_install,
            "launch_options": ua.launch_options,
            "cloud_sync": entry.cloud_sync,
            "cloud_sync_effective": cloud_sync_effective,
            "prefix_dir": entry.prefix_dir,
            "wine_prefix": wine_prefix,
            "linux_runtime": entry.linux_runtime,
            "linux_runtime_effective": pick_name(runtime_pick),
        }));
    } else {
        cli_println!("App {app_id}:");
        let proton_default = format!("(global default: {})", cfg.proton_version);
        cli_println!(
            "  Proton       : {}",
            entry
                .forced_proton_version
                .as_deref()
                .unwrap_or(&proton_default)
        );
        let platform_auto = format!("(auto: {platform_resolved})");
        cli_println!(
            "  Platform     : {}",
            entry
                .platform_preference
                .as_deref()
                .unwrap_or(&platform_auto)
        );
        cli_println!("  Runner       : {runner_label}");
        cli_println!(
            "  Script       : {}",
            entry
                .launch_script
                .as_deref()
                .unwrap_or("(auto-detected / none)")
        );
        cli_println!("  Steam-Wine: {steam_wine_label}");
        cli_println!("  Prefix mode  : {prefix_mode_label}");
        let install = ua
            .stand_in_steam_install
            .map_or("(global)", steam_install_label);
        cli_println!("  Steam install: {install}");
        cli_println!("  Cloud sync   : {cloud_sync_label}");
        cli_println!(
            "  Linux runtime: {}",
            linux_runtime_label(&cfg, app_id, runtime_pick)
        );
        cli_println!(
            "  Wine prefix  : {}{}",
            wine_prefix.display(),
            if entry.prefix_dir.is_some() {
                " (custom)"
            } else {
                ""
            }
        );
        let mut launch_opts = "(none)".into();
        if !ua.launch_options.is_empty() {
            if cfg.steam_launch_options_fallback {
                if ua.steam_launch_options {
                    launch_opts = format!("{} (Steam)", ua.launch_options);
                    if crate::app::commands::launch::LAUNCH_OPT_UNSUPPORTED
                        .iter()
                        .any(|pattern| ua.launch_options.contains(pattern))
                    {
                        let warning = "\n  **Unsupported launch options: Aurelia cannot run the provided launch options**";
                        launch_opts.push_str(warning);
                    }
                } else {
                    launch_opts = format!("{} (Aurelia)", ua.launch_options)
                }
            } else {
                launch_opts = ua.launch_options
            }
        }
        cli_println!("  Launch opts  : {}", launch_opts);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
