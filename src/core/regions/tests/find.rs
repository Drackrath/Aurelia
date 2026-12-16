use crate::core::regions::{REGIONS, by_id, find};
use std::collections::HashSet;

#[test]
fn finds_a_city_by_every_form() {
    for query in ["89", "de_hamburg", "DE - Hamburg", "de hamburg", "Hamburg"] {
        assert_eq!(find(query).map(|r| r.id), Ok(89), "{query}");
    }
}

#[test]
fn labels_come_from_the_key() {
    let name = |key| find(key).unwrap().name();
    assert_eq!(name("de_hamburg"), "DE - Hamburg");
    assert_eq!(name("br_sao_paulo"), "BR - Sao Paulo");
    assert_eq!(name("puerto_rico"), "Puerto Rico");
    assert_eq!(name("guam"), "Guam");
    assert_eq!(find("puerto rico").unwrap().city(), None);
}

#[test]
fn country_with_several_cities_lists_them() {
    let error = find("DE").unwrap_err();
    assert!(error.contains("de_hamburg"), "{error}");
    assert!(error.contains("de_munich"), "{error}");
}

#[test]
fn unknown_regions_are_rejected() {
    for query in ["atlantis", "0", "99999", "", " - "] {
        assert!(find(query).is_err(), "{query}");
    }
}

#[test]
fn every_region_is_unique_and_findable() {
    let ids: HashSet<_> = REGIONS.iter().map(|r| r.id).collect();
    assert_eq!(ids.len(), REGIONS.len());
    assert!(!ids.contains(&0), "0 means automatic");
    for region in REGIONS {
        assert_eq!(find(region.key), Ok(region));
        assert_eq!(find(&region.name()), Ok(region));
        assert_eq!(by_id(region.id), Some(region));
    }
}
