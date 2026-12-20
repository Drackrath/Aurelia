use super::*;

mod flavour;
mod registry;

fn spec(program: &str, args: &[&str]) -> CommandSpec {
    CommandSpec {
        program: PathBuf::from(program),
        args: args.iter().map(|a| a.to_string()).collect(),
        ..CommandSpec::default()
    }
}

#[test]
fn env_names_match_the_dll_contract() {
    assert_eq!(DAEMON_TCP_ENV, "AURELIAWORKS_DAEMON_TCP");
    assert_eq!(TOKEN_ENV, "AURELIAWORKS_TOKEN");
}

#[test]
fn dos_path_uses_drive_z() {
    assert_eq!(
        dos_path(Path::new("/home/u/Games/x/game.exe")),
        r"Z:\home\u\Games\x\game.exe"
    );
}

#[test]
fn host_wraps_the_game_command() {
    let args: Vec<String> = ["/g/game.exe", "-windowed"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let wrapped = wrap_with_host(&args).unwrap();
    assert_eq!(
        wrapped,
        vec![
            r"C:\aureliaworks\aureliaworks-host.exe".to_string(),
            r"Z:\g\game.exe".to_string(),
            "-windowed".to_string(),
        ]
    );
    // Windows paths pass through.
    let win = vec![r"C:\games\a.exe".to_string()];
    assert_eq!(wrap_with_host(&win).unwrap()[1], r"C:\games\a.exe");
    // URLs and empty commands stay.
    let url = vec!["start".to_string(), "https://x".to_string()];
    assert_eq!(wrap_with_host(&url), None);
    assert_eq!(wrap_with_host(&[]), None);
}

#[test]
fn copy_into_prefix_installs_and_clears_stale() {
    let src = tempfile::tempdir().unwrap();
    let prefix = tempfile::tempdir().unwrap();
    let dll = src.path().join("a.dll");
    std::fs::write(&dll, b"MZ64").unwrap();
    let stale = prefix.path().join(PREFIX_DIR).join("steamclient.dll");
    std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
    std::fs::write(&stale, b"old").unwrap();
    let libs = WineLibs {
        win64: Some(dll),
        ..WineLibs::default()
    };
    let dir = copy_into_prefix(&libs, prefix.path()).unwrap();
    assert_eq!(dir, prefix.path().join("drive_c/aureliaworks"));
    assert_eq!(
        std::fs::read(dir.join("steamclient64.dll")).unwrap(),
        b"MZ64"
    );
    assert!(!stale.exists(), "32-bit copy left behind");
}

#[test]
fn resolve_wine_libs_needs_a_dll() {
    let dir = tempfile::tempdir().unwrap();
    let err = resolve_wine_libs(dir.path()).unwrap_err().to_string();
    assert!(err.contains("x86_64-pc-windows-gnu"), "{err}");
    assert!(err.contains("--path"), "{err}");
    assert!(err.contains("--install"), "{err}");
}

#[test]
fn resolve_wine_libs_checks_hashes() {
    use crate::launch::stand_in_lib::{Resolved, install};
    use crate::launch::stand_in_pe::tests::pe_fixture;
    let src = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir().unwrap();
    let file = src.path().join("steamclient.dll");
    std::fs::write(&file, pe_fixture(0x8664, true, &["CreateInterface"])).unwrap();
    let found = Resolved {
        win64: Some(file),
        ..Resolved::default()
    };
    install(&found, dest.path()).unwrap();
    let libs = resolve_wine_libs(dest.path()).unwrap();
    assert!(libs.win64.is_some() && libs.win32.is_none() && libs.host.is_none());
    // Tampered copy refuses.
    std::fs::write(dest.path().join("win64/steamclient64.dll"), b"MZ").unwrap();
    assert!(resolve_wine_libs(dest.path()).is_err());
}

#[test]
fn lease_debug_hides_the_token() {
    let lease = Lease::new("127.0.0.1:1".into(), "deadbeef".into(), Box::new(()));
    let shown = format!("{lease:?}");
    assert!(shown.contains("127.0.0.1:1"));
    assert!(!shown.contains("deadbeef"));
}
