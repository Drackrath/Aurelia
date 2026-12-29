use super::*;

/// Builds an `HTTP_SEND` body.
pub fn send_body(
    token: u32,
    method: u8,
    flags: u8,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Vec<u8> {
    let mut out = token.to_le_bytes().to_vec();
    out.push(method);
    out.push(flags);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    put_blob(&mut out, url.as_bytes());
    out.extend_from_slice(&(headers.len() as u32).to_le_bytes());
    for (n, v) in headers {
        put_blob(&mut out, n.as_bytes());
        put_blob(&mut out, v.as_bytes());
    }
    put_blob(&mut out, body);
    out
}

#[test]
fn parses_a_full_send() {
    let body = send_body(
        7,
        3,
        send_flag::VERIFY_CERT,
        "https://example.com/api?x=1",
        &[("X-Game", "1"), ("Content-Type", "text/plain")],
        b"payload",
    );
    let req = parse_send(&body).unwrap();
    assert_eq!(req.token, 7);
    assert_eq!(req.method, reqwest::Method::POST);
    assert!(req.verify);
    assert_eq!(req.activity, DEFAULT_ACTIVITY);
    assert_eq!(req.total, None);
    assert_eq!(req.url.as_str(), "https://example.com/api?x=1");
    assert_eq!(req.headers.len(), 2);
    assert_eq!(req.headers[0].0.as_str(), "x-game");
    assert_eq!(req.body, b"payload");
}

#[test]
fn timeouts_come_in_milliseconds() {
    let mut body = send_body(1, 1, 0, "http://h/", &[], b"");
    body[6..10].copy_from_slice(&1500u32.to_le_bytes());
    body[10..14].copy_from_slice(&20u32.to_le_bytes());
    let req = parse_send(&body).unwrap();
    assert!(!req.verify);
    assert_eq!(req.activity, Duration::from_millis(1500));
    assert_eq!(req.total, Some(Duration::from_millis(20)));
}

#[test]
fn refuses_bad_requests() {
    // Method 0 is invalid.
    assert!(parse_send(&send_body(1, 0, 0, "http://h/", &[], b"")).is_none());
    assert!(parse_send(&send_body(1, 8, 0, "http://h/", &[], b"")).is_none());
    for url in ["file:///etc/passwd", "ftp://h/", "not a url", "http://"] {
        assert!(
            parse_send(&send_body(1, 1, 0, url, &[], b"")).is_none(),
            "{url}"
        );
    }
    let long = format!("http://h/{}", "a".repeat(MAX_URL));
    assert!(parse_send(&send_body(1, 1, 0, &long, &[], b"")).is_none());
    // Header injection refused.
    let bad = send_body(1, 1, 0, "http://h/", &[("X", "a\r\nEvil: 1")], b"");
    assert!(parse_send(&bad).is_none());
    let bad = send_body(1, 1, 0, "http://h/", &[("Bad Name", "a")], b"");
    assert!(parse_send(&bad).is_none());
    let mut trailing = send_body(1, 1, 0, "http://h/", &[], b"");
    trailing.push(0);
    assert!(parse_send(&trailing).is_none());
    assert!(parse_send(&[1, 2, 3]).is_none());
}

#[test]
fn every_steam_method_maps() {
    let names: Vec<_> = (1..=7).map(|m| method_of(m).unwrap().to_string()).collect();
    assert_eq!(
        names,
        ["GET", "HEAD", "POST", "PUT", "DELETE", "OPTIONS", "PATCH"]
    );
    assert_eq!(method_of(0), None);
}

#[test]
fn head_and_outcome_layouts() {
    let head = head_body(404, None, &[("a".into(), b"1".to_vec())]);
    let mut f = Fields::new(&head);
    assert_eq!(f.u8(), Some(outcome::OK));
    assert_eq!(f.u32(), Some(404));
    assert_eq!(f.u64(), Some(UNKNOWN_LENGTH));
    assert_eq!(f.u32(), Some(1));
    assert_eq!(f.blob(), Some(&b"a"[..]));
    assert_eq!(f.blob(), Some(&b"1"[..]));
    assert!(f.rest().is_empty());
    assert_eq!(outcome_body(outcome::END, b""), vec![1, 0, 0, 0, 0]);
}

#[tokio::test]
async fn unknown_transfers_fail_and_cancel_reports() {
    let transfers = Transfers::default();
    let mut read = 9u32.to_le_bytes().to_vec();
    read.extend_from_slice(&16u32.to_le_bytes());
    let (code, body) = transfers.answer(cmd::HTTP_READ, &read).await;
    assert_eq!(code, status::OK);
    assert_eq!(body[0], outcome::FAILED);
    let (code, body) = transfers
        .answer(cmd::HTTP_CANCEL, &9u32.to_le_bytes())
        .await;
    assert_eq!((code, body), (status::OK, vec![0]));
    let (code, _) = transfers.answer(cmd::HTTP_READ, &[1]).await;
    assert_eq!(code, status::MALFORMED);
    let (code, _) = transfers.answer(cmd::HTTP_SEND, &[1]).await;
    assert_eq!(code, status::MALFORMED);
}
