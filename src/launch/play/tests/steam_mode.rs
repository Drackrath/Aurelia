use super::super::*;

#[test]
fn mac_proton_runs_standalone() {
    let mode = mac_steam_mode(None, true).unwrap();
    assert!(matches!(mode, SteamMode::None));
    let mode = mac_steam_mode(Some(SteamMode::None), true).unwrap();
    assert!(matches!(mode, SteamMode::None));
}

#[test]
fn mac_defaults_to_steam_in_wine() {
    for mode in [None, Some(SteamMode::Wine)] {
        let mode = mac_steam_mode(mode, false).unwrap();
        assert!(matches!(mode, SteamMode::Wine));
    }
    let mode = mac_steam_mode(Some(SteamMode::None), false).unwrap();
    assert!(matches!(mode, SteamMode::None));
}

#[test]
fn mac_refuses_modes_that_cannot_work() {
    let err = mac_steam_mode(Some(SteamMode::Wine), true).err().unwrap();
    assert!(err.to_string().contains("--proton"), "{err}");
    for proton in [false, true] {
        let err = mac_steam_mode(Some(SteamMode::Host), proton);
        assert!(err.err().unwrap().to_string().contains("standalone"));
    }
}
