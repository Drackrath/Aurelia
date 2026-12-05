use super::*;
use crate::steam_client::auth_ticket::{
    SessionHeader, TICKET_TYPE_SESSION, build_auth_part, build_session_ticket,
};
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::{Pkcs1v15Sign, PrivateKey as RsaPrivateKey};
use sha1::{Digest, Sha1};
use std::net::Ipv4Addr;

/// Test-only key, not Steam's.
pub const TEST_KEY: &str = "-----BEGIN RSA PRIVATE KEY-----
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

const PEER: u64 = 76_561_198_000_000_001;
const OTHER: u64 = 76_561_198_000_000_002;
const APP: u32 = 480;
const NOW: u32 = 1_800_000_000;

fn private_key() -> RsaPrivateKey {
    RsaPrivateKey::from_pkcs1_pem(TEST_KEY).unwrap()
}

fn public_key() -> RsaPublicKey {
    private_key().to_public_key()
}

/// Signed ownership ticket with DLC.
fn ownership(steam_id: u64, app_id: u32, expires: u32, key: &RsaPrivateKey) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&4u32.to_le_bytes());
    body.extend_from_slice(&steam_id.to_le_bytes());
    body.extend_from_slice(&app_id.to_le_bytes());
    body.extend_from_slice(&[0; 12]);
    body.extend_from_slice(&(expires - 86_400).to_le_bytes());
    body.extend_from_slice(&expires.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(&123u32.to_le_bytes());
    body.extend_from_slice(&2u16.to_le_bytes());
    body.extend_from_slice(&1001u32.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(&5u32.to_le_bytes());
    body.extend_from_slice(&1002u32.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    let len = u32::try_from(body.len()).unwrap();
    body[..4].copy_from_slice(&len.to_le_bytes());
    let digest = Sha1::digest(&body);
    let signature = key.sign(Pkcs1v15Sign::new::<Sha1>(), &digest).unwrap();
    body.extend_from_slice(&signature);
    body
}

fn token(steam_id: u64) -> Vec<u8> {
    let mut out = 0x1122_3344_5566_7788u64.to_le_bytes().to_vec();
    out.extend_from_slice(&steam_id.to_le_bytes());
    out.extend_from_slice(&NOW.to_le_bytes());
    out
}

/// Session ticket a peer sends.
pub fn session_ticket(token_sid: u64, owner_sid: u64, app_id: u32, expires: u32) -> Vec<u8> {
    let header = SessionHeader {
        ticket_type: TICKET_TYPE_SESSION,
        external_ip: Ipv4Addr::new(203, 0, 113, 7),
        connected_ms: 1000,
        connection_count: 1,
    };
    let auth = build_auth_part(&token(token_sid), &header);
    build_session_ticket(
        &auth,
        &ownership(owner_sid, app_id, expires, &private_key()),
    )
}

#[test]
fn valid_ticket_passes_with_dlcs() {
    let ticket = session_ticket(PEER, PEER, APP, NOW + 60);
    let checked = check(&ticket, PEER, APP, NOW, &public_key()).unwrap();
    assert_eq!(checked.ownership.steam_id, PEER);
    assert_eq!(checked.ownership.app_id, APP);
    assert_eq!(checked.auth_part, ticket[..52]);
    assert_eq!(checked.dlcs, vec![1001, 1002]);
}

#[test]
fn wrong_steam_id_is_invalid() {
    let ticket = session_ticket(PEER, PEER, APP, NOW + 60);
    assert_eq!(
        check(&ticket, OTHER, APP, NOW, &public_key()),
        Err(begin_result::INVALID_TICKET)
    );
    // Token and ownership disagree.
    let mixed = session_ticket(PEER, OTHER, APP, NOW + 60);
    assert_eq!(
        check(&mixed, PEER, APP, NOW, &public_key()),
        Err(begin_result::INVALID_TICKET)
    );
    assert_eq!(
        check(&ticket, 0, APP, NOW, &public_key()),
        Err(begin_result::INVALID_TICKET)
    );
}

#[test]
fn wrong_app_is_game_mismatch() {
    let ticket = session_ticket(PEER, PEER, 440, NOW + 60);
    assert_eq!(
        check(&ticket, PEER, APP, NOW, &public_key()),
        Err(begin_result::GAME_MISMATCH)
    );
}

#[test]
fn expired_ticket_is_expired() {
    let ticket = session_ticket(PEER, PEER, APP, NOW);
    assert_eq!(
        check(&ticket, PEER, APP, NOW, &public_key()),
        Err(begin_result::EXPIRED_TICKET)
    );
}

#[test]
fn bad_signature_is_invalid() {
    let mut ticket = session_ticket(PEER, PEER, APP, NOW + 60);
    let last = ticket.len() - 1;
    ticket[last] ^= 1;
    assert_eq!(
        check(&ticket, PEER, APP, NOW, &public_key()),
        Err(begin_result::INVALID_TICKET)
    );
    // Real Steam key refuses test signatures.
    let ticket = session_ticket(PEER, PEER, APP, NOW + 60);
    let steam = crate::steam_client::ticket_cache::steam_system_key();
    assert_eq!(
        check(&ticket, PEER, APP, NOW, &steam),
        Err(begin_result::INVALID_TICKET)
    );
}

#[test]
fn truncated_tickets_are_invalid() {
    let ticket = session_ticket(PEER, PEER, APP, NOW + 60);
    for len in [0, 3, 30, 52, 56, ticket.len() - 1] {
        assert_eq!(
            check(&ticket[..len], PEER, APP, NOW, &public_key()),
            Err(begin_result::INVALID_TICKET),
            "length {len}"
        );
    }
}

#[test]
fn dlc_list_survives_garbage() {
    assert_eq!(dlc_apps(&[]), None);
    let mut short = vec![0u8; 44];
    short[..4].copy_from_slice(&44u32.to_le_bytes());
    short[40..42].copy_from_slice(&9u16.to_le_bytes());
    assert_eq!(dlc_apps(&short), None);
}
