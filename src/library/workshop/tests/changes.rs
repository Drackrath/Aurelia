use super::super::*;

#[test]
fn new_items_start_private() {
    let mut changes = ItemChanges {
        title: Some("Map".into()),
        ..Default::default()
    };
    check_changes(&mut changes).unwrap();
    assert_eq!(changes.visibility, Some(VISIBILITY_PRIVATE));
}

#[test]
fn updates_need_a_change() {
    let mut changes = ItemChanges {
        id: 7,
        ..Default::default()
    };
    let err = check_changes(&mut changes).unwrap_err().to_string();
    assert!(err.contains("nothing to change"), "{err}");
}

#[test]
fn missing_content_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let mut changes = ItemChanges {
        id: 7,
        content: Some(tmp.path().join("missing")),
        ..Default::default()
    };
    let err = check_changes(&mut changes).unwrap_err().to_string();
    assert!(err.contains("is not a folder"), "{err}");
}
