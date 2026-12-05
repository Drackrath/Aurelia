use super::super::*;

#[test]
fn parses_installed_and_disabled_dlc_from_appmanifest() {
    // Base game with two DLC depots installed (tagged with dlcappid) and one of
    // those DLC explicitly disabled.
    let manifest = r#""AppState"
{
	"appid"		"1000"
	"InstalledDepots"
	{
		"1001"
		{
			"manifest"	"123"
			"size"		"456"
			"dlcappid"	"2001"
		}
		"1002"
		{
			"manifest"	"789"
			"size"		"12"
			"dlcappid"	"2002"
		}
	}
	"UserConfig"
	{
		"DisabledDLC"		"2002"
	}
}
"#;

    let installed = parse_installed_dlc_appids(manifest);
    assert!(installed.contains(&2001));
    assert!(installed.contains(&2002));
    assert_eq!(installed.len(), 2);

    let disabled = parse_disabled_dlc_appids(manifest);
    assert_eq!(disabled, HashSet::from([2002]));
}

#[test]
fn parses_comma_separated_disabled_dlc_list() {
    let manifest = r#""AppState"
{
	"MountedConfig"
	{
		"DisabledDLC"		"3001,3002, 3003"
	}
}
"#;
    let disabled = parse_disabled_dlc_appids(manifest);
    assert_eq!(disabled, HashSet::from([3001, 3002, 3003]));
    assert!(parse_installed_dlc_appids(manifest).is_empty());
}

#[test]
fn extracts_dlc_ids_from_listofdlc() {
    // Mirrors a real PICS appinfo: sections nested under an appid-keyed root,
    // DLC declared in `extended/listofdlc`. Regression guard for the daemon
    // returning an empty DLC list when appinfo isn't the text-only shape.
    let raw = r#""1794680"
{
  "common" { "name" "Vampire Survivors" }
  "extended" { "listofdlc" "2305610,2305620, 2305630,2305640,2305650" }
}"#;
    let vdf = find_vdf_in_pics(raw.as_bytes()).expect("parse pics vdf");
    let section = pics_app_section(vdf.value());

    assert_eq!(
        section.get_str(&["common", "name"]),
        Some("Vampire Survivors")
    );
    assert_eq!(
        dlc_ids_from_section(section),
        vec![2305610, 2305620, 2305630, 2305640, 2305650],
    );
}

#[test]
fn dlc_ids_empty_when_no_listofdlc() {
    let raw = r#""appinfo" { "common" { "name" "No DLC Game" } }"#;
    let vdf = find_vdf_in_pics(raw.as_bytes()).expect("parse pics vdf");
    let section = pics_app_section(vdf.value());
    assert!(dlc_ids_from_section(section).is_empty());
}

#[test]
fn dlc_parent_prefers_dependantonapp_over_parent() {
    let parent = |raw: &str| {
        let vdf = find_vdf_in_pics(raw.as_bytes()).expect("parse pics vdf");
        dlc_parent_from_section(pics_app_section(vdf.value()), 378649)
    };
    let both =
        r#""appinfo" { "common" { "parent" "1" } "extended" { "dependantonapp" "292030" } }"#;
    assert_eq!(parent(both), Some(292030));
    assert_eq!(
        parent(r#""appinfo" { "common" { "parent" " 292030 " } }"#),
        Some(292030)
    );
    // Zero, self or nothing: ask the store.
    assert_eq!(parent(r#""appinfo" { "common" { "parent" "0" } }"#), None);
    assert_eq!(
        parent(r#""appinfo" { "common" { "parent" "378649" } }"#),
        None
    );
    assert_eq!(parent(r#""appinfo" { "common" { "type" "DLC" } }"#), None);
}

#[test]
fn installed_dlc_depots_reads_dlcappid_tags() {
    let raw = "\"AppState\"\n{\n\t\"InstalledDepots\"\n\t{\n\
        \t\t\"977954\"\n\t\t{\n\t\t\t\"manifest\"\t\t\"1\"\n\t\t}\n\
        \t\t\"1977574\"\n\t\t{\n\t\t\t\"manifest\"\t\t\"7\"\n\t\t\t\"dlcappid\"\t\t\"1977570\"\n\t\t}\n\
        \t}\n}\n";
    assert_eq!(
        manifests::installed_dlc_depots(raw),
        [(1977574u64, 1977570)].into_iter().collect()
    );
    assert_eq!(
        manifests::installed_base_depots(raw),
        [977954u64].into_iter().collect()
    );
}

fn api_error(result: steam_vent::EResult) -> anyhow::Error {
    anyhow::Error::new(steam_vent::NetworkError::ApiError(result)).context("ticket refused")
}

#[test]
fn rate_limited_ownership_check_is_inconclusive() {
    assert!(manifests::ownership_check_inconclusive(&api_error(
        steam_vent::EResult::RateLimitExceeded
    )));
}

#[test]
fn timed_out_ownership_check_is_inconclusive() {
    let err = anyhow::Error::new(steam_vent::NetworkError::Timeout);
    assert!(manifests::ownership_check_inconclusive(&err));
}

#[test]
fn denied_ownership_ticket_means_not_owned() {
    assert!(!manifests::ownership_check_inconclusive(&api_error(
        steam_vent::EResult::AccessDenied
    )));
    assert!(!manifests::ownership_check_inconclusive(&anyhow::anyhow!(
        "Steam returned an empty app ownership ticket for app 10"
    )));
}

#[test]
fn reinstalled_dlc_depot_gets_its_new_manifest() {
    // Depot 1002 collides with the buildid.
    let manifest = "\"AppState\"\n{\n\t\"appid\"\t\t\"1000\"\n\t\"buildid\"\t\t\"1002\"\n\
        \t\"InstalledDepots\"\n\t{\n\t\t\"1001\"\n\t\t{\n\t\t\t\"manifest\"\t\t\"123\"\n\
        \t\t\t\"size\"\t\t\"456\"\n\t\t\t\"dlcappid\"\t\t\"2001\"\n\t\t}\n\t}\n}\n";
    let raw =
        manifests::enable_dlc_text(manifest, 2001, &[(1001, 999, 77), (1002, 555, 5)]).unwrap();
    let depots = crate::core::acf::installed_depots(&raw);
    assert_eq!(depots.get(&1001), Some(&999));
    // Matched only a buildid before.
    assert_eq!(depots.get(&1002), Some(&555));
    assert_eq!(depots.len(), 2);
    assert!(raw.contains("\"size\"\t\t\"77\""));
    assert!(raw.contains("\"buildid\"\t\t\"1002\""));
    assert_eq!(parse_installed_dlc_appids(&raw), HashSet::from([2001]));
}

#[test]
fn base_install_tags_dlc_depots() {
    let manifest = "\"AppState\"\n{\n\t\"appid\"\t\t\"1000\"\n\t\"SizeOnDisk\"\t\t\"30\"\n\
        \t\"InstalledDepots\"\n\t{\n\
        \t\t\"1001\"\n\t\t{\n\t\t\t\"manifest\"\t\t\"11\"\n\t\t\t\"size\"\t\t\"10\"\n\t\t}\n\
        \t\t\"2001\"\n\t\t{\n\t\t\t\"manifest\"\t\t\"21\"\n\t\t\t\"size\"\t\t\"20\"\n\t\t}\n\
        \t}\n}\n";
    let depots = [(1001, 11, 10), (2001, 21, 20)];
    let raw = manifests::tag_dlc_depots(manifest, &depots, &HashMap::from([(2001, 2000)]));
    assert_eq!(
        manifests::installed_dlc_depots(&raw),
        HashMap::from([(2001, 2000)])
    );
    assert_eq!(
        crate::core::acf::installed_depots(&raw),
        HashMap::from([(1001, 11), (2001, 21)])
    );
    assert!(raw.contains("\"SizeOnDisk\"\t\t\"30\""));
}

#[test]
fn dlc_choice_adds_user_config_when_missing() {
    let manifest = "\"AppState\"\n{\n\t\"appid\"\t\t\"1000\"\n}\n";
    let raw = dlc::record_dlc_choice(
        manifest,
        &std::collections::BTreeSet::from([2001, 2002]),
        &std::collections::BTreeSet::new(),
    );
    assert_eq!(parse_disabled_dlc_appids(&raw), HashSet::from([2001, 2002]));
    assert!(raw.trim_end().ends_with('}'));
}

#[test]
fn dlc_choice_reenables_kept_dlcs() {
    let manifest = r#""AppState"
{
	"UserConfig"
	{
		"DisabledDLC"		"2001,2003"
	}
}
"#;
    let raw = dlc::record_dlc_choice(
        manifest,
        &std::collections::BTreeSet::from([2002]),
        &std::collections::BTreeSet::from([2001]),
    );
    assert_eq!(parse_disabled_dlc_appids(&raw), HashSet::from([2002, 2003]));
}

#[test]
fn dlc_selection_keeps_and_serializes() {
    assert!(DlcSelection::All.keeps(5));
    assert!(!DlcSelection::None.keeps(5));
    let only = DlcSelection::Only(vec![5]);
    assert!(only.keeps(5) && !only.keeps(6));
    let json = serde_json::to_value(&only).unwrap();
    assert_eq!(json, serde_json::json!({ "only": [5] }));
    let back: DlcSelection = serde_json::from_value(json).unwrap();
    assert_eq!(back, only);
}
