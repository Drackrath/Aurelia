use super::super::*;

const APP: u32 = 4_000_001;

#[test]
fn stop_signals_a_running_operation() {
    let (guard, state) = InstallGuard::begin(APP).unwrap();
    assert!(is_active(APP));
    assert!(InstallGuard::begin(APP).is_err());

    assert_eq!(stop(APP, true).unwrap(), StopOutcome::Signalled);
    let s = state.read().unwrap();
    assert!(s.is_paused && s.abort_signal.load(Ordering::SeqCst));
    drop(s);

    drop(guard);
    assert!(!is_active(APP));
}

#[test]
fn only_a_drop_before_the_end_stops() {
    let (guard, state) = InstallGuard::begin(APP + 1).unwrap();
    drop(guard);
    assert!(stop_requested(&state));

    let (mut guard, state) = InstallGuard::begin(APP + 1).unwrap();
    guard.finish();
    drop(guard);
    assert!(!stop_requested(&state));
    assert!(!is_active(APP + 1));
}

#[tokio::test]
async fn drive_reports_every_step_and_the_failure() {
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    for state in [
        DownloadProgressState::Downloading,
        DownloadProgressState::Failed,
    ] {
        tx.send(DownloadProgress {
            state,
            error_kind: Some(ErrorKind::DiskFull),
            ..Default::default()
        })
        .await
        .unwrap();
    }
    drop(tx);
    let mut seen = 0;
    let result = drive(rx, &mut |_| seen += 1).await;
    assert_eq!(seen, 2);
    assert_eq!(classify(&result.unwrap_err()).kind, ErrorKind::DiskFull);
}
