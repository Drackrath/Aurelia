//! Friends roster: maintain the logged-in user's friends list and their live
//! persona state (online status, current game) over the shared Steam connection.
//!
//! Steam pushes two relevant messages: `CMsgClientFriendsList` (who your friends
//! are and the relationship to each) and `CMsgClientPersonaState` (per-friend
//! display name, online status, and current game). This module folds both into a
//! [`Roster`] map and exposes a long-lived watcher plus a one-shot snapshot
//! helper. As with the other `SteamClient` submodules, the struct and shared
//! imports live in the parent module and are pulled in via `use super::*`.
use super::*;
use std::sync::RwLock;
use steam_vent::ReceivableMessage;
use steam_vent_proto::steammessages_clientserver::CMsgClientClanState;
use steam_vent_proto::steammessages_clientserver_2::{
    CMsgClientPlayingSessionState, CMsgClientSharedLibraryStopPlaying,
};
use steam_vent_proto::steammessages_clientserver_friends::{
    CMsgClientAddFriend, CMsgClientAddFriendResponse, CMsgClientChangeStatus,
    CMsgClientFriendsList, CMsgClientPersonaState, CMsgClientRemoveFriend,
    CMsgClientRequestFriendData,
};
use steam_vent_proto::steammessages_clientserver_login::CMsgClientLoggedOff;
use steam_vent_proto::steammessages_familygroups_steamclient::CFamilyGroupsClient_NotifyRunningApps_Notification;
use tokio_stream::StreamExt;

/// EFriendRelationship value for an accepted friend.
///
/// EFriendRelationship: 0=None, 1=Blocked, 2=RequestRecipient, 3=Friend,
/// 4=RequestInitiator, 5=Ignored, 6=IgnoredFriend.
pub const RELATIONSHIP_FRIEND: u32 = 3;

/// EClientPersonaStateFlag bits to request when asking Steam for friend data:
/// Status(1) | PlayerName(2) | Presence(16) | GameExtraInfo(256) |
/// GameDataBlob(512) = 787. These cover online status, display name, and the
/// currently-played game.
pub const PERSONA_REQUEST_FLAGS: u32 = 1 | 2 | 16 | 256 | 512;

/// Maximum friends per `CMsgClientRequestFriendData` request. Steam answers each
/// request with a burst of `CMsgClientPersonaState` messages, and steam-vent's
/// per-kind notification buffer holds only 16; requesting in small chunks (and
/// draining the responses between them) keeps a burst from overflowing that
/// buffer, which would otherwise drop persona updates as the stream reports
/// `Lagged`.
const PERSONA_REQUEST_CHUNK: usize = 8;

/// Interval between unnamed-friend retries.
const UNNAMED_RETRY_EVERY: std::time::Duration = std::time::Duration::from_secs(5);
/// Retries after startup (~30s total).
const UNNAMED_RETRIES: u32 = 6;

/// Last announce: (session id, state).
static ANNOUNCED: std::sync::Mutex<Option<(i32, u32)>> = std::sync::Mutex::new(None);

/// Idle gap that marks the end of a chunk's persona-response burst.
const PERSONA_DRAIN_IDLE: std::time::Duration = std::time::Duration::from_millis(500);

/// A single friend and the latest known information about them.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Friend {
    /// SteamID64 of the friend.
    pub steam_id: u64,
    /// Raw EFriendRelationship value (see `RELATIONSHIP_FRIEND`).
    pub relationship: u32,
    /// Display name, if a persona state update has supplied one.
    pub persona_name: Option<String>,
    /// Online status: 0 offline, 1 online, 2 busy, 3 away, 4 snooze,
    /// 5 looking-to-trade, 6 looking-to-play.
    pub persona_state: Option<u32>,
    /// App id of the game the friend is currently playing, or None if not in-game.
    pub game_app_id: Option<u32>,
    /// Name of the game the friend is currently playing, if known.
    pub game_name: Option<String>,
    /// Avatar hash as hex.
    pub avatar_hash: Option<String>,
    /// Lobby the friend is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_lobby_id: Option<u64>,
}

impl Friend {
    /// Accepted friend, not a group.
    pub fn is_friend(&self) -> bool {
        self.relationship == RELATIONSHIP_FRIEND && !super::clans::is_clan(self.steam_id)
    }

    /// A bare entry with only its id and relationship set; persona fields are
    /// filled in later from `CMsgClientPersonaState`.
    fn new(steam_id: u64, relationship: u32) -> Self {
        Friend {
            steam_id,
            relationship,
            persona_name: None,
            persona_state: None,
            game_app_id: None,
            game_name: None,
            avatar_hash: None,
            game_lobby_id: None,
        }
    }
}

/// Why the friends watcher returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatcherEnd {
    /// The connection's streams ended.
    StreamsClosed,
    /// Steam ended the session (EResult).
    LoggedOff(i32),
}

/// The friends roster, keyed by SteamID64.
pub type Roster = HashMap<u64, Friend>;

/// The result of sending a friend request (see [`SteamClient::add_friend`]).
#[derive(Debug, Clone, serde::Serialize)]
pub struct AddedFriend {
    /// SteamID64 the request was sent to.
    pub steam_id: u64,
    /// The target's display name, if Steam returned one.
    pub persona_name: Option<String>,
}

fn nonempty(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// A friendlier message for a non-OK `EResult` from a friend request.
fn add_friend_error(eresult: i32) -> String {
    match eresult {
        15 => "access denied — the account may have blocked you or restricts who can add it"
            .to_string(),
        25 => "your friends list is full (Steam friend limit reached)".to_string(),
        84 => "Steam is rate-limiting friend requests — wait a while and try again".to_string(),
        other => format!("Steam rejected the friend request (EResult {other})"),
    }
}

/// SteamID64s of every entry that is an accepted friend (the ones worth
/// requesting persona data for).
fn friend_ids(roster: &Roster) -> Vec<u64> {
    roster
        .values()
        .filter(|f| f.is_friend())
        .map(|f| f.steam_id)
        .collect()
}

/// Groups still lacking a name.
fn unnamed_clan_ids(roster: &Roster) -> Vec<u64> {
    roster
        .values()
        .filter(|f| super::clans::is_clan(f.steam_id) && f.persona_name.is_none())
        .map(|f| f.steam_id)
        .collect()
}

/// Friends still lacking a persona name.
fn unnamed_friend_ids(roster: &Roster) -> Vec<u64> {
    roster
        .values()
        .filter(|f| f.is_friend() && f.persona_name.is_none())
        .map(|f| f.steam_id)
        .collect()
}

/// Fold a `CMsgClientFriendsList` into the roster.
///
/// Full snapshots keep surviving friends' persona.
/// Relationship 0 (None) means the friend was removed; any other relationship is
/// an upsert that preserves already-known persona fields.
pub fn apply_friends_list(roster: &mut Roster, msg: &CMsgClientFriendsList) {
    if !msg.bincremental() {
        let keep: std::collections::HashSet<u64> =
            msg.friends.iter().map(|f| f.ulfriendid()).collect();
        roster.retain(|id, _| keep.contains(id));
    }
    for f in &msg.friends {
        let id = f.ulfriendid();
        let rel = f.efriendrelationship();
        if rel == 0 {
            roster.remove(&id);
            continue;
        }
        match roster.get_mut(&id) {
            Some(existing) => existing.relationship = rel,
            None => {
                roster.insert(id, Friend::new(id, rel));
            }
        }
    }
}

/// Fold a `CMsgClientPersonaState` into the roster, updating each friend's
/// display name, online status, and current game.
///
/// Only fields Steam sent apply.
/// An empty incoming name never clobbers a known one; an app id of 0 clears the
/// in-game fields.
pub fn apply_persona_state(roster: &mut Roster, msg: &CMsgClientPersonaState) {
    for fr in &msg.friends {
        let id = fr.friendid();
        let entry = roster.entry(id).or_insert_with(|| Friend::new(id, 0));

        let name = fr.player_name();
        if !name.is_empty() {
            entry.persona_name = Some(name.to_string());
        }
        // Replies may omit status; keep known.
        if fr.has_persona_state() {
            entry.persona_state = Some(fr.persona_state());
        }
        if fr.has_game_played_app_id() {
            entry.game_app_id = match fr.game_played_app_id() {
                0 => None,
                app_id => Some(app_id),
            };
            if entry.game_app_id.is_none() {
                entry.game_name = None;
                entry.game_lobby_id = None;
            }
        }
        if fr.has_game_name() && entry.game_app_id.is_some() {
            entry.game_name = nonempty(fr.game_name());
        }
        if let Some(hex) = super::avatars::avatar_hex(fr.avatar_hash()) {
            entry.avatar_hash = Some(hex);
        }
        if fr.has_game_lobby_id() {
            entry.game_lobby_id = Some(fr.game_lobby_id()).filter(|l| *l != 0);
        }
    }
}

/// Announcing would sign it out.
pub fn host_steam_owns_presence() -> bool {
    crate::core::steam_host::is_steam_running()
}

/// Drain steam-vent's buffer of messages that arrived with no registered
/// subscriber (its internal `rest` ring buffer) and fold any friends-list /
/// persona-state messages into `roster`.
///
/// Steam pushes the friends list exactly once, right after logon. A subscription
/// created later (`on::<T>()`) never sees it — the message has already been routed
/// to `rest`. Draining `rest` recovers it. Friends-list messages are applied
/// before persona-state ones so a full-snapshot list can't wipe persona data that
/// arrived in the same burst.
fn drain_unprocessed_into(connection: &Connection, roster: &mut Roster) {
    let mut lists = Vec::new();
    let mut personas = Vec::new();
    let mut clans = Vec::new();
    for raw in connection.take_unprocessed() {
        if raw.kind == <CMsgClientFriendsList as ReceivableMessage>::KIND {
            if let Ok(msg) = raw.into_message::<CMsgClientFriendsList>() {
                lists.push(msg);
            }
        } else if raw.kind == <CMsgClientPersonaState as ReceivableMessage>::KIND {
            if let Ok(msg) = raw.into_message::<CMsgClientPersonaState>() {
                personas.push(msg);
            }
        } else if raw.kind == <CMsgClientClanState as ReceivableMessage>::KIND {
            if let Ok(msg) = raw.into_message::<CMsgClientClanState>() {
                clans.push(msg);
            }
        } else if raw.kind == <CMsgClientPlayingSessionState as ReceivableMessage>::KIND {
            // Keep it for game invites.
            if let Ok(msg) = raw.into_message::<CMsgClientPlayingSessionState>() {
                super::chat::record_playing_session(connection.session_id(), &msg);
            }
        } else {
            super::auth_ticket::absorb_unprocessed(connection.session_id(), raw);
        }
    }
    for list in &lists {
        apply_friends_list(roster, list);
    }
    for persona in &personas {
        apply_persona_state(roster, persona);
    }
    for clan in &clans {
        super::clans::apply_clan_state(roster, clan);
    }
}

impl SteamClient {
    /// Announce an online persona so Steam starts delivering friend persona data
    /// (display names, status, current game) and incoming chat. A refresh-token
    /// logon is "offline" by default, and Steam withholds friend persona state —
    /// and friend messages — until the client declares a persona. `persona_state`
    /// is a raw EPersonaState (1 = online, 7 = invisible); `need_persona_response`
    /// asks Steam to push the friends' persona state in reply.
    ///
    /// Skips repeats; Steam throttles after announce.
    pub async fn announce_persona(&self, persona_state: u32) -> Result<()> {
        let connection = self.require_connection()?;
        if self.announced_persona() == Some(persona_state) {
            return Ok(());
        }
        let mut status = CMsgClientChangeStatus::new();
        status.set_persona_state(persona_state);
        status.set_need_persona_response(true);
        connection
            .send(status)
            .await
            .map_err(|e| anyhow!("failed to announce persona status: {e}"))?;
        *ANNOUNCED.lock().expect("announce lock poisoned") =
            Some((connection.session_id(), persona_state));
        Ok(())
    }

    /// State this connection last announced.
    pub fn announced_persona(&self) -> Option<u32> {
        let session = self.connection.as_ref()?.session_id();
        match *ANNOUNCED.lock().expect("announce lock poisoned") {
            Some((s, state)) if s == session => Some(state),
            _ => None,
        }
    }

    /// Announce `chat_presence` unless host Steam runs.
    pub async fn announce_configured_presence(&self) -> Result<()> {
        if host_steam_owns_presence() {
            tracing::debug!("host Steam client running; not announcing presence");
            return Ok(());
        }
        let persona_state = crate::core::config::load_launcher_config()
            .await
            .map(|c| c.chat_presence.persona_state())
            .unwrap_or(7);
        self.announce_persona(persona_state).await
    }

    /// Ask Steam to push persona state for the given friends. Best-effort and
    /// fire-and-forget: the responses arrive asynchronously as
    /// `CMsgClientPersonaState` messages. A no-op for an empty id list.
    pub async fn request_friend_data(&self, ids: &[u64]) -> Result<()> {
        let connection = self.require_connection()?;
        // Offline asks overwrite other clients' rosters.
        if ids.is_empty() || self.announced_persona().is_none() {
            return Ok(());
        }
        let mut req = CMsgClientRequestFriendData::new();
        req.set_persona_state_requested(PERSONA_REQUEST_FLAGS);
        req.friends = ids.to_vec();
        connection
            .send(req)
            .await
            .map_err(|e| anyhow!("failed to request friend data: {e}"))?;
        Ok(())
    }

    /// Request persona data for `ids` in [`PERSONA_REQUEST_CHUNK`]-sized chunks,
    /// draining each chunk's `CMsgClientPersonaState` response burst (via
    /// `apply`) before requesting the next, so a burst never overflows
    /// steam-vent's 16-slot notification buffer.
    ///
    /// `deadline`, if set, stops before sending a chunk once reached. Request-send
    /// failures are logged when `log_request_errors` is set, otherwise skipped
    /// silently; either way the chunk is skipped. Shared by [`Self::run_friends_watcher`]
    /// and [`Self::collect_friends`].
    async fn drain_persona_data<S, M, E>(
        &self,
        persona_stream: &mut S,
        ids: &[u64],
        deadline: Option<tokio::time::Instant>,
        log_request_errors: bool,
        mut apply: impl FnMut(&M),
    ) where
        S: tokio_stream::Stream<Item = std::result::Result<M, E>> + Unpin,
    {
        for chunk in ids.chunks(PERSONA_REQUEST_CHUNK) {
            if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
                break;
            }
            if let Err(e) = self.request_friend_data(chunk).await {
                if log_request_errors {
                    tracing::warn!("failed to request friend data: {e}");
                }
                continue;
            }
            while let Ok(item) =
                tokio::time::timeout(PERSONA_DRAIN_IDLE, persona_stream.next()).await
            {
                match item {
                    Some(Ok(state)) => apply(&state),
                    Some(Err(_)) => continue, // lagged — keep draining
                    None => break,            // stream closed
                }
            }
        }
    }

    /// Maintain `roster` for the lifetime of the connection by folding in every
    /// friends-list and persona-state update Steam pushes, requesting fresh
    /// persona data whenever the friends list changes.
    ///
    /// This runs until the connection's streams end. The logon-time friends list
    /// may be missed if this subscription loses the race against the initial
    /// push, but it self-heals on the next friends-list update; persona updates
    /// arrive continuously regardless.
    pub async fn run_friends_watcher(&self, roster: Arc<RwLock<Roster>>) -> Result<WatcherEnd> {
        // Keep a local clone of the connection alive: the streams returned by
        // `on::<T>()` are tied to the connection value's lifetime.
        let connection = self.require_connection_owned()?;
        let mut friends_stream = connection.on::<CMsgClientFriendsList>();
        let mut persona_stream = connection.on::<CMsgClientPersonaState>();
        let mut clan_stream = connection.on::<CMsgClientClanState>();
        let mut playing_stream = connection.on::<CMsgClientPlayingSessionState>();
        // Unbuffered; earlier pushes are requested below.
        let mut lock_stream =
            connection.on_notification::<CFamilyGroupsClient_NotifyRunningApps_Notification>();
        let mut stop_stream = connection.on::<CMsgClientSharedLibraryStopPlaying>();
        let mut logoff_stream = connection.on::<CMsgClientLoggedOff>();

        // Announcing here signs out other clients.
        // Recover the logon-time friends/persona burst that landed in `rest` before
        // the subscriptions above existed; later updates arrive via the streams.
        let initial_ids: Vec<u64> = {
            let mut guard = roster.write().expect("roster lock poisoned");
            drain_unprocessed_into(&connection, &mut guard);
            friend_ids(&guard)
        };

        // Pull persona data (names/status/games) for the initial friends, folding
        // each response into the shared roster as it arrives.
        self.drain_persona_data(&mut persona_stream, &initial_ids, None, true, |state| {
            let mut guard = roster.write().expect("roster lock poisoned");
            apply_persona_state(&mut guard, state);
        })
        .await;

        let unnamed = unnamed_clan_ids(&roster.read().expect("roster lock poisoned"));
        self.drain_persona_data(&mut clan_stream, &unnamed, None, true, |state| {
            let mut guard = roster.write().expect("roster lock poisoned");
            super::clans::apply_clan_state(&mut guard, state);
        })
        .await;

        tracing::info!(
            "friends watcher started ({} friend(s) so far)",
            initial_ids.len()
        );
        // Steam ignores requests after announcing.
        let mut retry = tokio::time::interval(UNNAMED_RETRY_EVERY);
        retry.tick().await;
        let mut retries_left = UNNAMED_RETRIES;
        // Runs alongside, never delaying the watcher.
        let running_apps = self.request_running_apps();
        tokio::pin!(running_apps);
        let mut running_apps_asked = false;
        loop {
            tokio::select! {
                asked = &mut running_apps, if !running_apps_asked => {
                    running_apps_asked = true;
                    if let Err(e) = asked {
                        tracing::warn!("could not ask which family games are running: {e:#}");
                    }
                }
                _ = retry.tick(), if retries_left > 0 => {
                    let ids = unnamed_friend_ids(&roster.read().expect("roster lock poisoned"));
                    if ids.is_empty() {
                        retries_left = 0;
                        continue;
                    }
                    retries_left -= 1;
                    tracing::debug!("re-requesting {} unnamed friend(s)", ids.len());
                    self.drain_persona_data(&mut persona_stream, &ids, None, true, |state| {
                        let mut guard = roster.write().expect("roster lock poisoned");
                        apply_persona_state(&mut guard, state);
                    })
                    .await;
                }
                list = friends_stream.next() => {
                    let list = match list {
                        Some(Ok(list)) => list,
                        Some(Err(_)) => continue, // lagged — keep watching
                        None => break,
                    };
                    let ids: Vec<u64> = {
                        let mut guard = roster.write().expect("roster lock poisoned");
                        apply_friends_list(&mut guard, &list);
                        friend_ids(&guard)
                    };
                    // Chunked, like startup, to avoid overflow.
                    self.drain_persona_data(&mut persona_stream, &ids, None, true, |state| {
                        let mut guard = roster.write().expect("roster lock poisoned");
                        apply_persona_state(&mut guard, state);
                    })
                    .await;
                }
                Some(Ok(logoff)) = logoff_stream.next() => {
                    tracing::warn!(eresult = logoff.eresult(), "Steam logged this session off");
                    return Ok(WatcherEnd::LoggedOff(logoff.eresult()));
                }
                Some(Ok(state)) = clan_stream.next() => {
                    let mut guard = roster.write().expect("roster lock poisoned");
                    super::clans::apply_clan_state(&mut guard, &state);
                }
                Some(Ok(state)) = playing_stream.next() => {
                    super::chat::record_playing_session(connection.session_id(), &state);
                }
                Some(Ok(running)) = lock_stream.next() => {
                    super::family_lock::record_running_apps(connection.session_id(), &running);
                }
                Some(Ok(stop)) = stop_stream.next() => {
                    super::family_lock::note_stop_playing(&stop);
                }
                state = persona_stream.next() => {
                    match state {
                        Some(Ok(state)) => {
                            let mut guard = roster.write().expect("roster lock poisoned");
                            apply_persona_state(&mut guard, &state);
                        }
                        Some(Err(_)) => continue, // lagged — keep watching
                        None => break,
                    }
                }
            }
        }
        tracing::info!("friends watcher stopped");
        Ok(WatcherEnd::StreamsClosed)
    }

    /// Collect a one-shot, bounded snapshot of the friends roster for standalone
    /// (non-daemon) use, waiting up to `wait` for messages to arrive.
    ///
    /// Without the long-running daemon watcher this is best-effort and may return
    /// an empty or partial list, because the logon-time friends list has usually
    /// already been consumed by the time this subscribes. Returned friends are
    /// sorted by persona name (None last) then SteamID64.
    pub async fn collect_friends(&self, wait: std::time::Duration) -> Result<Vec<Friend>> {
        // Keep the connection clone alive for the duration of the streams.
        let connection = self.require_connection_owned()?;
        // Only the persona stream is needed: the friends list itself is recovered
        // from `rest` below, not awaited live.
        let mut persona_stream = connection.on::<CMsgClientPersonaState>();

        // Announce the configured presence so Steam delivers friend persona data.
        let _ = self.announce_configured_presence().await;

        let mut roster: Roster = HashMap::new();
        let deadline = tokio::time::Instant::now() + wait;

        // Recover the logon-time friends list from `rest` (see
        // `drain_unprocessed_into`), then pull persona data for those friends in
        // small chunks, draining each chunk's response burst before the next so it
        // never overflows steam-vent's 16-slot notification buffer.
        drain_unprocessed_into(&connection, &mut roster);
        let ids = friend_ids(&roster);
        self.drain_persona_data(&mut persona_stream, &ids, Some(deadline), false, |state| {
            apply_persona_state(&mut roster, state);
        })
        .await;

        let mut friends: Vec<Friend> = roster.into_values().collect();
        friends.sort_by(|a, b| match (&a.persona_name, &b.persona_name) {
            (Some(x), Some(y)) => x.cmp(y).then(a.steam_id.cmp(&b.steam_id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.steam_id.cmp(&b.steam_id),
        });
        Ok(friends)
    }
}

impl SteamClient {
    /// Send a friend request to `steam_id`. Waits for Steam's response and reports
    /// the resolved account (and its display name) on success.
    pub async fn add_friend(&self, steam_id: u64) -> Result<AddedFriend> {
        let connection = self.require_connection()?;
        let mut req = CMsgClientAddFriend::new();
        req.set_steamid_to_add(steam_id);

        let resp: CMsgClientAddFriendResponse =
            tokio::time::timeout(std::time::Duration::from_secs(15), connection.job(req))
                .await
                .map_err(|_| anyhow!("timed out waiting for Steam to confirm the friend request"))?
                .map_err(|e| anyhow!("friend request failed: {e}"))?;

        if resp.eresult() != 1 {
            bail!("{}", add_friend_error(resp.eresult()));
        }
        let added_id = match resp.steam_id_added() {
            0 => steam_id,
            id => id,
        };
        Ok(AddedFriend {
            steam_id: added_id,
            persona_name: nonempty(resp.persona_name_added()),
        })
    }

    /// Remove a friend, or cancel/decline a pending request, by SteamID64.
    /// Fire-and-forget — Steam sends no acknowledgement.
    pub async fn remove_friend(&self, steam_id: u64) -> Result<()> {
        let connection = self.require_connection()?;
        let mut req = CMsgClientRemoveFriend::new();
        req.set_friendid(steam_id);
        connection
            .send(req)
            .await
            .map_err(|e| anyhow!("failed to remove friend: {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
