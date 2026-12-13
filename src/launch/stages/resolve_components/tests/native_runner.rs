use super::super::*;
use crate::core::models::{LibraryGame, UserAppConfig};
use crate::steam_client::{LaunchInfo, LaunchTarget};

#[tokio::test]
async fn native_runner_leaves_launch_options_to_their_stage() {
    let user_config = UserAppConfig {
        launch_options: "-fullscreen --skip-intro".to_string(),
        ..Default::default()
    };

    let ctx = LaunchContext {
        app: LibraryGame {
            app_id: 123,
            name: "Test".to_string(),
            install_path: Some("/tmp/game".to_string()),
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
        },
        launch_info: LaunchInfo {
            app_id: 123,
            id: "0".into(),
            description: "Test".into(),
            executable: "game.bin".into(),
            arguments: "-v".into(),
            workingdir: None,
            target: LaunchTarget::NativeLinux,
        },
        launcher_config: crate::core::config::LauncherConfig::default(),
        user_config: Some(user_config),
        proton_path: None,
        steam_enabled: false,
        use_umu: false,
        umu_run: None,
        umu_env: Vec::new(),
        linux_runtime: None,
        target_architecture: Default::default(),
        dll_resolutions: Vec::new(),
        game_fixups: Default::default(),
        verification_ptr: std::ptr::null_mut(),
    };

    let spec = NativeRunner.build_command(&ctx).await.unwrap();
    // UserLaunchOptionsStage adds them later.
    assert_eq!(spec.args, vec!["-v"]);
}

#[tokio::test]
async fn resolve_components_runs_mac_builds_natively() {
    let mut ctx = PipelineContext::new(2379780);
    ctx.launch_info = Some(LaunchInfo {
        app_id: 2379780,
        id: "0".into(),
        description: "Balatro".into(),
        executable: "Balatro.app".into(),
        arguments: String::new(),
        workingdir: None,
        target: LaunchTarget::NativeMacos,
    });

    ResolveComponentsStage.execute(&mut ctx).await.unwrap();

    assert_eq!(
        ctx.runner.map(|r| r.name().to_string()).as_deref(),
        Some("Native")
    );
}

/// A native context for umu tests.
#[cfg(target_os = "linux")]
fn umu_context(install: &Path, executable: &str) -> LaunchContext {
    LaunchContext {
        app: LibraryGame {
            app_id: 70,
            name: "Half-Life".to_string(),
            install_path: Some(install.to_string_lossy().into_owned()),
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
        },
        launch_info: LaunchInfo {
            app_id: 70,
            id: "0".into(),
            description: "Half-Life".into(),
            executable: executable.into(),
            arguments: "-steam".into(),
            workingdir: None,
            target: LaunchTarget::NativeLinux,
        },
        launcher_config: crate::core::config::LauncherConfig::default(),
        user_config: None,
        proton_path: None,
        steam_enabled: false,
        use_umu: true,
        umu_run: Some(PathBuf::from("/opt/umu/umu_run.py")),
        umu_env: Vec::new(),
        linux_runtime: None,
        target_architecture: Default::default(),
        dll_resolutions: Vec::new(),
        game_fixups: Default::default(),
        verification_ptr: std::ptr::null_mut(),
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn umu_wraps_native_game_in_sniper() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("game.x86_64"), b"\x7fELF\x02").unwrap();
    let ctx = umu_context(tmp.path(), "game.x86_64");

    let spec = NativeRunner.build_command(&ctx).await.unwrap();

    assert_eq!(spec.program, PathBuf::from("/opt/umu/umu_run.py"));
    let game = tmp
        .path()
        .join("game.x86_64")
        .to_string_lossy()
        .into_owned();
    assert_eq!(spec.args, vec![game, "-steam".to_string()]);
    assert_eq!(spec.env["PROTONPATH"], "umu-sniper");
    assert_eq!(spec.env["GAMEID"], "umu-70");
    assert_eq!(
        spec.env["STEAM_COMPAT_INSTALL_PATH"],
        tmp.path().to_string_lossy()
    );
    // Scout libs come from the container.
    assert!(!spec.env.contains_key("LD_LIBRARY_PATH"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn umu_picks_scout_for_32_bit_game() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("hl.sh"), b"#!/bin/sh\n").unwrap();
    std::fs::write(tmp.path().join("hl_linux"), b"\x7fELF\x01").unwrap();
    let ctx = umu_context(tmp.path(), "hl.sh");

    let spec = NativeRunner.build_command(&ctx).await.unwrap();

    assert_eq!(spec.env["PROTONPATH"], "umu-scout");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn umu_user_env_wins_for_native_game() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("game.x86_64"), b"\x7fELF\x02").unwrap();
    let mut ctx = umu_context(tmp.path(), "game.x86_64");
    ctx.umu_env = vec![
        ("PROTONPATH".to_string(), "umu-steamrt4".to_string()),
        ("GAMEID".to_string(), "umu-custom".to_string()),
        ("UMU_LOG".to_string(), "debug".to_string()),
    ];

    let spec = NativeRunner.build_command(&ctx).await.unwrap();

    assert_eq!(spec.env["PROTONPATH"], "umu-steamrt4");
    assert_eq!(spec.env["GAMEID"], "umu-custom");
    assert_eq!(spec.env["UMU_LOG"], "debug");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn umu_run_flag_needs_no_enabled_plugin() {
    let tmp = tempfile::tempdir().unwrap();
    let umu = tmp.path().join("umu_run.py");
    std::fs::write(&umu, b"#!/bin/sh\n").unwrap();
    let mut ctx = PipelineContext::new(70);
    ctx.launch_info = Some(LaunchInfo {
        app_id: 70,
        id: "0".into(),
        description: "Half-Life".into(),
        executable: "hl.sh".into(),
        arguments: String::new(),
        workingdir: None,
        target: LaunchTarget::NativeLinux,
    });
    // umu_enabled stays false here.
    ctx.launcher_config = Some(crate::core::config::LauncherConfig::default());
    ctx.umu_request.run = Some(umu.clone());

    ResolveComponentsStage.execute(&mut ctx).await.unwrap();

    assert!(ctx.use_umu);
    assert_eq!(ctx.umu_run, Some(umu));
}
