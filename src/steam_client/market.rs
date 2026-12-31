//! Steam Community Market, inventory, and wallet — read-only (Phase 1).
//!
//! These are **web** endpoints (`steamcommunity.com`), so they need a logged-in web
//! session rather than the CM connection. [`SteamClient::web_session`] mints that
//! session (Phase 0): it exchanges the CM session's refresh token for a short-lived
//! **web access token** via `Authentication.GenerateAccessTokenForApp`, then builds
//! the `steamLoginSecure`/`sessionid` cookies (see [`crate::web::web_session`]).
//!
//! Public lookups (item price, market search) need no session and are free functions;
//! account-scoped reads (inventory, wallet, my listings) are `SteamClient` methods.
use super::*;
use crate::core::error::{ErrorKind, TypedError, classify};
use crate::web::web_session::{ECON_IMAGE_BASE, QUERY_ACTION, REQUEST_TYPE_HEADER, WebSession};
use serde_json::Value;
use steam_vent_proto::steammessages_auth_steamclient::{
    CAuthentication_AccessToken_GenerateForApp_Request,
    CAuthentication_AccessToken_GenerateForApp_Response,
};

/// One item in an account inventory.
#[derive(Debug, Clone, serde::Serialize)]
pub struct InventoryItem {
    /// Unique asset id (per item instance).
    pub asset_id: String,
    /// Economy class id (shared by identical items).
    pub class_id: String,
    /// Display name.
    pub name: String,
    /// Canonical market name used by the market endpoints.
    pub market_hash_name: String,
    /// Item type/category text (e.g. "Trading Card").
    pub item_type: String,
    /// Stack size for this asset.
    pub amount: u64,
    /// Whether the item can be traded.
    pub tradable: bool,
    /// Whether the item can be sold on the Community Market.
    pub marketable: bool,
    /// Full icon URL, if the item has one.
    pub icon_url: Option<String>,
}

/// Market price summary for an item (`priceoverview`). Prices are Steam-formatted
/// currency strings.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MarketPrice {
    pub market_hash_name: String,
    pub lowest_price: Option<String>,
    pub median_price: Option<String>,
    /// Number of items sold in the last 24h.
    pub volume: Option<String>,
}

/// One result from a market search.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MarketSearchResult {
    pub name: String,
    pub market_hash_name: String,
    pub app_id: u32,
    pub app_name: String,
    /// Number of active sell listings.
    pub sell_listings: u32,
    /// Lowest sell price, in the currency's minor units (cents).
    pub sell_price: u64,
    /// Pre-formatted lowest sell price.
    pub sell_price_text: String,
}

/// One of the account's active sell listings.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MyListing {
    pub listing_id: String,
    pub market_hash_name: String,
    /// Listed price in the currency's minor units (cents), as reported by Steam.
    pub price: u64,
}

/// One of the account's open buy orders.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MyBuyOrder {
    pub buy_order_id: String,
    pub market_hash_name: String,
    /// Per-item price in the currency's minor units (cents).
    pub price: u64,
    /// Quantity still wanted.
    pub quantity: u64,
}

/// The account's market listings and open buy orders.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MyMarketState {
    pub listings: Vec<MyListing>,
    pub buy_orders: Vec<MyBuyOrder>,
}

/// The account's Steam Wallet balance.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WalletBalance {
    /// Balance in the currency's minor units (cents).
    pub balance_cents: i64,
    /// Steam currency id.
    pub currency: u32,
    /// Wallet country code.
    pub country: String,
    /// Human-readable balance (e.g. "12.34 EUR").
    pub formatted: String,
}

impl SteamClient {
    /// **Phase 0:** mint a Steam web session from the current CM session.
    ///
    /// Exchanges the session's refresh token (held by the live connection as its
    /// "access token") for a fresh, web-scoped access token via
    /// `Authentication.GenerateAccessTokenForApp`, then builds the cookie set. This
    /// reuses the one shared connection — no extra logon.
    pub async fn web_session(&self) -> Result<WebSession> {
        let connection = self.require_connection()?;
        let steam_id = u64::from(connection.steam_id());
        let refresh_token = connection.refresh_token().token().to_string();

        let mut req = CAuthentication_AccessToken_GenerateForApp_Request::new();
        req.set_refresh_token(refresh_token);
        req.set_steamid(steam_id);

        let resp: CAuthentication_AccessToken_GenerateForApp_Response = connection
            .service_method(req)
            .await
            .map_err(|e| anyhow!("failed to mint a web access token: {e}"))?;
        let token = resp.access_token();
        if token.is_empty() {
            bail!("Steam returned an empty web access token");
        }
        WebSession::new(
            steam_id,
            token,
            Some(connection.ip_country_code()).filter(|c| !c.is_empty()),
        )
    }
}

// The web-surface fetchers take any [`WebSession`] — minted off the CM session
// (methods above) or built from a pasted browser token (`login --web-token`) —
// so these features work without a client login.

/// List an account's inventory for an app over an existing web session.
pub async fn inventory_via(
    web: &WebSession,
    app_id: u32,
    context_id: u32,
) -> Result<Vec<InventoryItem>> {
    user_inventory_via(web, web.steam_id(), app_id, context_id).await
}

/// List any account's inventory for an app, as their privacy settings allow.
pub async fn user_inventory_via(
    web: &WebSession,
    steam_id: u64,
    app_id: u32,
    context_id: u32,
) -> Result<Vec<InventoryItem>> {
    let url = format!(
        "https://steamcommunity.com/inventory/{steam_id}/{app_id}/{context_id}?l=english&count=2000"
    );
    let body = web.get_text(&url).await;
    // Steam answers 403 for a private inventory, and for a friends-only one when signed out.
    if let Err(e) = &body
        && steam_id != web.steam_id()
        && classify(e).kind == ErrorKind::AuthRequired
        && signed_in(web).await?
    {
        return Err(TypedError::new(
            ErrorKind::PrivacyRestricted,
            format!("the inventory of {steam_id} is private or friends-only"),
        )
        .into());
    }
    if let Err(e) = &body
        && classify(e).kind == ErrorKind::NotFound
    {
        return Err(TypedError::new(
            ErrorKind::NotFound,
            format!("Steam has no inventory of {steam_id} for app {app_id} (context {context_id})"),
        )
        .into());
    }
    parse_inventory(&body?)
}

/// Whether Steam takes the session as signed in.
async fn signed_in(web: &WebSession) -> Result<bool> {
    let body = web
        .get_text(crate::web::web_token::CLIENTJSTOKEN_URL)
        .await
        .context("could not check the Steam web session")?;
    parse_logged_in(&body)
}

/// Read `logged_in` from a `clientjstoken` reply.
fn parse_logged_in(body: &str) -> Result<bool> {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("logged_in").and_then(Value::as_bool))
        .ok_or_else(|| {
            TypedError::new(
                ErrorKind::SourceChanged,
                "could not check the Steam web session: unexpected clientjstoken reply",
            )
            .into()
        })
}

/// Page actions of the Community Market.
const MARKET_ACTIONS: &str = "https://steamcommunity.com/market/actions";

/// Steam rejects larger pages.
const MARKET_PAGE: usize = 100;

/// Fetch the account's active market listings and open buy orders over an
/// existing web session.
pub async fn my_listings_via(web: &WebSession) -> Result<MyMarketState> {
    let filter = serde_json::json!({ "category": "active", "bGetAllData": true });
    let listings = my_market_items(web, "QueryMyListings", filter).await?;
    let buy_orders = my_market_items(web, "QueryMyBuyOrders", true.into()).await?;
    Ok(MyMarketState {
        listings: listings.iter().filter_map(parse_my_listing).collect(),
        buy_orders: buy_orders.iter().filter_map(parse_my_buy_order).collect(),
    })
}

/// Every page of an account list.
async fn my_market_items(web: &WebSession, action: &str, filter: Value) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    loop {
        let args = serde_json::json!([items.len(), MARKET_PAGE, filter]).to_string();
        let url = reqwest::Url::parse_with_params(MARKET_ACTIONS, [("q", action), ("qp", &args)])?;
        let body = web.query_action(url.as_str()).await?;
        let (page, total) = parse_items_page(&body)?;
        let done = page.is_empty();
        items.extend(page);
        if done || items.len() >= total {
            return Ok(items);
        }
    }
}

/// One page and the total count.
fn parse_items_page(body: &str) -> Result<(Vec<Value>, usize)> {
    let mut data = action_data(body)?;
    let Some(Value::Array(items)) = data.get_mut("rgItems").map(Value::take) else {
        return Err(market_changed("no items list"));
    };
    let total = data.get("cTotal").and_then(Value::as_u64).unwrap_or(0);
    Ok((items, total as usize))
}

/// Fetch the account's Steam Wallet balance over an existing web session.
pub async fn wallet_via(web: &WebSession) -> Result<WalletBalance> {
    let body = web
        .service_call(
            "IUserAccountService/GetClientWalletDetails",
            &serde_json::json!({}),
        )
        .await?;
    parse_wallet(&body)
}

/// A `reqwest` client for public (no-auth) market lookups.
fn public_client() -> Result<reqwest::Client> {
    crate::core::net::steam_web_client()
}

/// Look up an item's market price (`priceoverview`). Public — no session required.
/// `currency` is the Steam currency id (1 = USD, 2 = GBP, 3 = EUR, …).
pub async fn market_price(
    app_id: u32,
    market_hash_name: &str,
    currency: u32,
) -> Result<MarketPrice> {
    let client = public_client()?;
    let request = client
        .get("https://steamcommunity.com/market/priceoverview/")
        .query(&[
            ("appid", app_id.to_string()),
            ("currency", currency.to_string()),
            ("market_hash_name", market_hash_name.to_string()),
        ]);
    let resp = crate::core::net::send_with_retry(&client, request)
        .await
        .context("market price request failed")?;
    let v: Value = resp
        .json()
        .await
        .context("invalid price-overview response")?;
    if v.get("success").and_then(Value::as_bool) != Some(true) {
        bail!(
            "no market data for '{market_hash_name}' (it may not be marketable, or the name/app id \
             is wrong — names are case-sensitive and exact)"
        );
    }
    Ok(MarketPrice {
        market_hash_name: market_hash_name.to_string(),
        lowest_price: v
            .get("lowest_price")
            .and_then(Value::as_str)
            .map(String::from),
        median_price: v
            .get("median_price")
            .and_then(Value::as_str)
            .map(String::from),
        volume: v.get("volume").and_then(Value::as_str).map(String::from),
    })
}

/// Search the Community Market. Public — no session required. Returns
/// `(total_count, page_of_results)`.
///
/// Steam caps pages at 100.
pub async fn market_search(
    query: Option<&str>,
    app_id: Option<u32>,
    count: u32,
) -> Result<(u32, Vec<MarketSearchResult>)> {
    let query = query.map(str::trim).filter(|q| !q.is_empty());
    if query.is_none() && app_id.is_none() {
        return Err(TypedError::new(
            ErrorKind::InvalidInput,
            "market search needs a search text or an app id",
        )
        .into());
    }

    let client = public_client()?;
    let request = client
        .get(MARKET_ACTIONS)
        // Without it Steam answers HTML.
        .header(REQUEST_TYPE_HEADER, QUERY_ACTION)
        .query(&[
            ("q", "Search".to_string()),
            ("qp", search_params(query, app_id, count)),
        ]);
    let resp = crate::core::net::send_with_retry(&client, request)
        .await
        .context("market search request failed")?;
    let status = resp.status();
    let body = resp
        .text()
        .await
        .context("could not read the market search reply")?;
    if !status.is_success() {
        return Err(market_changed(format!("HTTP {}", status.as_u16())));
    }
    parse_search(&body)
}

/// The `Search` action's argument list.
fn search_params(query: Option<&str>, app_id: Option<u32>, count: u32) -> String {
    let mut params = serde_json::json!({ "start": 0, "count": count });
    if let Some(q) = query {
        params["strQuery"] = q.into();
    }
    if let Some(a) = app_id {
        params["appid"] = a.into();
    }
    Value::Array(vec![params]).to_string()
}

fn market_changed(detail: impl std::fmt::Display) -> anyhow::Error {
    TypedError::new(
        ErrorKind::SourceChanged,
        format!("unexpected Community Market reply: {detail}"),
    )
    .into()
}

/// A page action's `data`, if successful.
fn action_data(body: &str) -> Result<Value> {
    let mut v: Value = serde_json::from_str(body).map_err(market_changed)?;
    let data = v
        .get_mut("data")
        .filter(|d| d.is_object())
        .map(Value::take)
        .ok_or_else(|| market_changed("no data"))?;
    let result = data
        .get("eResult")
        .and_then(Value::as_i64)
        .ok_or_else(|| market_changed("no result code"))?;
    if result != 1 {
        bail!("the Community Market rejected the request (EResult {result})");
    }
    Ok(data)
}

fn parse_search(body: &str) -> Result<(u32, Vec<MarketSearchResult>)> {
    let data = action_data(body)?;
    if !data.get("results").is_some_and(Value::is_array) {
        return Err(market_changed("no results list"));
    }
    let total = data.get("total_count").and_then(Value::as_u64).unwrap_or(0) as u32;
    Ok((
        total,
        parse_json_array(&data, "results", parse_search_result),
    ))
}

/// Read `key` as a JSON array and map each element through `f`, dropping `None`s.
/// A missing key or non-array value yields an empty `Vec`.
fn parse_json_array<T>(v: &Value, key: &str, f: impl FnMut(&Value) -> Option<T>) -> Vec<T> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(f).collect())
        .unwrap_or_default()
}

fn parse_search_result(v: &Value) -> Option<MarketSearchResult> {
    let asset = v.get("asset_description");
    let app = v.get("app");
    let hash = v.get("strHash")?.as_str()?;
    let price = v
        .get("strMinSellSubtotal")
        .and_then(Value::as_str)
        .unwrap_or_default();
    Some(MarketSearchResult {
        name: asset
            .and_then(|a| a.get("market_name").or_else(|| a.get("name")))
            .and_then(Value::as_str)
            .unwrap_or(hash)
            .to_string(),
        market_hash_name: hash.to_string(),
        app_id: asset
            .and_then(|a| a.get("appid"))
            .or_else(|| app.and_then(|a| a.get("appid")))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        app_name: app
            .and_then(|a| a.get("strName"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        sell_listings: v.get("cSellOrders").and_then(Value::as_u64).unwrap_or(0) as u32,
        sell_price: minor_units(price),
        sell_price_text: price.to_string(),
    })
}

/// Price text to minor units.
fn minor_units(price: &str) -> u64 {
    let number = price.trim_matches(|c: char| !c.is_ascii_digit());
    let digits = |s: &str| -> u64 {
        s.chars()
            .filter(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap_or(0)
    };
    match number.rsplit_once(['.', ',']) {
        Some((whole, cents)) if cents.len() == 2 => digits(whole) * 100 + digits(cents),
        Some((whole, tenths)) if tenths.len() == 1 => digits(whole) * 100 + digits(tenths) * 10,
        _ => digits(number) * 100,
    }
}

/// Coerce a JSON value that may be a number or a numeric string into i64.
fn as_i64_loose(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

/// Coerce a JSON value that may be a number or numeric string into u64.
fn as_u64_loose(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn parse_inventory(body: &str) -> Result<Vec<InventoryItem>> {
    let v: Value = serde_json::from_str(body).context(
        "could not parse the inventory response (the web session may be invalid — try \
         `aurelia login --reconnect`)",
    )?;
    // An explicit failure (e.g. private inventory) comes back as success:0 + error.
    if v.get("success").and_then(Value::as_i64) == Some(0) {
        let err = v
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("inventory unavailable");
        bail!("{err}");
    }
    if let Some(err) = v.get("error").and_then(Value::as_str) {
        bail!("{err}");
    }
    // Steam's body for unknown accounts.
    if v.is_null() {
        return Err(TypedError::new(ErrorKind::NotFound, "Steam has no such inventory").into());
    }
    let Some(assets) = v.get("assets").and_then(Value::as_array) else {
        return Ok(Vec::new()); // empty inventory
    };

    // Index descriptions by (classid, instanceid) so each asset can be enriched.
    let mut descriptions: HashMap<(String, String), &Value> = HashMap::new();
    if let Some(arr) = v.get("descriptions").and_then(Value::as_array) {
        for d in arr {
            let cid = d
                .get("classid")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let iid = d
                .get("instanceid")
                .and_then(Value::as_str)
                .unwrap_or("0")
                .to_string();
            descriptions.insert((cid, iid), d);
        }
    }

    let mut items = Vec::with_capacity(assets.len());
    for a in assets {
        let class_id = a
            .get("classid")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let instance_id = a
            .get("instanceid")
            .and_then(Value::as_str)
            .unwrap_or("0")
            .to_string();
        let asset_id = a
            .get("assetid")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let amount = a.get("amount").and_then(as_u64_loose).unwrap_or(1);

        let desc = descriptions.get(&(class_id.clone(), instance_id));
        let get = |k: &str| {
            desc.and_then(|d| d.get(k).and_then(Value::as_str))
                .unwrap_or_default()
        };
        let flag = |k: &str| {
            desc.and_then(|d| d.get(k).and_then(Value::as_i64))
                .unwrap_or(0)
                == 1
        };
        let icon = desc
            .and_then(|d| d.get("icon_url").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(|s| format!("{ECON_IMAGE_BASE}{s}"));

        items.push(InventoryItem {
            asset_id,
            class_id,
            name: get("name").to_string(),
            market_hash_name: get("market_hash_name").to_string(),
            item_type: get("type").to_string(),
            amount,
            tradable: flag("tradable"),
            marketable: flag("marketable"),
            icon_url: icon,
        });
    }
    Ok(items)
}

fn parse_my_listing(v: &Value) -> Option<MyListing> {
    let listing = v.get("listing")?;
    let listing_id = listing.get("listingid")?.as_str()?.to_string();
    let name = v
        .get("description")
        .and_then(|d| d.get("market_hash_name").or_else(|| d.get("market_name")))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let price = listing.get("price").and_then(as_u64_loose).unwrap_or(0);
    Some(MyListing {
        listing_id,
        market_hash_name: name,
        price,
    })
}

fn parse_my_buy_order(v: &Value) -> Option<MyBuyOrder> {
    let order = v.get("order")?;
    let buy_order_id = order.get("buy_orderid")?.as_str()?.to_string();
    let name = order
        .get("hash_name")
        .or_else(|| v.get("description")?.get("market_hash_name"));
    Some(MyBuyOrder {
        buy_order_id,
        market_hash_name: name.and_then(Value::as_str).unwrap_or_default().to_string(),
        price: order.get("price").and_then(as_u64_loose).unwrap_or(0),
        quantity: order
            .get("quantity_remaining")
            .or_else(|| order.get("quantity"))
            .and_then(as_u64_loose)
            .unwrap_or(0),
    })
}

fn parse_wallet(body: &str) -> Result<WalletBalance> {
    let changed = |detail: &str| {
        TypedError::new(
            ErrorKind::SourceChanged,
            format!("unexpected wallet reply: {detail}"),
        )
    };
    let v: Value = serde_json::from_str(body).map_err(|e| changed(&e.to_string()))?;
    let wallet = v.get("response").ok_or_else(|| changed("no response"))?;
    if wallet.get("has_wallet").and_then(Value::as_bool) == Some(false) {
        return Err(
            TypedError::new(ErrorKind::NotFound, "this account has no Steam Wallet yet").into(),
        );
    }
    let balance_cents = wallet
        .get("balance")
        .and_then(as_i64_loose)
        .ok_or_else(|| changed("no balance"))?;
    let currency = wallet
        .get("currency_code")
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let country = ["wallet_country_code", "user_country_code"]
        .iter()
        .filter_map(|key| wallet.get(*key)?.as_str())
        .find(|code| !code.is_empty())
        .unwrap_or_default()
        .to_string();
    Ok(WalletBalance {
        formatted: format_currency(balance_cents, currency),
        balance_cents,
        currency,
        country,
    })
}

/// Format a minor-unit (cents) amount with the currency's code. Falls back to the
/// numeric currency id for unmapped currencies.
pub fn format_currency(cents: i64, currency: u32) -> String {
    let code = currency_code(currency);
    format!("{:.2} {code}", cents as f64 / 100.0)
}

/// Map a Steam currency id to its ISO-ish code (common subset).
fn currency_code(currency: u32) -> String {
    match currency {
        1 => "USD",
        2 => "GBP",
        3 => "EUR",
        4 => "CHF",
        5 => "RUB",
        6 => "PLN",
        7 => "BRL",
        8 => "JPY",
        9 => "NOK",
        13 => "SGD",
        16 => "KRW",
        17 => "TRY",
        18 => "UAH",
        19 => "MXN",
        20 => "CAD",
        21 => "AUD",
        22 => "NZD",
        23 => "CNY",
        24 => "INR",
        28 => "ZAR",
        29 => "HKD",
        _ => return format!("(currency {currency})"),
    }
    .to_string()
}

#[cfg(test)]
mod tests;
