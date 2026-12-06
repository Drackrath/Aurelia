use super::*;

const A: Token = [7u8; TOKEN_LEN];
const B: Token = [9u8; TOKEN_LEN];

#[test]
fn ct_eq_matches_only_equal_tokens() {
    assert!(ct_eq(&A, &A));
    assert!(!ct_eq(&A, &B));
    let mut last = A;
    last[TOKEN_LEN - 1] ^= 1;
    assert!(!ct_eq(&A, &last));
}

#[test]
fn admit_returns_bound_app() {
    let now = Instant::now();
    let mut t = Tokens::default();
    t.issue(480, A, now);
    t.issue(570, B, now);
    assert_eq!(t.admit(&A, now), Some(480));
    assert_eq!(t.admit(&B, now), Some(570));
    assert_eq!(t.admit(&[1u8; TOKEN_LEN], now), None);
}

#[test]
fn unknown_table_admits_nothing() {
    let mut t = Tokens::default();
    assert_eq!(t.admit(&A, Instant::now()), None);
}

#[test]
fn unused_tokens_expire() {
    let now = Instant::now();
    let mut t = Tokens::default();
    t.issue(480, A, now);
    let late = now + UNUSED_TTL + Duration::from_secs(1);
    assert_eq!(t.admit(&A, late), None);
    assert!(t.entries.is_empty());
}

#[test]
fn used_tokens_survive_the_ttl() {
    let now = Instant::now();
    let mut t = Tokens::default();
    t.issue(480, A, now);
    assert_eq!(t.admit(&A, now), Some(480));
    // Games may reconnect later.
    let late = now + UNUSED_TTL * 3;
    assert_eq!(t.admit(&A, late), Some(480));
}

#[test]
fn revoke_removes_one_token() {
    let now = Instant::now();
    let mut t = Tokens::default();
    let a = t.issue(480, A, now);
    t.issue(570, B, now);
    t.revoke(a);
    assert_eq!(t.admit(&A, now), None);
    assert_eq!(t.admit(&B, now), Some(570));
    assert_eq!(t.entries.len(), 1);
}

#[test]
fn app_zero_never_admits() {
    let now = Instant::now();
    let mut t = Tokens::default();
    t.issue(0, A, now);
    assert_eq!(t.admit(&A, now), None);
}

#[test]
fn grant_round_trips() {
    let payload = grant_payload(40_123, &A);
    assert_eq!(payload.len(), 2 + TOKEN_LEN);
    assert_eq!(&payload[..2], &40_123u16.to_le_bytes());
    assert_eq!(parse_grant(&payload), Some((40_123, A)));
}

#[test]
fn empty_or_bad_grant_is_refusal() {
    assert_eq!(parse_grant(&[]), None);
    assert_eq!(parse_grant(&grant_payload(0, &A)), None);
    assert_eq!(parse_grant(&[1, 2, 3]), None);
}
