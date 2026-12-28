//! A launcher hosting stand-in games itself.
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test(flavor = "multi_thread")]
async fn host_serves_games_without_a_daemon() {
    let tmp = tempfile::tempdir().unwrap();
    // SAFETY: this file's only test.
    unsafe {
        std::env::set_var("AURELIA_CONFIG_DIR", tmp.path().join("config"));
        std::env::set_var("XDG_RUNTIME_DIR", tmp.path());
    }
    let host = aurelia::host::start().await.unwrap();
    assert!(aurelia::host::is_running());

    // Launches learn this socket.
    let socket = aurelia::launch::steamworks_overlay::daemon_socket().unwrap();
    assert!(socket.starts_with(tmp.path()));
    let mode = std::fs::metadata(&socket).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    // Wine games get a token here.
    aurelia::launch::stand_in_dll::issue_token(480)
        .await
        .unwrap();

    // Forwarded commands belong to the daemon.
    let mut stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
    stream.write_all(&[0, 0, 0, 0, 0]).await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    assert!(answer.is_empty());

    let err = aurelia::host::shared_authed_client().await.err().unwrap();
    let kind = aurelia::core::error::classify(&err).kind;
    assert_eq!(kind, aurelia::core::error::ErrorKind::AuthRequired);

    drop(host);
    assert!(!socket.exists());
}
