use super::*;

#[test]
fn apply_rounds_to_seconds() {
    assert_eq!(apply(1_800_000_000_500, 0), 1_800_000_000);
    assert_eq!(apply(1_800_000_000_000, 61_000), 1_800_000_061);
    assert_eq!(apply(500, -10_000), 0);
}

#[test]
fn not_logged_in_fails() {
    let client = SteamClient::new().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    assert!(rt.block_on(client.server_time()).is_err());
}
