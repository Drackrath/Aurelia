use super::super::*;
use crate::core::error::{ErrorKind, classify};

fn parse(text: &str) -> steam_vdf_parser::Vdf<'static> {
    steam_vdf_parser::parse_text(text).unwrap().into_owned()
}

/// Untagged base depots only.
const NO_LANGUAGE: &str = r#""depots" {
    "11" { "config" { "oslist" "windows" } }
    "12" { "config" { "oslist" "linux" } }
    "branches" { "public" { "buildid" "1" } }
}"#;

/// Base plus DLC language depots.
const WITH_DLC: &str = r#""depots" {
    "21" { "config" { "oslist" "windows" } }
    "22" { "config" { "oslist" "windows" "language" "German" } }
    "23" { "config" { "oslist" "windows" "language" "french" } }
    "24" { "config" { "oslist" "linux" "language" "schinese" } }
    "25" { "config" { "language" "german" } "dlcappid" "20" }
    "31" { "config" { "oslist" "windows" "language" "polish" } "dlcappid" "30" }
    "32" { "config" { "oslist" "windows" "language" "german" } "dlcappid" "30" }
}"#;

#[test]
fn no_language_depots_list_base_language() {
    let vdf = parse(NO_LANGUAGE);
    let rows = vdf.as_obj().unwrap();
    for platform in [DepotPlatform::Windows, DepotPlatform::Linux] {
        assert_eq!(language_choices(rows, 10, platform), ["english"]);
        assert_eq!(default_language(rows, 10, platform, "german"), "english");
    }
}

#[test]
fn base_and_dlc_language_depots() {
    let vdf = parse(WITH_DLC);
    let rows = vdf.as_obj().unwrap();
    // DLC-only polish is not offered.
    assert_eq!(
        language_choices(rows, 20, DepotPlatform::Windows),
        ["english", "french", "german"]
    );
    assert_eq!(
        default_language(rows, 20, DepotPlatform::Windows, "German"),
        "german"
    );
    assert_eq!(
        default_language(rows, 20, DepotPlatform::Windows, "polish"),
        "english"
    );
}

#[test]
fn platform_filters_language_choices() {
    let vdf = parse(WITH_DLC);
    let rows = vdf.as_obj().unwrap();
    assert_eq!(
        language_choices(rows, 20, DepotPlatform::Linux),
        ["english", "german", "schinese"]
    );
    assert!(validate_language(rows, 20, DepotPlatform::Linux, "french").is_err());
    assert!(validate_language(rows, 20, DepotPlatform::Windows, "schinese").is_err());
}

#[test]
fn language_flag_is_normalised() {
    let vdf = parse(WITH_DLC);
    let rows = vdf.as_obj().unwrap();
    let lang = validate_language(rows, 20, DepotPlatform::Windows, " FRENCH ").unwrap();
    assert_eq!(lang, "french");
    let lang = validate_language(rows, 20, DepotPlatform::Windows, "English").unwrap();
    assert_eq!(lang, "english");
}

#[test]
fn unknown_language_is_typed_and_lists_choices() {
    let vdf = parse(WITH_DLC);
    let rows = vdf.as_obj().unwrap();
    let err = validate_language(rows, 20, DepotPlatform::Windows, "Polish").unwrap_err();
    assert_eq!(classify(&err).kind, ErrorKind::InvalidInput);
    let msg = err.to_string();
    assert!(msg.contains("no polish depots"), "{msg}");
    assert!(msg.contains("english, french, german"), "{msg}");

    let err = validate_language(rows, 20, DepotPlatform::Windows, "  ").unwrap_err();
    assert_eq!(classify(&err).kind, ErrorKind::InvalidInput);
}

#[test]
fn no_language_game_rejects_other_languages() {
    let vdf = parse(NO_LANGUAGE);
    let rows = vdf.as_obj().unwrap();
    let err = validate_language(rows, 10, DepotPlatform::Windows, "german").unwrap_err();
    assert!(err.to_string().contains("available: english"), "{err}");
}

#[test]
fn explicit_choice_is_recorded() {
    let vdf = parse(WITH_DLC);
    let rows = vdf.as_obj().unwrap();
    let win = DepotPlatform::Windows;
    // Untagged English counts when chosen.
    assert_eq!(
        recorded_language(rows, 20, win, "english", true).as_deref(),
        Some("english")
    );
    assert_eq!(recorded_language(rows, 20, win, "english", false), None);
    assert_eq!(
        recorded_language(rows, 20, win, "german", true).as_deref(),
        Some("german")
    );
}

#[test]
fn explicit_english_without_language_depots_is_not_recorded() {
    let vdf = parse(NO_LANGUAGE);
    let rows = vdf.as_obj().unwrap();
    assert_eq!(
        recorded_language(rows, 10, DepotPlatform::Windows, "english", true),
        None
    );
}

#[test]
fn installed_depots_keep_their_language() {
    let vdf = parse(WITH_DLC);
    let rows = vdf.as_obj().unwrap();
    // Base game English (depot 21, no language tag), German depot not installed.
    let english: std::collections::HashMap<u64, u64> = std::collections::HashMap::from([(21, 1)]);
    assert_eq!(inherited_language(rows, &english), "english");
    // The German base depot is installed, so the install stays German.
    let german: std::collections::HashMap<u64, u64> =
        std::collections::HashMap::from([(21, 1), (22, 1)]);
    assert_eq!(inherited_language(rows, &german), "german");
}

/// Base game with an English depot and a Spanish depot.
const SPANISH_BASE: &str = r#""depots" {
    "41" { "config" { "oslist" "windows" } }
    "42" { "config" { "oslist" "windows" "language" "spanish" } }
}"#;

#[test]
fn english_install_stays_english_under_spanish_steam() {
    let vdf = parse(SPANISH_BASE);
    let rows = vdf.as_obj().unwrap();
    let installed: std::collections::HashMap<u64, u64> = std::collections::HashMap::from([(41, 1)]);
    assert_eq!(
        effective_language(rows, &installed, false, "spanish".to_string()),
        "english"
    );
}

#[test]
fn spanish_depot_install_stays_spanish() {
    let vdf = parse(SPANISH_BASE);
    let rows = vdf.as_obj().unwrap();
    let installed: std::collections::HashMap<u64, u64> =
        std::collections::HashMap::from([(41, 1), (42, 1)]);
    assert_eq!(
        effective_language(rows, &installed, false, "english".to_string()),
        "spanish"
    );
}

#[test]
fn fresh_install_follows_steam() {
    let vdf = parse(SPANISH_BASE);
    let rows = vdf.as_obj().unwrap();
    let installed = std::collections::HashMap::new();
    assert_eq!(
        effective_language(rows, &installed, false, "spanish".to_string()),
        "spanish"
    );
}

#[test]
fn recorded_language_overrides_installed_depots() {
    let vdf = parse(SPANISH_BASE);
    let rows = vdf.as_obj().unwrap();
    let installed: std::collections::HashMap<u64, u64> = std::collections::HashMap::from([(41, 1)]);
    assert_eq!(
        effective_language(rows, &installed, true, "spanish".to_string()),
        "spanish"
    );
}

#[test]
fn dlc_follows_base_game_language() {
    // Callers pass the base game's rows for a DLC; its installed German base depot
    // then keeps German for the DLC.
    let vdf = parse(WITH_DLC);
    let base_rows = vdf.as_obj().unwrap();
    let installed: std::collections::HashMap<u64, u64> =
        std::collections::HashMap::from([(21, 1), (22, 1)]);
    assert_eq!(
        effective_language(base_rows, &installed, false, "english".to_string()),
        "german"
    );
}

#[test]
fn inherited_language_is_deterministic_with_several_languages() {
    let vdf = parse(WITH_DLC);
    let rows = vdf.as_obj().unwrap();
    // Depot 22 (German) comes before depot 23 (French), whatever the map order.
    let installed: std::collections::HashMap<u64, u64> =
        std::collections::HashMap::from([(23, 1), (22, 1)]);
    for _ in 0..16 {
        assert_eq!(inherited_language(rows, &installed), "german");
    }
}
