use crate::core::config::LauncherConfig;
use crate::core::models::LibraryGame;
use crate::launch::runners::{CommandSpec, LaunchContext, Runner, WineTkgRunner};
use crate::steam_client::{LaunchInfo, LaunchTarget};
use std::collections::HashMap;
use std::path::PathBuf;

pub(super) fn mock_context() -> LaunchContext {
    LaunchContext {
        app: LibraryGame {
            app_id: 123,
            name: "Test Game".to_string(),
            playtime_forever_minutes: None,
            last_played: None,
            is_installed: true,
            install_path: Some("/tmp/game".to_string()),
            local_manifest_ids: Default::default(),
            update_available: false,
            steam_config_mismatch: false,
            update_queued: false,
            active_branch: "public".to_string(),
            is_owned: true,
            is_family_shared: false,
            online_required: None,
            platform: None,
            from_windows_steam: false,
            size_on_disk: None,
        },
        launch_info: LaunchInfo {
            app_id: 123,
            id: "0".to_string(),
            description: "Test".to_string(),
            executable: "game.exe".to_string(),
            arguments: "-v".to_string(),
            workingdir: None,
            target: LaunchTarget::WindowsProton,
        },
        launcher_config: LauncherConfig::default(),
        user_config: None,
        proton_path: Some("/tmp/proton".to_string()),
        steam_enabled: false,
        use_umu: false,
        umu_run: None,
        umu_env: Vec::new(),
        linux_runtime: None,
        target_architecture: crate::core::models::ExecutableArchitecture::X86_64,
        dll_resolutions: Vec::new(),
        game_fixups: Default::default(),
        verification_ptr: std::ptr::null_mut(),
    }
}

#[test]
fn test_launch_context_construction() {
    let ctx = mock_context();
    assert_eq!(ctx.app.app_id, 123);
}

#[test]
fn test_command_spec_construction() {
    let spec = CommandSpec {
        program: PathBuf::from("/usr/bin/wine"),
        args: vec!["game.exe".to_string()],
        env: HashMap::from([("WINEPREFIX".to_string(), "/tmp/prefix".to_string())]),
        ..Default::default()
    };

    assert_eq!(spec.program, PathBuf::from("/usr/bin/wine"));
    assert_eq!(spec.args[0], "game.exe");
    assert_eq!(spec.env.get("WINEPREFIX").unwrap(), "/tmp/prefix");
}

#[tokio::test]
async fn test_wine_tkg_runner_graphics_policy_autodetect() {
    use crate::core::models::{GraphicsBackendPolicy, UserAppConfig};
    use std::fs;
    use tempfile::tempdir;

    let tmp = tempdir().unwrap();
    let lib = tmp.path().join("library");
    let pfx = tmp.path().join("prefix");
    fs::create_dir_all(&lib).unwrap();
    fs::create_dir_all(&pfx).unwrap();

    // Simulate DXVK existence in runner path
    let runner_path = tmp.path().join("proton_8");
    let dxvk_dll = runner_path.join("files/lib/wine/dxvk/d3d11.dll");
    fs::create_dir_all(dxvk_dll.parent().unwrap()).unwrap();
    fs::write(&dxvk_dll, "fake dll content").unwrap();

    let app = LibraryGame {
        app_id: 123,
        name: "Test".to_string(),
        install_path: Some(tmp.path().to_string_lossy().to_string()),
        is_installed: true,
        playtime_forever_minutes: None,
        last_played: None,
        active_branch: "public".to_string(),
        update_available: false,
        steam_config_mismatch: false,
        update_queued: false,
        local_manifest_ids: HashMap::new(),
        is_owned: true,
        is_family_shared: false,
        online_required: None,
        platform: None,
        from_windows_steam: false,
        size_on_disk: None,
    };

    let config = LauncherConfig {
        steam_library_path: lib.to_string_lossy().to_string(),
        ..Default::default()
    };

    let mut user_config = UserAppConfig::default();
    user_config.graphics_layers.graphics_backend_policy = GraphicsBackendPolicy::Auto;

    let ctx = LaunchContext {
        app,
        launch_info: LaunchInfo {
            app_id: 123,
            id: "0".into(),
            description: "Test".into(),
            executable: "test.exe".into(),
            arguments: "".into(),
            workingdir: None,
            target: LaunchTarget::WindowsProton,
        },
        launcher_config: config,
        user_config: Some(user_config.clone()),
        proton_path: Some(runner_path.to_string_lossy().to_string()),
        steam_enabled: false,
        use_umu: false,
        umu_run: None,
        umu_env: Vec::new(),
        linux_runtime: None,
        target_architecture: crate::core::models::ExecutableArchitecture::X86_64,
        dll_resolutions: Vec::new(),
        game_fixups: Default::default(),
        verification_ptr: std::ptr::null_mut(),
    };

    let runner = WineTkgRunner;
    let env = runner.build_env(&ctx).await.unwrap();

    // Auto is now CONSERVATIVE: it should NOT have enabled DXVK even if simulated on disk
    let overrides = env.get("WINEDLLOVERRIDES").unwrap();
    assert!(!overrides.contains("d3d11=n,b"));

    // Explicitly requesting DXVK should still enable it
    let mut user_config_dxvk = user_config.clone();
    user_config_dxvk.graphics_layers.graphics_backend_policy = GraphicsBackendPolicy::DXVK;
    let mut ctx_dxvk = ctx.clone();
    ctx_dxvk.user_config = Some(user_config_dxvk);
    let env_dxvk = runner.build_env(&ctx_dxvk).await.unwrap();
    let overrides_dxvk = env_dxvk.get("WINEDLLOVERRIDES").unwrap();
    // Strict mode uses 'n', not 'n,b'
    assert!(overrides_dxvk.contains("d3d11=n"));
    assert!(!overrides_dxvk.contains("d3d11=n,b"));
}

#[tokio::test]
async fn wine_env_keeps_dlls_the_game_ships_next_to_its_exe() {
    use crate::core::models::UserAppConfig;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("bin/x64")).unwrap();
    let mut ctx = mock_context();
    ctx.app.install_path = Some(tmp.path().to_string_lossy().into_owned());
    ctx.launch_info.executable = "bin/x64/game.exe".into();
    ctx.launch_info.workingdir = Some("bin".into());
    let mut user = UserAppConfig::default();
    user.graphics_layers.dxvk_enabled = true;
    ctx.user_config = Some(user);
    let d3d11 = |env: &HashMap<String, String>| {
        crate::core::dll_overrides::dll_override_mode(&env["WINEDLLOVERRIDES"], "d3d11")
    };

    let env = WineTkgRunner.build_env(&ctx).await.unwrap();
    assert_eq!(d3d11(&env).as_deref(), Some("n,b"));

    // Wine loads a game's own DLLs from its exe's folder, not its working dir.
    std::fs::write(tmp.path().join("bin/x64/d3d11.dll"), "").unwrap();
    let env = WineTkgRunner.build_env(&ctx).await.unwrap();
    assert_eq!(d3d11(&env), None);
}

#[tokio::test]
async fn wine_runner_starts_in_the_install_dir_without_a_workingdir() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = mock_context();
    ctx.app.install_path = Some(tmp.path().to_string_lossy().into_owned());
    ctx.launch_info.executable = "x64/game.exe".into();
    ctx.use_umu = true;
    ctx.umu_run = Some(PathBuf::from("/usr/bin/umu-run"));

    let spec = WineTkgRunner.build_command(&ctx).await.unwrap();

    assert_eq!(spec.cwd.as_deref(), Some(tmp.path()));
}

#[tokio::test]
async fn test_fixup_fragments_merged_into_build_env() {
    // A game with fixups should have both env and DLL-override fragments merged
    // into the built environment.
    let runner = WineTkgRunner;
    let mut ctx = mock_context();
    ctx.game_fixups = crate::launch::fixups::GameFixups {
        env: vec![("PROTON_NO_ESYNC".to_string(), "1".to_string())],
        dll_overrides: vec![("xlive".to_string(), "builtin".to_string())],
    };

    let env = runner.build_env(&ctx).await.unwrap();

    assert_eq!(env.get("PROTON_NO_ESYNC").map(String::as_str), Some("1"));
    let overrides = env.get("WINEDLLOVERRIDES").unwrap();
    assert!(
        overrides.contains("xlive=builtin"),
        "overrides were: {overrides}"
    );
}

#[tokio::test]
async fn test_user_env_wins_over_fixup() {
    use crate::core::models::UserAppConfig;
    let runner = WineTkgRunner;
    let mut ctx = mock_context();
    ctx.game_fixups = crate::launch::fixups::GameFixups {
        env: vec![("PROTON_NO_ESYNC".to_string(), "1".to_string())],
        dll_overrides: vec![],
    };
    let mut user = UserAppConfig::default();
    user.env_variables
        .insert("PROTON_NO_ESYNC".to_string(), "0".to_string());
    ctx.user_config = Some(user);

    let env = runner.build_env(&ctx).await.unwrap();
    // Explicit per-game value must win over the auto-fixup.
    assert_eq!(env.get("PROTON_NO_ESYNC").map(String::as_str), Some("0"));
}

#[tokio::test]
async fn test_user_dll_overrides_merge_per_dll() {
    use crate::core::models::UserAppConfig;
    let runner = WineTkgRunner;
    let mut ctx = mock_context();
    // Standalone regardless of host Steam.
    ctx.launcher_config.steam_wine_policy = crate::core::models::SteamWinePolicy::Disabled;
    let base = runner.build_env(&ctx).await.unwrap();
    let computed = base.get("WINEDLLOVERRIDES").unwrap().clone();
    assert!(computed.contains("steamclient=n"), "computed: {computed}");

    let mut user = UserAppConfig::default();
    user.env_variables
        .insert("WINEDLLOVERRIDES".to_string(), "dxgi=b".to_string());
    ctx.user_config = Some(user);
    let env = runner.build_env(&ctx).await.unwrap();
    let merged = env.get("WINEDLLOVERRIDES").unwrap();
    // Stubs survive, dxgi changed only.
    assert!(merged.contains("steamclient=n"), "merged: {merged}");
    assert!(merged.contains("lsteamclient="), "merged: {merged}");
    assert_eq!(
        crate::core::dll_overrides::dll_override_mode(merged, "dxgi").as_deref(),
        Some("b")
    );
    assert_eq!(
        crate::core::dll_overrides::dll_override_entries(merged)
            .iter()
            .filter(|(n, _)| n == "dxgi")
            .count(),
        1
    );
}

#[tokio::test]
async fn test_fixup_env_dll_overrides_fill_only() {
    let runner = WineTkgRunner;
    let mut ctx = mock_context();
    // Standalone regardless of host Steam.
    ctx.launcher_config.steam_wine_policy = crate::core::models::SteamWinePolicy::Disabled;
    ctx.game_fixups = crate::launch::fixups::GameFixups {
        env: vec![(
            "WINEDLLOVERRIDES".to_string(),
            "steamclient=b;xlive=n".to_string(),
        )],
        dll_overrides: vec![],
    };
    let env = runner.build_env(&ctx).await.unwrap();
    let merged = env.get("WINEDLLOVERRIDES").unwrap();
    // Computed stub wins; xlive added.
    assert_eq!(
        crate::core::dll_overrides::dll_override_mode(merged, "steamclient").as_deref(),
        Some("n"),
        "{merged}"
    );
    assert_eq!(
        crate::core::dll_overrides::dll_override_mode(merged, "xlive").as_deref(),
        Some("n"),
        "{merged}"
    );
    assert!(merged.contains("lsteamclient="), "{merged}");
}

#[tokio::test]
async fn test_resolver_entry_replaces_policy_entry() {
    use crate::core::models::{GraphicsBackendPolicy, UserAppConfig};
    use crate::launch::dll_provider_resolver::{DllProvider, DllResolution};
    let runner = WineTkgRunner;
    let mut ctx = mock_context();
    let mut user = UserAppConfig::default();
    user.graphics_layers.graphics_backend_policy = GraphicsBackendPolicy::WineD3D;
    ctx.user_config = Some(user);
    ctx.dll_resolutions = vec![DllResolution {
        name: "d3d11".to_string(),
        chosen_provider: DllProvider::GameLocal,
        chosen_path: None,
        fallback_reason: None,
        candidates: Vec::new(),
    }];
    let env = runner.build_env(&ctx).await.unwrap();
    let overrides = env.get("WINEDLLOVERRIDES").unwrap();
    let d3d11: Vec<_> = crate::core::dll_overrides::dll_override_entries(overrides)
        .into_iter()
        .filter(|(n, _)| n == "d3d11")
        .collect();
    assert_eq!(
        d3d11,
        vec![("d3d11".to_string(), "n".to_string())],
        "{overrides}"
    );
    assert!(!overrides.starts_with(';'));
}

#[tokio::test]
async fn test_compat_data_path_follows_game_library() {
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("A");
    let b = tmp.path().join("B");
    std::fs::create_dir_all(a.join("steamapps")).unwrap();
    std::fs::write(
        a.join("steamapps/libraryfolders.vdf"),
        format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
            b.display()
        ),
    )
    .unwrap();
    // Unlikely real app id.
    let app_id = 3_999_999_919;
    std::fs::create_dir_all(b.join("steamapps")).unwrap();
    std::fs::write(b.join(format!("steamapps/appmanifest_{app_id}.acf")), "").unwrap();

    let mut ctx = mock_context();
    ctx.app.app_id = app_id;
    ctx.launcher_config.steam_library_path = a.to_string_lossy().into_owned();
    let env = WineTkgRunner.build_env(&ctx).await.unwrap();
    let compat = env.get("STEAM_COMPAT_DATA_PATH").unwrap();
    assert_eq!(
        PathBuf::from(compat),
        b.join(format!("steamapps/compatdata/{app_id}"))
    );
}

#[tokio::test]
async fn test_wine_tkg_runner_stubs() {
    // We can only test stubs that don't hit the filesystem hard or expect real Proton/Wine
    let runner = WineTkgRunner;
    let ctx = mock_context();

    // build_env should succeed without real filesystem
    let env = runner.build_env(&ctx).await.unwrap();
    assert_eq!(env.get("SteamAppId").unwrap(), "123");
}

#[tokio::test]
async fn umu_user_env_overrides_protonpath() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = mock_context();
    ctx.app.install_path = Some(tmp.path().to_string_lossy().into_owned());
    ctx.use_umu = true;
    ctx.umu_run = Some(PathBuf::from("/usr/bin/umu-run"));
    ctx.umu_env = vec![("PROTONPATH".to_string(), "GE-Proton".to_string())];

    let spec = WineTkgRunner.build_command(&ctx).await.unwrap();

    assert_eq!(spec.env["PROTONPATH"], "GE-Proton");
    assert_eq!(spec.env["GAMEID"], format!("umu-{}", ctx.app.app_id));
}
