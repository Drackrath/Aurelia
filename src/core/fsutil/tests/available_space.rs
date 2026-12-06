use crate::core::fsutil::available_space;

#[test]
fn reports_space_for_existing_dir() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(available_space(tmp.path()).is_some_and(|free| free > 0));
}

#[test]
fn walks_up_to_existing_ancestor() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("not").join("yet");
    assert!(available_space(&missing).is_some());
}
