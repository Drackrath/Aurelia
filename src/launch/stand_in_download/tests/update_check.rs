use super::*;

/// Nothing listens here.
const DEAD_API: &str = "http://127.0.0.1:1/latest";

#[tokio::test]
async fn install_records_its_release() {
    let dir = tempfile::tempdir().unwrap();
    run(with_sums(release_files()), true, dir.path())
        .await
        .unwrap();
    assert_eq!(installed_release(dir.path()).as_deref(), Some("v0.1.0"));
    forget_release(dir.path()).unwrap();
    assert_eq!(installed_release(dir.path()), None);
    // Clearing twice is fine.
    forget_release(dir.path()).unwrap();
}

#[tokio::test]
async fn check_compares_installed_with_latest() {
    let api = serve(with_sums(release_files())).await;
    let dir = tempfile::tempdir().unwrap();
    let old = check_from(&api, dir.path(), Some("v0.0.9")).await;
    assert_eq!(old.latest.as_deref(), Some("v0.1.0"));
    assert_eq!(old.available, Some(true));
    assert_eq!(old.error, None);
    // Cached: no second lookup.
    let same = check_from(DEAD_API, dir.path(), Some("v0.1.0")).await;
    assert_eq!(same.available, Some(false));
    let custom = check_from(DEAD_API, dir.path(), None).await;
    assert_eq!(custom.latest.as_deref(), Some("v0.1.0"));
    assert_eq!(custom.available, None);
    // Check only reads.
    assert_eq!(installed_release(dir.path()), None);
    assert!(!dir.path().join("sdk64").exists());
}

#[tokio::test]
async fn failed_lookup_reports_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let check = check_from(DEAD_API, dir.path(), Some("v0.1.0")).await;
    assert_eq!((check.latest, check.available), (None, None));
    assert!(check.error.unwrap().contains("cannot reach GitHub"));
}
