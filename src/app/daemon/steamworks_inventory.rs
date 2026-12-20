//! Inventory calls, wire side.

use aurelia::steam_client::inventory::{
    InventoryCall, InventoryReply, Properties, PropertyChange, PropertyValue,
};

use super::steamworks::{Fields, put_blob};

pub mod cmd {
    /// Operation byte, then its fields.
    pub const INVENTORY: u8 = 205;
}

/// Operations inside the command.
pub mod op {
    pub const ALL: u8 = 0;
    pub const CONSUME: u8 = 1;
    pub const ADD_PROMO: u8 = 2;
    pub const GRANT_PROMO: u8 = 3;
    pub const EXCHANGE: u8 = 4;
    pub const SPLIT: u8 = 5;
    pub const COMBINE: u8 = 6;
    pub const DROP: u8 = 7;
    pub const MODIFY: u8 = 8;
    pub const INSPECT: u8 = 9;
    pub const DEFINITIONS: u8 = 10;
    pub const ELIGIBLE_PROMO: u8 = 11;
    pub const CURRENCY: u8 = 12;
    pub const PURCHASE: u8 = 13;
    pub const FINALIZE: u8 = 14;
}

/// Items or changes per call.
const MAX_ENTRIES: u32 = 256;
const MAX_TEXT: usize = 64 * 1024;

fn text(f: &mut Fields) -> Option<String> {
    let bytes = f.blob().filter(|b| b.len() <= MAX_TEXT)?;
    std::str::from_utf8(bytes).ok().map(str::to_string)
}

/// At least one entry.
fn list<T>(f: &mut Fields, read: impl Fn(&mut Fields) -> Option<T>) -> Option<Vec<T>> {
    let count = f.u32().filter(|n| (1..=MAX_ENTRIES).contains(n))?;
    (0..count).map(|_| read(f)).collect()
}

fn change(f: &mut Fields) -> Option<PropertyChange> {
    let (item, name) = (f.u64()?, text(f)?);
    let value = match f.u8()? {
        0 => PropertyValue::Removed,
        1 => PropertyValue::Text(text(f)?),
        2 => PropertyValue::Flag(f.u8()? != 0),
        3 => PropertyValue::Number(f.u64()?.cast_signed()),
        4 => PropertyValue::Float(f32::from_bits(f.u32()?)),
        _ => return None,
    };
    Some(PropertyChange { item, name, value })
}

pub fn parse(f: &mut Fields) -> Option<InventoryCall> {
    Some(match f.u8()? {
        op::ALL => InventoryCall::All,
        op::CONSUME => InventoryCall::Consume {
            item: f.u64()?,
            quantity: f.u32()?,
        },
        op::ADD_PROMO => InventoryCall::AddPromo(list(f, |f| f.i32())?),
        op::GRANT_PROMO => InventoryCall::GrantPromo,
        op::EXCHANGE => InventoryCall::Exchange {
            output: f.i32()?,
            materials: list(f, |f| Some((f.u64()?, f.u32()?)))?,
        },
        op::SPLIT => InventoryCall::Split {
            item: f.u64()?,
            quantity: f.u32()?,
        },
        op::COMBINE => InventoryCall::Combine {
            from: f.u64()?,
            to: f.u64()?,
            quantity: f.u32()?,
        },
        op::DROP => InventoryCall::Drop(f.i32()?),
        op::MODIFY => InventoryCall::Modify(list(f, change)?),
        op::INSPECT => InventoryCall::Inspect(text(f)?),
        op::DEFINITIONS => InventoryCall::Definitions,
        op::ELIGIBLE_PROMO => InventoryCall::EligiblePromo,
        op::CURRENCY => InventoryCall::Currency,
        op::PURCHASE => InventoryCall::Purchase {
            language: text(f)?,
            lines: list(f, |f| Some((f.i32()?, f.u32()?)))?,
        },
        op::FINALIZE => InventoryCall::Finalize(f.u64()?),
        _ => return None,
    })
}

fn put_len(out: &mut Vec<u8>, n: usize) {
    out.extend_from_slice(&u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes());
}

fn put_properties(out: &mut Vec<u8>, properties: &Properties) {
    put_len(out, properties.len());
    for (key, value) in properties {
        put_blob(out, key.as_bytes());
        put_blob(out, value.as_bytes());
    }
}

fn put_definitions(out: &mut Vec<u8>, definitions: &[Properties]) {
    put_len(out, definitions.len());
    for d in definitions {
        put_properties(out, d);
    }
}

pub fn put_reply(out: &mut Vec<u8>, reply: &InventoryReply) {
    match reply {
        InventoryReply::Items { items, definitions } => {
            put_len(out, items.len());
            for item in items {
                out.extend_from_slice(&item.id.to_le_bytes());
                out.extend_from_slice(&item.definition.to_le_bytes());
                out.extend_from_slice(&u32::from(item.quantity).to_le_bytes());
                out.extend_from_slice(&u32::from(item.flags).to_le_bytes());
                put_properties(out, &item.properties);
            }
            put_definitions(out, definitions);
        }
        InventoryReply::Definitions(definitions) => put_definitions(out, definitions),
        InventoryReply::Promo(ids) => {
            put_len(out, ids.len());
            for id in ids {
                out.extend_from_slice(&id.to_le_bytes());
            }
        }
        InventoryReply::Currency(code) => put_blob(out, code.as_bytes()),
        InventoryReply::Order { order, transaction } => {
            out.extend_from_slice(&order.to_le_bytes());
            out.extend_from_slice(&transaction.to_le_bytes());
        }
    }
}
