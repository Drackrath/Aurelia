use super::super::*;

#[test]
fn header_round_trips_with_and_without_config_dir() {
    let old: Header = serde_json::from_str(r#"{"argv":["aurelia","list"]}"#).unwrap();
    assert_eq!(old.argv, ["aurelia", "list"]);
    assert!(old.config_dir.is_none());
    assert!(old.cwd.is_none());

    let h = Header {
        argv: vec!["aurelia".into()],
        config_dir: Some("/tmp/iso".into()),
        cwd: Some("/home/u/shots".into()),
    };
    let back: Header = serde_json::from_slice(&serde_json::to_vec(&h).unwrap()).unwrap();
    assert_eq!(
        back.config_dir.as_deref(),
        Some(std::path::Path::new("/tmp/iso"))
    );
    assert_eq!(
        back.cwd.as_deref(),
        Some(std::path::Path::new("/home/u/shots"))
    );
}

#[test]
fn config_dir_mismatch_refuses_only_differing_dirs() {
    use std::path::Path;
    let a = Path::new("/home/u/.config/Aurelia");
    let b = Path::new("/tmp/iso");
    assert!(config_dir_mismatch(Some(a), Some(a)).is_none());
    assert!(config_dir_mismatch(None, Some(a)).is_none());
    let msg = config_dir_mismatch(Some(b), Some(a)).unwrap();
    assert!(msg.contains("/tmp/iso") && msg.contains("AURELIA_DAEMON_SOCKET"));
}

#[test]
fn distinguishes_daemon_from_admin_and_clients() {
    let s = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    assert!(is_daemon_argv(&s(&["aurelia.exe", "daemon"])));
    assert!(is_daemon_argv(&s(&[
        "aurelia", "daemon", "--socket", "/tmp/x"
    ])));
    // A `daemon stop|list` invocation is not itself a daemon.
    assert!(!is_daemon_argv(&s(&["aurelia", "daemon", "stop"])));
    assert!(!is_daemon_argv(&s(&["aurelia", "daemon", "list"])));
    // Thin clients / one-off commands.
    assert!(!is_daemon_argv(&s(&["aurelia", "list"])));
    assert!(!is_daemon_argv(&s(&["aurelia"])));
}

#[test]
fn recognises_daemon_after_global_flags() {
    let s = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    assert!(is_daemon_argv(&s(&["aurelia", "-v", "daemon"])));
    assert!(is_daemon_argv(&s(&[
        "aurelia", "-j", "daemon", "--socket", "/x"
    ])));
    assert!(is_daemon_argv(&s(&[
        "aurelia",
        "daemon",
        "--socket",
        "/tmp/stop.sock"
    ])));
    assert!(!is_daemon_argv(&s(&["aurelia", "-v", "daemon", "list"])));
    assert!(!is_daemon_argv(&s(&["aurelia", "daemon", "stop", "42"])));
    // Unknown flags from another build.
    assert!(!is_daemon_argv(&s(&["aurelia", "--bogus", "daemon"])));
}
