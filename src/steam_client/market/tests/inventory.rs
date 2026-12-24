use super::super::*;

#[test]
fn null_reply_is_not_an_empty_inventory() {
    let err = parse_inventory("null").unwrap_err();
    assert_eq!(classify(&err).kind, ErrorKind::NotFound);
}

#[test]
fn error_reply_is_reported() {
    for body in [
        r#"{"error":"EYldRefreshAppIfNecessary failed"}"#,
        r#"{"success":0,"error":"EYldRefreshAppIfNecessary failed"}"#,
    ] {
        let err = parse_inventory(body).unwrap_err();
        assert!(err.to_string().contains("EYldRefresh"), "{body}: {err}");
    }
}

#[test]
fn empty_inventory_still_parses() {
    let body = r#"{"total_inventory_count":0,"success":1,"rwgrsn":-2}"#;
    assert!(parse_inventory(body).unwrap().is_empty());
}

#[test]
fn logged_in_follows_the_reply() {
    assert!(parse_logged_in(r#"{"logged_in":true,"steamid":"1"}"#).unwrap());
    assert!(!parse_logged_in(r#"{"logged_in":false,"steamid":""}"#).unwrap());
}

#[test]
fn unreadable_login_check_is_an_error() {
    for body in ["", "<html></html>", "{}", "null"] {
        let err = parse_logged_in(body).unwrap_err();
        assert_eq!(classify(&err).kind, ErrorKind::SourceChanged, "{body}");
    }
}
