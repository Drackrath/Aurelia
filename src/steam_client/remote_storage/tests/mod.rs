use super::*;

#[test]
fn writes_are_on_by_default() {
    let config = LauncherConfig::default();
    let info = remote_storage_info(&config, 76_561_197_960_287_930, 480).unwrap();
    assert!(info.enabled);
    assert!(info.writable);
    assert!(info.remote_dir.ends_with("userdata/22202/480/remote"));
}

#[test]
fn uploads_need_stand_in_and_switch() {
    let mut config = LauncherConfig {
        aureliaworks: false,
        aureliaworks_auto: false,
        ..LauncherConfig::default()
    };
    assert!(!stand_in_cloud_writes(&config));
    config.aureliaworks = true;
    assert!(stand_in_cloud_writes(&config));
    config.aureliaworks_cloud_write = false;
    assert!(!stand_in_cloud_writes(&config));
}

#[test]
fn writes_need_cloud_sync_too() {
    let mut config = LauncherConfig {
        aureliaworks_cloud_write: true,
        ..LauncherConfig::default()
    };
    assert!(remote_storage_info(&config, 1, 1).unwrap().writable);
    config.enable_cloud_sync = false;
    let info = remote_storage_info(&config, 1, 1).unwrap();
    assert!(!info.enabled && !info.writable);
}
