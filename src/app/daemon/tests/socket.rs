#![cfg(target_os = "linux")]

use super::super::*;

#[test]
fn launches_learn_the_daemon_socket() {
    publish_socket_path();
    let published = aurelia::launch::steamworks_overlay::daemon_socket();
    assert_eq!(
        published,
        Some(std::path::PathBuf::from(transport::endpoint()))
    );
}
