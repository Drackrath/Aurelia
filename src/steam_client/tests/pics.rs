use super::super::*;

#[test]
fn parses_linux_launch_section_from_vdf() {
    let raw = r#""appinfo"
{
  "appid" "10"
  "config"
  {
"launch"
{
  "0"
  {
    "executable" "linux/game.sh"
    "arguments" "-foo -bar"
    "oslist" "linux"
  }
}
  }
}"#;

    let launch_options =
        parse_launch_info_from_vdf(10, raw, DepotPlatform::Linux).expect("parse launch info");
    let launch = &launch_options[0];
    assert_eq!(launch.target, LaunchTarget::NativeLinux);
    assert_eq!(launch.executable, "linux/game.sh");
    assert_eq!(launch.arguments, "-foo -bar");
}

fn launch_vdf(entries: &str) -> String {
    format!(r#""appinfo" {{ "config" {{ "launch" {{ {entries} }} }} }}"#)
}

fn parsed_targets(vdf: &str, host: DepotPlatform) -> Vec<LaunchTarget> {
    parse_launch_info_from_vdf(10, vdf, host)
        .expect("parse launch info")
        .into_iter()
        .map(|o| o.target)
        .collect()
}

#[test]
fn untagged_entry_target_follows_the_host() {
    use LaunchTarget::{NativeLinux, NativeMacos, WindowsProton};
    let vdf = launch_vdf(r#""0" { "executable" "game" } "1" { "executable" "game.exe" }"#);
    assert_eq!(
        parsed_targets(&vdf, DepotPlatform::Linux),
        [NativeLinux, WindowsProton]
    );
    assert_eq!(
        parsed_targets(&vdf, DepotPlatform::Windows),
        [WindowsProton, WindowsProton]
    );
    assert_eq!(
        parsed_targets(&vdf, DepotPlatform::Macos),
        [NativeMacos, WindowsProton]
    );
}

#[test]
fn mac_builds_run_only_on_a_mac() {
    use LaunchTarget::{NativeLinux, NativeMacos, WindowsProton};
    let vdf = launch_vdf(
        r#""0" { "executable" "Balatro.exe" "config" { "oslist" "windows" } }
           "1" { "executable" "Balatro.app" "config" { "oslist" "macos" } }
           "2" { "executable" "balatro.sh" "config" { "oslist" "linux" } }"#,
    );
    assert_eq!(
        parsed_targets(&vdf, DepotPlatform::Macos),
        [WindowsProton, NativeMacos]
    );
    assert_eq!(
        parsed_targets(&vdf, DepotPlatform::Linux),
        [WindowsProton, NativeLinux]
    );
    assert_eq!(
        parsed_targets(&vdf, DepotPlatform::Windows),
        [WindowsProton]
    );

    let mac_only =
        launch_vdf(r#""0" { "executable" "Balatro.app" "config" { "oslist" "macos" } }"#);
    assert!(parse_launch_info_from_vdf(10, &mac_only, DepotPlatform::Linux).is_err());
}

#[test]
fn mixed_oslist_is_the_mac_build_on_a_mac() {
    use LaunchTarget::{NativeLinux, NativeMacos, WindowsProton};
    let vdf = launch_vdf(
        r#""0" { "executable" "game" "config" { "oslist" "macos,linux" } }
           "1" { "executable" "game" "config" { "oslist" "windows,macos" } }"#,
    );
    assert_eq!(
        parsed_targets(&vdf, DepotPlatform::Macos),
        [NativeMacos, NativeMacos]
    );
    assert_eq!(
        parsed_targets(&vdf, DepotPlatform::Linux),
        [NativeLinux, WindowsProton]
    );
}

#[test]
fn installdir_read_from_config_section() {
    let raw = r#""105600"
{
  "common" { "name" "Terraria" }
  "config" { "installdir" "Terraria" }
}"#;
    let vdf = find_vdf_in_pics(raw.as_bytes()).expect("parse pics vdf");
    let section = pics_app_section(vdf.value());
    assert_eq!(pics_installdir(section).as_deref(), Some("Terraria"));
}

#[test]
fn installdir_missing_is_none() {
    let raw = r#""appinfo" { "common" { "name" "No Dir" } }"#;
    let vdf = find_vdf_in_pics(raw.as_bytes()).expect("parse pics vdf");
    assert_eq!(pics_installdir(pics_app_section(vdf.value())), None);
}

#[test]
fn windows_and_linux_selection_unchanged() {
    let cases = [
        (None, true, true),
        (Some("windows"), true, false),
        (Some("linux"), false, true),
        (Some("macos"), false, false),
        (Some("windows,linux"), true, true),
        (Some("Windows"), true, false),
        (Some("solaris"), true, true),
    ];
    for (oslist, windows, linux) in cases {
        assert_eq!(
            should_keep_depot(oslist, DepotPlatform::Windows),
            windows,
            "{oslist:?}"
        );
        assert_eq!(
            should_keep_depot(oslist, DepotPlatform::Linux),
            linux,
            "{oslist:?}"
        );
    }
}

#[test]
fn macos_target_keeps_mac_and_shared_depots() {
    let mac = DepotPlatform::Macos;
    assert!(should_keep_depot(Some("macos"), mac));
    assert!(should_keep_depot(Some("MacOS"), mac));
    assert!(should_keep_depot(Some("windows,macos"), mac));
    assert!(should_keep_depot(None, mac));
    assert!(should_keep_depot(Some("solaris"), mac));
    assert!(!should_keep_depot(Some("windows"), mac));
    assert!(!should_keep_depot(Some("linux"), mac));
}

fn platforms_of(depots: &str) -> Vec<DepotPlatform> {
    let vdf = steam_vdf_parser::parse_text(depots).unwrap();
    available_platforms(vdf.as_obj())
}

#[test]
fn available_platforms_lists_mac_depots() {
    assert_eq!(
        platforms_of(
            r#""depots" {
                "1" { "config" { "oslist" "macos" } }
                "2" { "config" { "oslist" "windows" } }
            }"#
        ),
        vec![DepotPlatform::Windows, DepotPlatform::Macos]
    );
    assert_eq!(
        platforms_of(r#""depots" { "1" { "config" { "oslist" "macos" } } }"#),
        vec![DepotPlatform::Macos]
    );
    assert_eq!(
        platforms_of(r#""depots" { "1" { "config" { "language" "" } } }"#),
        vec![DepotPlatform::Windows]
    );
    assert_eq!(available_platforms(None), vec![DepotPlatform::Windows]);
}

#[test]
fn ea_url_entry_is_a_windows_build() {
    // Mass Effect Legendary Edition, 1328670.
    let vdf = launch_vdf(
        r#""0" { "executable" "steam2ea://launchgame/1328670?platform=steam&theme=met" }"#,
    );
    assert_eq!(
        parsed_targets(&vdf, DepotPlatform::Linux),
        [LaunchTarget::WindowsProton]
    );
}

#[test]
fn depot_platforms_are_those_all_depots_fit() {
    use DepotPlatform::{Linux, Macos, Windows};
    let appinfo = br#""appinfo" { "depots" {
        "11" { "config" { "oslist" "windows" } }
        "12" { "config" { "oslist" "windows,linux" } }
        "13" { "config" { "oslist" "linux" } }
        "14" { "manifests" { } }
    } }"#;
    let of = |depots: &[u32]| SteamClient::depot_platforms(appinfo, depots);
    assert_eq!(of(&[11]), [Windows]);
    assert_eq!(of(&[12, 13, 14]), [Linux]);
    assert!(of(&[11, 13]).is_empty());
    // Shared and unlisted depots fit any.
    assert_eq!(of(&[14, 99]), [Windows, Linux, Macos]);
}

/// One app of a PICS reply: 752590 with `size` announced bytes.
fn app_reply(size: u32, buffer: &[u8]) -> cmsg_client_picsproduct_info_response::AppInfo {
    let mut app = cmsg_client_picsproduct_info_response::AppInfo::new();
    app.set_appid(752590);
    app.set_size(size);
    app.set_buffer(buffer.to_vec());
    app
}

#[test]
fn empty_reply_with_a_size_is_retryable() {
    let err = pics::app_info_buffer(&app_reply(9017, b"")).unwrap_err();
    let kind = crate::core::error::classify(&err).kind;
    assert_eq!(kind, crate::core::error::ErrorKind::RateLimited);
    let text = err.to_string();
    assert!(text.contains("752590") && text.contains("9017"), "{text}");
}

#[test]
fn complete_and_sizeless_replies_pass() {
    let full = pics::app_info_buffer(&app_reply(4, b"data")).unwrap();
    assert_eq!(full, b"data");
    assert!(
        pics::app_info_buffer(&app_reply(0, b""))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn token_gated_reply_is_not_an_empty_one() {
    let mut app = app_reply(9017, b"");
    app.set_missing_token(true);
    assert!(pics::app_info_buffer(&app).unwrap().is_empty());
}
