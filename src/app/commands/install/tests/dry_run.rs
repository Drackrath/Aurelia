use super::super::dry_run_json;
use aurelia::steam_client::{InstallPreview, InstallSizeEstimate};

#[test]
fn dry_run_json_adds_language_fields() {
    let preview = InstallPreview {
        estimate: InstallSizeEstimate {
            download_size: 5,
            disk_size: 9,
            depot_count: 2,
        },
        languages: vec!["english".into(), "german".into()],
        default_language: Some("german".into()),
        installed_language: None,
        ..Default::default()
    };
    let value = dry_run_json(70, "windows", &preview, &Default::default());
    assert_eq!(
        value,
        serde_json::json!({
            "app_id": 70,
            "platform": "windows",
            "download_size": 5,
            "disk_size": 9,
            "depot_count": 2,
            "base": { "download_size": 0, "disk_size": 0 },
            "dlcs": [],
            "languages": ["english", "german"],
            "default_language": "german",
            "installed_language": null,
        })
    );
}

#[test]
fn language_flag_parses() {
    use clap::Parser;
    let cli =
        crate::app::cli::Cli::try_parse_from(["aurelia", "install", "70", "--language", "German"])
            .unwrap();
    let crate::app::cli::Command::Install(args) = cli.command else {
        panic!("not install");
    };
    assert_eq!(args.language.as_deref(), Some("German"));
}

#[test]
fn dry_run_json_lists_dlcs() {
    use aurelia::steam_client::DlcPreview;
    let preview = InstallPreview {
        dlcs: vec![DlcPreview {
            app_id: 71,
            download_size: 3,
            disk_size: 4,
            owned: Some(true),
            selected: false,
        }],
        ..Default::default()
    };
    let names = std::collections::HashMap::from([(71, "Soundtrack".to_string())]);
    let value = dry_run_json(70, "windows", &preview, &names);
    assert_eq!(
        value["dlcs"],
        serde_json::json!([{
            "app_id": 71,
            "name": "Soundtrack",
            "download_size": 3,
            "disk_size": 4,
            "owned": true,
            "selected": false,
        }])
    );
}

#[test]
fn dlc_flags_parse() {
    use clap::Parser;
    let parse = |args: &[&str]| {
        let cli = crate::app::cli::Cli::try_parse_from(args).unwrap();
        let crate::app::cli::Command::Install(args) = cli.command else {
            panic!("not install");
        };
        (args.dlcs, args.skip_dlcs)
    };
    assert_eq!(
        parse(&["aurelia", "install", "70", "--dlcs", "71,72"]),
        (Some(vec![71, 72]), false)
    );
    assert_eq!(
        parse(&["aurelia", "install", "70", "--skip-dlcs"]),
        (None, true)
    );
    assert_eq!(parse(&["aurelia", "install", "70"]), (None, false));
    // Both flags conflict.
    assert!(
        crate::app::cli::Cli::try_parse_from([
            "aurelia",
            "install",
            "70",
            "--dlcs",
            "71",
            "--skip-dlcs"
        ])
        .is_err()
    );
}
