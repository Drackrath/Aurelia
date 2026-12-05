use super::super::*;
use crate::core::models::{StandInSteamInstall, SteamWinePolicy, UserAppConfig};
#[cfg(target_os = "linux")]
const STEAM: &str = "drive_c/Program Files (x86)/Steam";

fn on(install: StandInSteamInstall) -> crate::core::config::LauncherConfig {
    crate::core::config::LauncherConfig {
        aureliaworks: true,
        aureliaworks_steam_install: install,
        ..Default::default()
    }
}

#[cfg(target_os = "linux")]
#[test]
fn in_wine_uses_the_master_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let master = dir.path().join("master_steam_prefix/pfx");
    std::fs::create_dir_all(master.join(STEAM)).unwrap();
    let old = dir.path().join("lib/steamapps/compatdata/438100/pfx");
    std::fs::create_dir_all(old.join("drive_c/users/steamuser")).unwrap();
    let got = stand_in_save_prefix(
        &on(StandInSteamInstall::Auto),
        None,
        &old,
        Some(dir.path().join("Steam")),
        &master,
    );
    assert_eq!(got, Some(master));
}

#[cfg(target_os = "linux")]
#[test]
fn host_uses_the_compatdata_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let master = dir.path().join("master_steam_prefix/pfx");
    std::fs::create_dir_all(master.join(STEAM)).unwrap();
    let compat_pfx = dir.path().join("lib/steamapps/compatdata/438100/pfx");
    let per_game = UserAppConfig {
        stand_in_steam_install: Some(StandInSteamInstall::Host),
        ..Default::default()
    };
    let got = stand_in_save_prefix(
        &on(StandInSteamInstall::InWine),
        Some(&per_game),
        &compat_pfx,
        Some(dir.path().join("Steam")),
        &master,
    );
    assert_eq!(got, Some(compat_pfx));
}

#[test]
fn off_explicit_or_unresolvable_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    let master = dir.path().join("none/pfx");
    let pfx = dir.path().join("compat/pfx");
    let off = crate::core::config::LauncherConfig::default();
    assert_eq!(stand_in_save_prefix(&off, None, &pfx, None, &master), None);
    let runtime = UserAppConfig {
        steam_wine_policy: SteamWinePolicy::Enabled,
        ..Default::default()
    };
    let cfg = on(StandInSteamInstall::Host);
    let host = Some(dir.path().join("Steam"));
    assert_eq!(
        stand_in_save_prefix(&cfg, Some(&runtime), &pfx, host, &master),
        None
    );
    // Nothing installed: old rules.
    assert_eq!(stand_in_save_prefix(&cfg, None, &pfx, None, &master), None);
}
