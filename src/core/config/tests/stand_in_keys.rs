use super::super::*;

#[test]
fn pre_rename_stand_in_keys_still_load() {
    let renames = [
        ("aureliaworks", "steamworks_client", serde_json::json!(true)),
        (
            "aureliaworks_auto",
            "steamworks_client_auto",
            serde_json::json!(true),
        ),
        (
            "aureliaworks_steam_install",
            "steamworks_steam_install",
            serde_json::json!("host"),
        ),
        (
            "aureliaworks_ticket_check",
            "steamworks_ticket_check",
            serde_json::json!(false),
        ),
        (
            "aureliaworks_path",
            "steamworks_client_path",
            serde_json::json!("/x"),
        ),
        (
            "aureliaworks_allowed_protected",
            "steamworks_allowed_protected",
            serde_json::json!([730]),
        ),
        (
            "aureliaworks_cloud_write",
            "steamworks_cloud_write",
            serde_json::json!(false),
        ),
        (
            "aureliaworks_stats_writes",
            "steamworks_stats_writes",
            serde_json::json!(true),
        ),
        (
            "aureliaworks_workshop_publish",
            "steamworks_workshop_publish",
            serde_json::json!(true),
        ),
    ];
    let mut value = serde_json::to_value(LauncherConfig::default()).unwrap();
    let obj = value.as_object_mut().unwrap();
    for (new, old, v) in &renames {
        assert!(obj.remove(*new).is_some(), "{new} serialized");
        obj.insert((*old).into(), v.clone());
    }
    let c: LauncherConfig = serde_json::from_value(value).unwrap();
    assert!(c.aureliaworks && c.aureliaworks_auto);
    assert_eq!(
        c.aureliaworks_steam_install,
        crate::core::models::StandInSteamInstall::Host
    );
    assert!(!c.aureliaworks_ticket_check);
    assert_eq!(c.aureliaworks_path.as_deref(), Some("/x"));
    assert_eq!(c.aureliaworks_allowed_protected, vec![730]);
    assert!(!c.aureliaworks_cloud_write && c.aureliaworks_stats_writes);
    assert!(c.aureliaworks_workshop_publish);
    // Saved again: new names only.
    let saved = serde_json::to_value(&c).unwrap();
    assert!(saved.get("steamworks_client").is_none());
    assert_eq!(saved["aureliaworks"], serde_json::json!(true));
}

#[test]
fn old_and_new_key_together_new_wins() {
    let mut value = serde_json::to_value(LauncherConfig::default()).unwrap();
    let obj = value.as_object_mut().unwrap();
    obj.insert("aureliaworks".into(), serde_json::json!(true));
    obj.insert("steamworks_client".into(), serde_json::json!(false));
    obj.insert("steamworks_cloud_write".into(), serde_json::json!(false));
    obj.remove("aureliaworks_cloud_write");
    let c = parse_launcher_config(&value.to_string()).unwrap();
    assert!(c.aureliaworks, "new key wins");
    assert!(!c.aureliaworks_cloud_write, "old alone still read");
    assert!(
        serde_json::from_value::<LauncherConfig>(value).is_err(),
        "plain serde clashes"
    );
}

#[cfg(unix)]
#[test]
fn stand_in_path_follows_the_moved_folder() {
    let base = tempfile::tempdir().unwrap();
    let old = base.path().join("steamworks/sdk64/steamclient.so");
    let mut c = LauncherConfig {
        aureliaworks_path: Some(old.to_string_lossy().into_owned()),
        ..LauncherConfig::default()
    };
    // Old folder still there: unchanged.
    std::fs::create_dir_all(base.path().join("steamworks")).unwrap();
    remap_stand_in_path(&mut c, base.path());
    assert_eq!(c.aureliaworks_path.as_deref(), Some(old.to_str().unwrap()));
    std::fs::remove_dir_all(base.path().join("steamworks")).unwrap();
    remap_stand_in_path(&mut c, base.path());
    let new = base.path().join("aureliaworks/sdk64/steamclient.so");
    assert_eq!(c.aureliaworks_path.as_deref(), Some(new.to_str().unwrap()));
    let mut other = LauncherConfig {
        aureliaworks_path: Some("/opt/lib.so".into()),
        ..LauncherConfig::default()
    };
    remap_stand_in_path(&mut other, base.path());
    assert_eq!(other.aureliaworks_path.as_deref(), Some("/opt/lib.so"));
}

#[test]
fn recommended_switches_default_on() {
    let mut value = serde_json::to_value(LauncherConfig::default()).unwrap();
    let obj = value.as_object_mut().unwrap();
    for key in [
        "aureliaworks_ticket_check",
        "aureliaworks_stats_writes",
        "aureliaworks_cloud_write",
        "aureliaworks_workshop_publish",
    ] {
        let default = obj.remove(key);
        assert_eq!(default, Some(serde_json::json!(true)), "{key}");
    }
    let c = parse_launcher_config(&value.to_string()).unwrap();
    assert!(c.aureliaworks_ticket_check && c.aureliaworks_stats_writes);
    assert!(c.aureliaworks_cloud_write && c.aureliaworks_workshop_publish);
}
