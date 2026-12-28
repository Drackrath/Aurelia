use super::*;

#[test]
fn mac_lists_standalone_but_not_host() {
    assert!(mac_launch_target("windows-standalone"));
    assert!(mac_launch_target("windows-wine") && mac_launch_target("macos-host"));
    assert!(!mac_launch_target("windows-host"));
}
