//! Process entry, dispatch and daemon forwarding.

use crate::app::cli::*;
use crate::app::commands::*;
use crate::app::daemon;
use anyhow::{Result, bail};
use aurelia::steam_client::workshop_publish::ItemChanges;
use clap::Parser;

/// ASCII-art banner shown when `aurelia` is run with no subcommand.
const BANNER: &str = include_str!("../../assets/asciiart_banner.txt");

/// Print the banner followed by the top-level long help. Used for a bare
/// `aurelia` invocation so the user sees the logo and then every command.
fn print_banner_and_help() {
    use clap::CommandFactory;
    cli_println!("{BANNER}\n");
    cli_print!("{}", Cli::command().render_long_help());
}

pub(crate) fn main() {
    // Translate any configured network proxy into the standard proxy environment
    // variables *before* the async runtime or worker threads start, so every reqwest
    // client in the process (including those in vendored crates) routes through it.
    // Doing this while the process is still single-threaded keeps the env mutation
    // sound. A spawned `daemon` subprocess re-runs this through its own `main`.
    aurelia::core::net::install_proxy_env(&aurelia::core::config::load_proxy_config_blocking());

    // The CLI's top-level async future is large (every command arm) and the Steam
    // connect/auth path is deeply nested; in debug builds this can overflow the OS
    // main thread's default stack (~1 MB on Windows) before any command runs. Run
    // the Tokio runtime on a thread with a generous stack to avoid that.
    let worker = std::thread::Builder::new()
        .name("aurelia-main".to_string())
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let cli = parse_cli();
            if let Command::Daemon {
                socket,
                command: None,
                ..
            } = &cli.command
            {
                if let Some(path) = socket {
                    // SAFETY: main only waits in join; the runtime starts below.
                    unsafe { std::env::set_var("AURELIA_DAEMON_SOCKET", path) };
                }
                daemon::return_big_buffers();
            }
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_stack_size(16 * 1024 * 1024)
                .build()
                .expect("failed to build the Tokio runtime");
            runtime.block_on(async_main(cli));
        })
        .expect("failed to spawn the main worker thread");
    worker.join().expect("the main worker thread panicked");
}

/// Whether this invocation must run in **this** process rather than being forwarded
/// to the session daemon.
///
/// Old `config steamworks-client` spelling used.
pub(crate) fn deprecated_command_used(argv: &[String]) -> bool {
    argv.windows(2)
        .any(|w| w[0] == "config" && w[1] == "steamworks-client")
}

/// Interactive `login` (default credential prompts, `--qr`, or `--code`/`--pin`) needs
/// the real terminal: it reads the username and **masks the password**. Forwarding it
/// would run `rpassword` inside the daemon — a process with no access to the user's tty
/// — so the password could not be hidden and would be echoed in clear text. The daemon
/// reloads the shared session from `session.json` (by mtime) on the next forwarded
/// command, so logging in locally still updates it. `login --health`/`--reconnect`
/// (daemon-oriented) and `login --json` (non-tty, GUI-driven NDJSON) are not interactive
/// and keep forwarding.
///
/// `kill` and `daemon stop|list` manage local OS processes directly and must likewise
/// never forward to (or auto-spawn) the daemon they may be about to terminate.
fn must_run_locally(cli: &Cli) -> bool {
    let interactive_login = !cli.json
        && matches!(
            cli.command,
            Command::Login(LoginArgs {
                health: false,
                reconnect: false,
                ..
            })
        );

    // `login --web-token` only writes the session file — no CM connection — and
    // drivers may deliver the token via the AURELIA_WEB_TOKEN env var (dodging
    // argv-quoting pitfalls), which a pre-existing daemon process would not see.
    let web_token_login = matches!(
        cli.command,
        Command::Login(LoginArgs {
            web_token: Some(_),
            ..
        })
    );

    // The Steam-Wine install/repair/login flows spawn the Windows Steam installer
    // and the Steam **client GUI** under Wine. Those must inherit the user's *live*
    // session — DISPLAY/WAYLAND_DISPLAY/XAUTHORITY/XDG_RUNTIME_DIR and per-invocation
    // env like AURELIA_DIAGNOSE_INSTALL — so the window actually appears. A long-lived
    // daemon has a stale/absent display env, so a forwarded launch spawns Steam
    // headless (no window) or attached to the wrong session. Run them locally.
    // (`status` reads config only and may still forward.)
    let steam_wine_gui = matches!(
        cli.command,
        Command::SteamWine {
            command: SteamWineCommand::Install { .. }
                | SteamWineCommand::Repair
                | SteamWineCommand::Uninstall
                | SteamWineCommand::Login
                | SteamWineCommand::Stop,
        }
    );

    // `duplicates` only reads appmanifests off disk — no Steam session, nothing the
    // daemon holds. Forwarding it would gain nothing and cost accuracy: a long-lived
    // daemon answers from the code it was started with, so a freshly fixed scan would
    // still report the old result until the daemon happened to be restarted.
    let local_disk_scan = matches!(cli.command, Command::Duplicates);

    interactive_login
        || web_token_login
        || steam_wine_gui
        || local_disk_scan
        || matches!(
            cli.command,
            // `capabilities` describes this binary.
            Command::Kill
                | Command::Capabilities { .. }
                // `prefix open` needs this session's display.
                | Command::Prefix { .. }
                | Command::Daemon {
                    command: Some(DaemonCommand::Stop { .. } | DaemonCommand::List),
                    ..
                }
        )
}

fn parse_cli() -> Cli {
    match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            use clap::error::ErrorKind;
            // Bare `aurelia` (no subcommand): greet with the banner, then the full
            // help — instead of clap's terse "requires a subcommand" error.
            if matches!(
                e.kind(),
                ErrorKind::MissingSubcommand | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
            ) {
                print_banner_and_help();
                std::process::exit(0);
            }
            // Version line omits the program name.
            if e.kind() == ErrorKind::DisplayVersion {
                cli_println!("{}", aurelia::core::version::DISPLAY);
                std::process::exit(0);
            }
            // Everything else (genuine parse errors, --help, --version) keeps clap's
            // default rendering and exit codes.
            e.exit();
        }
    }
}

async fn async_main(cli: Cli) {
    // Send tracing/diagnostics to stderr so stdout stays clean for --json output.
    if matches!(cli.command, Command::Daemon { command: None, .. }) {
        aurelia::logging::init_daemon_logging(cli.verbose);
    } else {
        aurelia::logging::init_cli_logging(cli.verbose);
    }

    let argv: Vec<String> = std::env::args().collect();
    if deprecated_command_used(&argv) {
        tracing::warn!("`aurelia config steamworks-client` is now `aurelia config aureliaworks`");
    }

    // Bare `aurelia daemon`: become the shared-session server. Never forwards.
    if let Command::Daemon {
        owner_pid,
        command: None,
        ..
    } = &cli.command
    {
        if let Err(e) = daemon::run_server(*owner_pid).await {
            cli_eprintln!("daemon error: {e:#}");
            std::process::exit(1);
        }
        return;
    }

    // Local and daemon launches alike.
    aurelia::launch::stand_in_dll::set_token_issuer(aurelia::host::game_tcp::issue_game_token);
    let local_only = must_run_locally(&cli);

    // Thin client: forward this command to a running daemon (auto-spawning one if
    // needed) so it runs against the single shared Steam session. If no daemon is
    // available, fall through and run locally. `AURELIA_NO_DAEMON` opts out.
    if !local_only && std::env::var_os("AURELIA_NO_DAEMON").is_none() {
        use daemon::client::Forwarded;
        match daemon::client::try_forward().await {
            // Exit the process directly rather than returning: the stdin-forwarding
            // task reads `tokio::io::stdin()` on a blocking thread that never
            // finishes for an interactive (no-EOF) stdin, which would otherwise stall
            // the runtime's shutdown and hang exit.
            Ok(Forwarded::Done(code)) => std::process::exit(code),
            // Parent gone; nothing would read a re-run.
            Ok(Forwarded::OutputClosed) => std::process::exit(0),
            Ok(Forwarded::Unavailable) => {}
            Err(e) => tracing::warn!("daemon forwarding failed ({e:#}); running locally"),
        }
    }

    // Local runs point at the daemon too.
    daemon::publish_socket_path();
    let code = run_and_report(cli).await;
    // Spawned work dies with the process, before its lease can start Steam again.
    aurelia::steam_client::restart_stopped_steam();
    std::process::exit(code);
}

/// Parse `argv` and run the resulting command, reporting any error the same way the
/// CLI does. Returns the process exit code. This is the daemon's entry point for a
/// forwarded command (see [`daemon`]); `argv[0]` is the program name.
pub(crate) async fn run_argv(argv: Vec<String>) -> i32 {
    match Cli::try_parse_from(&argv) {
        Ok(cli) => run_and_report(cli).await,
        Err(e) => {
            use clap::error::ErrorKind;
            let rendered = e.render().to_string();
            match e.kind() {
                // Version line omits the program name.
                ErrorKind::DisplayVersion => {
                    cli_println!("{}", aurelia::core::version::DISPLAY);
                    0
                }
                // --help prints to stdout.
                ErrorKind::DisplayHelp | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
                    cli_print!("{rendered}");
                    0
                }
                _ => {
                    cli_eprint!("{rendered}");
                    2
                }
            }
        }
    }
}

/// Run a parsed command and print any error (JSON or plain), returning the exit code.
async fn run_and_report(cli: Cli) -> i32 {
    let json = cli.json;
    match run(cli).await {
        Ok(()) => 0,
        Err(err) => {
            let classified = aurelia::core::error::classify(&err);
            let reported = err
                .chain()
                .any(|c| c.is::<aurelia::core::error::Reported>());
            if reported {
                // Its own result line said it.
            } else if json {
                // Single line so it stays valid in the NDJSON streams (e.g. `install`).
                let mut value = serde_json::json!({
                    "error": format!("{err:#}"),
                    "type": classified.kind,
                });
                if let Some(hint) = classified.kind.hint() {
                    value["hint"] = hint.into();
                }
                if let Some(retry_after) = classified.retry_after {
                    value["retry_after_seconds"] = retry_after.as_secs().into();
                }
                print_json_line(&value);
            } else {
                cli_eprintln!("Error: {err:#}");
            }
            classified.kind.exit_code()
        }
    }
}

/// Absolutize path args; add new ones.
pub(crate) fn absolutize_path_args(command: &mut Command) {
    use crate::app::output::{user_path, user_path_str};
    let path = |p: &mut std::path::PathBuf| *p = user_path(p);
    let opt_path = |p: &mut Option<std::path::PathBuf>| {
        if let Some(p) = p {
            *p = user_path(p);
        }
    };
    let opt_str = |s: &mut Option<String>| {
        if let Some(v) = s.take() {
            *s = Some(user_path_str(v));
        }
    };
    // Runner names stay untouched.
    let proton = |s: &mut Option<String>| {
        if let Some(v) = s.take() {
            *s = Some(if v.contains(['/', '\\']) {
                user_path_str(v)
            } else {
                v
            });
        }
    };
    match command {
        Command::Play {
            proton: p,
            script,
            umu_run,
            ..
        } => {
            proton(p);
            opt_path(script);
            opt_path(umu_run);
        }
        Command::Image { output, .. }
        | Command::Depots(DepotsArgs {
            command: Some(DepotsCommand::Download { output, .. }),
            ..
        }) => opt_path(output),
        Command::Move { library, .. }
        | Command::Relink { library, .. }
        | Command::Import { library, .. } => path(library),
        Command::Cloud {
            command: CloudCommand::Sync { path: p, .. },
        } => opt_path(p),
        Command::Luxtorpeda {
            command: LuxtorpedaCommand::Path { path: p, .. },
        }
        | Command::Umu {
            command: UmuCommand::Path { path: p, .. },
        } => opt_str(p),
        Command::Install(args) => opt_str(&mut args.library),
        Command::Downgrade(args) => opt_str(&mut args.library),
        Command::Config {
            command: ConfigCommand::Game { args },
        } => {
            proton(&mut args.proton);
            opt_path(&mut args.launch_script);
            opt_path(&mut args.prefix);
        }
        Command::Config {
            command: ConfigCommand::SteamWineRunner { runner },
        } => proton(runner),
        // "" clears; `~` expands later.
        Command::Config {
            command: ConfigCommand::Aureliaworks { path: Some(p), .. },
        } if !p.trim().is_empty() && !p.trim_start().starts_with('~') => {
            *p = user_path_str(std::mem::take(p).trim().to_string());
        }
        _ => {}
    }
}

async fn run(mut cli: Cli) -> Result<()> {
    aurelia::core::config::ensure_config_dirs().await?;
    absolutize_path_args(&mut cli.command);

    let json = cli.json;
    let verbose = cli.verbose > 0;
    match cli.command {
        Command::Login(args) => cmd_login(args, json).await,
        Command::Logout => cmd_logout(json).await,
        Command::List {
            installed,
            search,
            collection,
            online,
            check_updates,
            license,
            filter,
        } => {
            cmd_list(
                aurelia::library::listing::ListRequest {
                    installed,
                    search,
                    collection,
                    online_required: online,
                    check_updates,
                    licensed: license,
                    filter,
                },
                json,
            )
            .await
        }
        Command::Account => cmd_account(json).await,
        Command::Collections { command } => match command {
            CollectionsCommand::List => cmd_collections_list(json).await,
            CollectionsCommand::Show { name } => cmd_collections_show(name, json).await,
            CollectionsCommand::Create { name } => cmd_collections_create(name, json).await,
            CollectionsCommand::Delete { name } => cmd_collections_delete(name, json).await,
            CollectionsCommand::Rename { name, new_name } => {
                cmd_collections_rename(name, new_name, json).await
            }
            CollectionsCommand::Add { name, app_ids } => {
                cmd_collections_add(name, app_ids, json).await
            }
            CollectionsCommand::Remove { name, app_ids } => {
                cmd_collections_remove(name, app_ids, json).await
            }
            CollectionsCommand::Pull => cmd_collections_pull(json).await,
            CollectionsCommand::Push { yes, force } => cmd_collections_push(yes, force, json).await,
            CollectionsCommand::Sync { yes } => cmd_collections_sync(yes, json).await,
        },
        Command::Friends { command } => match command {
            None | Some(FriendsCommand::List) => cmd_friends(json).await,
            Some(FriendsCommand::Search { query }) => cmd_friends_search(query, json).await,
            Some(FriendsCommand::Add { query }) => cmd_friends_add(query, json).await,
            Some(FriendsCommand::Remove { steamid }) => cmd_friends_remove(steamid, json).await,
        },
        Command::Chat { command } => match command {
            ChatCommand::Send { steamid, message } => {
                cmd_chat_send(steamid, message.join(" "), json).await
            }
            ChatCommand::History { steamid, count } => cmd_chat_history(steamid, count, json).await,
            ChatCommand::Invite {
                steamid,
                app_id,
                connect,
            } => cmd_chat_invite(steamid, app_id, connect, json).await,
            ChatCommand::Open { steamid } => cmd_chat_open(steamid, json).await,
        },
        Command::Inventory {
            app_id,
            user,
            context,
        } => cmd_inventory(app_id, user, context, json).await,
        Command::Wallet => cmd_wallet(json).await,
        Command::WebSession => cmd_web_session(json).await,
        Command::Join {
            friend,
            connect,
            lobby,
            app,
            no_launch,
        } => {
            let args = crate::app::commands::join::JoinArgs {
                friend,
                connect,
                lobby,
                app,
                no_launch,
            };
            crate::app::commands::join::cmd_join(args, json).await
        }
        Command::Microtxn { command } => match command {
            MicrotxnCommand::List => crate::app::commands::microtxn::cmd_list(json).await,
            MicrotxnCommand::Approve { order } => {
                crate::app::commands::microtxn::cmd_decide(order, true, json).await
            }
            MicrotxnCommand::Deny { order } => {
                crate::app::commands::microtxn::cmd_decide(order, false, json).await
            }
        },
        Command::Overlay { app_id } => crate::app::commands::overlay::cmd_overlay(app_id).await,
        Command::Market { command } => match command {
            MarketCommand::Price {
                app_id,
                name,
                currency,
            } => cmd_market_price(app_id, name, currency, json).await,
            MarketCommand::Search {
                query,
                app_id,
                count,
            } => cmd_market_search(query, app_id, count, json).await,
            MarketCommand::Listings => cmd_market_listings(json).await,
        },
        Command::Install(args) => match args.action {
            Some(InstallAction::List) => cmd_install_list(json).await,
            Some(InstallAction::Stop { app_id }) => cmd_install_stop(app_id, json).await,
            Some(InstallAction::Pause { app_id }) => cmd_install_pause(app_id, json).await,
            Some(InstallAction::Resume {
                app_id,
                all,
                restart_steam,
            }) => cmd_install_resume(app_id, all, restart_steam, json).await,
            Some(InstallAction::Forget {
                app_id,
                delete_files,
            }) => cmd_install_forget(app_id, delete_files, json).await,
            None => {
                let Some(app_id) = args.app_id else {
                    bail!("an app id is required, e.g. `aurelia install 945360`");
                };
                cmd_install(
                    InstallCommand {
                        app_id,
                        platform: args.platform,
                        restart_steam: args.restart_steam,
                        dry_run: args.dry_run,
                        library: args.library,
                        language: args.language,
                        steam_deck: args.steam_deck,
                        dlcs: match (args.dlcs, args.skip_dlcs) {
                            (_, true) => aurelia::steam_client::DlcSelection::None,
                            (Some(ids), false) => aurelia::steam_client::DlcSelection::Only(ids),
                            (None, false) => aurelia::steam_client::DlcSelection::All,
                        },
                    },
                    json,
                )
                .await
            }
        },
        Command::Libraries => cmd_libraries(json).await,
        Command::Doctor => cmd_doctor(json, verbose).await,
        Command::Uninstall {
            app_id,
            delete_prefix,
        } => cmd_uninstall(app_id, delete_prefix, json).await,
        Command::Move {
            app_id,
            library,
            restart_steam,
            unify,
        } => cmd_move(app_id, library, restart_steam, unify, json).await,
        Command::Relink {
            app_id,
            library,
            restart_steam,
        } => cmd_relink(app_id, library, restart_steam, json).await,
        Command::Import {
            app_id,
            library,
            platform,
            restart_steam,
        } => cmd_import(app_id, library, platform, restart_steam, json).await,
        Command::Available { app_id } => cmd_available(app_id, json).await,
        Command::Drm { app_id } => cmd_drm(app_id, json).await,
        Command::Verify { app_id } => cmd_verify(app_id, json).await,
        Command::Duplicates => cmd_duplicates(json).await,
        Command::Update {
            app_id,
            force,
            restart_steam,
        } => match app_id {
            Some(id) => cmd_update(id, force, restart_steam, json).await,
            None => cmd_check_updates(json).await,
        },
        Command::Manifests { app_id, depot } => cmd_manifests(app_id, depot, json).await,
        Command::Downgrade(args) => cmd_downgrade(args, json).await,
        Command::Pin { app_id } => cmd_pin(app_id, json).await,
        Command::Unpin { app_id } => cmd_unpin(app_id, json).await,
        Command::Play {
            app_id,
            proton,
            windows,
            native_engine,
            umu,
            umu_run,
            umu_env,
            script,
            no_script,
            steam,
            platform,
            steam_mode,
            steam_install,
            no_ticket_check,
            launch_option,
            no_update,
            skip_shaders,
            launch_timeout,
        } => {
            let request = aurelia::launch::play::PlayRequest {
                app_id,
                platform: platform.map(Into::into),
                proton,
                windows,
                native_engine,
                umu,
                umu_request: aurelia::compat::umu::UmuRequest {
                    run: umu_run,
                    env: umu_env,
                },
                script,
                no_script,
                steam,
                steam_mode: steam_mode.map(Into::into),
                steam_install: steam_install.map(Into::into),
                no_ticket_check,
                launch_option,
                extra_args: Vec::new(),
                launch_command_line: None,
                skip_shaders,
                launch_timeout: launch_timeout.map(std::time::Duration::from_secs),
                no_update,
            };
            cmd_play(request, json).await
        }
        Command::Shaders {
            app_id, skip: true, ..
        } => cmd_shaders_skip(app_id, json),
        Command::Shaders { app_id, force, .. } => cmd_shaders(app_id, force, json).await,
        Command::LaunchTargets { app_id, steam } => cmd_launch_targets(app_id, steam, json).await,
        Command::Running => cmd_running(json),
        Command::Stop { app_id, force } => cmd_stop(app_id, force, json).await,
        Command::Enable {
            app_ids,
            restart_steam,
        } => cmd_set_dlc(&app_ids, true, restart_steam, json).await,
        Command::Disable {
            app_ids,
            restart_steam,
        } => cmd_set_dlc(&app_ids, false, restart_steam, json).await,
        Command::Branches { app_id } => cmd_branches(app_id, json).await,
        Command::SetBranch {
            app_id,
            branch,
            restart_steam,
        } => cmd_set_branch(app_id, branch, restart_steam, json).await,
        Command::SetLanguage {
            app_id,
            language,
            restart_steam,
        } => cmd_set_language(app_id, language, restart_steam, json).await,
        Command::Info {
            app_ids,
            extended,
            no_cache,
            lang,
            country,
        } => {
            let request = aurelia::library::app_info::InfoRequest {
                app_ids,
                extended,
                no_cache,
                language: lang,
                country,
            };
            cmd_info(request, json).await
        }
        Command::Price {
            app_id,
            compare,
            country,
            lang,
        } => cmd_price(app_id, compare, country, lang, json).await,
        Command::Search {
            term,
            count,
            country,
            lang,
        } => cmd_search(term, count, country, lang, json).await,
        Command::Deals {
            scope,
            min_discount,
            count,
            start,
            country,
            lang,
        } => cmd_deals(scope, min_discount, count, start, country, lang, json).await,
        Command::Similar {
            app_id,
            count,
            country,
            lang,
        } => cmd_similar(app_id, count, country, lang, json).await,
        Command::Players { app_id } => cmd_players(app_id, json).await,
        Command::User { user } => cmd_user(user, json).await,
        Command::Wishlist {
            user,
            count,
            offset,
            country,
            lang,
            command,
        } => match command {
            Some(WishlistCommand::Add { app_id }) => cmd_wishlist_add(app_id, json).await,
            Some(WishlistCommand::Remove { app_id }) => cmd_wishlist_remove(app_id, json).await,
            None => cmd_wishlist(user, count, offset, country, lang, json).await,
        },
        Command::Events { country } => cmd_events(country, json).await,
        Command::News {
            app_id,
            count,
            max_length,
        } => cmd_news(app_id, count, max_length, json).await,
        Command::Reviews(args) => cmd_reviews(args, json).await,
        Command::Dlc {
            app_id,
            all,
            no_cache,
        } => cmd_dlc(app_id, all, no_cache, json).await,
        Command::Achievements { app_id, lang } => cmd_achievements(app_id, lang, json).await,
        Command::Depots(args) => match (args.command, args.app_id) {
            (Some(command), _) => cmd_depots_command(command, json).await,
            (None, Some(app_id)) => cmd_depots(app_id, json).await,
            (None, None) => bail!("an app id is required, e.g. `aurelia depots 1245620`"),
        },
        Command::LaunchOptions { app_id } => cmd_launch_options(app_id, json).await,
        Command::Image {
            app_id,
            output,
            force,
            list,
            probe,
        } => {
            if list {
                cmd_image_list(app_id, probe, json).await
            } else {
                cmd_image(app_id, output, force, json).await
            }
        }
        Command::Tags { dump } => cmd_tags(dump, json).await,
        Command::Appinfo { app_id } => cmd_appinfo(app_id).await,
        Command::Config { command } => match command {
            ConfigCommand::Show => cmd_config_show(json).await,
            ConfigCommand::Protons => cmd_config_protons(json).await,
            ConfigCommand::Presence { mode } => cmd_config_presence(mode, json).await,
            ConfigCommand::Language { lang } => cmd_config_language(lang, json).await,
            ConfigCommand::Country { country } => cmd_config_country(country, json).await,
            ConfigCommand::PersonaWait { seconds } => cmd_config_persona_wait(seconds, json).await,
            ConfigCommand::DlcCache { list, owned } => {
                cmd_config_dlc_cache(list, owned, json).await
            }
            ConfigCommand::Experimental { enabled } => cmd_config_experimental(enabled, json).await,
            ConfigCommand::SteamWinePolicy { policy } => {
                cmd_config_steam_wine_policy(policy, json).await
            }
            ConfigCommand::InstallResume { mode } => cmd_config_install_resume(mode, json).await,
            ConfigCommand::PlatformSwitchInstall { mode } => {
                cmd_config_platform_switch_install(mode, json).await
            }
            ConfigCommand::UpdateStaging { mode } => cmd_config_update_staging(mode, json).await,
            ConfigCommand::DownloadLimit { kbit } => cmd_config_download_limit(kbit, json).await,
            ConfigCommand::DownloadRegion { region, list } => {
                cmd_config_download_region(&region, list, json).await
            }
            ConfigCommand::DaemonIdleTimeout { minutes } => {
                cmd_config_daemon_idle_timeout(minutes, json).await
            }
            ConfigCommand::ShaderPrecache { mode } => cmd_config_shader_precache(mode, json).await,
            ConfigCommand::HideUninstalledLaunchOptions { mode } => {
                cmd_config_hide_uninstalled_launch_options(mode, json).await
            }
            ConfigCommand::CloudSync { mode } => cmd_config_cloud_sync(mode, json).await,
            ConfigCommand::Aureliaworks {
                mode,
                path,
                install,
                check_update,
                stats_writes,
                allow,
                disallow,
                cloud_write,
                workshop_publish,
                steam_install,
                ticket_check,
                yes,
            } => {
                cmd_config_aureliaworks(
                    AureliaworksArgs {
                        mode,
                        path,
                        install,
                        check_update,
                        steam_install,
                        ticket_check,
                        stats_writes,
                        allow,
                        disallow,
                        cloud_write,
                        workshop_publish,
                        yes,
                    },
                    json,
                )
                .await
            }
            ConfigCommand::AnticheatAutoInstall { mode } => {
                cmd_config_anticheat_auto_install(mode, json).await
            }
            ConfigCommand::LinuxRuntime { mode } => cmd_config_linux_runtime(mode, json).await,
            ConfigCommand::LinuxRuntimeAutoInstall { mode } => {
                cmd_config_linux_runtime_auto_install(mode, json).await
            }
            ConfigCommand::SteamWineRunner { runner } => {
                cmd_config_steam_wine_runner(runner, json).await
            }
            ConfigCommand::Proxy {
                url,
                no_proxy,
                clear,
            } => cmd_config_proxy(url, no_proxy, clear, json).await,
            ConfigCommand::Game { args } => cmd_config_game(args, json).await,
            ConfigCommand::ClearGames { yes } => cmd_config_clear_games(yes, json).await,
        },
        Command::Cloud { command } => match command {
            CloudCommand::Sync {
                app_id,
                up,
                down,
                path,
                resolve,
            } => cmd_cloud_sync(app_id, up, down, path, resolve, json).await,
            CloudCommand::List { app_id } => cmd_cloud_list(app_id, json).await,
        },
        Command::Workshop { command } => match command {
            WorkshopCommand::Browse {
                app_id,
                search,
                sort,
                count,
                cursor,
                tags,
            } => cmd_workshop_browse(app_id, search, sort, count, cursor, tags, json).await,
            WorkshopCommand::Info { ids } => cmd_workshop_info(ids, json).await,
            WorkshopCommand::Show { id } => cmd_workshop_show(id, json).await,
            WorkshopCommand::Changes { id, count, start } => {
                cmd_workshop_changes(id, start, count, json).await
            }
            WorkshopCommand::Favorites { app_id } => cmd_workshop_favorites(app_id, json).await,
            WorkshopCommand::UserFiles {
                steam_id,
                app_id,
                page,
                count,
            } => cmd_workshop_user_files(steam_id, app_id, page, count, json).await,
            WorkshopCommand::Favorite { id } => cmd_workshop_favorite(id, true, json).await,
            WorkshopCommand::Unfavorite { id } => cmd_workshop_favorite(id, false, json).await,
            WorkshopCommand::List { app_id } => cmd_workshop_list(app_id, json).await,
            WorkshopCommand::Install { ids, no_recurse } => {
                cmd_workshop_install(ids, no_recurse, json).await
            }
            WorkshopCommand::Uninstall { ids, no_recurse } => {
                cmd_workshop_uninstall(ids, no_recurse, json).await
            }
            WorkshopCommand::Publish {
                app_id,
                item,
                content,
                title,
                description,
                preview,
                tags,
                visibility,
                change_note,
                yes,
            } => {
                let changes = ItemChanges {
                    id: item.unwrap_or(0),
                    content,
                    title,
                    description,
                    preview,
                    tags: (!tags.is_empty()).then_some(tags),
                    visibility: visibility.map(VisibilityArg::number),
                    note: change_note,
                    ..ItemChanges::default()
                };
                cmd_workshop_publish(app_id, changes, yes, json).await
            }
            WorkshopCommand::Subscribe {
                ids,
                install,
                no_recurse,
            } => cmd_workshop_subscribe(ids, install, no_recurse, json).await,
            WorkshopCommand::Unsubscribe { ids, no_recurse } => {
                cmd_workshop_unsubscribe(ids, no_recurse, json).await
            }
            WorkshopCommand::Status { app_id } => cmd_workshop_status(app_id, json).await,
            WorkshopCommand::Rate { id, vote } => {
                cmd_workshop_rate(id, matches!(vote, VoteArg::Up), json).await
            }
            WorkshopCommand::Comments { id, count, start } => {
                cmd_workshop_comments_read(id, start, count, json).await
            }
            WorkshopCommand::Comment { id, text } => cmd_workshop_comment(id, text, json).await,
        },
        Command::Proton { command } => match command {
            ProtonCommand::List { installed } => cmd_proton_list(installed, json).await,
            ProtonCommand::Install {
                version,
                restart_steam,
            } => cmd_proton_install(version, restart_steam, json).await,
            ProtonCommand::Uninstall { version } => cmd_proton_uninstall(version, json).await,
            ProtonCommand::Default { version } => cmd_proton_default(version, json).await,
            ProtonCommand::Mappings => cmd_proton_mappings(json).await,
            ProtonCommand::Anticheat {
                runtime,
                restart_steam,
            } => {
                let kind = match runtime {
                    AntiCheatArg::Eac => aurelia::compat::anticheat::AntiCheat::EasyAntiCheat,
                    AntiCheatArg::Battleye => aurelia::compat::anticheat::AntiCheat::BattlEye,
                };
                cmd_proton_anticheat(kind, restart_steam, json).await
            }
        },
        Command::SteamWine { command } => match command {
            SteamWineCommand::Install { reinstall } => {
                cmd_steam_wine_install(reinstall, json).await
            }
            SteamWineCommand::Repair => cmd_steam_wine_repair(json).await,
            SteamWineCommand::Uninstall => cmd_steam_wine_uninstall(json).await,
            SteamWineCommand::Login => cmd_steam_wine_login(json).await,
            SteamWineCommand::Stop => cmd_steam_wine_stop(json).await,
            SteamWineCommand::Status => cmd_steam_wine_status(json).await,
        },
        Command::Luxtorpeda { command } => match command {
            LuxtorpedaCommand::Enable => cmd_luxtorpeda_toggle(true, json).await,
            LuxtorpedaCommand::Disable => cmd_luxtorpeda_toggle(false, json).await,
            LuxtorpedaCommand::Install | LuxtorpedaCommand::Update => {
                cmd_luxtorpeda_install(json).await
            }
            LuxtorpedaCommand::Status => cmd_luxtorpeda_status(json).await,
            LuxtorpedaCommand::Path { path, clear } => cmd_luxtorpeda_path(path, clear, json).await,
            LuxtorpedaCommand::Uninstall => cmd_luxtorpeda_uninstall(json).await,
        },
        Command::Umu { command } => match command {
            UmuCommand::Enable => cmd_umu_toggle(true, json).await,
            UmuCommand::Disable => cmd_umu_toggle(false, json).await,
            UmuCommand::Install | UmuCommand::Update => cmd_umu_install(json).await,
            UmuCommand::Status => cmd_umu_status(json).await,
            UmuCommand::Path { path, clear } => cmd_umu_path(path, clear, json).await,
            UmuCommand::Uninstall => cmd_umu_uninstall(json).await,
        },
        Command::Prefix { command } => match command {
            PrefixCommand::Path { app_id } => cmd_prefix_path(app_id, json).await,
            PrefixCommand::Open { app_id } => cmd_prefix_open(app_id, json).await,
            PrefixCommand::Reset {
                app_id,
                backup,
                yes,
            } => cmd_prefix_reset(app_id, backup, yes, json).await,
        },
        Command::Scripts { command } => match command {
            ScriptsCommand::Dir => cmd_scripts_dir(json).await,
            ScriptsCommand::List => cmd_scripts_list(json).await,
            ScriptsCommand::New { app_id, force } => cmd_scripts_new(app_id, force, json).await,
            ScriptsCommand::Show { app_id } => cmd_scripts_show(app_id, json).await,
            ScriptsCommand::Remove { app_id } => cmd_scripts_remove(app_id, json).await,
        },
        Command::Kill => cmd_kill(json),
        Command::Capabilities { path } => cmd_capabilities(&path, json),
        Command::Daemon {
            command: Some(sub), ..
        } => match sub {
            DaemonCommand::Stop { pid, force, wait } => {
                cmd_daemon_stop(pid, force, wait, json).await
            }
            DaemonCommand::List => cmd_daemon_list(json),
            DaemonCommand::Drain => cmd_daemon_drain(json),
        },
        // Bare `daemon` is intercepted in `async_main`; it never reaches here.
        Command::Daemon { command: None, .. } => {
            bail!("`aurelia daemon` cannot be run as a forwarded command")
        }
    }
}

#[cfg(test)]
mod tests;
