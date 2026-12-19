//! Game servers Steam knows about.
//!
//! Public listings; pings happen in the game.

use super::*;
use steam_vent_proto::steammessages_base::CMsgIPAddress;
use steam_vent_proto::steammessages_clientserver_friends::{
    CMsgClientPersonaState, CMsgClientRequestFriendData, cmsg_client_persona_state,
};
use steam_vent_proto::steammessages_clientserver_gameservers::{
    CMsgClientGMSServerQuery, CMsgGMSClientServerQueryResponse,
    cmsg_gmsclient_server_query_response::Server,
};
use tokio_stream::StreamExt;

/// Most servers per query.
const MAX_RESULTS: u32 = 1000;
/// Any region.
const ALL_REGIONS: u32 = 255;
/// Status, name, source, presence, game info.
const FRIEND_FLAGS: u32 = 1 | 2 | 8 | 16 | 256;
/// Answers arrive as separate pushes.
const FRIEND_WAIT: std::time::Duration = std::time::Duration::from_millis(2500);

const FLAG_PASSWORD: u32 = 1;
const FLAG_SECURE: u32 = 2;

/// One listed server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GameServer {
    /// Host byte order.
    pub ip: u32,
    pub query_port: u16,
    pub game_port: u16,
    pub app_id: u32,
    pub steam_id: u64,
    pub players: u32,
    pub max_players: u32,
    pub bots: u32,
    pub version: u32,
    pub password: bool,
    pub secure: bool,
    pub dir: String,
    pub map: String,
    pub name: String,
    pub description: String,
    pub tags: String,
}

/// Own value, else the shared default.
fn pick<'a, T>(
    server: &'a Server,
    shared: Option<&'a Server>,
    get: impl Fn(&'a Server) -> Option<T>,
) -> Option<T> {
    get(server).or_else(|| shared.and_then(get))
}

/// Text given directly or by index.
fn text<'a>(
    server: &'a Server,
    shared: Option<&'a Server>,
    table: &'a [String],
    get: impl Fn(&'a Server) -> (Option<&'a String>, Option<u32>),
) -> String {
    let found = |s: &'a Server| {
        let (direct, index) = get(s);
        direct.or_else(|| table.get(usize::try_from(index?).ok()?))
    };
    pick(server, shared, found).cloned().unwrap_or_default()
}

fn port(v: Option<u32>) -> u16 {
    v.and_then(|v| u16::try_from(v).ok()).unwrap_or(0)
}

fn v4(address: &CMsgIPAddress) -> Option<u32> {
    address.has_v4().then(|| address.v4())
}

fn server_from(s: &Server, shared: Option<&Server>, table: &[String]) -> Option<GameServer> {
    let ip = s.server_ip.as_ref().and_then(v4);
    let ip = ip.or(s.deprecated_server_ip).filter(|ip| *ip != 0)?;
    let query_port = port(pick(s, shared, |s| s.query_port));
    if query_port == 0 {
        return None;
    }
    let flags = pick(s, shared, |s| s.flags).unwrap_or(0);
    let number = |get: fn(&Server) -> Option<u32>| pick(s, shared, get).unwrap_or(0);
    Some(GameServer {
        ip,
        query_port,
        game_port: match port(pick(s, shared, |s| s.game_port)) {
            0 => query_port,
            port => port,
        },
        app_id: number(|s| s.app_id),
        steam_id: s.steam_id(),
        players: number(|s| s.players),
        max_players: number(|s| s.max_players),
        bots: number(|s| s.bots),
        version: number(|s| s.revision),
        password: flags & FLAG_PASSWORD != 0,
        secure: flags & FLAG_SECURE != 0,
        dir: text(s, shared, table, |s| {
            (s.gamedir_str.as_ref(), s.gamedir_strindex)
        }),
        map: text(s, shared, table, |s| (s.map_str.as_ref(), s.map_strindex)),
        name: text(s, shared, table, |s| (s.name_str.as_ref(), s.name_strindex)),
        description: text(s, shared, table, |s| {
            (s.game_description_str.as_ref(), s.game_description_strindex)
        }),
        tags: text(s, shared, table, |s| {
            (s.gametype_str.as_ref(), s.gametype_strindex)
        }),
    })
}

/// Servers of a directory answer.
fn servers_from(reply: &CMsgGMSClientServerQueryResponse) -> Vec<GameServer> {
    let shared = reply.default_server_data.as_ref();
    reply
        .servers
        .iter()
        .filter_map(|s| server_from(s, shared, &reply.server_strings))
        .collect()
}

/// Servers friends play on.
fn friend_servers(state: &CMsgClientPersonaState) -> Vec<(u64, Option<GameServer>)> {
    let of = |f: &cmsg_client_persona_state::Friend| {
        let game_port = port(f.game_server_port);
        (f.game_server_ip() != 0 && game_port != 0).then(|| GameServer {
            ip: f.game_server_ip(),
            query_port: match port(f.query_port) {
                0 => game_port,
                port => port,
            },
            game_port,
            app_id: f.game_played_app_id(),
            ..GameServer::default()
        })
    };
    let friends = state.friends.iter();
    friends.map(|f| (f.friendid(), of(f))).collect()
}

impl SteamClient {
    /// Steam's server directory, filtered.
    pub(super) async fn directory_servers(
        &self,
        app_id: u32,
        filter: String,
    ) -> Result<Vec<GameServer>> {
        let mut msg = CMsgClientGMSServerQuery::new();
        msg.set_app_id(app_id);
        msg.set_region_code(ALL_REGIONS);
        msg.set_filter_text(filter);
        msg.set_max_servers(MAX_RESULTS);
        let reply: CMsgGMSClientServerQueryResponse = self
            .require_connection()?
            .job(msg)
            .await
            .context("server list request failed")?;
        if !reply.error().is_empty() {
            bail!("server list refused: {}", reply.error());
        }
        Ok(servers_from(&reply))
    }

    /// Servers the given friends play on.
    pub(super) async fn servers_of_friends(&self, friends: &[u64]) -> Result<Vec<GameServer>> {
        let connection = self.require_connection_owned()?;
        let mut states = connection.on::<CMsgClientPersonaState>();
        let mut msg = CMsgClientRequestFriendData::new();
        msg.set_persona_state_requested(FRIEND_FLAGS);
        msg.friends = friends.to_vec();
        connection
            .send(msg)
            .await
            .map_err(|e| anyhow!("friend server request failed: {e}"))?;
        let mut missing: std::collections::HashSet<u64> = friends.iter().copied().collect();
        let mut servers: Vec<GameServer> = Vec::new();
        let collect = async {
            while !missing.is_empty() {
                let Some(item) = states.next().await else {
                    break;
                };
                let Ok(state) = item else { continue };
                for (friend, server) in friend_servers(&state) {
                    if let Some(server) = server.filter(|_| missing.remove(&friend))
                        && !servers.contains(&server)
                    {
                        servers.push(server);
                    }
                }
            }
        };
        let _ = tokio::time::timeout(FRIEND_WAIT, collect).await;
        Ok(servers)
    }
}

#[cfg(test)]
mod tests;
