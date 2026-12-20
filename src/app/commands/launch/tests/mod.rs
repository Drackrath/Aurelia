use super::*;

#[test]
fn mac_proton_runs_standalone() {
    let mode = mac_steam_mode(None, true).unwrap();
    assert!(matches!(mode, SteamModeArg::None));
    let mode = mac_steam_mode(Some(SteamModeArg::None), true).unwrap();
    assert!(matches!(mode, SteamModeArg::None));
}

#[test]
fn mac_defaults_to_steam_in_wine() {
    for mode in [None, Some(SteamModeArg::Wine)] {
        let mode = mac_steam_mode(mode, false).unwrap();
        assert!(matches!(mode, SteamModeArg::Wine));
    }
    let mode = mac_steam_mode(Some(SteamModeArg::None), false).unwrap();
    assert!(matches!(mode, SteamModeArg::None));
}

#[test]
fn mac_refuses_modes_that_cannot_work() {
    let err = mac_steam_mode(Some(SteamModeArg::Wine), true)
        .err()
        .unwrap();
    assert!(err.to_string().contains("--proton"), "{err}");
    for proton in [false, true] {
        let err = mac_steam_mode(Some(SteamModeArg::Host), proton);
        assert!(err.err().unwrap().to_string().contains("standalone"));
    }
}

#[test]
fn mac_lists_standalone_but_not_host() {
    assert!(mac_launch_target("windows-standalone"));
    assert!(mac_launch_target("windows-wine") && mac_launch_target("macos-host"));
    assert!(!mac_launch_target("windows-host"));
}
