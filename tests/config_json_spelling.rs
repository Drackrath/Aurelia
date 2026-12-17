//! `--json` prints CLI spellings, not stored ones.

mod common;
use common::{aurelia, out};

use serde_json::{Value, json};
use std::fs;
use tempfile::tempdir;

fn stdout_json(o: &std::process::Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("not JSON: {}", out(o)))
}

#[test]
fn json_reports_the_value_the_cli_accepts() {
    let tmp = tempdir().unwrap();
    let cfg = tmp.path().join("config.json");
    fs::write(
        &cfg,
        r#"{ "steam_library_path": "/nonexistent", "proton_version": "x", "enable_cloud_sync": false }"#,
    )
    .unwrap();

    let set = aurelia(
        tmp.path(),
        &["config", "update-staging", "in-place", "--json"],
    );
    assert!(set.status.success(), "{}", out(&set));
    assert_eq!(stdout_json(&set), json!({ "update_staging": "in-place" }));

    // Stored spelling stays `in_place`.
    let stored: Value = serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
    assert_eq!(stored["update_staging"], "in_place");

    // Reading back gives CLI spelling.
    let get = aurelia(tmp.path(), &["config", "update-staging", "--json"]);
    assert!(get.status.success(), "{}", out(&get));
    assert_eq!(stdout_json(&get), json!({ "update_staging": "in-place" }));
}

#[test]
fn json_of_the_other_modes_is_unchanged() {
    let tmp = tempdir().unwrap();
    fs::write(
        tmp.path().join("config.json"),
        r#"{ "steam_library_path": "/nonexistent", "proton_version": "x", "enable_cloud_sync": false }"#,
    )
    .unwrap();
    for mode in ["auto", "stage"] {
        let o = aurelia(tmp.path(), &["config", "update-staging", mode, "--json"]);
        assert!(o.status.success(), "{}", out(&o));
        assert_eq!(stdout_json(&o), json!({ "update_staging": mode }));
    }
}

#[test]
fn game_json_reports_the_values_the_cli_accepts() {
    let tmp = tempdir().unwrap();
    fs::write(
        tmp.path().join("config.json"),
        r#"{ "steam_library_path": "/nonexistent", "proton_version": "x", "enable_cloud_sync": false }"#,
    )
    .unwrap();
    for (wine, prefix) in [("on", "per-game"), ("off", "shared"), ("auto", "per-game")] {
        let args = [
            "config",
            "game",
            "570",
            "--steam-wine",
            wine,
            "--steam-prefix-mode",
            prefix,
            "--json",
        ];
        let o = aurelia(tmp.path(), &args);
        assert!(o.status.success(), "{}", out(&o));
        let v = stdout_json(&o);
        assert_eq!(v["steam_wine_policy"], wine);
        assert_eq!(v["steam_prefix_mode"], prefix);
    }
}
