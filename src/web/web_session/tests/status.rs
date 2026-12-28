use super::super::*;
use reqwest::StatusCode;

#[test]
fn failure_statuses_are_typed_errors() {
    for (code, kind) in [
        (400, ErrorKind::Unknown),
        (404, ErrorKind::NotFound),
        (500, ErrorKind::NetworkTimeout),
        (503, ErrorKind::NetworkTimeout),
    ] {
        let err = failed_status(StatusCode::from_u16(code).unwrap()).unwrap();
        assert_eq!(err.kind, kind, "{code}");
    }
    assert!(failed_status(StatusCode::OK).is_none());
}
