use crate::steam_client::device_name::default_for;
use crate::steam_client::{FALLBACK_DEVICE_NAME, SteamClient, sanitize_device_name};

#[test]
fn default_names_the_machine() {
    assert_eq!(default_for(Some("archbox")), "Aurelia on archbox");
    assert_eq!(default_for(Some("  ")), FALLBACK_DEVICE_NAME);
    assert_eq!(default_for(None), FALLBACK_DEVICE_NAME);
}

#[test]
fn names_are_one_capped_line() {
    assert_eq!(
        sanitize_device_name("  Heroic\n on\tdeck ").as_deref(),
        Some("Heroic on deck")
    );
    assert_eq!(sanitize_device_name(" \n "), None);
    let long = sanitize_device_name(&"x".repeat(200)).unwrap();
    assert_eq!(long.chars().count(), 64);
    let host = "h".repeat(100);
    assert_eq!(default_for(Some(&host)).chars().count(), 64);
}

#[test]
fn blank_name_keeps_the_default() {
    let mut client = SteamClient::new().unwrap();
    let default = client.device_name().to_string();
    assert!(default.starts_with(FALLBACK_DEVICE_NAME));
    client.set_device_name("   ");
    assert_eq!(client.device_name(), default);
    client.set_device_name("Heroic on deck");
    assert_eq!(client.device_name(), "Heroic on deck");
}
