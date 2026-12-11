use super::super::*;

fn root_with(marker: bool, usr_lib: bool) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    if marker {
        std::fs::create_dir_all(tmp.path().join("etc")).unwrap();
        std::fs::write(tmp.path().join("etc/NIXOS"), b"").unwrap();
    }
    if usr_lib {
        std::fs::create_dir_all(tmp.path().join("usr/lib")).unwrap();
    }
    tmp
}

#[test]
fn plain_nixos_needs_fhs() {
    assert!(needs_fhs_at(root_with(true, false).path()));
}

#[test]
fn fhs_env_on_nixos_does_not() {
    // steam-run shows /usr/lib.
    assert!(!needs_fhs_at(root_with(true, true).path()));
}

#[test]
fn other_distros_do_not() {
    assert!(!needs_fhs_at(root_with(false, true).path()));
    assert!(!needs_fhs_at(root_with(false, false).path()));
}

#[cfg(unix)]
fn write_exec(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[test]
fn which_finds_first_executable() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    write_exec(&a.path().join(STEAM_RUN), 0o644);
    write_exec(&b.path().join(STEAM_RUN), 0o755);
    let path = std::env::join_paths([a.path(), b.path()]).unwrap();
    assert_eq!(which(STEAM_RUN, &path), Some(b.path().join(STEAM_RUN)));
}

#[test]
fn which_skips_relative_dirs() {
    assert!(which(STEAM_RUN, OsStr::new("relative/bin")).is_none());
}
