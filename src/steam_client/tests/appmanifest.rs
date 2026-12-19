use super::super::*;
use crate::core::acf;
use manifests::render_appmanifest;

#[test]
fn render_appmanifest_preserves_owner_and_branch() {
    let existing = "\"AppState\"\n{\n\t\"appid\"\t\t\"960090\"\n\t\"name\"\t\t\"Bloons TD 6\"\n\
        \t\"installdir\"\t\t\"BloonsTD6\"\n\t\"LastOwner\"\t\t\"76561198000000001\"\n\
        \t\"UserConfig\"\n\t{\n\t\t\"betakey\"\t\t\"no-discord\"\n\t}\n}\n";

    let raw = render_appmanifest(
        Some(existing),
        AppManifestSpec {
            appid: 960090,
            game_name: "Bloons TD 6",
            installdir: "BloonsTD6",
            installed_depots: vec![(960091, 3975959124549939908, 2805466046)],
            buildid: Some("24771151"),
            fully_installed: true,
            pin_updates: false,
            language: None,
            platform_override: crate::steam_client::PlatformOverride::Keep,
            owner: None,
        },
    );

    assert_eq!(
        acf::parse_app_manifest(&raw).last_owner,
        Some(76561198000000001)
    );
    assert_eq!(acf::parse_app_manifest(&raw).active_branch, "no-discord");
    assert_eq!(
        acf::parse_app_manifest(&raw).install_dir.as_deref(),
        Some("BloonsTD6")
    );
    assert_eq!(
        acf::parse_app_manifest(&raw).display_name().as_deref(),
        Some("Bloons TD 6")
    );
    assert!(acf::parse_app_manifest(&raw).fully_installed());
    assert_eq!(
        acf::installed_depots(&raw).get(&960091),
        Some(&3975959124549939908)
    );
}

#[test]
fn render_appmanifest_fresh_has_no_owner_or_branch() {
    let raw = render_appmanifest(
        None,
        AppManifestSpec {
            appid: 1,
            game_name: "Game",
            installdir: "Game",
            installed_depots: vec![],
            buildid: None,
            fully_installed: false,
            pin_updates: false,
            language: None,
            platform_override: crate::steam_client::PlatformOverride::Keep,
            owner: None,
        },
    );
    assert_eq!(acf::parse_app_manifest(&raw).last_owner, None);
    assert_eq!(acf::parse_app_manifest(&raw).active_branch, "public");
    assert!(!raw.contains("UserConfig"));
}

#[test]
fn render_appmanifest_keeps_user_and_mounted_config() {
    let existing = "\"AppState\"\n{\n\t\"appid\"\t\t\"1086940\"\n\t\"StateFlags\"\t\t\"6\"\n\
        \t\"UserConfig\"\n\t{\n\t\t\"language\"\t\t\"german\"\n\t\t\"DisabledDLC\"\t\t\"2378400,2378401\"\n\
        \t\t\"platform_override_dest\"\t\t\"linux\"\n\t\t\"platform_override_source\"\t\t\"windows\"\n\
        \t\t\"betakey\"\t\t\"beta\"\n\t}\n\
        \t\"MountedConfig\"\n\t{\n\t\t\"language\"\t\t\"german\"\n\t\t\"DisabledDLC\"\t\t\"2378400\"\n\t}\n}\n";

    let raw = render_appmanifest(
        Some(existing),
        AppManifestSpec {
            appid: 1086940,
            game_name: "Baldur's Gate 3",
            installdir: "Baldurs Gate 3",
            installed_depots: vec![(2378505, 5, 50)],
            buildid: Some("1"),
            fully_installed: true,
            pin_updates: false,
            language: Some("english"),
            platform_override: crate::steam_client::PlatformOverride::Keep,
            owner: None,
        },
    );

    assert!(raw.contains("\"DisabledDLC\"\t\t\"2378400,2378401\""));
    assert!(raw.contains("\"platform_override_dest\"\t\t\"linux\""));
    assert!(raw.contains("\"platform_override_source\"\t\t\"windows\""));
    assert!(raw.contains("\"MountedConfig\""));
    // Steam's own choice wins.
    assert_eq!(
        manifests::user_config_language(&raw).as_deref(),
        Some("german")
    );
    assert_eq!(acf::parse_app_manifest(&raw).active_branch, "beta");
    assert_eq!(raw.matches("\"UserConfig\"").count(), 1);
    assert!(acf::parse_app_manifest(&raw).fully_installed());
}

#[test]
fn render_appmanifest_records_language_on_fresh_install() {
    let raw = render_appmanifest(
        None,
        AppManifestSpec {
            appid: 1,
            game_name: "Game",
            installdir: "Game",
            installed_depots: vec![],
            buildid: None,
            fully_installed: true,
            pin_updates: false,
            language: Some("german"),
            platform_override: crate::steam_client::PlatformOverride::Keep,
            owner: None,
        },
    );
    assert_eq!(
        manifests::user_config_language(&raw).as_deref(),
        Some("german")
    );
}

#[test]
fn render_appmanifest_keeps_steam_fields_and_dlc_tags() {
    let existing = "\"AppState\"\n{\n\t\"appid\"\t\t\"977950\"\n\t\"StateFlags\"\t\t\"6\"\n\
        \t\"LastPlayed\"\t\t\"1781732299\"\n\t\"DownloadType\"\t\t\"2\"\n\
        \t\"TargetBuildID\"\t\t\"26397875\"\n\t\"LastOwner\"\t\t\"76561198000000001\"\n\
        \t\"InstalledDepots\"\n\t{\n\
        \t\t\"977954\"\n\t\t{\n\t\t\t\"manifest\"\t\t\"1\"\n\t\t\t\"size\"\t\t\"10\"\n\t\t}\n\
        \t\t\"1977574\"\n\t\t{\n\t\t\t\"manifest\"\t\t\"7\"\n\t\t\t\"size\"\t\t\"70\"\n\t\t\t\"dlcappid\"\t\t\"1977570\"\n\t\t}\n\
        \t\t\"1977584\"\n\t\t{\n\t\t\t\"manifest\"\t\t\"8\"\n\t\t\t\"size\"\t\t\"80\"\n\t\t\t\"dlcappid\"\t\t\"1977580\"\n\t\t}\n\
        \t}\n\
        \t\"SharedDepots\"\n\t{\n\t\t\"228988\"\t\t\"228980\"\n\t}\n}\n";

    // 1977584 was not re-downloaded.
    let raw = render_appmanifest(
        Some(existing),
        AppManifestSpec {
            appid: 977950,
            game_name: "A Dance of Fire and Ice",
            installdir: "A Dance of Fire and Ice",
            installed_depots: vec![(977954, 2, 20), (1977574, 9, 90)],
            buildid: Some("26397875"),
            fully_installed: true,
            pin_updates: false,
            language: None,
            platform_override: crate::steam_client::PlatformOverride::Keep,
            owner: None,
        },
    );

    assert!(raw.contains("\"LastPlayed\"\t\t\"1781732299\""));
    assert!(raw.contains("\"DownloadType\"\t\t\"2\""));
    assert!(raw.contains("\"TargetBuildID\"\t\t\"0\""));
    assert_eq!(raw.matches("TargetBuildID").count(), 1);
    assert_eq!(raw.matches("LastOwner").count(), 1);
    assert_eq!(raw.matches("StateFlags").count(), 1);
    assert!(raw.contains("\"SharedDepots\""));
    let depots = acf::installed_depots(&raw);
    assert_eq!(depots.get(&977954), Some(&2));
    assert_eq!(depots.get(&1977574), Some(&9));
    assert_eq!(depots.get(&1977584), Some(&8));
    // 20 + 90 written, 80 kept.
    assert!(raw.contains("\"SizeOnDisk\"\t\t\"190\""));
    assert_eq!(
        parse_installed_dlc_appids(&raw),
        [1977570, 1977580].into_iter().collect()
    );
    assert!(acf::parse_app_manifest(&raw).fully_installed());
}

#[test]
fn render_appmanifest_keeps_target_build_while_updating() {
    let raw = render_appmanifest(
        Some("\"AppState\"\n{\n\t\"appid\"\t\t\"1\"\n\t\"TargetBuildID\"\t\t\"55\"\n}\n"),
        AppManifestSpec {
            appid: 1,
            game_name: "Game",
            installdir: "Game",
            installed_depots: vec![],
            buildid: None,
            fully_installed: false,
            pin_updates: false,
            language: None,
            platform_override: crate::steam_client::PlatformOverride::Keep,
            owner: None,
        },
    );
    assert!(raw.contains("\"TargetBuildID\"\t\t\"55\""));
}

#[test]
fn render_appmanifest_records_windows_on_linux() {
    let spec = |platform_override: PlatformOverride| AppManifestSpec {
        appid: 750920,
        game_name: "Shadow of the Tomb Raider",
        installdir: "Shadow of the Tomb Raider",
        installed_depots: vec![(750921, 5, 50)],
        buildid: Some("1"),
        fully_installed: true,
        pin_updates: false,
        language: None,
        platform_override,
        owner: None,
    };

    // Fresh manifest gets both blocks.
    let raw = render_appmanifest(None, spec(PlatformOverride::WindowsOnLinux));
    for name in ["UserConfig", "MountedConfig"] {
        let block = manifests::top_level_block(&raw, name).unwrap();
        assert!(
            block.contains("\"platform_override_dest\"\t\t\"linux\""),
            "{raw}"
        );
        assert!(
            block.contains("\"platform_override_source\"\t\t\"windows\""),
            "{raw}"
        );
    }
    assert!(steam_vdf_parser::parse_text(&raw).is_ok());

    // Existing blocks keep their keys.
    let existing = "\"AppState\"\n{\n\t\"appid\"\t\t\"750920\"\n\
         \t\"UserConfig\"\n\t{\n\t\t\"language\"\t\t\"german\"\n\t}\n\
         \t\"MountedConfig\"\n\t{\n\t\t\"language\"\t\t\"german\"\n\t}\n}\n";
    let raw = render_appmanifest(Some(existing), spec(PlatformOverride::WindowsOnLinux));
    assert_eq!(raw.matches("\"platform_override_source\"").count(), 2);
    assert_eq!(raw.matches("\"language\"\t\t\"german\"").count(), 2);
    // Rewrite adds nothing twice.
    let again = render_appmanifest(Some(&raw), spec(PlatformOverride::WindowsOnLinux));
    assert_eq!(again.matches("\"platform_override_dest\"").count(), 2);

    // Off: no keys.
    assert!(!render_appmanifest(None, spec(PlatformOverride::Keep)).contains("platform_override"));
}

#[test]
fn native_install_drops_override_keys() {
    let existing = "\"AppState\"\n{\n\t\"appid\"\t\t\"380840\"\n\
         \t\"UserConfig\"\n\t{\n\t\t\"language\"\t\t\"german\"\n\
         \t\t\"platform_override_dest\"\t\t\"linux\"\n\
         \t\t\"platform_override_source\"\t\t\"windows\"\n\t}\n\
         \t\"MountedConfig\"\n\t{\n\t\t\"platform_override_dest\"\t\t\"linux\"\n\
         \t\t\"platform_override_source\"\t\t\"windows\"\n\t}\n}\n";
    let raw = render_appmanifest(
        Some(existing),
        AppManifestSpec {
            appid: 380840,
            game_name: "Teeworlds",
            installdir: "Teeworlds",
            installed_depots: vec![(380843, 5, 50)],
            buildid: Some("1"),
            fully_installed: true,
            pin_updates: false,
            language: None,
            platform_override: PlatformOverride::Clear,
            owner: None,
        },
    );
    assert!(!raw.contains("platform_override"), "{raw}");
    assert!(raw.contains("\"language\"\t\t\"german\""));
    assert!(raw.contains("\"MountedConfig\"\n\t{\n\t}"), "{raw}");
    assert!(steam_vdf_parser::parse_text(&raw).is_ok());
}

#[test]
fn override_keys_sharing_a_line_keep_their_neighbours() {
    let block = "\"UserConfig\" { \"language\" \"german\" \"platform_override_dest\" \"linux\" \
                 \"platform_override_source\" \"windows\" }";
    let out = manifests::without_platform_override(block);
    assert!(!out.contains("platform_override"), "{out}");
    let parsed = steam_vdf_parser::parse_text(&out).unwrap();
    assert_eq!(parsed.key(), "UserConfig");
    assert!(out.contains("\"language\" \"german\""), "{out}");
    assert!(out.trim_end().ends_with('}'), "{out}");

    // Shared with one neighbour only.
    let mixed = "\"UserConfig\"\n\t{\n\t\t\"platform_override_dest\"\t\t\"linux\" \"language\"\t\t\"german\"\n\t}";
    let out = manifests::without_platform_override(mixed);
    assert!(!out.contains("platform_override"), "{out}");
    assert!(out.contains("\"language\"\t\t\"german\""), "{out}");
    assert!(steam_vdf_parser::parse_text(&out).is_ok());
}

#[test]
fn render_appmanifest_records_the_account_when_no_owner_is_known() {
    let render = |existing: Option<&str>, owner| {
        render_appmanifest(
            existing,
            AppManifestSpec {
                appid: 304240,
                game_name: "Resident Evil",
                installdir: "Resident Evil",
                owner,
                ..Default::default()
            },
        )
    };
    let owner_of = |raw: &str| acf::parse_app_manifest(raw).last_owner;

    assert_eq!(
        owner_of(&render(None, Some(76561198000000001))),
        Some(76561198000000001)
    );
    let unowned = "\"AppState\"\n{\n\t\"appid\"\t\t\"304240\"\n\t\"LastOwner\"\t\t\"0\"\n}\n";
    let owned = render(Some(unowned), Some(76561198000000002));
    assert_eq!(owner_of(&owned), Some(76561198000000002));
    assert_eq!(
        owner_of(&render(Some(&owned), Some(76561198000000003))),
        Some(76561198000000002)
    );
}

#[test]
fn marking_an_update_keeps_the_install_flag() {
    let raw = "\"AppState\"\n{\n\t\"appid\"\t\t\"10\"\n\t\"StateFlags\"\t\t\"4\"\n}\n";
    let marked = manifests::with_update_required(raw, true);
    assert_eq!(
        marked,
        "\"AppState\"\n{\n\t\"appid\"\t\t\"10\"\n\t\"StateFlags\"\t\t\"6\"\n}\n"
    );
    assert_eq!(manifests::with_update_required(&marked, true), marked);
    assert!(acf::parse_app_manifest(&marked).fully_installed());
    assert_eq!(manifests::with_update_required(&marked, false), raw);
}

#[test]
fn library_root_of_strips_steamapps_and_file() {
    let manifest = std::path::Path::new("/mnt/games/SteamLibrary/steamapps/appmanifest_620.acf");
    assert_eq!(
        manifests::library_root_of(manifest),
        Some(std::path::PathBuf::from("/mnt/games/SteamLibrary"))
    );
}

#[test]
fn library_root_of_rejects_bare_file() {
    assert_eq!(
        manifests::library_root_of(std::path::Path::new("appmanifest_620.acf")),
        None
    );
}

#[test]
fn same_choices_ignores_order_and_progress_only() {
    let raw = |flags: u32, auto: u32, config: &str, updated: u32| {
        format!(
            "\"AppState\"\n{{\n\t\"LastUpdated\"\t\t\"{updated}\"\n\t\"AutoUpdateBehavior\"\t\t\"{auto}\"\n\
             \t\"StateFlags\"\t\t\"{flags}\"\n\t\"UserConfig\"\n\t{{\n{config}\t}}\n}}\n"
        )
    };
    let english = "\t\t\"language\"\t\t\"english\"\n\t\t\"DisabledDLC\"\t\t\"7\"\n";
    let reordered = "\t\t\"DisabledDLC\"\t\t\"7\"\n\t\t\"language\"\t\t\"english\"\n";
    let old = raw(4, 0, english, 1);
    assert!(manifests::same_choices(&old, &raw(4, 0, reordered, 2)));
    // Update pending, pin, language, DLC choice.
    let german = english.replace("english", "german");
    let enabled = "\t\t\"language\"\t\t\"english\"\n";
    for changed in [
        raw(6, 0, english, 1),
        raw(4, 1, english, 1),
        raw(4, 0, &german, 1),
        raw(4, 0, enabled, 1),
    ] {
        assert!(!manifests::same_choices(&old, &changed), "{changed}");
    }
}

#[test]
fn rendering_an_unchanged_install_keeps_its_choices() {
    let render = |old: Option<&str>, pin_updates, language| {
        manifests::render_appmanifest(
            old,
            AppManifestSpec {
                appid: 10,
                game_name: "Game",
                installdir: "Game",
                installed_depots: vec![(11, 100, 5)],
                buildid: Some("7"),
                fully_installed: true,
                pin_updates,
                language,
                platform_override: PlatformOverride::Keep,
                owner: None,
            },
        )
    };
    let old = render(None, false, Some("english"));
    let same = |new: String| manifests::same_choices(&old, &new);
    assert!(same(render(Some(&old), false, Some("english"))));
    assert!(!same(render(Some(&old), true, Some("english"))));
    // A missing language gets recorded.
    let unset = render(None, false, None);
    let filled = render(Some(&unset), false, Some("german"));
    assert!(!manifests::same_choices(&unset, &filled));
}
