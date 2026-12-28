use super::super::release_update;

/// A fresh cache keeps this offline.
#[tokio::test]
async fn update_check_runs_only_when_asked() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("latest-release"), "v9.0.0").unwrap();
    let dir = tmp.path().to_str();

    let skipped = release_update(false, dir, Some("v0.1.1")).await;
    assert_eq!(skipped.latest, None);
    assert_eq!(skipped.available, None);
    assert_eq!(skipped.error, None);

    let asked = release_update(true, dir, Some("v0.1.1")).await;
    assert_eq!(asked.latest.as_deref(), Some("v9.0.0"));
    assert_eq!(asked.available, Some(true));
}
