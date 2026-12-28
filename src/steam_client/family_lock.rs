//! Family Sharing borrows and per-game locks.
//!
//! Steam pushes which family games are running; each copy has one player at a time.
use super::*;
use steam_vent_proto::steammessages_clientserver_2::CMsgClientSharedLibraryStopPlaying;
use steam_vent_proto::steammessages_familygroups_steamclient::{
    CFamilyGroups_GetFamilyGroup_Request, CFamilyGroups_GetFamilyGroup_Response,
    CFamilyGroupsClient_NotifyRunningApps_Notification,
};

/// Pushed family games in play.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryLocks {
    /// App, owner account, player account.
    pub locked: Vec<(u32, u32, u32)>,
}

/// Last state: (session id, locks).
static LOCKS: std::sync::Mutex<Option<(i32, LibraryLocks)>> = std::sync::Mutex::new(None);

/// Store pushed running apps; each push lists them all.
pub(crate) fn record_running_apps(
    session_id: i32,
    msg: &CFamilyGroupsClient_NotifyRunningApps_Notification,
) {
    let locks = LibraryLocks {
        locked: msg
            .running_apps
            .iter()
            .flat_map(|app| {
                app.playing_members.iter().map(|m| {
                    (
                        app.appid(),
                        account_id(m.owner_steamid()),
                        account_id(m.member_steamid()),
                    )
                })
            })
            // Without a player nothing is locked.
            .filter(|(_, _, player)| *player != 0)
            .collect(),
    };
    tracing::debug!(?locks, "family running apps");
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
            .find(|(app, o, by)| *app == app_id && *o == lender && *by != mine)
    });
    if let Some(&(_, _, by)) = held {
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
            "app {} is borrowed through Family Sharing, but the lender's copy \
             (account {}) is in use by account {}; Steam lends each copy to one player \
             at a time. Try again when they stop playing",
            self.app_id, self.lender, self.by
        )
    }
}

impl std::error::Error for LibraryInUse {}

/// Asks Steam to push the running apps.
fn running_apps_request(family_groupid: u64) -> CFamilyGroups_GetFamilyGroup_Request {
    let mut request = CFamilyGroups_GetFamilyGroup_Request::new();
    request.set_family_groupid(family_groupid);
    request.set_send_running_apps(true);
    request
}

impl SteamClient {
    /// Request games already in play.
    ///
    /// Subscribe first; the answer is a push.
    pub(crate) async fn request_running_apps(&self) -> Result<()> {
        let Some(family_groupid) = self.family_group_id().await? else {
            return Ok(());
        };
        let _: CFamilyGroups_GetFamilyGroup_Response = self
            .require_connection()?
            .service_method(running_apps_request(family_groupid))
            .await
            .context("failed calling FamilyGroups.GetFamilyGroup")?;
        Ok(())
    }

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
