use super::*;

/// Daemon gets the client cwd.
#[test]
fn steamworks_path_resolves_against_the_client_cwd() {
    with_big_stack(|| {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(client_cwd_paths());
    });
}

async fn client_cwd_paths() {
    use crate::app::output::{OutputCtx, scoped};
    let path_of = |args: &[&str]| {
        let mut argv = vec!["aurelia", "config", "aureliaworks"];
        argv.extend_from_slice(args);
        let mut cli = Cli::try_parse_from(argv).unwrap();
        absolutize_path_args(&mut cli.command);
        let Command::Config {
            command: ConfigCommand::Aureliaworks { path, .. },
        } = cli.command
        else {
            panic!("expected aureliaworks");
        };
        path
    };
    let (out_tx, _out_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_in_tx, in_rx) = tokio::sync::mpsc::unbounded_channel();
    let client = std::path::PathBuf::from("/home/u/src/aureliaworks");
    let ctx = OutputCtx::new(out_tx, in_rx, Some(client.clone()));
    let (rel, abs, clear, home) = scoped(ctx, async {
        (
            path_of(&["--path", "target/release/libsteamclient.so"]),
            path_of(&["--path", "/opt/lib.so"]),
            path_of(&["--path", ""]),
            path_of(&["--path", "~/lib.so"]),
        )
    })
    .await;
    let expected = client.join("target/release/libsteamclient.so");
    assert_eq!(rel, Some(expected.to_string_lossy().into_owned()));
    assert_eq!(abs.as_deref(), Some("/opt/lib.so"));
    assert_eq!(clear.as_deref(), Some(""));
    assert_eq!(home.as_deref(), Some("~/lib.so"));
}

#[test]
fn old_stand_in_command_still_parses_and_warns() {
    let cli = Cli::try_parse_from(["aurelia", "config", "steamworks-client", "on"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Config {
            command: ConfigCommand::Aureliaworks { .. }
        }
    ));
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(deprecated_command_used(&args(&[
        "aurelia",
        "config",
        "steamworks-client"
    ])));
    assert!(!deprecated_command_used(&args(&[
        "aurelia",
        "config",
        "aureliaworks"
    ])));
    assert!(!deprecated_command_used(&args(&[
        "aurelia",
        "play",
        "steamworks-client"
    ])));
}

#[test]
fn install_excludes_path() {
    let parse = |extra: &[&str]| {
        let mut argv = vec!["aurelia", "config", "aureliaworks"];
        argv.extend_from_slice(extra);
        Cli::try_parse_from(argv).map(|cli| cli.command)
    };
    assert!(matches!(
        parse(&["on", "--install"]).unwrap(),
        Command::Config {
            command: ConfigCommand::Aureliaworks {
                install: true,
                mode: Some(_),
                ..
            }
        }
    ));
    assert!(parse(&["--install", "--path", "x"]).is_err());
}

#[test]
fn update_check_is_opt_in() {
    let checks = |extra: &[&str]| {
        let mut argv = vec!["aurelia", "config", "aureliaworks", "--json"];
        argv.extend_from_slice(extra);
        match Cli::try_parse_from(argv).unwrap().command {
            Command::Config {
                command: ConfigCommand::Aureliaworks { check_update, .. },
            } => check_update,
            _ => panic!("expected aureliaworks"),
        }
    };
    assert!(!checks(&[]));
    assert!(checks(&["--check-update"]));
}
