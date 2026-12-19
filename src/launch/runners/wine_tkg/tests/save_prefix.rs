use super::super::save_prefix::{SavePrefixRequest, launch_save_prefix, runner_prefix};
use super::super::*;
use super::build_env::mock_context;
use crate::core::config::{GameConfig, GameRunner};
use crate::core::models::SteamPrefixMode;
use crate::core::runner::RunnerKind;

/// Runner tree holding one marker file.
fn runner(root: &Path, name: &str, marker: &str) -> String {
    let file = root.join(name).join(marker);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "").unwrap();
    root.join(name).to_string_lossy().into_owned()
}

/// Context with its library in `root`.
fn context(root: &Path, proton: String) -> LaunchContext {
    let mut ctx = mock_context();
    // Unlikely real app id.
    ctx.app.app_id = 3_999_999_918;
    ctx.app.install_path = None;
    ctx.launcher_config.steam_library_path = root.to_string_lossy().into_owned();
    ctx.proton_path = Some(proton);
    ctx
}

fn resolved(ctx: &LaunchContext) -> PathBuf {
    launch_save_prefix(&SavePrefixRequest {
        config: &ctx.launcher_config,
        app_id: ctx.app.app_id,
        install_path: None,
        user_config: ctx.user_config.as_ref(),
        proton: ctx.proton_path.as_deref().unwrap(),
        steam_enabled: ctx.steam_enabled,
        umu: ctx.use_umu,
        umu_env: &ctx.umu_env,
    })
}

/// Variable the runner really exports.
async fn exported(ctx: &LaunchContext, key: &str) -> PathBuf {
    let mut ctx_env = mock_context();
    ctx_env.app.app_id = ctx.app.app_id;
    ctx_env.launcher_config = ctx.launcher_config.clone();
    ctx_env.proton_path = ctx.proton_path.clone();
    PathBuf::from(&WineTkgRunner.build_env(&ctx_env).await.unwrap()[key])
}

#[tokio::test]
async fn first_proton_launch_uses_compatdata() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(tmp.path(), runner(tmp.path(), "P", "proton"));
    let got = resolved(&ctx);
    assert_eq!(
        got,
        exported(&ctx, "STEAM_COMPAT_DATA_PATH").await.join("pfx")
    );
    assert!(got.starts_with(tmp.path()));
}

#[tokio::test]
async fn umu_uses_wineprefix_even_with_compatdata() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = context(tmp.path(), runner(tmp.path(), "P", "proton"));
    let compat = resolved(&ctx);
    std::fs::create_dir_all(compat.join("drive_c")).unwrap();
    ctx.use_umu = true;
    let got = resolved(&ctx);
    assert_eq!(got, exported(&ctx, "WINEPREFIX").await);
    assert_ne!(got, compat);

    ctx.umu_env = vec![("WINEPREFIX".to_string(), "/custom".to_string())];
    assert_eq!(resolved(&ctx), PathBuf::from("/custom"));
}

#[test]
fn shared_inwine_steam_uses_the_master_prefix() {
    let master = PathBuf::from("/cfg/master_steam_prefix/pfx");
    let layout = SteamLayout {
        library_root: PathBuf::from("/games"),
        steam_mode: SteamMode::InWineSteam,
        steam_mode_source: "test",
        steam_prefix_mode: SteamPrefixMode::Shared,
        compat_data_path: game_compat_data_path(
            Path::new("/games"),
            123,
            SteamMode::InWineSteam,
            SteamPrefixMode::Shared,
            &master,
        ),
        game_prefix: master.clone(),
        stand_in: None,
    };
    assert_eq!(runner_prefix(&layout, RunnerKind::Proton), master);
}

#[tokio::test]
async fn forced_runner_beats_the_requested_one() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = context(tmp.path(), runner(tmp.path(), "P", "proton"));
    let forced = GameConfig {
        forced_proton_version: Some(runner(tmp.path(), "W", "bin/wine")),
        ..Default::default()
    };
    ctx.launcher_config
        .game_configs
        .insert(ctx.app.app_id, forced);
    assert_eq!(resolved(&ctx), exported(&ctx, "WINEPREFIX").await);
}

#[test]
fn proton_script_path_counts_as_proton() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = runner(tmp.path(), "P", "proton");
    let by_dir = resolved(&context(tmp.path(), dir.clone()));
    let by_script = resolved(&context(tmp.path(), format!("{dir}/proton")));
    assert_eq!(by_dir, by_script);
}

#[test]
fn unknown_runner_trusts_an_existing_proton_prefix() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(tmp.path(), "no-such-runner-anywhere".to_string());
    let before = resolved(&ctx);
    let pfx = tmp.path().join("steamapps/compatdata/3999999918/pfx");
    assert_ne!(before, pfx);
    std::fs::create_dir_all(pfx.join("drive_c")).unwrap();
    assert_eq!(resolved(&ctx), pfx);
}

#[test]
fn umu_pin_needs_the_feature_enabled() {
    let mut config = crate::core::config::LauncherConfig::default();
    let pin = GameConfig {
        runner: GameRunner::Umu,
        ..Default::default()
    };
    config.game_configs.insert(5, pin);
    assert!(!crate::compat::umu::pinned(&config, 5));
    config.umu_enabled = true;
    assert_eq!(
        crate::compat::umu::pinned(&config, 5),
        cfg!(target_os = "linux")
    );
    assert!(!crate::compat::umu::pinned(&config, 6));
}

#[cfg(target_os = "linux")]
#[test]
fn in_wine_stand_in_moves_both_prefixes() {
    use crate::core::models::{StandInSteamInstall, UserAppConfig};
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = context(tmp.path(), runner(tmp.path(), "P", "proton"));
    let plain = resolved(&ctx);
    ctx.launcher_config.aureliaworks = true;
    ctx.user_config = Some(UserAppConfig {
        stand_in_steam_install: Some(StandInSteamInstall::InWine),
        ..Default::default()
    });
    let master = crate::core::steam_host::get_master_steam_config().wine_prefix;
    let ready = crate::launch::stand_in_install::in_wine_ready(&master);
    // Without in-Wine Steam the launch refuses.
    assert_eq!(resolved(&ctx), if ready { master } else { plain });
}
