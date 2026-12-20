//! Peer auth sessions over IPC.

use super::*;
use aurelia::steam_client::auth_ticket::{
    SessionHeader, TICKET_TYPE_SESSION, build_auth_part, build_session_ticket,
};
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::{Pkcs1v15Sign, PrivateKey as RsaPrivateKey};
use sha1::{Digest, Sha1};
use std::net::Ipv4Addr;

use crate::app::daemon::steamworks_sessions::{begin_request, cmd as session_cmd};

/// Test-only key, not Steam's.
const TEST_KEY: &str = "-----BEGIN RSA PRIVATE KEY-----
MIICXQIBAAKBgQD3IvYX6HMpPpU+j88g6hGilmauA/pNN8otjA9DolaQ6gDpYdnX
S3ndODCcYqdqNiMG7UnfZEQntzyblvUEXhJDHeut3oedVxHpvK+5LxbLa+ICqxP/
f28Bcc2cHsQx3TTj+LOQaznbXQ1s6HiYLdrwEGItET1RFMZ7fCByyhlGXQIDAQAB
AoGAIE1LiThyxPNPIow9cHnnsC6kYR5X+vvNy0JBRH/VfL95Owf1JzTQSt/rSqWC
aFmHHoKpYy+B0QccPuHuSJHbJPTjDMRDf8UhysrB++PU8kOwrO7OWb+RHozNGZtc
dB6i+fuChO19sLWAagT6CKwU7wqpJlWOsqUeAcvgmyj4PYECQQD/xhSgqP08OP5Z
uV9UjljuzwlqUlIaTwPxbxZD51wsMBHl1lV0GfERKMAhKGqrD3MTvWETbWySTeFx
ld2zswMxAkEA91rswzYR1KEYcAdtGwBJG552AsuVMK4Ayo5Eki3XF+l8lhtRzDDD
xKhCs/IbwWMYGvEnmXw095pnqFNDVUvy7QJATkr283rnEXEswpBQ0xRDus4bRrVu
NmlrfpMPkLeYalpIkD88py5tsV/09/FkPXqcMjWtKoI7UsmOMfO7Co/IcQJBAK3q
STQMDUdiKSuDnSvx7HU12iWm/HOotDe3BfF9t5FBgm6MMNwPoWXhJF0fKnKzeNxg
mIYrNZauApnwSRRs/RUCQQCrQRJ//zKTTHp9nVl+wbzjwhSngPGv12lv1ESn1ORD
fKaNRbV3WZAU3ve4wATT7KuUlCY0y+QYO722HA7yPGAn
-----END RSA PRIVATE KEY-----
";

pub const PEER: u64 = SID + 7;

fn private_key() -> RsaPrivateKey {
    RsaPrivateKey::from_pkcs1_pem(TEST_KEY).unwrap()
}

/// Public half for the fake.
pub fn test_key() -> rsa::PublicKey {
    private_key().to_public_key()
}

/// Peer session ticket, signed, one DLC.
fn ticket(steam_id: u64, app_id: u32, expires: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&4u32.to_le_bytes());
    body.extend_from_slice(&steam_id.to_le_bytes());
    body.extend_from_slice(&app_id.to_le_bytes());
    body.extend_from_slice(&[0; 12]);
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&expires.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(&1001u32.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    let len = u32::try_from(body.len()).unwrap();
    body[..4].copy_from_slice(&len.to_le_bytes());
    let digest = Sha1::digest(&body);
    let signature = private_key()
        .sign(Pkcs1v15Sign::new::<Sha1>(), &digest)
        .unwrap();
    body.extend_from_slice(&signature);
    let mut token = 1u64.to_le_bytes().to_vec();
    token.extend_from_slice(&steam_id.to_le_bytes());
    token.extend_from_slice(&0u32.to_le_bytes());
    let header = SessionHeader {
        ticket_type: TICKET_TYPE_SESSION,
        external_ip: Ipv4Addr::LOCALHOST,
        connected_ms: 1,
        connection_count: 1,
    };
    build_session_ticket(&build_auth_part(&token, &header), &body)
}

pub fn valid(app_id: u32) -> Vec<u8> {
    ticket(PEER, app_id, u32::MAX)
}

/// Result, handle, acked, DLCs.
pub fn begun(reply: &[u8]) -> (u32, u32, u8, Vec<u32>) {
    let mut f = Fields::new(reply);
    let head = (f.u32().unwrap(), f.u32().unwrap(), f.u8().unwrap());
    let dlcs = (0..f.u32().unwrap()).map(|_| f.u32().unwrap()).collect();
    (head.0, head.1, head.2, dlcs)
}

#[tokio::test]
async fn begin_lists_push_and_end() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(480), None).await;

    let body = begin_request(PEER, &valid(480));
    let (code, reply) = game.ask(1, session_cmd::BEGIN_AUTH_SESSION, &body).await;
    assert_eq!(code, status::OK);
    assert_eq!(begun(&reply), (0, 501, 1, vec![1001]));
    let listed = fake.begun.lock().unwrap().clone();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].0, PEER);
    assert_eq!(listed[0].1, valid(480)[..52]);

    // Same peer again is a duplicate.
    let (_, reply) = game.ask(2, session_cmd::BEGIN_AUTH_SESSION, &body).await;
    assert_eq!(begun(&reply).0, begin_result::DUPLICATE_REQUEST);

    // Steam's verdict reaches this game.
    let event = TicketAuthEvent {
        handle: Some(501),
        steam_id: PEER,
        owner_steam_id: PEER,
        game_id: 480,
        ticket_crc: 1,
        estate: 1,
        response: 6,
    };
    fake.events.lock().unwrap().push(event.clone());
    router.dispatch(fake.ticket_events().await);
    let (kind, payload) = game.next().await;
    assert_eq!(kind, proto::C_SW_PUSH);
    assert_eq!(payload, ticket_auth_payload(501, &event));

    let end = PEER.to_le_bytes();
    let (code, found) = game.ask(3, session_cmd::END_AUTH_SESSION, &end).await;
    assert_eq!((code, found), (status::OK, vec![1]));
    let (_, found) = game.ask(4, session_cmd::END_AUTH_SESSION, &end).await;
    assert_eq!(found, vec![0]);
    assert_eq!(*fake.ended.lock().unwrap(), vec![501]);
    assert!(router.is_empty());
    game.hang_up().await;
}

#[tokio::test]
async fn bad_tickets_get_begin_results() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(480), None).await;
    let expired = ticket(PEER, 480, 1);
    let mut forged = valid(480);
    let last = forged.len() - 1;
    forged[last] ^= 1;
    let cases = [
        (
            begin_request(PEER, &valid(440)),
            begin_result::GAME_MISMATCH,
        ),
        (begin_request(PEER, &expired), begin_result::EXPIRED_TICKET),
        (begin_request(PEER, &forged), begin_result::INVALID_TICKET),
        (
            begin_request(PEER + 1, &valid(480)),
            begin_result::INVALID_TICKET,
        ),
        (
            begin_request(PEER, &valid(480)[..60]),
            begin_result::INVALID_TICKET,
        ),
    ];
    for (i, (body, want)) in cases.iter().enumerate() {
        let id = u32::try_from(i).unwrap();
        let (code, reply) = game.ask(id, session_cmd::BEGIN_AUTH_SESSION, body).await;
        assert_eq!((code, begun(&reply)), (status::OK, (*want, 0, 0, vec![])));
    }
    let (code, _) = game.ask(9, session_cmd::BEGIN_AUTH_SESSION, &[1]).await;
    assert_eq!(code, status::MALFORMED);
    assert!(fake.begun.lock().unwrap().is_empty());
    game.hang_up().await;
}

#[tokio::test]
async fn unlisted_ticket_still_begins_locally() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(481), None).await;
    let body = begin_request(PEER, &valid(481));
    let (_, reply) = game.ask(1, session_cmd::BEGIN_AUTH_SESSION, &body).await;
    assert_eq!(begun(&reply), (0, 0, 0, vec![1001]));
    assert!(router.is_empty());
    let (_, found) = game
        .ask(2, session_cmd::END_AUTH_SESSION, &PEER.to_le_bytes())
        .await;
    assert_eq!(found, vec![1]);
    assert!(fake.ended.lock().unwrap().is_empty());
    game.hang_up().await;
}

#[tokio::test]
async fn disconnect_ends_peer_sessions() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(480), None).await;
    let body = begin_request(PEER, &valid(480));
    game.ask(1, session_cmd::BEGIN_AUTH_SESSION, &body).await;
    assert!(!router.is_empty());
    game.hang_up().await;
    assert!(router.is_empty());
    assert_eq!(*fake.ended.lock().unwrap(), vec![501]);
}

#[tokio::test]
async fn offline_checks_locally_only() {
    let fake = offline(&[(480, vec![0xCC])]);
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(480), None).await;
    let body = begin_request(PEER, &valid(480));
    let (code, reply) = game.ask(1, session_cmd::BEGIN_AUTH_SESSION, &body).await;
    assert_eq!((code, begun(&reply)), (status::OK, (0, 0, 0, vec![1001])));
    assert!(fake.begun.lock().unwrap().is_empty());
    game.hang_up().await;
}

#[tokio::test]
async fn logged_out_has_no_session() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    *fake.steam_id.lock().unwrap() = None;
    let body = begin_request(PEER, &valid(480));
    let (code, _) = game.ask(1, session_cmd::BEGIN_AUTH_SESSION, &body).await;
    assert_eq!(code, status::NO_SESSION);
    game.hang_up().await;
}
