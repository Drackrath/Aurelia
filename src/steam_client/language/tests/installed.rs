use super::super::*;

const APP: u32 = 40;

/// Shared English content plus languages.
const GAME: &str = r#""depots" {
    "41" { "config" { "oslist" "windows" } }
    "42" { "config" { "oslist" "windows" "language" "Spanish" } }
    "43" { "config" { "oslist" "windows" "language" "german" } }
    "51" { "config" { "language" "polish" } "dlcappid" "50" }
}"#;

/// Tagged English, like BG3.
const TAGGED: &str = r#""depots" {
    "41" { "config" { "oslist" "linux" } }
    "42" { "config" { "oslist" "linux" "language" "english" } }
    "43" { "config" { "oslist" "linux" "language" "german" } }
}"#;

/// Only the DLC has languages.
const DLC_ONLY: &str = r#""depots" {
    "41" { "config" { "oslist" "windows" } }
    "51" { "config" { "language" "english" } "dlcappid" "50" }
    "52" { "config" { "language" "german" } "dlcappid" "50" }
}"#;

fn language(rows: &str, installed: &[u64], steam: &str) -> String {
    let vdf = steam_vdf_parser::parse_text(rows).unwrap();
    let installed = installed.iter().map(|&depot| (depot, 1)).collect();
    unrecorded_language(vdf.as_obj().unwrap(), APP, &installed, steam)
}

#[test]
fn english_install_ignores_the_steam_language() {
    assert_eq!(language(GAME, &[41], "spanish"), "english");
    assert_eq!(language(TAGGED, &[41, 42], "german"), "english");
}

#[test]
fn installed_language_depot_decides() {
    assert_eq!(language(GAME, &[41, 42], "english"), "spanish");
    assert_eq!(language(GAME, &[41, 42], "german"), "spanish");
}

#[test]
fn fresh_install_follows_steam() {
    assert_eq!(language(GAME, &[], "spanish"), "spanish");
}

#[test]
fn dlc_depots_do_not_set_the_game_language() {
    assert_eq!(language(GAME, &[41, 51], "polish"), "english");
    assert_eq!(language(GAME, &[41, 42, 51], "polish"), "spanish");
}

#[test]
fn several_languages_prefer_steam_then_english() {
    assert_eq!(language(GAME, &[41, 42, 43], "spanish"), "spanish");
    assert_eq!(language(GAME, &[41, 42, 43], "french"), "german");
    assert_eq!(language(TAGGED, &[41, 42, 43], "french"), "english");
}

#[test]
fn game_without_a_choice_leaves_the_dlc_to_steam() {
    assert_eq!(language(DLC_ONLY, &[41], "german"), "german");
    assert_eq!(language(DLC_ONLY, &[41, 52], "english"), "german");
}

#[test]
fn dlc_picks_its_base_games_language() {
    let vdf = steam_vdf_parser::parse_text(
        r#""depots" {
            "61" { "config" { "oslist" "windows" } }
            "62" { "config" { "oslist" "windows" "language" "spanish" } }
        }"#,
    )
    .unwrap();
    let dlc = vdf.as_obj().unwrap();
    let chosen = |installed: &[u64], steam| {
        let base = language(GAME, installed, steam);
        default_language(dlc, 60, DepotPlatform::Windows, &base)
    };
    assert_eq!(chosen(&[41], "spanish"), "english");
    assert_eq!(chosen(&[41, 42], "english"), "spanish");
}
