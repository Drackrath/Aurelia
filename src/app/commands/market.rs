//! `market` command handlers.

use crate::app::commands::common::*;
use crate::app::output::table::Table;

use anyhow::Result;

/// `aurelia inventory <appid> [user]`: list an account's inventory.
pub(crate) async fn cmd_inventory(
    app_id: u32,
    user: Option<String>,
    context: u32,
    json: bool,
) -> Result<()> {
    let client = restored_client().await?;
    let web = aurelia::session::web_access(&client).await?;
    let steam_id = match user.as_deref() {
        // Web-token sessions know themselves too.
        None => web.steam_id(),
        Some(u) if u.trim().eq_ignore_ascii_case("me") => web.steam_id(),
        Some(u) => resolve_user_ident(&client, u).await?,
    };
    let items = aurelia::steam_client::user_inventory_via(&web, steam_id, app_id, context).await?;
    if json {
        print_json(&items);
        return Ok(());
    }
    if items.is_empty() {
        let whose = if steam_id == web.steam_id() {
            "your inventory".to_string()
        } else {
            format!("the inventory of {steam_id}")
        };
        cli_println!("No items in {whose} for app {app_id} (context {context}).");
        return Ok(());
    }
    let mut table = Table::new()
        .right("Amount")
        .left("Tradable")
        .left("Marketable")
        .left("Name");
    for it in &items {
        table.row([
            it.amount.to_string(),
            yesno(it.tradable).to_string(),
            yesno(it.marketable).to_string(),
            it.name.clone(),
        ]);
    }
    table.print();
    cli_println!("\n{} item stack(s).", items.len());
    Ok(())
}

/// `aurelia wallet`: show the account's Steam Wallet balance.
pub(crate) async fn cmd_wallet(json: bool) -> Result<()> {
    let web = web_access().await?;
    let w = aurelia::steam_client::wallet_via(&web).await?;
    if json {
        print_json(&serde_json::json!({
            "balance_cents": w.balance_cents,
            "currency": w.currency,
            "country": w.country,
            "formatted": w.formatted,
        }));
    } else {
        cli_println!("Wallet : {}", w.formatted);
        if !w.country.is_empty() {
            cli_println!("Country: {}", w.country);
        }
    }
    Ok(())
}

/// `aurelia web-session`: browser login for Steam.
pub(crate) async fn cmd_web_session(json: bool) -> Result<()> {
    // Pasted web tokens may not fit.
    let web = authed_client().await?.web_session().await?;
    if json {
        print_json(&web_session_json(&web));
        return Ok(());
    }
    cli_println!("SteamID: {}", web.steam_id());
    match web.expires_at() {
        Some(at) => {
            let left = at.saturating_sub(aurelia::core::time::now_unix()) / 60;
            cli_println!("Expires: in {} h {} min", left / 60, left % 60);
        }
        None => cli_println!("Expires: unknown"),
    }
    cli_println!("Use `--json` to print the login cookie. It gives access to your account.");
    Ok(())
}

/// The only place exposing the cookie.
fn web_session_json(web: &aurelia::web::web_session::WebSession) -> serde_json::Value {
    serde_json::json!({
        // JavaScript numbers would lose digits.
        "steam_id": web.steam_id().to_string(),
        "steam_login_secure": web.login_secure().expose(),
        "expires_at": web.expires_at(),
    })
}

/// `aurelia market price <appid> <name>`: look up an item's price (no login needed).
pub(crate) async fn cmd_market_price(
    app_id: u32,
    name: String,
    currency: u32,
    json: bool,
) -> Result<()> {
    let price = aurelia::steam_client::market_price(app_id, &name, currency).await?;
    if json {
        print_json(&serde_json::json!({
            "market_hash_name": price.market_hash_name,
            "lowest_price": price.lowest_price,
            "median_price": price.median_price,
            "volume": price.volume,
        }));
    } else {
        cli_println!("Item   : {}", price.market_hash_name);
        cli_println!("Lowest : {}", price.lowest_price.as_deref().unwrap_or("—"));
        cli_println!("Median : {}", price.median_price.as_deref().unwrap_or("—"));
        cli_println!(
            "Volume : {} sold in 24h",
            price.volume.as_deref().unwrap_or("0")
        );
    }
    Ok(())
}

/// `aurelia market search [query]`: search the Community Market (no login needed).
pub(crate) async fn cmd_market_search(
    query: Option<String>,
    app_id: Option<u32>,
    count: u32,
    json: bool,
) -> Result<()> {
    let (total, results) =
        aurelia::steam_client::market_search(query.as_deref(), app_id, count).await?;
    if json {
        print_json(&serde_json::json!({ "total_count": total, "results": results }));
        return Ok(());
    }
    if results.is_empty() {
        cli_println!("No market results.");
        return Ok(());
    }
    let mut table = Table::new().right("Price").right("Listings").left("Name");
    for r in &results {
        table.row([
            r.sell_price_text.clone(),
            r.sell_listings.to_string(),
            format!("{} [{}]", r.name, r.app_name),
        ]);
    }
    table.print();
    cli_println!("\nShowing {} of {} result(s).", results.len(), total);
    Ok(())
}

/// `aurelia market listings`: the account's active listings and open buy orders.
pub(crate) async fn cmd_market_listings(json: bool) -> Result<()> {
    let web = web_access().await?;
    let state = aurelia::steam_client::my_listings_via(&web).await?;
    if json {
        print_json(&state);
        return Ok(());
    }
    if state.listings.is_empty() && state.buy_orders.is_empty() {
        cli_println!("No active listings or open buy orders.");
        return Ok(());
    }
    if !state.listings.is_empty() {
        cli_println!("Active listings:");
        for l in &state.listings {
            cli_println!(
                "  [{}] {} — {} (minor units)",
                l.listing_id,
                l.market_hash_name,
                l.price
            );
        }
    }
    if !state.buy_orders.is_empty() {
        cli_println!("Buy orders:");
        for b in &state.buy_orders {
            cli_println!(
                "  [{}] {} x{} @ {} (minor units)",
                b.buy_order_id,
                b.market_hash_name,
                b.quantity,
                b.price
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
