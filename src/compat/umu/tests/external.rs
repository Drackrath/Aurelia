use super::super::*;

#[cfg(unix)]
fn write_exec(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[test]
fn custom_path_accepts_any_executable_name() {
    // Heroic ships `umu_run.py`.
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("umu_run.py");
    write_exec(&bin, 0o755);
    let inst = installed(Some(&bin)).unwrap();
    assert_eq!(inst.entry, bin);
    assert_eq!(inst.version, "custom");
}

#[cfg(unix)]
#[test]
fn path_lookup_finds_executable_umu_run() {
    let tmp = tempfile::tempdir().unwrap();
    write_exec(&tmp.path().join(ENTRY_NAME), 0o755);
    let inst = find_on_path(tmp.path().as_os_str()).unwrap();
    assert_eq!(inst.entry, tmp.path().join(ENTRY_NAME));
    assert_eq!(inst.version, "system");
}

#[cfg(unix)]
#[test]
fn path_lookup_skips_non_executable() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    write_exec(&first.path().join(ENTRY_NAME), 0o644);
    write_exec(&second.path().join(ENTRY_NAME), 0o755);
    let path = std::env::join_paths([first.path(), second.path()]).unwrap();
    let inst = find_on_path(&path).unwrap();
    assert_eq!(inst.entry, second.path().join(ENTRY_NAME));
}

#[cfg(unix)]
#[test]
fn path_lookup_ignores_relative_entries() {
    let tmp = tempfile::tempdir().unwrap();
    write_exec(&tmp.path().join(ENTRY_NAME), 0o755);
    // Relative to cwd, never trusted.
    assert!(find_on_path(std::ffi::OsStr::new("relative/bin")).is_none());
}

#[test]
fn parse_env_splits_on_first_equals() {
    assert_eq!(
        parse_env("PROTONPATH=umu-scout").unwrap(),
        ("PROTONPATH".to_string(), "umu-scout".to_string())
    );
    assert_eq!(
        parse_env("UMU_ARGS=a=b").unwrap(),
        ("UMU_ARGS".to_string(), "a=b".to_string())
    );
    assert_eq!(parse_env("EMPTY=").unwrap().1, "");
}

#[test]
fn parse_env_rejects_bad_input() {
    assert!(parse_env("PROTONPATH").is_err());
    assert!(parse_env("=value").is_err());
    assert!(parse_env("1ABC=x").is_err());
    assert!(parse_env("BAD-NAME=x").is_err());
}

#[test]
fn native_runtime_picks_scout_for_32_bit() {
    assert_eq!(native_runtime(true), "umu-scout");
    assert_eq!(native_runtime(false), "umu-sniper");
}

#[test]
fn request_is_set_by_path_or_env() {
    assert!(!UmuRequest::default().is_set());
    let with_run = UmuRequest {
        run: Some(PathBuf::from("/usr/bin/umu-run")),
        ..Default::default()
    };
    assert!(with_run.is_set());
    let with_env = UmuRequest {
        env: vec![("GAMEID".to_string(), "umu-70".to_string())],
        ..Default::default()
    };
    assert!(with_env.is_set());
}

#[test]
fn user_env_overrides_defaults() {
    let mut env = std::collections::HashMap::from([
        ("GAMEID".to_string(), "70".to_string()),
        ("PROTONPATH".to_string(), "umu-sniper".to_string()),
    ]);
    apply_env(
        &mut env,
        &[("PROTONPATH".to_string(), "umu-scout".to_string())],
    );
    assert_eq!(env["PROTONPATH"], "umu-scout");
    assert_eq!(env["GAMEID"], "70");
}
