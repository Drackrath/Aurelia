//! `config game <appid> --linux-runtime`.

mod common;
use common::{aurelia, out};

use std::fs;
use tempfile::tempdir;

#[test]
fn effective_runtime_matches_the_host() {
    let tmp = tempdir().unwrap();
    fs::write(
        tmp.path().join("config.json"),
        r#"{ "steam_library_path": "/x", "proton_version": "x", "enable_cloud_sync": false }"#,
    )
    .unwrap();
    let o = aurelia(
        tmp.path(),
        &[
            "--json",
            "config",
            "game",
            "570",
            "--linux-runtime",
            "sniper",
        ],
    );
    assert!(o.status.success(), "{}", out(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["linux_runtime"], "sniper");
    let effective = if cfg!(target_os = "linux") {
        "sniper"
    } else {
        "none"
    };
    assert_eq!(v["linux_runtime_effective"], effective);
}
