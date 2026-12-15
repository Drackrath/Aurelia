use super::super::run::refund_attempt;
use aurelia::core::error::ErrorKind;

#[test]
fn a_refusal_before_downloading_is_refunded() {
    assert!(refund_attempt(ErrorKind::SteamRunning, 0));
    assert!(refund_attempt(ErrorKind::SteamDownloading, 0));
}

#[test]
fn a_stop_after_downloading_counts() {
    assert!(!refund_attempt(ErrorKind::SteamDownloading, 1));
    assert!(!refund_attempt(ErrorKind::SteamRunning, 1));
}

#[test]
fn other_failures_count() {
    assert!(!refund_attempt(ErrorKind::Cancelled, 0));
}
