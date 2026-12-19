use super::*;

#[test]
fn items_keep_numbers_and_text() {
    let mut reply = CInventory_Response::new();
    reply.set_item_json(
        r#"[{"itemid":"123456789012345678","itemdefid":"10","quantity":3,
            "state":"NoTrade,consumed","dynamic_props":{"level":2}},
            {"itemid":"5","itemdefid":"11"}]"#
            .into(),
    );
    reply.set_itemdef_json(r#"[{"itemdefid":"10","name":"Hat"}]"#.into());
    reply.removeditemids = vec![5, 6];
    let InventoryReply::Items { items, definitions } = items_from(&reply).unwrap() else {
        panic!("items expected");
    };
    assert_eq!(items.len(), 3);
    let first = &items[0];
    assert_eq!(
        (first.id, first.definition, first.quantity, first.flags),
        (123_456_789_012_345_678, 10, 3, 0x201)
    );
    assert_eq!(
        property(&first.properties, "dynamic_props"),
        Some(r#"{"level":2}"#)
    );
    assert_eq!((items[1].quantity, items[1].flags), (1, 0x100));
    assert_eq!((items[2].id, items[2].flags), (6, 0x100));
    assert_eq!(property(&definitions[0], "name"), Some("Hat"));
}

#[test]
fn archives_may_end_in_nul() {
    assert_eq!(objects("[{\"a\":1}]\0").unwrap().len(), 1);
    assert!(objects("").unwrap().is_empty());
    assert!(objects("{}").is_err());
}

#[test]
fn numbers_for_steam() {
    assert_eq!(language_number("english"), 1);
    assert_eq!(language_number("brazilian"), 23);
    assert_eq!(language_number("klingon"), 1);
    assert_eq!(currency_code(3), "EUR");
    assert_eq!(currency_code(0), "USD");
    assert_eq!(currency_code(41), "UYU");
}

#[test]
fn changes_are_told_apart() {
    assert!(InventoryCall::Drop(1).changes_items());
    let buy = InventoryCall::Purchase {
        language: "english".into(),
        lines: vec![(1, 1)],
    };
    for open in [InventoryCall::All, InventoryCall::Finalize(1), buy] {
        assert!(!open.changes_items(), "{open:?}");
    }
    let change = PropertyChange {
        item: 1,
        name: "level".into(),
        value: PropertyValue::Number(-4),
    };
    let wire = update(change);
    assert_eq!(wire.property_value_int(), -4);
    assert!(!wire.has_property_value_string() && !wire.has_remove_property());
}
