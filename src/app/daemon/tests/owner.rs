use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use super::super::owner::wait_for_exit;

/// Wait on another thread, bounded.
fn wait_bounded(pid: u32, limit: Duration) -> Option<bool> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(wait_for_exit(pid));
    });
    rx.recv_timeout(limit).ok()
}

#[cfg(unix)]
fn long_child() -> std::process::Child {
    Command::new("sleep").arg("30").spawn().unwrap()
}

#[cfg(windows)]
fn long_child() -> std::process::Child {
    Command::new("ping")
        .args(["-n", "30", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn returns_when_owner_exits() {
    let mut child = long_child();
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(wait_for_exit(pid));
    });
    // Still waiting while alive
    assert!(rx.recv_timeout(Duration::from_millis(700)).is_err());
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true));
}

#[test]
fn gone_owner_returns_at_once() {
    let mut child = long_child();
    let pid = child.id();
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(wait_bounded(pid, Duration::from_secs(5)), Some(true));
}

#[cfg(unix)]
#[test]
fn rejects_group_pids() {
    // Would signal a process group
    assert!(!wait_for_exit(0));
    assert!(!wait_for_exit(u32::MAX));
}
