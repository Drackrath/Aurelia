use super::super::*;

#[test]
fn each_plugin_has_its_own_settings() {
    let mut config = LauncherConfig {
        umu_enabled: false,
        luxtorpeda_enabled: false,
        ..Default::default()
    };
    *Plugin::Umu.fields(&mut config).0 = true;
    *Plugin::Luxtorpeda.fields(&mut config).1 = Some("/nowhere/lux".into());
    let umu = Plugin::Umu.status_in(config.clone());
    let lux = Plugin::Luxtorpeda.status_in(config);
    assert!(umu.enabled && !lux.enabled);
    assert_eq!(umu.custom_path, None);
    assert_eq!(lux.custom_path.as_deref(), Some("/nowhere/lux"));
    assert!(lux.installed.is_none());
}
