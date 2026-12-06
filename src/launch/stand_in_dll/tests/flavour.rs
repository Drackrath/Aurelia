use super::*;

#[test]
fn bare_wine_gets_the_dll_on_linux() {
    for program in ["/opt/wine/bin/wine", "/usr/bin/wine64"] {
        assert_eq!(wine_flavour(false, Path::new(program)), Flavour::Dll);
    }
}

#[test]
fn proton_and_umu_keep_the_so_on_linux() {
    for program in ["/p/GE-Proton9/proton", "/usr/bin/umu-run", ""] {
        assert_eq!(wine_flavour(false, Path::new(program)), Flavour::So);
    }
}

#[test]
fn every_wine_launch_on_macos_gets_the_dll() {
    for program in ["/Applications/Wine.app/wine", "/x/proton", ""] {
        assert_eq!(wine_flavour(true, Path::new(program)), Flavour::Dll);
    }
}

#[test]
fn runner_and_os_pick_the_flavour() {
    let wine = spec("/opt/wine/bin/wine", &["/g/game.exe"]);
    let proton = spec("/p/proton", &["run", "/g/game.exe"]);
    let native = spec("/g/game", &[]);
    assert_eq!(flavour_for(false, "Wine-TKG", &wine), Some(Flavour::Dll));
    assert_eq!(flavour_for(false, "Wine-TKG", &proton), Some(Flavour::So));
    assert_eq!(flavour_for(false, "Native", &native), Some(Flavour::So));
    assert_eq!(flavour_for(true, "Wine-TKG", &wine), Some(Flavour::Dll));
    // Native macOS games stay excluded.
    assert_eq!(flavour_for(true, "Native", &native), None);
    assert_eq!(flavour_for(false, "Luxtorpeda", &native), None);
}

#[test]
fn macos_allows_only_windows_builds() {
    assert!(target_supported(false, false));
    assert!(target_supported(false, true));
    assert!(target_supported(true, true));
    assert!(!target_supported(true, false));
}

#[test]
fn configured_flavour_reads_the_runner() {
    let root = tempfile::tempdir().unwrap();
    let wine = root.path().join("wine-tkg");
    std::fs::create_dir_all(wine.join("bin")).unwrap();
    std::fs::write(wine.join("bin/wine"), b"").unwrap();
    let proton = root.path().join("GE-Proton");
    std::fs::create_dir_all(&proton).unwrap();
    std::fs::write(proton.join("proton"), b"").unwrap();
    let mut config = crate::core::config::LauncherConfig {
        proton_version: wine.to_string_lossy().into_owned(),
        steam_library_path: root.path().to_string_lossy().into_owned(),
        ..Default::default()
    };
    let macos = cfg!(target_os = "macos");
    assert_eq!(configured_flavour(&config, 10), Flavour::Dll);
    config.proton_version = proton.to_string_lossy().into_owned();
    let expect = if macos { Flavour::Dll } else { Flavour::So };
    assert_eq!(configured_flavour(&config, 10), expect);
    // Per-game runner wins.
    config.game_configs.insert(
        10,
        crate::core::config::GameConfig {
            forced_proton_version: Some(wine.to_string_lossy().into_owned()),
            ..Default::default()
        },
    );
    assert_eq!(configured_flavour(&config, 10), Flavour::Dll);
}
