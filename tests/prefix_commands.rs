//! `prefix path` and `prefix reset`.

mod common;
use common::{aurelia, json_path, out};

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use tempfile::{TempDir, tempdir};

/// Unlikely to be running here.
const APP: &str = "987654321";
/// Its own id; tests run in parallel.
#[cfg(target_os = "linux")]
const RUNNING_APP: &str = "987654322";

/// Config dir and library with a prefix.
fn sandbox() -> (TempDir, PathBuf) {
    sandbox_for(APP)
}

fn sandbox_for(app: &str) -> (TempDir, PathBuf) {
    let tmp = tempdir().unwrap();
    let library = tmp.path().join("library");
    let folder = library.join("steamapps/compatdata").join(app);
    fs::create_dir_all(folder.join("pfx/drive_c")).unwrap();
    fs::create_dir_all(tmp.path().join("config")).unwrap();
    fs::write(
        tmp.path().join("config/config.json"),
        format!(
            r#"{{ "steam_library_path": {}, "proton_version": "x", "enable_cloud_sync": false }}"#,
            json_path(&library)
        ),
    )
    .unwrap();
    (tmp, folder)
}

fn run(tmp: &TempDir, args: &[&str]) -> Output {
    aurelia(&tmp.path().join("config"), args)
}

fn json(o: &Output) -> Value {
    assert!(o.status.success(), "{}", out(o));
    serde_json::from_slice(&o.stdout).unwrap()
}

fn path_of(v: &Value) -> &Path {
    Path::new(v.as_str().unwrap())
}

#[test]
fn path_reports_folder_and_existence() {
    let (tmp, folder) = sandbox();
    let v = json(&run(&tmp, &["--json", "prefix", "path", APP]));
    assert_eq!(path_of(&v["path"]), folder);
    assert_eq!(path_of(&v["wine_prefix"]), folder.join("pfx"));
    assert_eq!(v["exists"], true);
    assert_eq!(v["shared"], false);
}

#[test]
fn plain_path_prints_only_the_folder() {
    let (tmp, folder) = sandbox();
    let o = run(&tmp, &["prefix", "path", APP]);
    let printed = String::from_utf8_lossy(&o.stdout).trim().to_string();
    assert_eq!(Path::new(&printed), folder);
}

#[test]
fn reset_needs_confirmation() {
    let (tmp, folder) = sandbox();
    // No stdin answer counts as no.
    for args in [
        &["--json", "prefix", "reset", APP][..],
        &["prefix", "reset", APP][..],
    ] {
        let o = run(&tmp, args);
        assert!(!o.status.success(), "{}", out(&o));
        assert!(folder.is_dir());
    }
}

#[test]
fn reset_deletes_the_prefix() {
    let (tmp, folder) = sandbox();
    let v = json(&run(&tmp, &["--json", "prefix", "reset", APP, "--yes"]));
    assert_eq!(v["status"], "reset");
    assert_eq!(v["exists"], false);
    assert!(v["backup"].is_null());
    assert!(!folder.exists());

    // Still its own folder, now missing.
    let v = json(&run(&tmp, &["--json", "prefix", "path", APP]));
    assert_eq!(path_of(&v["path"]), folder);
    assert_eq!(v["exists"], false);
    assert_eq!(v["shared"], false);
}

#[test]
fn reset_backup_keeps_the_old_prefix() {
    let (tmp, folder) = sandbox();
    let v = json(&run(
        &tmp,
        &["--json", "prefix", "reset", APP, "--backup", "--yes"],
    ));
    assert!(!folder.exists());
    assert!(path_of(&v["backup"]).join("pfx/drive_c").is_dir());
}

#[test]
fn reset_refuses_a_custom_folder_without_pfx() {
    let (tmp, _) = sandbox();
    let custom = tmp.path().join("documents");
    fs::create_dir(&custom).unwrap();
    json(&run(
        &tmp,
        &[
            "--json",
            "config",
            "game",
            APP,
            "--prefix",
            custom.to_str().unwrap(),
        ],
    ));
    let o = run(&tmp, &["--json", "prefix", "reset", APP, "--yes"]);
    assert!(!o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("invalid_input"), "{}", out(&o));
    assert!(custom.is_dir());
}

/// In-Wine Steam runs in the master prefix.
#[cfg(target_os = "linux")]
#[test]
fn reset_refuses_the_shared_steam_prefix() {
    let (tmp, folder) = sandbox();
    let master = tmp.path().join("config/master_steam_prefix");
    let steam = master.join("pfx/drive_c/Program Files (x86)/Steam");
    fs::create_dir_all(&steam).unwrap();
    fs::write(steam.join("steam.exe"), "MZ").unwrap();
    json(&run(
        &tmp,
        &["--json", "config", "game", APP, "--steam-wine", "on"],
    ));
    let v = json(&run(&tmp, &["--json", "prefix", "path", APP]));
    assert_eq!(path_of(&v["path"]), master);
    assert_eq!(v["shared"], true);

    let o = run(&tmp, &["--json", "prefix", "reset", APP, "--yes"]);
    assert!(!o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("shared Steam prefix"), "{}", out(&o));
    assert!(steam.join("steam.exe").is_file() && folder.is_dir());
}

#[cfg(target_os = "linux")]
#[test]
fn reset_refuses_while_the_game_runs() {
    let (tmp, folder) = sandbox_for(RUNNING_APP);
    let mut game = std::process::Command::new("sleep")
        .arg("60")
        .env("STEAM_COMPAT_APP_ID", RUNNING_APP)
        .spawn()
        .unwrap();
    let o = run(&tmp, &["--json", "prefix", "reset", RUNNING_APP, "--yes"]);
    game.kill().unwrap();
    game.wait().unwrap();
    assert!(!o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("is running"), "{}", out(&o));
    assert!(folder.is_dir());
}

/// Runs `prefix open` with a fake opener.
#[cfg(target_os = "linux")]
fn open_with(tmp: &TempDir, script: &str) -> Output {
    use std::os::unix::fs::PermissionsExt;
    let bin = tmp.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let opener = bin.join("xdg-open");
    fs::write(&opener, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&opener, fs::Permissions::from_mode(0o755)).unwrap();
    std::process::Command::new(env!("CARGO_BIN_EXE_aurelia"))
        .args(["--json", "prefix", "open", APP])
        .env("AURELIA_CONFIG_DIR", tmp.path().join("config"))
        .env("AURELIA_NO_DAEMON", "1")
        .env("PATH", &bin)
        .output()
        .unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn open_passes_the_folder_to_the_opener() {
    let (tmp, folder) = sandbox();
    let seen = tmp.path().join("seen");
    let v = json(&open_with(
        &tmp,
        &format!("echo \"$1\" > '{}'", seen.display()),
    ));
    assert_eq!(v["status"], "opened");
    assert_eq!(Path::new(fs::read_to_string(&seen).unwrap().trim()), folder);
}

#[cfg(target_os = "linux")]
#[test]
fn open_reports_failures() {
    let (tmp, folder) = sandbox();
    let o = open_with(&tmp, "exit 3");
    assert!(out(&o).contains("could not open"), "{}", out(&o));

    fs::remove_dir_all(&folder).unwrap();
    let o = open_with(&tmp, "exit 0");
    assert!(out(&o).contains("not_found"), "{}", out(&o));
}
