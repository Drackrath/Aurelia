//! Steam Inventory of the running game.
//!
//! Steam answers in JSON; games get text pairs.

use super::game_calls::{GameReply, OK, Outcome, refused};
use super::*;
use serde_json::Value;
use steam_vent_proto::steammessages_inventory_steamclient::{
    CInventory_AddItem_Request, CInventory_CombineItemStacks_Request,
    CInventory_ConsumeItem_Request, CInventory_ConsumePlaytime_Request,
    CInventory_ExchangeItem_Request, CInventory_GetEligiblePromoItemDefIDs_Request,
    CInventory_GetEligiblePromoItemDefIDs_Response, CInventory_GetInventory_Request,
    CInventory_GetItemDefMeta_Request, CInventory_GetItemDefMeta_Response,
    CInventory_GetUserPurchaseInfo_Request, CInventory_GetUserPurchaseInfo_Response,
    CInventory_InspectItem_Request, CInventory_ModifyItems_Request,
    CInventory_PurchaseFinalize_Request, CInventory_PurchaseInit_Request,
    CInventory_PurchaseInit_Response, CInventory_Response, CInventory_SplitItemStack_Request,
    cinventory_modify_items_request::ItemPropertyUpdate,
    cinventory_purchase_init_request::LineItem,
};

/// Games take answers up to 16 MiB.
const MAX_DEFINITIONS: usize = 12 * 1024 * 1024;

/// Text properties, in Steam's order.
pub type Properties = Vec<(String, String)>;

/// `ESteamItemFlags`.
mod flag {
    pub const NO_TRADE: u16 = 1;
    pub const REMOVED: u16 = 1 << 8;
    pub const CONSUMED: u16 = 1 << 9;
}

/// New value of an item property.
#[derive(Debug, Clone, PartialEq)]
pub enum PropertyValue {
    Removed,
    Text(String),
    Flag(bool),
    Number(i64),
    Float(f32),
}

impl Eq for PropertyValue {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyChange {
    pub item: u64,
    pub name: String,
    pub value: PropertyValue,
}

/// What a game asks its inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InventoryCall {
    All,
    Consume {
        item: u64,
        quantity: u32,
    },
    AddPromo(Vec<i32>),
    /// Every promo item Steam offers.
    GrantPromo,
    Exchange {
        output: i32,
        materials: Vec<(u64, u32)>,
    },
    Split {
        item: u64,
        quantity: u32,
    },
    Combine {
        from: u64,
        to: u64,
        quantity: u32,
    },
    /// Playtime turned into an item.
    Drop(i32),
    Modify(Vec<PropertyChange>),
    Inspect(String),
    Definitions,
    EligiblePromo,
    Currency,
    /// Approved in a browser afterwards.
    Purchase {
        language: String,
        lines: Vec<(i32, u32)>,
    },
    Finalize(u64),
}

impl InventoryCall {
    /// Changes the account right away.
    pub fn changes_items(&self) -> bool {
        matches!(
            self,
            Self::Consume { .. }
                | Self::AddPromo(_)
                | Self::GrantPromo
                | Self::Exchange { .. }
                | Self::Split { .. }
                | Self::Combine { .. }
                | Self::Drop(_)
                | Self::Modify(_)
        )
    }
}

/// One item instance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InventoryItem {
    pub id: u64,
    pub definition: i32,
    pub quantity: u16,
    pub flags: u16,
    pub properties: Properties,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InventoryReply {
    Items {
        items: Vec<InventoryItem>,
        definitions: Vec<Properties>,
    },
    Definitions(Vec<Properties>),
    Promo(Vec<i32>),
    Currency(String),
    Order {
        order: u64,
        transaction: u64,
    },
}

/// Strings stay; the rest becomes JSON text.
fn text_of(value: Value) -> String {
    match value {
        Value::String(text) => text,
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// JSON array of objects.
fn objects(json: &str) -> Result<Vec<Properties>> {
    // Archives end in a NUL.
    let json = json.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    if json.is_empty() {
        return Ok(Vec::new());
    }
    let list: Vec<serde_json::Map<String, Value>> =
        serde_json::from_str(json).context("unreadable inventory JSON")?;
    Ok(list
        .into_iter()
        .map(|o| o.into_iter().map(|(k, v)| (k, text_of(v))).collect())
        .collect())
}

fn property<'a>(properties: &'a Properties, name: &str) -> Option<&'a str> {
    let mut named = properties.iter();
    named.find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn item_from(properties: Properties) -> InventoryItem {
    let number = |name: &str| property(&properties, name).and_then(|v| v.parse::<u64>().ok());
    let state = property(&properties, "state").unwrap_or_default();
    let state = state.to_ascii_lowercase();
    let mut flags = 0;
    for (name, bit) in [
        ("notrade", flag::NO_TRADE),
        ("removed", flag::REMOVED),
        ("consumed", flag::CONSUMED),
    ] {
        if state.contains(name) {
            flags |= bit;
        }
    }
    let quantity = number("quantity").unwrap_or(1);
    InventoryItem {
        id: number("itemid").unwrap_or(0),
        definition: number("itemdefid")
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0),
        quantity: u16::try_from(quantity).unwrap_or(u16::MAX),
        flags,
        properties,
    }
}

/// Items of an answer, removed ones too.
fn items_from(reply: &CInventory_Response) -> Result<InventoryReply> {
    let mut items: Vec<InventoryItem> = objects(reply.item_json())?
        .into_iter()
        .map(item_from)
        .collect();
    for id in &reply.removeditemids {
        match items.iter_mut().find(|i| i.id == *id) {
            Some(item) => item.flags |= flag::REMOVED,
            None => items.push(InventoryItem {
                id: *id,
                flags: flag::REMOVED,
                ..InventoryItem::default()
            }),
        }
    }
    Ok(InventoryReply::Items {
        items,
        definitions: objects(reply.itemdef_json())?,
    })
}

fn definition_id(id: i32) -> u64 {
    u64::from(id.cast_unsigned())
}

/// Steam's purchase language numbers.
///
/// One above `ELanguage`.
fn language_number(language: &str) -> i32 {
    const NAMES: &[&str] = &[
        "english",
        "german",
        "french",
        "italian",
        "koreana",
        "spanish",
        "schinese",
        "tchinese",
        "russian",
        "thai",
        "japanese",
        "portuguese",
        "polish",
        "danish",
        "dutch",
        "finnish",
        "norwegian",
        "swedish",
        "hungarian",
        "czech",
        "romanian",
        "turkish",
        "brazilian",
        "bulgarian",
        "greek",
        "arabic",
        "ukrainian",
        "latam",
        "vietnamese",
    ];
    let at = NAMES.iter().position(|n| *n == language).unwrap_or(0);
    i32::try_from(at + 1).unwrap_or(1)
}

/// Code for Steam's currency number.
fn currency_code(number: i32) -> &'static str {
    const CODES: &[&str] = &[
        "USD", "GBP", "EUR", "CHF", "RUB", "PLN", "BRL", "JPY", "NOK", "IDR", "MYR", "PHP", "SGD",
        "THB", "VND", "KRW", "TRY", "UAH", "MXN", "CAD", "AUD", "NZD", "CNY", "INR", "CLP", "PEN",
        "COP", "ZAR", "HKD", "TWD", "SAR", "AED", "SEK", "ARS", "ILS", "BYN", "KZT", "KWD", "QAR",
        "CRC", "UYU",
    ];
    let at = usize::try_from(number).ok().and_then(|n| n.checked_sub(1));
    at.and_then(|at| CODES.get(at)).copied().unwrap_or("USD")
}

/// Keeps retried requests apart.
fn request_id() -> u64 {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
    u64::try_from(now.as_nanos()).unwrap_or(u64::MAX)
}

fn update(change: PropertyChange) -> ItemPropertyUpdate {
    let mut out = ItemPropertyUpdate::new();
    out.set_itemid(change.item);
    out.set_property_name(change.name);
    match change.value {
        PropertyValue::Removed => out.set_remove_property(true),
        PropertyValue::Text(v) => out.set_property_value_string(v),
        PropertyValue::Flag(v) => out.set_property_value_bool(v),
        PropertyValue::Number(v) => out.set_property_value_int(v),
        PropertyValue::Float(v) => out.set_property_value_float(v),
    }
    out
}

impl SteamClient {
    /// Runs a request answered with items.
    async fn inventory_items<R>(&self, request: R) -> Result<Outcome>
    where
        R: steam_vent::ServiceMethodRequest<Response = CInventory_Response>,
    {
        let reply = self.require_connection()?.service_method(request).await;
        Ok(match refused("inventory request", reply)? {
            Ok(reply) => (OK, GameReply::Inventory(items_from(&reply)?)),
            Err(eresult) => (eresult, GameReply::Done),
        })
    }

    async fn eligible_promo(
        &self,
        app_id: u32,
        me: u64,
    ) -> Result<std::result::Result<Vec<i32>, i32>> {
        let mut msg = CInventory_GetEligiblePromoItemDefIDs_Request::new();
        msg.set_appid(app_id);
        msg.set_steamid(me);
        let reply = self.require_connection()?.service_method(msg).await;
        let reply = refused("promo item request", reply)?;
        Ok(
            reply.map(|r: CInventory_GetEligiblePromoItemDefIDs_Response| {
                let ids = r.itemdefids.iter();
                ids.filter_map(|id| i32::try_from(*id).ok()).collect()
            }),
        )
    }

    async fn add_promo(&self, app_id: u32, me: u64, items: &[i32]) -> Result<Outcome> {
        let mut msg = CInventory_AddItem_Request::new();
        msg.set_appid(app_id);
        msg.itemdefid = items.iter().map(|id| definition_id(*id)).collect();
        msg.set_steamid(me);
        msg.set_requestid(request_id());
        self.inventory_items(msg).await
    }

    /// The game's published item definitions.
    async fn item_definitions(&self, app_id: u32) -> Result<Outcome> {
        let mut msg = CInventory_GetItemDefMeta_Request::new();
        msg.set_appid(app_id);
        let reply = self.require_connection()?.service_method(msg).await;
        let meta: CInventory_GetItemDefMeta_Response =
            match refused("item definition request", reply)? {
                Ok(meta) => meta,
                Err(eresult) => return Ok((eresult, GameReply::Done)),
            };
        let definitions = if meta.digest().is_empty() {
            Vec::new()
        } else {
            let http = crate::core::net::steam_web_client()?;
            let request = http
                .get("https://api.steampowered.com/IGameInventory/GetItemDefArchive/v1/")
                .query(&[
                    ("appid", app_id.to_string()),
                    ("digest", meta.digest().into()),
                ]);
            let reply = request
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .context("item definition download failed")?;
            let body = reply
                .text()
                .await
                .context("item definition download failed")?;
            if body.len() > MAX_DEFINITIONS {
                bail!("item definitions of app {app_id} are too large");
            }
            objects(&body)?
        };
        let reply = InventoryReply::Definitions(definitions);
        Ok((OK, GameReply::Inventory(reply)))
    }

    /// Answers one inventory call.
    pub(super) async fn inventory_call(
        &self,
        app_id: u32,
        me: u64,
        call: InventoryCall,
    ) -> Result<Outcome> {
        let connection = self.require_connection()?;
        match call {
            InventoryCall::All => {
                let mut msg = CInventory_GetInventory_Request::new();
                msg.set_appid(app_id);
                msg.set_steamid(me);
                self.inventory_items(msg).await
            }
            InventoryCall::Consume { item, quantity } => {
                let mut msg = CInventory_ConsumeItem_Request::new();
                msg.set_appid(app_id);
                msg.set_itemid(item);
                msg.set_quantity(quantity);
                msg.set_steamid(me);
                msg.set_requestid(request_id());
                self.inventory_items(msg).await
            }
            InventoryCall::AddPromo(items) => self.add_promo(app_id, me, &items).await,
            InventoryCall::GrantPromo => match self.eligible_promo(app_id, me).await? {
                Ok(items) if items.is_empty() => {
                    let reply = InventoryReply::Items {
                        items: Vec::new(),
                        definitions: Vec::new(),
                    };
                    Ok((OK, GameReply::Inventory(reply)))
                }
                Ok(items) => self.add_promo(app_id, me, &items).await,
                Err(eresult) => Ok((eresult, GameReply::Done)),
            },
            InventoryCall::Exchange { output, materials } => {
                let mut msg = CInventory_ExchangeItem_Request::new();
                msg.set_appid(app_id);
                msg.set_steamid(me);
                (msg.materialsitemid, msg.materialsquantity) = materials.into_iter().unzip();
                msg.set_outputitemdefid(definition_id(output));
                self.inventory_items(msg).await
            }
            InventoryCall::Split { item, quantity } => {
                let mut msg = CInventory_SplitItemStack_Request::new();
                msg.set_appid(app_id);
                msg.set_itemid(item);
                msg.set_quantity(quantity);
                msg.set_steamid(me);
                self.inventory_items(msg).await
            }
            InventoryCall::Combine { from, to, quantity } => {
                let mut msg = CInventory_CombineItemStacks_Request::new();
                msg.set_appid(app_id);
                msg.set_fromitemid(from);
                msg.set_destitemid(to);
                msg.set_quantity(quantity);
                msg.set_steamid(me);
                self.inventory_items(msg).await
            }
            InventoryCall::Drop(list) => {
                let mut msg = CInventory_ConsumePlaytime_Request::new();
                msg.set_appid(app_id);
                msg.set_itemdefid(definition_id(list));
                self.inventory_items(msg).await
            }
            InventoryCall::Modify(changes) => {
                let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
                let mut msg = CInventory_ModifyItems_Request::new();
                msg.set_appid(app_id);
                msg.set_steamid(me);
                msg.updates = changes.into_iter().map(update).collect();
                msg.set_timestamp(u32::try_from(now.as_secs()).unwrap_or(0));
                self.inventory_items(msg).await
            }
            InventoryCall::Inspect(token) => {
                let mut msg = CInventory_InspectItem_Request::new();
                msg.set_tags(token);
                self.inventory_items(msg).await
            }
            InventoryCall::Definitions => self.item_definitions(app_id).await,
            InventoryCall::EligiblePromo => Ok(match self.eligible_promo(app_id, me).await? {
                Ok(ids) => (OK, GameReply::Inventory(InventoryReply::Promo(ids))),
                Err(eresult) => (eresult, GameReply::Done),
            }),
            InventoryCall::Currency => {
                let msg = CInventory_GetUserPurchaseInfo_Request::new();
                let reply = connection.service_method(msg).await;
                Ok(match refused("currency request", reply)? {
                    Ok(info) => {
                        let info: CInventory_GetUserPurchaseInfo_Response = info;
                        let code = currency_code(info.ecurrency()).to_string();
                        (OK, GameReply::Inventory(InventoryReply::Currency(code)))
                    }
                    Err(eresult) => (eresult, GameReply::Done),
                })
            }
            InventoryCall::Purchase { language, lines } => {
                let mut msg = CInventory_PurchaseInit_Request::new();
                msg.set_appid(app_id);
                msg.set_language(language_number(&language));
                msg.line_items = lines
                    .into_iter()
                    .map(|(item, quantity)| {
                        let mut line = LineItem::new();
                        line.set_itemdefid(definition_id(item));
                        line.set_quantity(quantity);
                        line
                    })
                    .collect();
                let reply = connection.service_method(msg).await;
                Ok(match refused("item purchase", reply)? {
                    Ok(order) => {
                        let order: CInventory_PurchaseInit_Response = order;
                        let reply = InventoryReply::Order {
                            order: order.orderid(),
                            transaction: order.transid(),
                        };
                        (OK, GameReply::Inventory(reply))
                    }
                    Err(eresult) => (eresult, GameReply::Done),
                })
            }
            InventoryCall::Finalize(order) => {
                let mut msg = CInventory_PurchaseFinalize_Request::new();
                msg.set_appid(app_id);
                msg.set_orderid(order);
                self.inventory_items(msg).await
            }
        }
    }
}

#[cfg(test)]
mod tests;
