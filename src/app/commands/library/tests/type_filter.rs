use super::super::TypeFilter;

#[test]
fn excludes_drop_matching_types() {
    let f = TypeFilter::parse("-DLC;-Delisted").unwrap();
    assert!(f.keeps(&["Game"]));
    assert!(f.keeps(&[]));
    assert!(!f.keeps(&["dlc"]));
    assert!(!f.keeps(&["Delisted"]));
}

#[test]
fn includes_keep_only_matching_types() {
    let f = TypeFilter::parse("Removed;Delisted").unwrap();
    assert!(f.keeps(&["removed"]));
    assert!(f.keeps(&["Delisted"]));
    assert!(!f.keeps(&["Game"]));
    assert!(!f.keeps(&[]));
}

#[test]
fn mixed_and_empty_specs() {
    let f = TypeFilter::parse(" Game ; -game ;;").unwrap();
    assert_eq!(f.include, ["game"]);
    assert_eq!(f.exclude, ["game"]);
    assert!(!f.keeps(&["Game"]));
    assert_eq!(TypeFilter::parse(""), None);
    assert_eq!(TypeFilter::parse(";-;"), None);
}

#[test]
fn any_label_can_match() {
    let f = TypeFilter::parse("-DLC").unwrap();
    assert!(!f.keeps(&["Removed", "DLC"]));
    let f = TypeFilter::parse("Removed").unwrap();
    assert!(f.keeps(&["Removed", "Tool"]));
    assert!(!f.keeps(&["Tool"]));
}
