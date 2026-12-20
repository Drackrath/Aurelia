use super::*;
use inventory_wire::op;

use aurelia::steam_client::game_calls::{GameReply, Gate};
use aurelia::steam_client::inventory::{
    InventoryCall, InventoryItem, InventoryReply, PropertyValue,
};

const INVENTORY: u8 = inventory_wire::cmd::INVENTORY;

fn parse(body: &[u8]) -> Option<InventoryCall> {
    match calls::parse(INVENTORY, body)? {
        GameCall::Inventory(call) => Some(call),
        other => panic!("{other:?}"),
    }
}

#[test]
fn requests_parse_strictly() {
    assert_eq!(parse(&[op::ALL]), Some(InventoryCall::All));
    assert_eq!(parse(&[op::ALL, 0]), None, "trailing bytes");
    assert_eq!(parse(&[99]), None);

    let mut exchange = vec![op::EXCHANGE];
    exchange.extend_from_slice(&7i32.to_le_bytes());
    exchange.extend_from_slice(&1u32.to_le_bytes());
    exchange.extend_from_slice(&9u64.to_le_bytes());
    exchange.extend_from_slice(&2u32.to_le_bytes());
    let want = InventoryCall::Exchange {
        output: 7,
        materials: vec![(9, 2)],
    };
    assert_eq!(parse(&exchange), Some(want));

    let mut promo = vec![op::ADD_PROMO];
    promo.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(parse(&promo), None, "empty list");

    let mut modify = vec![op::MODIFY];
    modify.extend_from_slice(&1u32.to_le_bytes());
    modify.extend_from_slice(&9u64.to_le_bytes());
    put_blob(&mut modify, b"level");
    modify.push(3);
    modify.extend_from_slice(&(-4i64).to_le_bytes());
    let Some(InventoryCall::Modify(changes)) = parse(&modify) else {
        panic!("modify expected");
    };
    assert_eq!(changes[0].value, PropertyValue::Number(-4));
}

#[test]
fn changes_wait_for_the_stats_switch() {
    let call = |c| GameCall::Inventory(c).gate();
    assert_eq!(call(InventoryCall::Drop(1)), Gate::Stats);
    assert_eq!(call(InventoryCall::All), Gate::Open);
    assert_eq!(call(InventoryCall::Finalize(1)), Gate::Open);
}

#[test]
fn items_on_the_wire() {
    let item = InventoryItem {
        id: 9,
        definition: 10,
        quantity: 3,
        flags: 1,
        properties: vec![("a".into(), "b".into())],
    };
    let reply = GameReply::Inventory(InventoryReply::Items {
        items: vec![item],
        definitions: vec![Vec::new()],
    });
    let out = calls::reply_body(1, &reply);
    let mut f = Fields::new(&out);
    assert_eq!((f.i32(), f.u32()), (Some(1), Some(1)));
    assert_eq!((f.u64(), f.i32()), (Some(9), Some(10)));
    assert_eq!((f.u32(), f.u32(), f.u32()), (Some(3), Some(1), Some(1)));
    assert_eq!((f.blob(), f.blob()), (Some(&b"a"[..]), Some(&b"b"[..])));
    assert_eq!((f.u32(), f.u32()), (Some(1), Some(0)));
    assert!(f.rest().is_empty());
}
