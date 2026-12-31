use super::super::*;

/// Trimmed reply from 2026-12-29.
const REPLY: &str = r#"{"data":{"eResult":1,"start":0,"total_count":3,"grouping":1,"facets":[],
"results":[{"strHash":"Prisma Case","cSellOrders":24310,"cBuyOrders":0,"eCurrency":1,
"strMinSellSubtotal":"$1.32","asset_description":{"appid":730,"name":"Prisma Case",
"market_name":"Prisma Case","market_hash_name":"Prisma Case"},
"app":{"appid":730,"strName":"Counter-Strike 2"}}]}}"#;

#[test]
fn reads_a_search_reply() {
    let (total, results) = parse_search(REPLY).unwrap();
    assert_eq!(total, 3);
    assert_eq!(results.len(), 1);
    let r = &results[0];
    assert_eq!(r.name, "Prisma Case");
    assert_eq!(r.market_hash_name, "Prisma Case");
    assert_eq!(r.app_id, 730);
    assert_eq!(r.app_name, "Counter-Strike 2");
    assert_eq!(r.sell_listings, 24310);
    assert_eq!(r.sell_price, 132);
    assert_eq!(r.sell_price_text, "$1.32");
}

#[test]
fn no_matches_is_not_an_error() {
    let body = r#"{"data":{"eResult":1,"start":0,"total_count":0,"results":[]}}"#;
    let (total, results) = parse_search(body).unwrap();
    assert_eq!(total, 0);
    assert!(results.is_empty());
}

#[test]
fn changed_reply_is_an_error() {
    for body in [
        "<!DOCTYPE html>",
        "{}",
        r#"{"data":null}"#,
        r#"{"data":{"eResult":1}}"#,
    ] {
        let err = parse_search(body).unwrap_err();
        assert_eq!(classify(&err).kind, ErrorKind::SourceChanged, "{body}");
    }
}

#[test]
fn rejected_search_is_an_error() {
    let err = parse_search(r#"{"data":{"eResult":8,"results":[]}}"#).unwrap_err();
    assert!(err.to_string().contains('8'), "{err}");
}

#[test]
fn params_carry_only_what_is_set() {
    let v: Value = serde_json::from_str(&search_params(Some("a \"b\""), Some(730), 5)).unwrap();
    assert_eq!(
        v,
        serde_json::json!([{ "strQuery": "a \"b\"", "appid": 730, "start": 0, "count": 5 }])
    );
    let v: Value = serde_json::from_str(&search_params(None, Some(440), 20)).unwrap();
    assert!(v[0].get("strQuery").is_none());
}

#[tokio::test]
async fn needs_a_query_or_an_app() {
    let err = market_search(Some("  "), None, 5).await.unwrap_err();
    assert_eq!(classify(&err).kind, ErrorKind::InvalidInput);
}

#[test]
fn prices_become_minor_units() {
    for (text, want) in [
        ("$1.32", 132),
        ("0,03€", 3),
        ("1.234,56€", 123456),
        ("$1,234.56", 123456),
        ("12,--€", 1200),
        ("1.234,--€", 123400),
        ("1 234,5 pуб.", 123450),
        ("¥ 1,234", 123400),
        ("₩ 50", 5000),
        ("₹ 1,23,456.78", 12345678),
        ("", 0),
    ] {
        assert_eq!(minor_units(text), want, "{text}");
    }
}
