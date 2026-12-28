//! Steamworks calls games make on Steam.
//!
//! One typed request per call.
//! Games never reach Steam unfiltered.

use std::io::{Read, Write};

use super::clans::ClanCounts;
use super::coplay::{self, Coplay};
use super::inventory::{InventoryCall, InventoryReply};
use super::rich_presence::AppRouted;
use super::server_browser::GameServer;
use super::server_favorites::{BROWSER_APP, FavoriteEdit, FavoriteServer, LIST_FILE, ServerList};
use super::*;
use steam_vent::NetworkError;
use steam_vent_proto::enums_clientserver::EMsg;
use steam_vent_proto::steammessages_base::CMsgIPAddress;
use steam_vent_proto::steammessages_clientserver_2::{
    CMsgClientFSGetFriendsSteamLevels, CMsgClientFSGetFriendsSteamLevelsResponse,
};
use steam_vent_proto::steammessages_clientserver_friends::CMsgClientPersonaState;
use steam_vent_proto::steammessages_clientserver_lbs::{
    CMsgClientLBSSetUGC, CMsgClientLBSSetUGCResponse,
};
use steam_vent_proto::steammessages_clientserver_mms::{
    CMsgClientMMSSetLobbyGameServer, CMsgClientMMSSetLobbyLinked, CMsgClientMMSSetLobbyOwner,
    CMsgClientMMSSetLobbyOwnerResponse,
};
use steam_vent_proto::steammessages_clientserver_ufs::{
    CMsgClientUFSGetUGCDetails, CMsgClientUFSGetUGCDetailsResponse, CMsgClientUFSShareFile,
    CMsgClientUFSShareFileResponse,
};
use steam_vent_proto::steammessages_econ_steamclient::{
    CEcon_ClientGetItemShopOverlayAuthURL_Request, CEcon_ClientGetItemShopOverlayAuthURL_Response,
};
use steam_vent_proto::steammessages_parties_steamclient::{
    CParties_BeaconLocation, CParties_CancelReservation_Request,
    CParties_CancelReservation_Response, CParties_ChangeNumOpenSlots_Request,
    CParties_ChangeNumOpenSlots_Response, CParties_CreateBeacon_Request,
    CParties_CreateBeacon_Response, CParties_DestroyBeacon_Request,
    CParties_DestroyBeacon_Response, CParties_JoinParty_Request, CParties_JoinParty_Response,
    CParties_OnReservationCompleted_Request, CParties_OnReservationCompleted_Response,
};
use steam_vent_proto::steammessages_publishedfile_steamclient::{
    CPublishedFile_AddAppRelationship_Request, CPublishedFile_AddAppRelationship_Response,
    CPublishedFile_AddChild_Request, CPublishedFile_AddChild_Response,
    CPublishedFile_Delete_Request, CPublishedFile_Delete_Response,
    CPublishedFile_GetAppRelationships_Request, CPublishedFile_GetAppRelationships_Response,
    CPublishedFile_GetUserVoteSummary_Request, CPublishedFile_GetUserVoteSummary_Response,
    CPublishedFile_Publish_Request, CPublishedFile_Publish_Response,
    CPublishedFile_RemoveAppRelationship_Request, CPublishedFile_RemoveAppRelationship_Response,
    CPublishedFile_RemoveChild_Request, CPublishedFile_RemoveChild_Response,
    CPublishedFile_StartPlaytimeTracking_Request, CPublishedFile_StartPlaytimeTracking_Response,
    CPublishedFile_StopPlaytimeTracking_Request, CPublishedFile_StopPlaytimeTracking_Response,
    CPublishedFile_StopPlaytimeTrackingForAllAppItems_Request,
    CPublishedFile_StopPlaytimeTrackingForAllAppItems_Response, CPublishedFile_Update_Request,
    CPublishedFile_Update_Response, CPublishedFile_Vote_Request, CPublishedFile_Vote_Response,
};
use steam_vent_proto_common::{RpcMessage, RpcMessageWithKind};
use tokio_stream::StreamExt;

/// `EResult` OK.
pub const OK: i32 = 1;
/// `EResult` fail.
const FAIL: i32 = 2;
/// `EResult` timeout.
const TIMEOUT: i32 = 16;
/// Longest wait for a user name.
const NAME_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// App relationship "needs this DLC".
const APP_DEPENDENCY: u32 = 1;
/// Items tracked per playtime call.
pub const MAX_PLAYTIME_ITEMS: usize = 100;

/// Old-style Workshop publishing fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudItem {
    /// Cloud file with the content.
    pub file: Option<String>,
    pub preview: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub visibility: Option<u32>,
    pub tags: Option<Vec<String>>,
    /// `EWorkshopFileType`; new items only.
    pub file_type: u32,
    /// App the item is for.
    pub consumer_app: u32,
}

/// What a game asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameCall {
    SteamLevel,
    AccountFacts,
    StoreAuthUrl(String),
    PlayerCount,
    AttachLeaderboardUgc {
        board: i32,
        ugc: u64,
    },
    LobbyOwner {
        lobby: u64,
        owner: u64,
    },
    LobbyServer {
        lobby: u64,
        ip: u32,
        port: u16,
        server: u64,
    },
    LobbyLink {
        lobby: u64,
        other: u64,
    },
    ServerFavorites,
    EditServerFavorite(FavoriteEdit),
    ShareFile(String),
    DeleteCloudFile(String),
    SharedFile(u64),
    Vote {
        item: u64,
        up: bool,
    },
    UserVote(u64),
    DeleteItem(u64),
    StartPlaytime(Vec<u64>),
    StopPlaytime(Vec<u64>),
    StopAllPlaytime,
    ItemChild {
        add: bool,
        parent: u64,
        child: u64,
    },
    ItemApp {
        add: bool,
        item: u64,
        app: u32,
    },
    ItemApps(u64),
    ItemFavorite {
        add: bool,
        item: u64,
        app: u32,
    },
    PublishCloudItem(CloudItem),
    UpdateCloudItem {
        item: u64,
        changes: CloudItem,
    },
    CreateBeacon {
        slots: u32,
        location_type: u32,
        location: u64,
        connect: String,
        metadata: String,
    },
    JoinParty(u64),
    BeaconSlots {
        beacon: u64,
        slots: u32,
    },
    DestroyBeacon(u64),
    BeaconJoined {
        beacon: u64,
        user: u64,
    },
    BeaconCancelled {
        beacon: u64,
        user: u64,
    },
    FollowerCount(u64),
    IsFollowing(u64),
    Following(u32),
    FriendLevel(u64),
    /// Name of any user.
    UserName(u64),
    ClanOfficers(u64),
    ClanActivity(Vec<u64>),
    PlayedWith(u64),
    PlayedWithList,
    /// Steam's directory; any app.
    ServerList {
        app: u32,
        filter: String,
    },
    FriendServers(Vec<u64>),
    Inventory(InventoryCall),
}

/// Switch a call needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Open,
    /// `--stats-writes`.
    Stats,
    /// `--cloud-write`.
    Cloud,
    /// `--workshop-publish`.
    Publish,
}

impl GameCall {
    /// Local Cloud files Steam must have.
    pub fn cloud_files(&self) -> Vec<String> {
        match self {
            Self::ShareFile(name) => vec![name.clone()],
            Self::PublishCloudItem(item) | Self::UpdateCloudItem { changes: item, .. } => {
                let named = [&item.file, &item.preview];
                named.into_iter().flatten().cloned().collect()
            }
            _ => Vec::new(),
        }
    }

    pub fn gate(&self) -> Gate {
        match self {
            Self::AttachLeaderboardUgc { .. } => Gate::Stats,
            Self::Inventory(call) if call.changes_items() => Gate::Stats,
            Self::EditServerFavorite(_) | Self::ShareFile(_) | Self::DeleteCloudFile(_) => {
                Gate::Cloud
            }
            Self::DeleteItem(_)
            | Self::ItemChild { .. }
            | Self::ItemApp { .. }
            | Self::PublishCloudItem(_)
            | Self::UpdateCloudItem { .. } => Gate::Publish,
            _ => Gate::Open,
        }
    }
}

/// Facts of a shared Cloud file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharedFile {
    pub url: String,
    pub app_id: u32,
    pub name: String,
    pub owner: u64,
    pub size: u32,
}

/// Steam's answer to a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameReply {
    Done,
    Number(u64),
    Text(String),
    Facts(account_info::AccountFacts),
    Servers(Vec<FavoriteServer>),
    Shared(SharedFile),
    /// Voted up, voted down.
    Votes {
        up: bool,
        down: bool,
    },
    Apps(Vec<u32>),
    Party {
        beacon: u64,
        connect: String,
    },
    Users {
        total: i32,
        ids: Vec<u64>,
    },
    ClanActivity(Vec<ClanCounts>),
    PlayedWith(Vec<Coplay>),
    GameServers(Vec<GameServer>),
    Inventory(InventoryReply),
}

/// `EResult` plus the answer.
pub type Outcome = (i32, GameReply);

/// Splits Steam refusals from lost connections.
pub(super) fn refused<T>(
    what: &str,
    result: std::result::Result<T, NetworkError>,
) -> Result<std::result::Result<T, i32>> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(NetworkError::ApiError(e)) => Ok(Err(e as i32)),
        Err(e) => Err(anyhow!("{what} failed: {e}")),
    }
}

/// Maps a reply, keeping refusals.
fn outcome<T>(
    what: &str,
    result: std::result::Result<T, NetworkError>,
    map: impl FnOnce(T) -> GameReply,
) -> Result<Outcome> {
    Ok(match refused(what, result)? {
        Ok(value) => (OK, map(value)),
        Err(eresult) => (eresult, GameReply::Done),
    })
}

/// Wire fields: number and value.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Wire {
    Number(u64),
    Bytes(Vec<u8>),
}

/// Reads a message without its schema.
fn read_wire(bytes: &[u8]) -> ::protobuf::Result<Vec<(u32, Wire)>> {
    use ::protobuf::rt::WireType;
    let mut input = ::protobuf::CodedInputStream::from_bytes(bytes);
    let mut out = Vec::new();
    while let Some(tag) = input.read_raw_tag_or_eof()? {
        let value = match WireType::new(tag & 7) {
            Some(WireType::Varint) => Wire::Number(input.read_raw_varint64()?),
            Some(WireType::Fixed64) => Wire::Number(input.read_fixed64()?),
            Some(WireType::Fixed32) => Wire::Number(u64::from(input.read_fixed32()?)),
            Some(WireType::LengthDelimited) => Wire::Bytes(input.read_bytes()?),
            _ => break,
        };
        out.push((tag >> 3, value));
    }
    Ok(out)
}

/// Follower messages steam-vent-proto lacks.
macro_rules! raw_message {
    ($name:ident, $kind:ident) => {
        #[derive(Debug, Default)]
        struct $name(Vec<u8>);

        impl RpcMessage for $name {
            fn parse(reader: &mut dyn Read) -> ::protobuf::Result<Self> {
                let mut bytes = Vec::new();
                reader.read_to_end(&mut bytes)?;
                Ok(Self(bytes))
            }
            fn write(&self, writer: &mut dyn Write) -> ::protobuf::Result<()> {
                Ok(writer.write_all(&self.0)?)
            }
            fn encode_size(&self) -> usize {
                self.0.len()
            }
        }
        impl RpcMessageWithKind for $name {
            type KindEnum = EMsg;
            const KIND: Self::KindEnum = EMsg::$kind;
        }
    };
}

raw_message!(FollowerCountRequest, k_EMsgClientFSGetFollowerCount);
raw_message!(FollowerCountReply, k_EMsgClientFSGetFollowerCountResponse);
raw_message!(IsFollowingRequest, k_EMsgClientFSGetIsFollowing);
raw_message!(IsFollowingReply, k_EMsgClientFSGetIsFollowingResponse);
raw_message!(FollowingRequest, k_EMsgClientFSEnumerateFollowingList);
raw_message!(FollowingReply, k_EMsgClientFSEnumerateFollowingListResponse);

/// Field 1 as `fixed64`.
fn steam_id_field(id: u64) -> Vec<u8> {
    let mut out = vec![0x09];
    out.extend_from_slice(&id.to_le_bytes());
    out
}

/// Field 1 as varint.
fn start_field(start: u32) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    let mut out = ::protobuf::CodedOutputStream::vec(&mut body);
    out.write_uint32(1, start)?;
    out.flush()?;
    drop(out);
    Ok(body)
}

/// `EResult` in field 1.
fn wire_result(fields: &[(u32, Wire)]) -> i32 {
    wire_number(fields, 1).map_or(FAIL, |n| n as i32)
}

fn wire_number(fields: &[(u32, Wire)], number: u32) -> Option<u64> {
    fields.iter().find_map(|(n, v)| match v {
        Wire::Number(v) if *n == number => Some(*v),
        _ => None,
    })
}

/// Follower list: total, then SteamIDs.
fn following_from(fields: &[(u32, Wire)]) -> Outcome {
    let mut ids = Vec::new();
    for (number, value) in fields {
        match value {
            Wire::Number(id) if *number == 3 => ids.push(*id),
            // Packed `fixed64` list.
            Wire::Bytes(packed) if *number == 3 => ids.extend(
                packed
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|c| u64::from_le_bytes(*c)),
            ),
            _ => {}
        }
    }
    let total = wire_number(fields, 2).map_or(0, |n| n as i32);
    (wire_result(fields), GameReply::Users { total, ids })
}

/// Level of one account.
fn level_from(response: &CMsgClientFSGetFriendsSteamLevelsResponse, account: u32) -> Option<u32> {
    let mut friends = response.friends.iter();
    friends
        .find(|f| f.accountid() == account)
        .map(|f| f.level())
}

/// Web form for Workshop favorites.
fn favorite_form(add: bool, item: u64, app: u32) -> (&'static str, Vec<(&'static str, String)>) {
    let url = if add {
        "https://steamcommunity.com/sharedfiles/favorite"
    } else {
        "https://steamcommunity.com/sharedfiles/unfavorite"
    };
    (
        url,
        vec![("id", item.to_string()), ("appid", app.to_string())],
    )
}

/// Publish request for an old-style item.
fn publish_request(app_id: u32, item: CloudItem) -> CPublishedFile_Publish_Request {
    CPublishedFile_Publish_Request {
        appid: Some(app_id),
        consumer_appid: Some(item.consumer_app),
        cloudfilename: item.file,
        preview_cloudfilename: item.preview,
        title: item.title,
        file_description: item.description,
        file_type: Some(item.file_type),
        visibility: item.visibility,
        tags: item.tags.unwrap_or_default(),
        ..Default::default()
    }
}

fn update_request(app_id: u32, id: u64, changes: CloudItem) -> CPublishedFile_Update_Request {
    CPublishedFile_Update_Request {
        appid: Some(app_id),
        publishedfileid: Some(id),
        title: changes.title,
        file_description: changes.description,
        visibility: changes.visibility,
        tags: changes.tags.unwrap_or_default(),
        filename: changes.file,
        preview_filename: changes.preview,
        ..Default::default()
    }
}

impl SteamClient {
    /// Steam level of any user.
    async fn user_level(&self, user: u64) -> Result<Option<u32>> {
        let account = (user & 0xFFFF_FFFF) as u32;
        let mut msg = CMsgClientFSGetFriendsSteamLevels::new();
        msg.accountids.push(account);
        let reply: CMsgClientFSGetFriendsSteamLevelsResponse = self
            .require_connection()?
            .job(msg)
            .await
            .context("Steam level request failed")?;
        Ok(level_from(&reply, account))
    }

    /// Name once Steam sends it.
    async fn user_name(&self, user: u64) -> Result<Option<String>> {
        let connection = self.require_connection_owned()?;
        let mut states = connection.on::<CMsgClientPersonaState>();
        self.request_friend_data(&[user]).await?;
        let wait = async {
            while let Some(item) = states.next().await {
                let Ok(state) = item else { continue };
                let mut found = state.friends.iter().filter(|f| f.friendid() == user);
                if let Some(f) = found.find(|f| !f.player_name().is_empty()) {
                    return Some(f.player_name().to_string());
                }
            }
            None
        };
        Ok(tokio::time::timeout(NAME_WAIT, wait).await.ok().flatten())
    }

    /// Answers one typed game call.
    pub async fn game_call(&self, app_id: u32, call: GameCall) -> Result<Outcome> {
        let connection = self.require_connection()?;
        let me = u64::from(connection.steam_id());
        match call {
            GameCall::SteamLevel => {
                let level = self.user_level(me).await?;
                Ok(level.map_or((FAIL, GameReply::Done), |l| {
                    (OK, GameReply::Number(u64::from(l)))
                }))
            }
            GameCall::FriendLevel(user) => {
                let level = self.user_level(user).await?;
                Ok(level.map_or((FAIL, GameReply::Done), |l| {
                    (OK, GameReply::Number(u64::from(l)))
                }))
            }
            GameCall::UserName(user) => Ok(match self.user_name(user).await? {
                Some(name) => (OK, GameReply::Text(name)),
                None => (TIMEOUT, GameReply::Done),
            }),
            GameCall::ClanOfficers(clan) => {
                let (eresult, count) = self.clan_officer_count(clan).await?;
                Ok((eresult, GameReply::Number(u64::from(count))))
            }
            GameCall::ClanActivity(clans) => {
                let counts = self.clan_counts(&clans).await?;
                let result = if counts.is_empty() { TIMEOUT } else { OK };
                Ok((result, GameReply::ClanActivity(counts)))
            }
            GameCall::PlayedWith(user) => {
                let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
                let entry = Coplay {
                    steam_id: user,
                    app_id,
                    time: u32::try_from(now.as_secs()).unwrap_or(0),
                };
                coplay::record(&coplay::coplay_path(me)?, entry)?;
                Ok((OK, GameReply::Done))
            }
            GameCall::PlayedWithList => {
                let users = coplay::load(&coplay::coplay_path(me)?)?;
                Ok((OK, GameReply::PlayedWith(users)))
            }
            GameCall::ServerList { app, filter } => {
                let servers = self.directory_servers(app, filter).await?;
                Ok((OK, GameReply::GameServers(servers)))
            }
            GameCall::FriendServers(friends) => {
                let servers = self.servers_of_friends(&friends).await?;
                Ok((OK, GameReply::GameServers(servers)))
            }
            GameCall::Inventory(call) => self.inventory_call(app_id, me, call).await,
            GameCall::AccountFacts => Ok(match account_info::account_facts(me) {
                Some(facts) => (OK, GameReply::Facts(facts)),
                None => (FAIL, GameReply::Done),
            }),
            GameCall::StoreAuthUrl(url) => {
                let mut msg = CEcon_ClientGetItemShopOverlayAuthURL_Request::new();
                msg.set_return_url(url);
                let reply = connection.service_method(msg).await;
                outcome(
                    "store sign-in link",
                    reply,
                    |r: CEcon_ClientGetItemShopOverlayAuthURL_Response| {
                        GameReply::Text(r.url().to_string())
                    },
                )
            }
            GameCall::PlayerCount => {
                let n = self.current_players(app_id).await?;
                Ok((OK, GameReply::Number(u64::try_from(n).unwrap_or(0))))
            }
            GameCall::AttachLeaderboardUgc { board, ugc } => {
                let mut msg = CMsgClientLBSSetUGC::new();
                msg.set_app_id(app_id);
                msg.set_leaderboard_id(board);
                msg.set_ugc_id(ugc);
                let reply: CMsgClientLBSSetUGCResponse = connection
                    .job(AppRouted { msg, app_id })
                    .await
                    .context("ClientLBSSetUGC failed")?;
                Ok((reply.eresult(), GameReply::Done))
            }
            GameCall::LobbyOwner { .. }
            | GameCall::LobbyServer { .. }
            | GameCall::LobbyLink { .. } => self.lobby_call(app_id, call).await,
            GameCall::ServerFavorites => {
                let list = self.server_list().await?;
                Ok((OK, GameReply::Servers(list.servers())))
            }
            GameCall::EditServerFavorite(edit) => {
                // Fresh copy, then one edit.
                let mut list = self.server_list().await?;
                if list.apply(&edit)? {
                    self.cloud_client()?
                        .put_file(BROWSER_APP, LIST_FILE, list.to_text().into_bytes())
                        .await?;
                }
                Ok((OK, GameReply::Servers(list.servers())))
            }
            GameCall::ShareFile(name) => {
                let mut msg = CMsgClientUFSShareFile::new();
                msg.set_app_id(app_id);
                msg.set_file_name(name);
                let reply: CMsgClientUFSShareFileResponse = connection
                    .job(AppRouted { msg, app_id })
                    .await
                    .context("ClientUFSShareFile failed")?;
                Ok((reply.eresult(), GameReply::Number(reply.hcontent())))
            }
            GameCall::DeleteCloudFile(name) => {
                self.cloud_client()?.delete_file(app_id, &name).await?;
                Ok((OK, GameReply::Done))
            }
            GameCall::SharedFile(handle) => {
                let mut msg = CMsgClientUFSGetUGCDetails::new();
                msg.set_hcontent(handle);
                let reply: CMsgClientUFSGetUGCDetailsResponse = connection
                    .job(AppRouted { msg, app_id })
                    .await
                    .context("ClientUFSGetUGCDetails failed")?;
                let file = SharedFile {
                    url: reply.url().to_string(),
                    app_id: reply.app_id(),
                    name: reply.filename().to_string(),
                    owner: reply.steamid_creator(),
                    size: reply.file_size(),
                };
                Ok((reply.eresult(), GameReply::Shared(file)))
            }
            GameCall::CreateBeacon { .. }
            | GameCall::JoinParty(_)
            | GameCall::BeaconSlots { .. }
            | GameCall::DestroyBeacon(_)
            | GameCall::BeaconJoined { .. }
            | GameCall::BeaconCancelled { .. } => self.party_call(app_id, me, call).await,
            GameCall::FollowerCount(id) => {
                let reply: FollowerCountReply = connection
                    .job(FollowerCountRequest(steam_id_field(id)))
                    .await
                    .context("follower count request failed")?;
                let fields = read_wire(&reply.0)?;
                let count = wire_number(&fields, 2).unwrap_or(0);
                Ok((wire_result(&fields), GameReply::Number(count)))
            }
            GameCall::IsFollowing(id) => {
                let reply: IsFollowingReply = connection
                    .job(IsFollowingRequest(steam_id_field(id)))
                    .await
                    .context("following request failed")?;
                let fields = read_wire(&reply.0)?;
                let yes = wire_number(&fields, 2).unwrap_or(0);
                Ok((wire_result(&fields), GameReply::Number(yes)))
            }
            GameCall::Following(start) => {
                let reply: FollowingReply = connection
                    .job(FollowingRequest(start_field(start)?))
                    .await
                    .context("following list request failed")?;
                Ok(following_from(&read_wire(&reply.0)?))
            }
            GameCall::ItemFavorite { add, item, app } => {
                let (url, form) = favorite_form(add, item, app);
                let ok = self.web_session().await?.post_form(url, &form).await?;
                Ok((if ok { OK } else { FAIL }, GameReply::Done))
            }
            item => self.workshop_call(app_id, item).await,
        }
    }

    /// The account's server list file.
    async fn server_list(&self) -> Result<ServerList> {
        let data = self
            .cloud_client()?
            .get_file(BROWSER_APP, LIST_FILE)
            .await?;
        ServerList::parse(&String::from_utf8_lossy(&data.unwrap_or_default()))
    }

    async fn lobby_call(&self, app_id: u32, call: GameCall) -> Result<Outcome> {
        let connection = self.require_connection()?;
        match call {
            GameCall::LobbyOwner { lobby, owner } => {
                let mut msg = CMsgClientMMSSetLobbyOwner::new();
                msg.set_app_id(app_id);
                msg.set_steam_id_lobby(lobby);
                msg.set_steam_id_new_owner(owner);
                let reply: CMsgClientMMSSetLobbyOwnerResponse = connection
                    .job(AppRouted { msg, app_id })
                    .await
                    .context("lobby owner change failed")?;
                Ok((reply.eresult(), GameReply::Done))
            }
            GameCall::LobbyServer {
                lobby,
                ip,
                port,
                server,
            } => {
                let mut msg = CMsgClientMMSSetLobbyGameServer::new();
                msg.set_app_id(app_id);
                msg.set_steam_id_lobby(lobby);
                msg.set_game_server_port(u32::from(port));
                msg.set_game_server_steam_id(server);
                if ip != 0 {
                    msg.set_deprecated_game_server_ip(ip);
                    let mut address = CMsgIPAddress::new();
                    address.set_v4(ip);
                    msg.game_server_ip = MessageField::some(address);
                }
                connection
                    .send(AppRouted { msg, app_id })
                    .await
                    .map_err(|e| anyhow!("lobby game server update failed: {e}"))?;
                Ok((OK, GameReply::Done))
            }
            GameCall::LobbyLink { lobby, other } => {
                let mut msg = CMsgClientMMSSetLobbyLinked::new();
                msg.set_app_id(app_id);
                msg.set_steam_id_lobby(lobby);
                msg.set_steam_id_lobby2(other);
                connection
                    .send(AppRouted { msg, app_id })
                    .await
                    .map_err(|e| anyhow!("lobby link failed: {e}"))?;
                Ok((OK, GameReply::Done))
            }
            other => bail!("not a lobby call: {other:?}"),
        }
    }

    async fn workshop_call(&self, app_id: u32, call: GameCall) -> Result<Outcome> {
        let connection = self.require_connection()?;
        // Writes without an answer body.
        macro_rules! simple {
            ($msg:expr, $response:ty) => {{
                let reply = connection.service_method($msg).await;
                outcome("Workshop request", reply, |_: $response| GameReply::Done)
            }};
        }
        match call {
            GameCall::Vote { item, up } => {
                let mut msg = CPublishedFile_Vote_Request::new();
                msg.set_publishedfileid(item);
                msg.set_vote_up(up);
                simple!(msg, CPublishedFile_Vote_Response)
            }
            GameCall::UserVote(item) => {
                let mut msg = CPublishedFile_GetUserVoteSummary_Request::new();
                msg.publishedfileids.push(item);
                let reply = connection.service_method(msg).await;
                outcome(
                    "Workshop vote lookup",
                    reply,
                    |r: CPublishedFile_GetUserVoteSummary_Response| {
                        let summary = r.summaries.iter().find(|s| s.publishedfileid() == item);
                        GameReply::Votes {
                            up: summary.is_some_and(|s| s.vote_for()),
                            down: summary.is_some_and(|s| s.vote_against()),
                        }
                    },
                )
            }
            GameCall::DeleteItem(item) => {
                let mut msg = CPublishedFile_Delete_Request::new();
                msg.set_publishedfileid(item);
                msg.set_appid(app_id);
                simple!(msg, CPublishedFile_Delete_Response)
            }
            GameCall::StartPlaytime(items) => {
                let mut msg = CPublishedFile_StartPlaytimeTracking_Request::new();
                msg.set_appid(app_id);
                msg.publishedfileids = items;
                simple!(msg, CPublishedFile_StartPlaytimeTracking_Response)
            }
            GameCall::StopPlaytime(items) => {
                let mut msg = CPublishedFile_StopPlaytimeTracking_Request::new();
                msg.set_appid(app_id);
                msg.publishedfileids = items;
                simple!(msg, CPublishedFile_StopPlaytimeTracking_Response)
            }
            GameCall::StopAllPlaytime => {
                let mut msg = CPublishedFile_StopPlaytimeTrackingForAllAppItems_Request::new();
                msg.set_appid(app_id);
                simple!(
                    msg,
                    CPublishedFile_StopPlaytimeTrackingForAllAppItems_Response
                )
            }
            GameCall::ItemChild {
                add: true,
                parent,
                child,
            } => {
                let mut msg = CPublishedFile_AddChild_Request::new();
                msg.set_publishedfileid(parent);
                msg.set_child_publishedfileid(child);
                simple!(msg, CPublishedFile_AddChild_Response)
            }
            GameCall::ItemChild { parent, child, .. } => {
                let mut msg = CPublishedFile_RemoveChild_Request::new();
                msg.set_publishedfileid(parent);
                msg.set_child_publishedfileid(child);
                simple!(msg, CPublishedFile_RemoveChild_Response)
            }
            GameCall::ItemApp {
                add: true,
                item,
                app,
            } => {
                let mut msg = CPublishedFile_AddAppRelationship_Request::new();
                msg.set_publishedfileid(item);
                msg.set_appid(app);
                msg.set_relationship(APP_DEPENDENCY);
                simple!(msg, CPublishedFile_AddAppRelationship_Response)
            }
            GameCall::ItemApp { item, app, .. } => {
                let mut msg = CPublishedFile_RemoveAppRelationship_Request::new();
                msg.set_publishedfileid(item);
                msg.set_appid(app);
                msg.set_relationship(APP_DEPENDENCY);
                simple!(msg, CPublishedFile_RemoveAppRelationship_Response)
            }
            GameCall::ItemApps(item) => {
                let mut msg = CPublishedFile_GetAppRelationships_Request::new();
                msg.set_publishedfileid(item);
                let reply = connection.service_method(msg).await;
                outcome(
                    "Workshop app dependencies",
                    reply,
                    |r: CPublishedFile_GetAppRelationships_Response| {
                        let apps = r.app_relationships.iter();
                        GameReply::Apps(
                            apps.filter(|a| a.relationship() == APP_DEPENDENCY)
                                .map(|a| a.appid())
                                .collect(),
                        )
                    },
                )
            }
            GameCall::PublishCloudItem(item) => {
                let reply = connection
                    .service_method(publish_request(app_id, item))
                    .await;
                outcome(
                    "Workshop publish",
                    reply,
                    |r: CPublishedFile_Publish_Response| GameReply::Number(r.publishedfileid()),
                )
            }
            GameCall::UpdateCloudItem { item, changes } => {
                simple!(
                    update_request(app_id, item, changes),
                    CPublishedFile_Update_Response
                )
            }
            other => bail!("not a Workshop call: {other:?}"),
        }
    }

    async fn party_call(&self, app_id: u32, me: u64, call: GameCall) -> Result<Outcome> {
        let connection = self.require_connection()?;
        match call {
            GameCall::CreateBeacon {
                slots,
                location_type,
                location,
                connect,
                metadata,
            } => {
                let mut msg = CParties_CreateBeacon_Request::new();
                msg.set_appid(app_id);
                msg.set_num_open_slots(slots);
                let mut place = CParties_BeaconLocation::new();
                place.set_location_type(location_type);
                place.set_location_id(location);
                msg.locations.push(place);
                msg.set_connect_string(connect);
                msg.set_metadata(metadata);
                let reply = connection.service_method(msg).await;
                outcome(
                    "party beacon",
                    reply,
                    |r: CParties_CreateBeacon_Response| GameReply::Number(r.beacon_id()),
                )
            }
            GameCall::JoinParty(beacon) => {
                let mut msg = CParties_JoinParty_Request::new();
                msg.set_steamid(me);
                msg.set_beacon_id(beacon);
                let reply = connection.service_method(msg).await;
                outcome("party join", reply, |r: CParties_JoinParty_Response| {
                    GameReply::Party {
                        beacon: r.beacon_id(),
                        connect: r.connect_string().to_string(),
                    }
                })
            }
            GameCall::BeaconSlots { beacon, slots } => {
                let mut msg = CParties_ChangeNumOpenSlots_Request::new();
                msg.set_beacon_id(beacon);
                msg.set_num_open_slots(slots);
                let reply = connection.service_method(msg).await;
                outcome(
                    "party slots",
                    reply,
                    |_: CParties_ChangeNumOpenSlots_Response| GameReply::Done,
                )
            }
            GameCall::DestroyBeacon(beacon) => {
                let mut msg = CParties_DestroyBeacon_Request::new();
                msg.set_beacon_id(beacon);
                let reply = connection.service_method(msg).await;
                outcome("party end", reply, |_: CParties_DestroyBeacon_Response| {
                    GameReply::Done
                })
            }
            GameCall::BeaconJoined { beacon, user } => {
                let mut msg = CParties_OnReservationCompleted_Request::new();
                msg.set_beacon_id(beacon);
                msg.set_user_steamid(user);
                let reply = connection.service_method(msg).await;
                outcome(
                    "party reservation",
                    reply,
                    |_: CParties_OnReservationCompleted_Response| GameReply::Done,
                )
            }
            GameCall::BeaconCancelled { beacon, user } => {
                let mut msg = CParties_CancelReservation_Request::new();
                msg.set_beacon_id(beacon);
                msg.set_user_steamid(user);
                let reply = connection.service_method(msg).await;
                outcome(
                    "party reservation",
                    reply,
                    |_: CParties_CancelReservation_Response| GameReply::Done,
                )
            }
            other => bail!("not a party call: {other:?}"),
        }
    }
}

#[cfg(test)]
mod tests;
