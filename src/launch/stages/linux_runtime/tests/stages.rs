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

/// A luxtorpeda tool dir needing `require`.
fn luxtorpeda_tool(require: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("luxtorpeda");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("toolmanifest.vdf"),
        format!(
            "\"manifest\"\n{{\n  \"commandline\" \"/luxtorpeda.sh %verb%\"\n  \
             \"require_tool_appid\" \"{require}\"\n}}\n"
        ),
    )
    .unwrap();
    tmp
}

fn luxtorpeda_ctx(tool: &std::path::Path, choice: RuntimeChoice) -> PipelineContext {
    let mut ctx = ctx_with(LaunchTarget::WindowsProton, choice, true);
    ctx.runner = Some(Box::new(crate::launch::runners::LuxtorpedaRunner));
    ctx.command_spec = Some(CommandSpec {
        program: tool.join("luxtorpeda/luxtorpeda.sh"),
        args: vec!["run".to_string(), "game.exe".to_string()],
        ..Default::default()
    });
    ctx
}

#[tokio::test]
async fn luxtorpeda_uses_its_toolmanifest_runtime() {
    let tool = luxtorpeda_tool("1628350");
    let ctx = luxtorpeda_ctx(tool.path(), RuntimeChoice::Auto);
    let (runtime, root) = tool_runtime(&ctx).await.unwrap();
    assert_eq!(runtime, Runtime::Sniper);
    assert_eq!(root, tool.path().join("luxtorpeda"));
}

#[tokio::test]
async fn luxtorpeda_none_choice_stays_on_host() {
    let tool = luxtorpeda_tool("1628350");
    let ctx = luxtorpeda_ctx(tool.path(), RuntimeChoice::None);
    assert_eq!(tool_runtime(&ctx).await.err(), Some(None));
}

#[tokio::test]
async fn luxtorpeda_without_requirement_stays_on_host() {
    let tool = luxtorpeda_tool("");
    let ctx = luxtorpeda_ctx(tool.path(), RuntimeChoice::Auto);
    assert_eq!(tool_runtime(&ctx).await.err(), Some(None));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn luxtorpeda_skips_native_runtime_pick() {
    let tool = luxtorpeda_tool("1628350");
    let mut ctx = luxtorpeda_ctx(tool.path(), RuntimeChoice::Sniper);
    ctx.launch_info.as_mut().unwrap().target = LaunchTarget::NativeLinux;
    ResolveLinuxRuntimeStage.execute(&mut ctx).await.unwrap();
    assert!(ctx.linux_runtime.is_none());
}

#[test]
fn tool_root_finds_nested_entry() {
    let tool = luxtorpeda_tool("1628350");
    let root = tool.path().join("luxtorpeda");
    assert_eq!(tool_root(&root.join("bin/luxtorpeda")), Some(root.clone()));
    assert_eq!(tool_root(&root.join("luxtorpeda.sh")), Some(root));
    assert_eq!(tool_root(std::path::Path::new("/nowhere/x")), None);
}

/// A Wine launch of `program`.
fn wine_ctx(program: &str, choice: RuntimeChoice, global: bool) -> PipelineContext {
    let mut ctx = ctx_with(LaunchTarget::WindowsProton, choice, global);
    ctx.command_spec = Some(CommandSpec {
        program: PathBuf::from(program),
        args: vec!["run".to_string(), "game.exe".to_string()],
        ..Default::default()
    });
    ctx
}

#[tokio::test]
async fn wine_launch_names_why_it_runs_on_host() {
    let ctx = wine_ctx("/opt/wine-tkg/bin/wine", RuntimeChoice::Auto, true);
    assert_eq!(
        tool_runtime(&ctx).await.err(),
        Some(Some("runner-not-proton"))
    );

    let ctx = wine_ctx("/tools/GE-Proton/proton", RuntimeChoice::None, true);
    assert_eq!(tool_runtime(&ctx).await.err(), Some(Some("disabled")));

    let ctx = wine_ctx("/tools/GE-Proton/proton", RuntimeChoice::Auto, false);
    assert_eq!(tool_runtime(&ctx).await.err(), Some(Some("disabled")));

    // No toolmanifest next to it.
    let ctx = wine_ctx("/nonexistent/proton", RuntimeChoice::Auto, true);
    assert_eq!(
        tool_runtime(&ctx).await.err(),
        Some(Some("no-toolmanifest"))
    );
}

#[tokio::test]
async fn native_launch_has_no_host_reason() {
    let mut ctx = ctx_with(LaunchTarget::NativeLinux, RuntimeChoice::Auto, true);
    ctx.command_spec = Some(CommandSpec {
        program: PathBuf::from("/games/game.x86_64"),
        ..Default::default()
    });
    assert_eq!(tool_runtime(&ctx).await.err(), Some(None));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn apply_reports_host_run() {
    let mut ctx = wine_ctx("/opt/wine-tkg/bin/wine", RuntimeChoice::Auto, true);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = seen.clone();
    ctx.on_runtime_event = Some(std::sync::Arc::new(move |event| {
        sink.lock().unwrap().push(event);
    }));
    ApplyLinuxRuntimeStage.execute(&mut ctx).await.unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec![linux_runtime::RuntimeEvent::Host {
            reason: "runner-not-proton"
        }]
    );
    assert_eq!(
        ctx.command_spec.unwrap().program,
        PathBuf::from("/opt/wine-tkg/bin/wine")
    );
}
