use super::super::web_session_json;
use aurelia::web::web_session::WebSession;

const STEAM_ID: u64 = 76561198000000001;

#[test]
fn json_carries_the_cookie_and_expiry() {
    // Payload: {"exp":1798300000}
    let token = "h.eyJleHAiOjE3OTgzMDAwMDB9.s";
    let web = WebSession::new(STEAM_ID, token, Some("DE")).unwrap();
    assert_eq!(
        web_session_json(&web),
        serde_json::json!({
            "steam_id": "76561198000000001",
            "steam_login_secure": format!("76561198000000001%7C%7C{token}"),
            "expires_at": 1798300000u64,
        })
    );
}

#[test]
fn opaque_tokens_have_no_expiry() {
    let web = WebSession::new(STEAM_ID, "opaque", None).unwrap();
    assert!(web_session_json(&web)["expires_at"].is_null());
}
