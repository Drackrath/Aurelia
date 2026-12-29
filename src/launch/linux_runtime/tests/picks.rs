use super::super::*;

#[test]
fn tool_aliases_map_like_steam() {
    let scout = Some(Pick::Container(Runtime::Scout));
    assert_eq!(pick_from_tool("native"), scout);
    assert_eq!(pick_from_tool("SteamLinuxRuntime"), scout);
    assert_eq!(
        pick_from_tool("SteamLinuxRuntime_sniper"),
        Some(Pick::Container(Runtime::Sniper))
    );
    assert_eq!(
        pick_from_tool("steamrt4"),
        Some(Pick::Container(Runtime::Steamrt4))
    );
    assert_eq!(pick_from_tool("scout_legacy"), Some(Pick::Host));
    assert_eq!(pick_from_tool("proton_experimental"), None);
    assert_eq!(pick_from_tool(""), None);
}

#[test]
fn unmapped_native_game_runs_in_scout() {
    let pick = steam_native_pick(70, &[], &SteamMappings::default());
    assert_eq!(pick, Pick::Container(Runtime::Scout));
}

#[test]
fn steam_mapping_beats_default() {
    let steam = SteamMappings {
        global: HashMap::from([(730, "SteamLinuxRuntime_sniper".to_string())]),
        ..Default::default()
    };
    let pick = steam_native_pick(730, &[], &steam);
    assert_eq!(pick, Pick::Container(Runtime::Sniper));
}

#[test]
fn games_own_mapping_beats_default() {
    // Factorio declares steamrt4-any.
    let steam = SteamMappings {
        own: Some("steamrt4-any".to_string()),
        ..Default::default()
    };
    let pick = steam_native_pick(427520, &[], &steam);
    assert_eq!(pick, Pick::Container(Runtime::Steamrt4));
}

#[test]
fn global_mapping_beats_games_own() {
    let steam = SteamMappings {
        global: HashMap::from([(730, "SteamLinuxRuntime_sniper".to_string())]),
        own: Some("steamrt4-any".to_string()),
    };
    let pick = steam_native_pick(730, &[], &steam);
    assert_eq!(pick, Pick::Container(Runtime::Sniper));
}

#[test]
fn user_mapping_beats_steam() {
    let user = vec![(730, "legacysteamruntime".to_string())];
    let steam = SteamMappings {
        global: HashMap::from([(730, "SteamLinuxRuntime_sniper".to_string())]),
        own: Some("steamrt4-any".to_string()),
    };
    assert_eq!(steam_native_pick(730, &user, &steam), Pick::Host);
}

#[test]
fn proton_user_mapping_is_ignored_for_native() {
    // Proton tools don't apply here.
    let user = vec![(70, "GE-Proton10-4".to_string())];
    assert_eq!(
        steam_native_pick(70, &user, &SteamMappings::default()),
        Pick::Container(Runtime::Scout)
    );
}

#[test]
fn choice_picks() {
    assert_eq!(RuntimeChoice::Auto.pick(), None);
    assert_eq!(RuntimeChoice::None.pick(), Some(Pick::Host));
    assert_eq!(
        RuntimeChoice::Soldier.pick(),
        Some(Pick::Container(Runtime::Soldier))
    );
    let json = serde_json::to_string(&RuntimeChoice::Steamrt4).unwrap();
    assert_eq!(json, "\"steamrt4\"");
}

#[test]
fn proton_runtime_reads_toolmanifest() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("toolmanifest.vdf"),
        "\"manifest\"\n{\n  \"commandline\" \"/proton %verb%\"\n  \"require_tool_appid\" \"4183110\"\n}\n",
    )
    .unwrap();
    assert_eq!(proton_runtime(tmp.path()), Some(Runtime::Steamrt4));
}

#[test]
fn proton_without_requirement_has_none() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(proton_runtime(tmp.path()), None);
    std::fs::write(
        tmp.path().join("toolmanifest.vdf"),
        "\"manifest\" { \"commandline\" \"/proton %verb%\" }",
    )
    .unwrap();
    assert_eq!(proton_runtime(tmp.path()), None);
}

/// A library holding fake runtimes.
fn library_with(runtimes: &[Runtime]) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    for runtime in runtimes {
        let dir = tmp.path().join("steamapps/common").join(runtime.dir_name());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(runtime.entry_file()), "#!/bin/sh\n").unwrap();
    }
    tmp
}

#[test]
fn locate_finds_default_folder() {
    let lib = library_with(&[Runtime::Sniper]);
    let found = locate(Runtime::Sniper, &[lib.path().to_path_buf()]).unwrap();
    assert!(found.ends_with("steamapps/common/SteamLinuxRuntime_sniper"));
    assert_eq!(locate(Runtime::Soldier, &[lib.path().to_path_buf()]), None);
}

#[test]
fn locate_follows_appmanifest_installdir() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("steamapps/common/CustomSniper");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("_v2-entry-point"), "").unwrap();
    std::fs::write(
        tmp.path().join("steamapps/appmanifest_1628350.acf"),
        "\"AppState\"\n{\n  \"appid\" \"1628350\"\n  \"installdir\" \"CustomSniper\"\n}\n",
    )
    .unwrap();
    assert_eq!(
        locate(Runtime::Sniper, &[tmp.path().to_path_buf()]),
        Some(dir)
    );
}

#[test]
fn locate_rejects_escaping_installdir() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("steamapps")).unwrap();
    std::fs::write(
        tmp.path().join("steamapps/appmanifest_1628350.acf"),
        "\"AppState\" { \"installdir\" \"../../etc\" }",
    )
    .unwrap();
    assert_eq!(locate(Runtime::Sniper, &[tmp.path().to_path_buf()]), None);
}

#[test]
fn scout_needs_soldier() {
    let lib = library_with(&[Runtime::Scout]);
    let err = locate_all(Runtime::Scout, &[lib.path().to_path_buf()]).unwrap_err();
    assert_eq!(err, Runtime::Soldier);
}

#[test]
fn scout_chains_into_soldier() {
    let lib = library_with(&[Runtime::Scout, Runtime::Soldier]);
    let located = locate_all(Runtime::Scout, &[lib.path().to_path_buf()]).unwrap();
    let mut spec = CommandSpec {
        program: PathBuf::from("/games/hl/hl.sh"),
        args: vec!["-steam".to_string()],
        ..Default::default()
    };
    wrap(&mut spec, &located, &ContainerEnv::default());

    assert!(
        spec.program
            .ends_with("SteamLinuxRuntime_soldier/_v2-entry-point")
    );
    let scout = located.scout_entry.unwrap().to_string_lossy().into_owned();
    assert_eq!(
        spec.args,
        vec![
            "--verb=waitforexitandrun",
            "--",
            scout.as_str(),
            "--",
            "/games/hl/hl.sh",
            "-steam"
        ]
    );
}

#[test]
fn wrap_sets_container_paths_but_keeps_user_env() {
    let lib = library_with(&[Runtime::Sniper]);
    let located = locate_all(Runtime::Sniper, &[lib.path().to_path_buf()]).unwrap();
    let mut spec = CommandSpec {
        program: PathBuf::from("/proton/proton"),
        args: vec!["waitforexitandrun".to_string(), "game.exe".to_string()],
        env: HashMap::from([("STEAM_COMPAT_APP_ID".to_string(), "user".to_string())]),
        ..Default::default()
    };
    let env = ContainerEnv {
        app_id: 220,
        install_dir: Some(PathBuf::from("/lib/steamapps/common/HL2")),
        libraries: vec![PathBuf::from("/lib"), PathBuf::from("/mnt/lib")],
        extra_tools: vec![PathBuf::from("/proton")],
        steam_root: Some(PathBuf::from("/steam")),
    };
    wrap(&mut spec, &located, &env);

    assert_eq!(
        spec.args,
        vec![
            "--verb=waitforexitandrun",
            "--",
            "/proton/proton",
            "waitforexitandrun",
            "game.exe"
        ]
    );
    assert_eq!(spec.env["STEAM_COMPAT_APP_ID"], "user");
    // Joined with the platform's separator.
    let steamapps = |root: &str| Path::new(root).join("steamapps").display().to_string();
    assert_eq!(
        spec.env["STEAM_COMPAT_LIBRARY_PATHS"],
        format!("{}:{}", steamapps("/lib"), steamapps("/mnt/lib"))
    );
    let tools = &spec.env["STEAM_COMPAT_TOOL_PATHS"];
    assert!(tools.starts_with("/proton:"), "tools: {tools}");
    assert!(
        tools.ends_with("SteamLinuxRuntime_sniper"),
        "tools: {tools}"
    );
    assert_eq!(
        spec.env["STEAM_COMPAT_INSTALL_PATH"],
        "/lib/steamapps/common/HL2"
    );
    assert_eq!(spec.env["STEAM_COMPAT_CLIENT_INSTALL_PATH"], "/steam");
}

/// Binary KV helpers.
fn kv_obj(key: &str, inner: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8];
    out.extend(key.as_bytes());
    out.push(0);
    out.extend(inner);
    out.push(8);
    out
}

fn kv_str(key: &str, value: &str) -> Vec<u8> {
    let mut out = vec![1u8];
    out.extend(key.as_bytes());
    out.push(0);
    out.extend(value.as_bytes());
    out.push(0);
    out
}

/// One app record's bytes.
fn app_record(app_id: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(app_id.to_le_bytes());
    // Fixed header after the size.
    let header = vec![0u8; 60];
    out.extend(((header.len() + body.len()) as u32).to_le_bytes());
    out.extend(header);
    out.extend(body);
    out
}

/// Minimal v28 appinfo.
fn appinfo(records: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(0x07564428u32.to_le_bytes());
    out.extend(1u32.to_le_bytes());
    for record in records {
        out.extend(record);
    }
    // Parser wants a full header.
    out.extend([0u8; 68]);
    out
}

#[test]
fn reads_app_mappings_from_appinfo() {
    let mut mappings = kv_obj(
        "730",
        &[
            kv_str("platform", "linux"),
            kv_str("tool", "SteamLinuxRuntime_sniper"),
        ]
        .concat(),
    );
    mappings.extend(kv_obj(
        "999",
        &[kv_str("platform", "windows"), kv_str("tool", "x")].concat(),
    ));
    let mut manifests = kv_obj(
        "appinfo",
        &kv_obj("extended", &kv_obj("app_mappings", &mappings)),
    );
    manifests.push(8);
    let own_mapping = kv_obj(
        "3",
        &[kv_str("platform", "linux"), kv_str("tool", "steamrt4-any")].concat(),
    );
    let mut factorio = kv_obj(
        "appinfo",
        &kv_obj("config", &kv_obj("app_mappings", &own_mapping)),
    );
    factorio.push(8);
    let bytes = appinfo(&[
        app_record(891390, &manifests),
        app_record(427520, &factorio),
    ]);

    let found = steam_mappings_from_appinfo(&bytes, 427520);

    assert_eq!(
        found.global,
        HashMap::from([(730, "SteamLinuxRuntime_sniper".to_string())])
    );
    assert_eq!(found.own.as_deref(), Some("steamrt4-any"));
    assert_eq!(steam_mappings_from_appinfo(&bytes, 70).own, None);
}

#[test]
fn garbage_appinfo_has_no_mappings() {
    assert_eq!(
        steam_mappings_from_appinfo(b"nope", 70),
        SteamMappings::default()
    );
}

#[test]
fn reads_app_mappings_from_the_sharded_cache() {
    use crate::core::appinfo::tests::shards::{Kv, write_shard};
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(steam_mappings_in(tmp.path(), 427520), None);

    let global = ["appinfo", "extended", "app_mappings", "1942280", "tool"];
    write_shard(
        tmp.path(),
        STEAMPLAY_MANIFESTS_APP,
        Kv::default().text(&global, "SteamLinuxRuntime_sniper"),
    );
    let own = ["appinfo", "config", "app_mappings", "0", "tool"];
    write_shard(tmp.path(), 427520, Kv::default().text(&own, "steamrt4-any"));

    let factorio = steam_mappings_in(tmp.path(), 427520).unwrap();
    assert_eq!(factorio.own.as_deref(), Some("steamrt4-any"));
    assert_eq!(
        steam_native_pick(427520, &[], &factorio),
        Pick::Container(Runtime::Steamrt4)
    );
    let brotato = steam_mappings_in(tmp.path(), 1942280).unwrap();
    assert_eq!(
        steam_native_pick(1942280, &[], &brotato),
        Pick::Container(Runtime::Sniper)
    );
}
