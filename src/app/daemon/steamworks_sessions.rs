//! Peer auth sessions, wire side.

use super::steamworks::Fields;

/// Session commands; 9-10.
pub mod cmd {
    /// u64 peer, blob ticket.
    pub const BEGIN_AUTH_SESSION: u8 = 9;
    /// u64 peer.
    pub const END_AUTH_SESSION: u8 = 10;

    pub fn is_session(command: u8) -> bool {
        matches!(command, BEGIN_AUTH_SESSION | END_AUTH_SESSION)
    }
}

/// Peer SteamID and ticket bytes.
pub fn parse_begin(body: &[u8]) -> Option<(u64, &[u8])> {
    let mut f = Fields::new(body);
    Some((f.u64()?, f.blob()?))
}

/// Peer SteamID to end.
pub fn parse_end(body: &[u8]) -> Option<u64> {
    Fields::new(body).u64()
}

/// Result, handle, acked, DLC list.
pub fn begin_body(result: u32, handle: u32, acknowledged: bool, dlcs: &[u32]) -> Vec<u8> {
    let mut out = result.to_le_bytes().to_vec();
    out.extend_from_slice(&handle.to_le_bytes());
    out.push(u8::from(acknowledged));
    let count = u32::try_from(dlcs.len()).unwrap_or(0);
    out.extend_from_slice(&count.to_le_bytes());
    for app in dlcs.iter().take(count as usize) {
        out.extend_from_slice(&app.to_le_bytes());
    }
    out
}

/// Request body for tests.
#[cfg(test)]
pub fn begin_request(peer: u64, ticket: &[u8]) -> Vec<u8> {
    let mut out = peer.to_le_bytes().to_vec();
    super::steamworks::put_blob(&mut out, ticket);
    out
}
