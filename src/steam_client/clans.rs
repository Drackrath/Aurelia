//! Steam groups the account is in.
//!
//! Steam lists them among the friends.
use super::friends::Roster;
use super::*;
use steam_vent_proto::steammessages_clientserver::{
    CMsgClientAMGetClanOfficers, CMsgClientAMGetClanOfficersResponse, CMsgClientClanState,
};
use tokio_stream::StreamExt;

/// `k_EAccountTypeClan`.
const CLAN_ACCOUNT: u64 = 7;
/// Wait for further group answers.
const REPLY_IDLE: std::time::Duration = std::time::Duration::from_millis(1500);
/// Groups per request, buffer holds 16.
const CHUNK: usize = 8;

/// SteamID of a group, not a user.
pub fn is_clan(steam_id: u64) -> bool {
    (steam_id >> 52) & 0xF == CLAN_ACCOUNT
}

/// Who is active in one group.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClanCounts {
    pub clan: u64,
    pub online: u32,
    pub in_game: u32,
    pub chatting: u32,
}

/// Names a group already listed.
pub fn apply_clan_state(roster: &mut Roster, msg: &CMsgClientClanState) {
    let name = msg.name_info.clan_name().trim();
    if name.is_empty() {
        return;
    }
    if let Some(entry) = roster.get_mut(&msg.steamid_clan()) {
        entry.persona_name = Some(name.to_string());
    }
}

/// Counts in the message, if any.
pub fn counts_from(msg: &CMsgClientClanState) -> Option<ClanCounts> {
    let counts = msg.user_counts.as_ref()?;
    Some(ClanCounts {
        clan: msg.steamid_clan(),
        online: counts.online(),
        in_game: counts.in_game(),
        chatting: counts.chatting(),
    })
}

impl SteamClient {
    /// Activity of the groups that answer.
    pub async fn clan_counts(&self, clans: &[u64]) -> Result<Vec<ClanCounts>> {
        let connection = self.require_connection_owned()?;
        let mut states = connection.on::<CMsgClientClanState>();
        let clans: Vec<u64> = clans.iter().copied().filter(|c| is_clan(*c)).collect();
        let mut out: Vec<ClanCounts> = Vec::new();
        for chunk in clans.chunks(CHUNK) {
            self.request_friend_data(chunk).await?;
            let mut open = chunk.to_vec();
            while !open.is_empty() {
                let Ok(Some(item)) = tokio::time::timeout(REPLY_IDLE, states.next()).await else {
                    break;
                };
                let Some(counts) = item.ok().as_ref().and_then(counts_from) else {
                    continue;
                };
                let before = open.len();
                open.retain(|c| *c != counts.clan);
                if open.len() < before {
                    out.push(counts);
                }
            }
        }
        Ok(out)
    }

    /// `EResult` and officer count.
    pub async fn clan_officer_count(&self, clan: u64) -> Result<(i32, u32)> {
        let mut msg = CMsgClientAMGetClanOfficers::new();
        msg.set_steamid_clan(clan);
        let reply: CMsgClientAMGetClanOfficersResponse = self
            .require_connection()?
            .job(msg)
            .await
            .context("group officer request failed")?;
        let count = u32::try_from(reply.officer_count()).unwrap_or(0);
        Ok((reply.eresult(), count))
    }
}

#[cfg(test)]
mod tests;
