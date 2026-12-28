//! `doctor`: flutter-style health checks.

use crate::app::commands::common::*;
use crate::app::daemon;
use aurelia::core::config::{load_launcher_config, load_session};

use anyhow::{Result, anyhow};
use serde::Serialize;
use std::time::{Duration, Instant};

/// App every probe asks about.
const PROBE_APP: u32 = 10;
/// Per-request timeout for the probes.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
/// Below this, a library warns.
const LOW_SPACE: u64 = 10 * 1024 * 1024 * 1024;

/// Result of one check, mildest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Outcome {
    /// Not applicable or not reachable.
    Skip,
    Ok,
    /// Local problem; exit code stays 0.
    Warn,
    /// Network problem; exit code 1.
    Fail,
}

/// One row of the report.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Check {
    pub category: &'static str,
    pub name: String,
    pub result: Outcome,
    /// HTTP status or error type.
    pub status: Option<String>,
    pub message: String,
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl Check {
    fn new(category: &'static str, name: &str, result: Outcome, message: String) -> Self {
        Self {
            category,
            name: name.to_string(),
            result,
            status: None,
            message,
            latency_ms: None,
            hint: None,
        }
    }

    fn status(mut self, status: impl Into<String>) -> Self {
        self.status = Some(status.into());
        self
    }

    fn latency(mut self, since: Instant) -> Self {
        self.latency_ms = Some(since.elapsed().as_millis() as u64);
        self
    }

    fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Failed check from a typed error.
    fn failed(category: &'static str, name: &str, err: &anyhow::Error) -> Self {
        let kind = aurelia::core::error::classify(err).kind;
        let mut check = Self::new(category, name, Outcome::Fail, format!("{err:#}"))
            .status(error_kind_name(kind));
        check.hint = kind.hint().map(str::to_string);
        check
    }
}

/// One `[✓] Title (summary)` block.
#[derive(Debug, Clone)]
pub(crate) struct Section {
    pub title: &'static str,
    pub summary: Option<String>,
    pub checks: Vec<Check>,
}

impl Section {
    fn new(title: &'static str) -> Self {
        Self {
            title,
            summary: None,
            checks: Vec::new(),
        }
    }

    fn push(&mut self, check: Check) {
        self.checks.push(check);
    }

    /// Worst outcome among its checks.
    pub(crate) fn outcome(&self) -> Outcome {
        self.checks
            .iter()
            .map(|c| c.result)
            .max()
            .unwrap_or(Outcome::Skip)
    }
}

/// `ErrorKind` as its JSON spelling.
fn error_kind_name(kind: aurelia::core::error::ErrorKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

/// `aurelia doctor`.
pub(crate) async fn cmd_doctor(json: bool, verbose: bool) -> Result<()> {
    let (servers, login, web) = tokio::join!(cm_servers(), steam_login(), web_endpoints());
    let sections = vec![
        servers,
        login,
        web,
        libraries().await,
        proxy().await,
        region().await,
        daemon_state().await,
        steam_wine().await,
        linux_runtime().await,
    ];

    if json {
        let checks: Vec<&Check> = sections.iter().flat_map(|s| &s.checks).collect();
        print_json(&checks);
    } else {
        cli_print!("{}", render_text(&sections, verbose));
    }

    if sections.iter().any(|s| s.outcome() == Outcome::Fail) {
        // Already printed; exit 1 only.
        return Err(
            aurelia::core::error::Reported(anyhow!("doctor found failing network checks")).into(),
        );
    }
    Ok(())
}

/// Section mark, `flutter doctor` style.
fn section_mark(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Ok => "[✓]",
        Outcome::Warn => "[!]",
        Outcome::Fail => "[✗]",
        Outcome::Skip => "[-]",
    }
}

/// Detail-line mark.
fn check_mark(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Ok | Outcome::Skip => "•",
        Outcome::Warn => "!",
        Outcome::Fail => "✗",
    }
}

/// The text report.
pub(crate) fn render_text(sections: &[Section], verbose: bool) -> String {
    let mut out = String::new();
    if !verbose {
        out.push_str("Doctor summary (to see all details, run aurelia doctor -v):\n");
    }
    for section in sections {
        let outcome = section.outcome();
        out.push_str(section_mark(outcome));
        out.push(' ');
        out.push_str(section.title);
        if let Some(summary) = &section.summary {
            out.push_str(&format!(" ({summary})"));
        }
        out.push('\n');
        for check in &section.checks {
            // Summary view: issues only.
            if !verbose && check.result < Outcome::Warn {
                continue;
            }
            out.push_str(&render_check(check));
        }
    }
    out.push('\n');
    let issues = sections
        .iter()
        .filter(|s| s.outcome() >= Outcome::Warn)
        .count();
    match issues {
        0 => out.push_str("• No issues found!\n"),
        1 => out.push_str("! Doctor found issues in 1 category.\n"),
        n => out.push_str(&format!("! Doctor found issues in {n} categories.\n")),
    }
    out
}

/// One indented detail line, plus hint.
fn render_check(check: &Check) -> String {
    let mut line = format!("    {} {}: ", check_mark(check.result), check.name);
    if check.result == Outcome::Skip {
        line.push_str("skipped, ");
    }
    line.push_str(&check.message);
    let mut extra = Vec::new();
    if let Some(status) = &check.status {
        extra.push(status.clone());
    }
    if let Some(ms) = check.latency_ms {
        extra.push(format!("{ms} ms"));
    }
    if !extra.is_empty() {
        line.push_str(&format!(" ({})", extra.join(", ")));
    }
    line.push('\n');
    if let Some(hint) = &check.hint {
        line.push_str(&format!("      {hint}\n"));
    }
    line
}

/// CM server list discovery.
async fn cm_servers() -> Section {
    const CAT: &str = "steam_servers";
    let mut section = Section::new("Steam servers");
    let started = Instant::now();
    let discovered = tokio::time::timeout(PROBE_TIMEOUT, steam_vent::ServerList::discover()).await;
    match discovered {
        Ok(Ok(list)) => {
            let (tcp, ws) = (list.tcp_servers().len(), list.ws_servers().len());
            section.summary = Some(format!("{} servers", tcp + ws));
            section.push(
                Check::new(
                    CAT,
                    "CM directory",
                    Outcome::Ok,
                    format!("{tcp} TCP and {ws} WebSocket servers"),
                )
                .latency(started),
            );
        }
        failed => {
            let reason = match failed {
                Ok(Err(e)) => e.to_string(),
                _ => "timed out".to_string(),
            };
            let started = Instant::now();
            match aurelia::web::cm_list::fetch_dynamic_cm_list().await {
                Ok(list) if !list.is_empty() => section.push(
                    Check::new(
                        CAT,
                        "CM directory",
                        Outcome::Warn,
                        format!(
                            "GetCMList failed ({reason}); GetCMListForConnect gave {} servers",
                            list.len()
                        ),
                    )
                    .latency(started),
                ),
                _ => section.push(
                    Check::new(
                        CAT,
                        "CM directory",
                        Outcome::Fail,
                        format!(
                            "no server list ({reason}); only {} built-in servers remain",
                            aurelia::web::cm_list::fallback_cm_endpoints().len()
                        ),
                    )
                    .hint("Check the network connection and firewall."),
                ),
            }
        }
    }
    section
}

/// Session file, logon, store call.
async fn steam_login() -> Section {
    const CAT: &str = "steam_login";
    let mut section = Section::new("Steam login");

    let encrypted = match aurelia::core::config::session_path() {
        Ok(path) => tokio::fs::read_to_string(&path)
            .await
            .ok()
            .map(|raw| aurelia::core::session_crypto::EncryptedSession::from_json(&raw).is_some()),
        Err(_) => None,
    };
    let stored = match load_session().await {
        Ok(s) => s
            .refresh_token
            .is_some()
            .then_some(s.account_name)
            .flatten(),
        Err(e) => {
            section.push(
                Check::new(CAT, "Session file", Outcome::Warn, format!("{e:#}"))
                    .hint("Run `aurelia logout`, then `aurelia login`."),
            );
            return skip_network_login(section, "the session file is unreadable");
        }
    };
    let Some(account) = stored else {
        section.push(
            Check::new(
                CAT,
                "Session file",
                Outcome::Warn,
                "no stored login".to_string(),
            )
            .hint("Run `aurelia login`."),
        );
        return skip_network_login(section, "no stored login");
    };
    let storage = match encrypted {
        Some(true) => "keyring-encrypted",
        _ => "plain",
    };
    section.push(Check::new(
        CAT,
        "Session file",
        Outcome::Ok,
        format!("account {account}, {storage}"),
    ));

    let started = Instant::now();
    let client = match authed_client().await {
        Ok(client) => client,
        Err(e) => {
            section.push(Check::failed(CAT, "CM logon", &e).latency(started));
            section.push(Check::new(
                CAT,
                "Store call",
                Outcome::Skip,
                "not signed in".to_string(),
            ));
            return section;
        }
    };
    let how = if daemon::in_daemon() {
        "shared daemon session"
    } else {
        "fresh logon"
    };
    section.summary = Some(format!("signed in as {account}"));
    section.push(
        Check::new(
            CAT,
            "CM logon",
            Outcome::Ok,
            format!(
                "SteamID {} ({how})",
                client
                    .steam_id()
                    .map_or("?".to_string(), |id| id.to_string())
            ),
        )
        .latency(started),
    );

    let started = Instant::now();
    let country = resolve_steam_country(None)
        .await
        .unwrap_or_else(|_| "US".to_string());
    let check = match client.fetch_store_art(&[PROBE_APP], &country).await {
        Ok(art) if art.contains_key(&PROBE_APP) => Check::new(
            CAT,
            "Store call",
            Outcome::Ok,
            format!("StoreBrowse.GetItems answered for app {PROBE_APP}"),
        ),
        Ok(_) => Check::new(
            CAT,
            "Store call",
            Outcome::Fail,
            format!("StoreBrowse.GetItems returned nothing for app {PROBE_APP}"),
        ),
        Err(e) => Check::failed(CAT, "Store call", &e),
    };
    section.push(check.latency(started));
    section
}

/// Mark both network login checks skipped.
fn skip_network_login(mut section: Section, why: &str) -> Section {
    for name in ["CM logon", "Store call"] {
        section.push(Check::new(
            "steam_login",
            name,
            Outcome::Skip,
            why.to_string(),
        ));
    }
    section
}

/// HTTPS endpoints, through `send_with_retry`.
async fn web_endpoints() -> Section {
    let mut section = Section::new("Steam web endpoints");
    let client = match aurelia::core::net::http_client(PROBE_TIMEOUT) {
        Ok(client) => client,
        Err(e) => {
            section.push(Check::failed("steam_web", "HTTP client", &e));
            return section;
        }
    };
    let app = PROBE_APP;
    let details = format!("https://store.steampowered.com/api/appdetails?appids={app}");
    let reviews = format!("https://store.steampowered.com/appreviews/{app}?json=1");
    let news =
        format!("https://api.steampowered.com/ISteamNews/GetNewsForApp/v2/?appid={app}&count=1");
    let art = format!("https://cdn.akamai.steamstatic.com/steam/apps/{app}/header.jpg");
    let checks = tokio::join!(
        probe_url(&client, "Store app details", &details),
        probe_url(&client, "Store reviews", &reviews),
        probe_url(&client, "News", &news),
        probe_url(&client, "Artwork CDN", &art),
    );
    section.checks = vec![checks.0, checks.1, checks.2, checks.3];
    let ok = section
        .checks
        .iter()
        .filter(|c| c.result == Outcome::Ok)
        .count();
    section.summary = Some(format!("{ok} of {} reachable", section.checks.len()));
    section
}

/// GET `url` uncached; 2xx passes.
async fn probe_url(client: &reqwest::Client, name: &str, url: &str) -> Check {
    const CAT: &str = "steam_web";
    let host = reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    let request = client
        .get(url)
        .header(reqwest::header::CACHE_CONTROL, "no-cache");
    let started = Instant::now();
    match aurelia::core::net::send_with_retry(client, request).await {
        Ok(resp) => {
            let code = resp.status();
            let outcome = if code.is_success() {
                Outcome::Ok
            } else {
                Outcome::Fail
            };
            Check::new(CAT, name, outcome, host)
                .status(format!("HTTP {}", code.as_u16()))
                .latency(started)
        }
        Err(e) => Check::failed(CAT, name, &e).latency(started),
    }
}

/// Install libraries and free space.
async fn libraries() -> Section {
    const CAT: &str = "libraries";
    let mut section = Section::new("Steam libraries");
    let roots = aurelia::library::install_library_roots().await;
    if roots.is_empty() {
        section.push(
            Check::new(
                CAT,
                "Library folders",
                Outcome::Warn,
                "no Steam library folder found".to_string(),
            )
            .hint("Install Steam, or set `steam_library_path` in config.json."),
        );
        return section;
    }
    section.summary = Some(match roots.len() {
        1 => "1 folder".to_string(),
        n => format!("{n} folders"),
    });
    for root in roots {
        let path = root.display().to_string();
        let check = match aurelia::core::fsutil::available_space(&root) {
            Some(free) if free < LOW_SPACE => Check::new(
                CAT,
                &path,
                Outcome::Warn,
                format!("only {} free", human_bytes(free)),
            ),
            Some(free) => Check::new(
                CAT,
                &path,
                Outcome::Ok,
                format!("{} free", human_bytes(free)),
            ),
            None => Check::new(CAT, &path, Outcome::Ok, "free space unknown".to_string()),
        };
        section.push(check);
    }
    section
}

/// Proxy variables `reqwest` reads.
const PROXY_ENV: [&str; 4] = ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY", "NO_PROXY"];

/// `config proxy` and the effective environment.
async fn proxy() -> Section {
    const CAT: &str = "proxy";
    let mut section = Section::new("Network proxy");
    let config = load_launcher_config().await.ok();
    let configured = config
        .as_ref()
        .and_then(|c| c.proxy.url.clone())
        .filter(|u| !u.trim().is_empty());

    let config_check = match &configured {
        Some(url) => match aurelia::core::net::validate_proxy_url(url) {
            Ok(()) => Check::new(CAT, "config proxy", Outcome::Ok, mask_proxy_url(url)),
            Err(e) => Check::new(CAT, "config proxy", Outcome::Warn, format!("{e:#}"))
                .hint("Fix it with `aurelia config proxy <URL>` or `--clear`."),
        },
        None => Check::new(CAT, "config proxy", Outcome::Ok, "none".to_string()),
    };
    section.push(config_check);

    let env: Vec<(String, String)> = PROXY_ENV
        .iter()
        .flat_map(|name| [name.to_string(), name.to_ascii_lowercase()])
        .filter_map(|name| std::env::var(&name).ok().map(|v| (name, v)))
        .filter(|(_, v)| !v.trim().is_empty())
        .collect();
    let effective = env
        .iter()
        .find(|(name, _)| !name.eq_ignore_ascii_case("NO_PROXY"))
        .map(|(_, v)| v.clone());
    let listed = if env.is_empty() {
        "no proxy variables set".to_string()
    } else {
        env.iter()
            .map(|(name, v)| {
                let value = if name.eq_ignore_ascii_case("NO_PROXY") {
                    v.clone()
                } else {
                    mask_proxy_url(v)
                };
                format!("{name}={value}")
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let overridden =
        matches!((&configured, &effective), (Some(c), Some(e)) if c.trim() != e.trim());
    let env_check = if overridden {
        Check::new(CAT, "environment", Outcome::Warn, listed)
            .hint("The environment wins over `config proxy`.")
    } else {
        Check::new(CAT, "environment", Outcome::Ok, listed)
    };
    section.push(env_check);

    section.summary = Some(match &effective {
        Some(url) => {
            section.push(Check::new(
                CAT,
                "Steam CM",
                Outcome::Ok,
                "not proxied; only HTTP(S) uses the proxy".to_string(),
            ));
            mask_proxy_url(url)
        }
        None => "direct connection".to_string(),
    });
    section
}

/// Hide a proxy URL's password.
pub(crate) fn mask_proxy_url(raw: &str) -> String {
    let raw = raw.trim();
    match reqwest::Url::parse(raw) {
        Ok(mut url) if url.has_host() => {
            if url.password().is_some() {
                let _ = url.set_password(Some("***"));
            }
            url.to_string()
        }
        // No scheme: drop any userinfo.
        _ => match raw.rsplit_once('@') {
            Some((_, host)) => format!("***@{host}"),
            None => raw.to_string(),
        },
    }
}

/// Language and price country picks.
async fn region() -> Section {
    const CAT: &str = "region";
    let mut section = Section::new("Language and region");
    let config = load_launcher_config().await.ok();
    let locale = aurelia::core::locale::detect_env_locale();

    let language = resolve_steam_language(None).await;
    let source = if config.as_ref().and_then(|c| c.language.as_ref()).is_some() {
        "from `config language`"
    } else if locale.is_some() {
        "from the system locale"
    } else {
        "default"
    };
    section.push(Check::new(
        CAT,
        "Language",
        Outcome::Ok,
        format!("{language} ({source})"),
    ));

    let country = resolve_steam_country(None)
        .await
        .unwrap_or_else(|_| "US".to_string());
    let source = if config.as_ref().and_then(|c| c.country.as_ref()).is_some() {
        "from `config country`"
    } else if locale.is_some() {
        "from the system locale"
    } else {
        "default"
    };
    section.push(Check::new(
        CAT,
        "Country",
        Outcome::Ok,
        format!("{country} ({source})"),
    ));

    let locale_text = match &locale {
        Some(l) => match &l.region {
            Some(region) => format!("{}_{region}", l.language),
            None => l.language.clone(),
        },
        None => "not detected".to_string(),
    };
    section.push(Check::new(CAT, "System locale", Outcome::Ok, locale_text));
    section.summary = Some(format!("{language}, {country}"));
    section
}

/// Daemon reachability and version.
async fn daemon_state() -> Section {
    const CAT: &str = "daemon";
    let mut section = Section::new("Session daemon");
    let version = aurelia::core::version::NUMBER;
    if daemon::in_daemon() {
        section.summary = Some(format!("v{version}"));
        section.push(Check::new(
            CAT,
            "Daemon",
            Outcome::Ok,
            format!(
                "running v{version}, pid {}; this check ran in it",
                std::process::id()
            ),
        ));
        return section;
    }
    let disabled = ["AURELIA_NO_DAEMON", "AURELIA_NO_SPAWN"]
        .into_iter()
        .find(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()));
    let (summary, check) = match daemon::client::probe().await {
        daemon::client::DaemonProbe::Current { pid } => (
            format!("v{version}"),
            Check::new(
                CAT,
                "Daemon",
                Outcome::Ok,
                format!("running v{version}, pid {pid}"),
            ),
        ),
        daemon::client::DaemonProbe::Stale { pid, version: old } => (
            format!("v{old}"),
            Check::new(
                CAT,
                "Daemon",
                Outcome::Warn,
                format!(
                    "running v{old}{} but this binary is v{version}",
                    pid.map_or(String::new(), |p| format!(", pid {p},"))
                ),
            )
            .hint("The next forwarded command replaces it."),
        ),
        daemon::client::DaemonProbe::Unreachable => match disabled {
            Some(name) => (
                "standalone".to_string(),
                Check::new(
                    CAT,
                    "Daemon",
                    Outcome::Ok,
                    format!("not running; {name} is set, commands run standalone"),
                ),
            ),
            None => (
                "unavailable".to_string(),
                Check::new(
                    CAT,
                    "Daemon",
                    Outcome::Warn,
                    "could not be reached or started; commands run standalone".to_string(),
                )
                .hint("Start it with `aurelia daemon`, or see `aurelia daemon list`."),
            ),
        },
    };
    section.summary = Some(summary);
    section.push(check);
    section
}

/// Proton's container: on and installed.
async fn linux_runtime() -> Section {
    use aurelia::launch::linux_runtime::{Runtime, locate_all};
    const CAT: &str = "linux_runtime";
    let mut section = Section::new("Steam Linux Runtime");
    if !cfg!(target_os = "linux") {
        section.push(Check::new(
            CAT,
            "Container",
            Outcome::Skip,
            "Linux only".to_string(),
        ));
        return section;
    }
    let config = load_launcher_config().await.ok();
    let enabled = config.as_ref().is_none_or(|c| c.linux_runtime);
    let auto_install = config.as_ref().is_none_or(|c| c.linux_runtime_auto_install);
    if !enabled {
        section.summary = Some("off".to_string());
        section.push(
            Check::new(
                CAT,
                "Container",
                Outcome::Warn,
                "turned off; Proton runs on host libraries".to_string(),
            )
            .hint(HOST_LIBS_HINT),
        );
        return section;
    }
    let libraries = aurelia::library::all_library_roots().await;
    // Current Proton needs sniper.
    let check = match locate_all(Runtime::Sniper, &libraries) {
        Ok(located) => {
            section.summary = Some(Runtime::Sniper.name().to_string());
            Check::new(
                CAT,
                "Container",
                Outcome::Ok,
                format!(
                    "{} at {}",
                    Runtime::Sniper.display_name(),
                    located.entry_point.display()
                ),
            )
        }
        Err(_) if auto_install => Check::new(
            CAT,
            "Container",
            Outcome::Ok,
            format!(
                "{} not installed yet; the first Proton launch installs it",
                Runtime::Sniper.display_name()
            ),
        ),
        Err(_) => Check::new(
            CAT,
            "Container",
            Outcome::Warn,
            format!(
                "{} not installed and auto-install is off",
                Runtime::Sniper.display_name()
            ),
        )
        .hint(format!(
            "Install it with `aurelia install {}`. {HOST_LIBS_HINT}",
            Runtime::Sniper.app_id()
        )),
    };
    section.push(check);
    section
}

/// Host-library hint for uncontained Wine.
const HOST_LIBS_HINT: &str =
    "Without it, Wine needs host 32- and 64-bit FreeType, GnuTLS, Vulkan and OpenGL libraries.";

/// Steam-Wine runner resolves to Wine.
async fn steam_wine() -> Section {
    const CAT: &str = "steam_wine";
    let mut section = Section::new("Steam-Wine runner");
    if !aurelia::core::runner::STEAM_WINE_SUPPORTED {
        section.push(Check::new(
            CAT,
            "Runner",
            Outcome::Skip,
            "not used on this platform".to_string(),
        ));
        return section;
    }
    let Ok(config) = load_launcher_config().await else {
        section.push(Check::new(
            CAT,
            "Runner",
            Outcome::Warn,
            "could not read config.json".to_string(),
        ));
        return section;
    };
    let runner = config.steam_wine_runner.to_string_lossy().to_string();
    if runner.is_empty() {
        section.summary = Some("not set".to_string());
        section.push(
            Check::new(CAT, "Runner", Outcome::Ok, "not set".to_string())
                .hint("Only `play --steam` needs it: `aurelia config steam-wine-runner <NAME>`."),
        );
        return section;
    }
    let library = std::path::PathBuf::from(&config.steam_library_path);
    let check = match aurelia::core::runner::resolve_steam_wine_wine(&runner, &library) {
        Ok(wine) => {
            section.summary = Some(runner.clone());
            Check::new(
                CAT,
                "Runner",
                Outcome::Ok,
                format!("{runner} → {}", wine.display()),
            )
        }
        Err(_) => Check::new(
            CAT,
            "Runner",
            Outcome::Warn,
            format!("{runner} does not resolve to an installed Wine"),
        )
        .hint(format!(
            "Install it with `aurelia proton install {runner}`, or see `aurelia proton list`."
        )),
    };
    section.push(check);
    section
}

#[cfg(test)]
mod tests;
