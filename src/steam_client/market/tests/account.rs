use super::super::*;

fn page(items: &str, total: usize) -> String {
    format!(r#"{{"data":{{"eResult":1,"rgItems":[{items}],"cTotal":{total}}}}}"#)
}

#[test]
fn reads_a_listing() {
    let body = page(
        r#"{"listing":{"listingid":"123","price":"115","steam_fee":"5","publisher_fee":"11"},
            "description":{"appid":730,"market_name":"Prisma Case","market_hash_name":"Prisma Case"}}"#,
        7,
    );
    let (items, total) = parse_items_page(&body).unwrap();
    assert_eq!(total, 7);
    let l = parse_my_listing(&items[0]).unwrap();
    assert_eq!(l.listing_id, "123");
    assert_eq!(l.market_hash_name, "Prisma Case");
    assert_eq!(l.price, 115);
}

#[test]
fn reads_a_buy_order() {
    let body = page(
        r#"{"order":{"buy_orderid":"9","appid":730,"price":"100","quantity":"5",
            "quantity_remaining":"3"},"description":{"market_hash_name":"Prisma Case"}}"#,
        1,
    );
    let (items, _) = parse_items_page(&body).unwrap();
    let o = parse_my_buy_order(&items[0]).unwrap();
    assert_eq!(o.buy_order_id, "9");
    assert_eq!(o.market_hash_name, "Prisma Case");
    assert_eq!(o.price, 100);
    assert_eq!(o.quantity, 3);
}

#[test]
fn no_listings_is_not_an_error() {
    let (items, total) = parse_items_page(&page("", 0)).unwrap();
    assert!(items.is_empty());
    assert_eq!(total, 0);
}

#[test]
fn changed_list_is_an_error() {
    for body in ["<html>", r#"{"data":{"eResult":1}}"#] {
        let err = parse_items_page(body).unwrap_err();
        assert_eq!(classify(&err).kind, ErrorKind::SourceChanged, "{body}");
    }
}

#[test]
fn reads_the_wallet() {
    let body = r#"{"response":{"has_wallet":true,"user_country_code":"DE",
        "wallet_country_code":"AT","balance":"1234","currency_code":3}}"#;
    let w = parse_wallet(body).unwrap();
    assert_eq!(w.balance_cents, 1234);
    assert_eq!(w.currency, 3);
    assert_eq!(w.country, "AT");
    assert_eq!(w.formatted, "12.34 EUR");
}

#[test]
fn missing_wallet_is_reported() {
    let err = parse_wallet(r#"{"response":{"has_wallet":false}}"#).unwrap_err();
    assert_eq!(classify(&err).kind, ErrorKind::NotFound);
}

#[test]
fn changed_wallet_is_an_error() {
    for body in ["<html>", "{}", r#"{"response":{}}"#] {
        let err = parse_wallet(body).unwrap_err();
        assert_eq!(classify(&err).kind, ErrorKind::SourceChanged, "{body}");
    }
}
