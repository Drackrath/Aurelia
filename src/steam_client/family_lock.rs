//! Family Sharing borrows and library locks.
//!
//! Steam pushes lock state to us.
use super::*;
use protobuf::Message;
use steam_vent::NetMessageHeader;
use steam_vent_core::{DecodableMessage, ReceivableMessage};
use steam_vent_proto::steammessages_clientserver_2::{
    CMsgClientSharedLibraryLockStatus, CMsgClientSharedLibraryStopPlaying,
};
use steam_vent_proto_common::MsgKindEnum;

/// Message kind upstream protos dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum LockKind {
    #[default]
    SharedLibraryLockStatus = 9405,
}

impl protobuf::Enum for LockKind {
    const NAME: &'static str = "LockKind";
    const VALUES: &'static [Self] = &[Self::SharedLibraryLockStatus];

    fn value(&self) -> i32 {
        *self as i32
    }

    fn from_i32(v: i32) -> Option<Self> {
        Self::VALUES.iter().copied().find(|k| k.value() == v)
    }

    fn from_str(s: &str) -> Option<Self> {
        (s == "k_EMsgClientSharedLibraryLockStatus").then_some(Self::SharedLibraryLockStatus)
    }
}

impl MsgKindEnum for LockKind {}

/// Lock push with its kind.
#[derive(Debug)]
pub(crate) struct LockStatus(pub(crate) CMsgClientSharedLibraryLockStatus);

impl DecodableMessage for LockStatus {
    fn read_body(data: bytes::BytesMut, _: &NetMessageHeader) -> std::io::Result<Self> {
        Ok(Self(CMsgClientSharedLibraryLockStatus::parse_from_bytes(
            &data,
        )?))
    }
}

impl ReceivableMessage for LockStatus {
    type KindEnum = LockKind;
    const KIND: Self::KindEnum = LockKind::SharedLibraryLockStatus;
    const IS_PROTOBUF: bool = true;
}

/// Pushed shared-library lock state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryLocks {
    /// Lender account and locking account.
    pub locked: Vec<(u32, u32)>,
    /// Who borrows our library; 0 none.
    pub own_locked_by: u32,
}

/// Last state: (session id, locks).
static LOCKS: std::sync::Mutex<Option<(i32, LibraryLocks)>> = std::sync::Mutex::new(None);

/// Store a pushed lock status.
pub(crate) fn record_lock_status(session_id: i32, msg: &CMsgClientSharedLibraryLockStatus) {
    let locks = LibraryLocks {
        locked: msg
            .locked_library
            .iter()
            .map(|l| (l.owner_id(), l.locked_by()))
            .collect(),
        own_locked_by: msg.own_library_locked_by(),
    };
    tracing::debug!(?locks, "shared library lock status");
    *LOCKS.lock().unwrap_or_else(|e| e.into_inner()) = Some((session_id, locks));
}

/// Lender wants the library back.
pub(crate) fn note_stop_playing(msg: &CMsgClientSharedLibraryStopPlaying) {
    for app in &msg.stop_apps {
        tracing::warn!(
            app_id = app.app_id(),
            lender = app.owner_id(),
            seconds_left = msg.seconds_left(),
            "Family Sharing: the lender is using their library; the borrowed game must stop"
        );
    }
}

/// Account id of a SteamID64.
pub fn account_id(steam_id: u64) -> u32 {
    // Low 32 bits.
    (steam_id & 0xFFFF_FFFF) as u32
}

/// Lender to report, or none.
///
/// Fails closed while someone else plays.
pub fn borrow_owner(
    app_id: u32,
    me: u64,
    owner: Option<u64>,
    locks: Option<&LibraryLocks>,
) -> Result<Option<u32>> {
    let lender = match owner {
        Some(owner) if owner != me => account_id(owner),
        _ => return Ok(None),
    };
    let mine = account_id(me);
    let held = locks.and_then(|l| {
        l.locked
            .iter()
            .find(|(o, by)| *o == lender && *by != 0 && *by != mine)
    });
    if let Some(&(_, by)) = held {
        return Err(LibraryInUse { app_id, lender, by }.into());
    }
    Ok(Some(lender))
}

/// Lender's library held by another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LibraryInUse {
    pub app_id: u32,
    pub lender: u32,
    pub by: u32,
}

impl std::fmt::Display for LibraryInUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "app {} is borrowed through Family Sharing, but the lender's library \
             (account {}) is in use by account {}; Steam lends a library to one player \
             at a time. Try again when they stop playing",
            self.app_id, self.lender, self.by
        )
    }
}

impl std::error::Error for LibraryInUse {}

impl SteamClient {
    /// Lock state for this session.
    pub fn library_locks(&self) -> Option<LibraryLocks> {
        let session = self.connection.as_ref()?.session_id();
        match &*LOCKS.lock().unwrap_or_else(|e| e.into_inner()) {
            Some((s, locks)) if *s == session => Some(locks.clone()),
            _ => None,
        }
    }

    /// Lender account for `app_id`.
    pub async fn lender_for(&self, app_id: u32) -> Result<Option<u32>> {
        let me = self.steam_id().context("not logged in")?;
        let owner = self.app_owner(app_id).await?;
        borrow_owner(app_id, me, owner, self.library_locks().as_ref())
    }
}

#[cfg(test)]
mod tests;
