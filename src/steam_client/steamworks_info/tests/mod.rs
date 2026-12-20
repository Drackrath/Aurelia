use super::*;

const PICS: &str = r#""appinfo"
{
    "depots"
    {
        "481" { "name" "base" }
        "482" { "dlcappid" "1001" }
        "483" { "dlcappid" " 1002 " }
        "branches" { "public" { "buildid" "9" } }
    }
}"#;

fn set(ids: &[u32]) -> HashSet<u32> {
    ids.iter().copied().collect()
}

#[test]
fn depot_backed_dlcs_are_found() {
    let vdf = steam_vdf_parser::parse_text(PICS).unwrap();
    let section = pics_app_section(vdf.value());
    assert_eq!(dlcs_with_depots(section), set(&[1001, 1002]));
}

#[test]
fn dlc_list_joins_sources() {
    let names: HashMap<u32, String> = [(1001, "Soundtrack".to_string()), (1003, String::new())]
        .into_iter()
        .collect();
    let list = build_dlc_list(
        &[1001, 1002, 1003],
        &set(&[1001, 1002]),
        &set(&[1001]),
        &set(&[1003]),
        &names,
    );
    assert_eq!(
        list,
        vec![
            DlcInfo {
                app_id: 1001,
                name: Some("Soundtrack".into()),
                content_ready: true,
                disabled: false,
            },
            DlcInfo {
                app_id: 1002,
                name: None,
                content_ready: false,
                disabled: false,
            },
            DlcInfo {
                app_id: 1003,
                name: None,
                content_ready: true,
                disabled: true,
            },
        ]
    );
}

#[test]
fn manifest_language_is_read() {
    let raw = "\"AppState\"\n{\n\t\"appid\"\t\t\"480\"\n\t\"buildid\"\t\t\"77\"\n\t\"UserConfig\"\n\t{\n\t\t\"language\"\t\t\"german\"\n\t}\n}\n";
    let m = crate::core::acf::parse_app_manifest(raw);
    assert_eq!(m.language.as_deref(), Some("german"));
    assert_eq!(m.build_id, 77);
    let none = crate::core::acf::parse_app_manifest("\"AppState\"\n{\n}\n");
    assert_eq!(none.language, None);
}

#[test]
fn dlc_catalog_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(load_dlc_catalog(dir.path(), 480), None);
    let catalog = DlcCatalog {
        ids: vec![1001, 1002],
        with_depots: vec![1002],
        names: HashMap::from([(1001, "OST".to_string())]),
    };
    store_dlc_catalog(dir.path(), 480, &catalog).unwrap();
    assert_eq!(load_dlc_catalog(dir.path(), 480), Some(catalog));
    assert_eq!(load_dlc_catalog(dir.path(), 70), None);
    std::fs::write(dlc_catalog_path(dir.path(), 70), b"not json").unwrap();
    assert_eq!(load_dlc_catalog(dir.path(), 70), None);
}

#[test]
fn owner_is_lender_or_self() {
    let shared = |owner| SharedApp {
        app_id: 480,
        name: "Spacewar".into(),
        owner_steamid: owner,
        last_played: None,
    };
    let me = 76_561_198_000_000_001;
    let lender = 76_561_198_000_000_002;
    assert_eq!(
        owner_from_shared(480, me, &[shared(Some(lender))]),
        Some(lender)
    );
    assert_eq!(owner_from_shared(70, me, &[shared(Some(lender))]), Some(me));
    assert_eq!(owner_from_shared(480, me, &[]), Some(me));
    assert_eq!(
        owner_from_shared(480, me, &[shared(None)]),
        None,
        "lender unknown"
    );
    assert_eq!(owner_from_shared(480, me, &[shared(Some(0))]), None);
}

#[test]
fn supported_languages_come_from_appinfo() {
    let modern = r#""appinfo"
{
    "common"
    {
        "supported_languages"
        {
            "english" { "supported" "true" "full_audio" "true" }
            "german" { "supported" "true" }
            "french" { "full_audio" "true" }
        }
    }
}"#;
    let vdf = steam_vdf_parser::parse_text(modern).unwrap();
    let langs = supported_languages(pics_app_section(vdf.value()));
    assert_eq!(langs, vec!["english".to_string(), "german".to_string()]);
    assert_eq!(languages_list(&langs, "english"), "english,german");

    let old = r#""appinfo" { "common" { "languages" { "english" "1" "polish" "0" } } }"#;
    let vdf = steam_vdf_parser::parse_text(old).unwrap();
    assert_eq!(
        supported_languages(pics_app_section(vdf.value())),
        vec!["english".to_string()]
    );
    let none = steam_vdf_parser::parse_text(PICS).unwrap();
    assert!(supported_languages(pics_app_section(none.value())).is_empty());
    assert_eq!(languages_list(&[], "german"), "german");
}

const BRANCHES: &str = r#""appinfo"
{
    "depots"
    {
        "branches"
        {
            "public" { "buildid" "9" "timeupdated" "1700000000" }
            "beta" { "buildid" "12" "description" " Next patch " }
            "qa" { "buildid" "13" "pwdrequired" "1" }
            "old" { "buildid" "3" "pwdrequired" "0" }
        }
    }
}"#;

#[test]
fn branches_skip_passwords_public_first() {
    let vdf = steam_vdf_parser::parse_text(BRANCHES).unwrap();
    let list = beta_branches(pics_app_section(vdf.value()));
    let names: Vec<&str> = list.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["public", "beta", "old"]);
    assert_eq!((list[0].build_id, list[0].time_updated), (9, 1_700_000_000));
    assert_eq!(list[1].description, "Next patch");
}

#[test]
fn branches_always_list_public() {
    let vdf = steam_vdf_parser::parse_text(r#""appinfo" { "common" { } }"#).unwrap();
    let list = beta_branches(pics_app_section(vdf.value()));
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "public");
}

#[test]
fn installed_depots_sorted() {
    let raw = r#""AppState"
{
    "InstalledDepots"
    {
        "482"
        {
            "manifest"		"2"
        }
        "481"
        {
            "manifest"		"1"
        }
    }
}"#;
    assert_eq!(installed_depot_ids(raw), [481, 482]);
}
