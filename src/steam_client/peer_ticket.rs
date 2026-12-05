//! Local checks of received session tickets.

use rsa::PublicKey as RsaPublicKey;

use super::auth_ticket::parse_session_ticket;
use super::ticket_cache::{OwnershipTicket, parse_signed};

/// `EBeginAuthSessionResult` values.
pub mod begin_result {
    pub const OK: u32 = 0;
    pub const INVALID_TICKET: u32 = 1;
    pub const DUPLICATE_REQUEST: u32 = 2;
    pub const GAME_MISMATCH: u32 = 4;
    pub const EXPIRED_TICKET: u32 = 5;
}

/// SteamID offset inside the token.
const TOKEN_STEAM_ID_AT: usize = 8;
/// Fixed ownership ticket header.
const OWNERSHIP_HEADER_LEN: usize = 40;

/// A ticket that passed the checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedTicket {
    /// Token plus header, for AuthList.
    pub auth_part: Vec<u8>,
    pub ownership: OwnershipTicket,
    /// DLC apps the ticket lists.
    pub dlcs: Vec<u32>,
}

/// Err holds the `EBeginAuthSessionResult`.
pub fn check(
    ticket: &[u8],
    steam_id: u64,
    app_id: u32,
    now: u32,
    key: &RsaPublicKey,
) -> Result<CheckedTicket, u32> {
    use begin_result::*;
    let parsed = parse_session_ticket(ticket).ok_or(INVALID_TICKET)?;
    let token_sid = parsed
        .gc_token
        .get(TOKEN_STEAM_ID_AT..TOKEN_STEAM_ID_AT + 8)
        .and_then(|b| b.try_into().ok())
        .map(u64::from_le_bytes)
        .ok_or(INVALID_TICKET)?;
    if steam_id == 0 || token_sid != steam_id {
        return Err(INVALID_TICKET);
    }
    let ownership = parse_signed(parsed.ownership_ticket, key).ok_or(INVALID_TICKET)?;
    if ownership.steam_id != steam_id {
        return Err(INVALID_TICKET);
    }
    if ownership.app_id != app_id {
        return Err(GAME_MISMATCH);
    }
    if ownership.expires <= now {
        return Err(EXPIRED_TICKET);
    }
    Ok(CheckedTicket {
        auth_part: parsed.auth_part.to_vec(),
        ownership,
        dlcs: dlc_apps(parsed.ownership_ticket).unwrap_or_default(),
    })
}

fn u16_at(bytes: &[u8], at: usize) -> Option<usize> {
    let b = bytes.get(at..at.checked_add(2)?)?;
    Some(usize::from(u16::from_le_bytes(b.try_into().ok()?)))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(b.try_into().ok()?))
}

/// DLC app IDs after the licenses.
pub fn dlc_apps(ownership: &[u8]) -> Option<Vec<u32>> {
    let body_len = usize::try_from(u32_at(ownership, 0)?).ok()?;
    let body = ownership.get(..body_len)?;
    let mut at = OWNERSHIP_HEADER_LEN;
    let licenses = u16_at(body, at)?;
    at = at.checked_add(2 + licenses * 4)?;
    let count = u16_at(body, at)?;
    at += 2;
    let mut apps = Vec::with_capacity(count);
    for _ in 0..count {
        apps.push(u32_at(body, at)?);
        let packages = u16_at(body, at + 4)?;
        at = at.checked_add(6 + packages * 4)?;
    }
    body.get(..at)?;
    Some(apps)
}

#[cfg(test)]
mod tests;
