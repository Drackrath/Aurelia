use super::super::*;
use crate::core::config::{GameConfig, LauncherConfig};
use crate::launch::runners::CommandSpec;
use crate::steam_client::LaunchInfo;

fn ctx_with(target: LaunchTarget, choice: RuntimeChoice, global: bool) -> PipelineContext {
    let mut ctx = PipelineContext::new(70);
    ctx.launch_info = Some(LaunchInfo {
        app_id: 70,
        id: "0".into(),
        description: "Half-Life".into(),
        executable: "hl.sh".into(),
        arguments: String::new(),
        workingdir: None,
        target,
    });
    let mut config = LauncherConfig {
        linux_runtime: global,
        ..Default::default()
    };
    config.game_configs.insert(
        70,
        GameConfig {
            linux_runtime: choice,
            ..Default::default()
        },
    );
    ctx.launcher_config = Some(config);
    ctx
}

#[test]
fn proton_run_becomes_waitforexitandrun() {
    let mut spec = CommandSpec {
        args: vec!["run".to_string(), "game.exe".to_string()],
        ..Default::default()
    };
    wait_for_proton(&mut spec);
    assert_eq!(spec.args, vec!["waitforexitandrun", "game.exe"]);

    // Only the leading verb changes.
    let mut spec = CommandSpec {
        args: vec!["game.exe".to_string(), "run".to_string()],
        ..Default::default()
    };
    wait_for_proton(&mut spec);
    assert_eq!(spec.args, vec!["game.exe", "run"]);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn none_choice_keeps_native_on_host() {
    let mut ctx = ctx_with(LaunchTarget::NativeLinux, RuntimeChoice::None, true);
    ResolveLinuxRuntimeStage.execute(&mut ctx).await.unwrap();
    assert!(ctx.linux_runtime.is_none());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn global_off_keeps_native_on_host() {
    let mut ctx = ctx_with(LaunchTarget::NativeLinux, RuntimeChoice::Auto, false);
    ResolveLinuxRuntimeStage.execute(&mut ctx).await.unwrap();
    assert!(ctx.linux_runtime.is_none());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn umu_launch_is_never_wrapped() {
    let mut ctx = ctx_with(LaunchTarget::NativeLinux, RuntimeChoice::Sniper, true);
    ctx.use_umu = true;
    ResolveLinuxRuntimeStage.execute(&mut ctx).await.unwrap();
    assert!(ctx.linux_runtime.is_none());
}

#[test]
fn missing_explicit_runtime_is_an_error() {
    let err = find(Runtime::Sniper, true, &[]).unwrap_err();
    assert!(err.to_string().contains("aurelia install 1628350"), "{err}");
}

#[test]
fn missing_auto_runtime_falls_back() {
    assert_eq!(find(Runtime::Sniper, false, &[]).unwrap(), None);
}

#[tokio::test]
async fn apply_wraps_resolved_native_command() {
    let mut ctx = ctx_with(LaunchTarget::NativeLinux, RuntimeChoice::Auto, true);
    ctx.linux_runtime = Some(Located {
        runtime: Runtime::Sniper,
        entry_point: PathBuf::from("/rt/SteamLinuxRuntime_sniper/_v2-entry-point"),
        scout_entry: None,
        tool_dirs: vec![PathBuf::from("/rt/SteamLinuxRuntime_sniper")],
    });
    ctx.command_spec = Some(CommandSpec {
        program: PathBuf::from("/games/game.x86_64"),
        args: vec!["-steam".to_string()],
        ..Default::default()
    });
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = seen.clone();
    ctx.on_runtime_event = Some(std::sync::Arc::new(move |event| {
        sink.lock().unwrap().push(event);
    }));

    ApplyLinuxRuntimeStage.execute(&mut ctx).await.unwrap();

    if cfg!(target_os = "linux") {
        assert_eq!(
            *seen.lock().unwrap(),
            vec![linux_runtime::RuntimeEvent::Applied(Runtime::Sniper)]
        );
    }

    let spec = ctx.command_spec.unwrap();
    if cfg!(target_os = "linux") {
        assert_eq!(
            spec.program,
            PathBuf::from("/rt/SteamLinuxRuntime_sniper/_v2-entry-point")
        );
        assert_eq!(
            spec.args,
            vec![
                "--verb=waitforexitandrun",
                "--",
                "/games/game.x86_64",
                "-steam"
            ]
        );
        assert_eq!(spec.env["STEAM_COMPAT_APP_ID"], "70");
    } else {
        assert_eq!(spec.program, PathBuf::from("/games/game.x86_64"));
    }
}
