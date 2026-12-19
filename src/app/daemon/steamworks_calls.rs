//! Typed game calls, wire side.
//!
//! Answers are `EResult`, then the body.

use aurelia::steam_client::game_calls::{CloudItem, GameCall, GameReply, MAX_PLAYTIME_ITEMS};
use aurelia::steam_client::server_favorites::{FavoriteEdit, FavoriteServer};

use super::steamworks::{Fields, put_blob};
use super::steamworks_inventory as inventory;

/// Game call range 160-199.
pub mod cmd {
    pub const STEAM_LEVEL: u8 = 160;
    pub const ACCOUNT_FACTS: u8 = 161;
    pub const STORE_AUTH_URL: u8 = 162;
    pub const PLAYER_COUNT: u8 = 163;
    pub const ATTACH_UGC: u8 = 164;
    pub const LOBBY_OWNER: u8 = 165;
    pub const LOBBY_SERVER: u8 = 166;
    pub const LOBBY_LINK: u8 = 167;
    pub const SERVER_FAVORITES: u8 = 168;
    pub const EDIT_FAVORITE: u8 = 169;
    pub const SHARE_FILE: u8 = 170;
    pub const SHARED_FILE: u8 = 171;
    pub const UGC_VOTE: u8 = 172;
    pub const UGC_USER_VOTE: u8 = 173;
    pub const UGC_DELETE: u8 = 174;
    pub const PLAYTIME_START: u8 = 175;
    pub const PLAYTIME_STOP: u8 = 176;
    pub const PLAYTIME_STOP_ALL: u8 = 177;
    pub const UGC_CHILD: u8 = 178;
    pub const UGC_APP: u8 = 179;
    pub const UGC_APPS: u8 = 180;
    pub const UGC_FAVORITE: u8 = 181;
    pub const PUBLISH_CLOUD_ITEM: u8 = 182;
    pub const UPDATE_CLOUD_ITEM: u8 = 183;
    pub const DELETE_FILE: u8 = 184;
    pub const PARTY_CREATE: u8 = 185;
    pub const PARTY_JOIN: u8 = 186;
    pub const PARTY_SLOTS: u8 = 187;
    pub const PARTY_DESTROY: u8 = 188;
    pub const PARTY_JOINED: u8 = 189;
    pub const PARTY_CANCELLED: u8 = 190;
    pub const FOLLOWER_COUNT: u8 = 191;
    pub const IS_FOLLOWING: u8 = 192;
    pub const FOLLOWING: u8 = 193;
    pub const FRIEND_LEVEL: u8 = 194;
    pub const USER_NAME: u8 = 195;
    pub const CLAN_OFFICERS: u8 = 196;
    pub const CLAN_ACTIVITY: u8 = 197;
    pub const PLAYED_WITH: u8 = 198;
    pub const PLAYED_WITH_LIST: u8 = 199;
    pub const SERVER_LIST: u8 = 215;
    pub const FRIEND_SERVERS: u8 = 216;

    pub fn is_call(command: u8) -> bool {
        (STEAM_LEVEL..=PLAYED_WITH_LIST).contains(&command)
    }
}

/// `CloudItem` field bits.
pub mod item_field {
    pub const FILE: u8 = 1;
    pub const PREVIEW: u8 = 2;
    pub const TITLE: u8 = 4;
    pub const DESCRIPTION: u8 = 8;
    pub const VISIBILITY: u8 = 16;
    pub const TAGS: u8 = 32;
}

/// Longest string a game may send.
const MAX_TEXT: usize = 8 * 1024;

fn text(f: &mut Fields) -> Option<String> {
    let bytes = f.blob().filter(|b| b.len() <= MAX_TEXT)?;
    std::str::from_utf8(bytes).ok().map(str::to_string)
}

fn flag(f: &mut Fields) -> Option<bool> {
    f.u8().map(|b| b != 0)
}

fn port(f: &mut Fields) -> Option<u16> {
    u16::try_from(f.u32()?).ok()
}

fn ids(f: &mut Fields) -> Option<Vec<u64>> {
    let count = usize::try_from(f.u32()?).ok()?;
    if count == 0 || count > MAX_PLAYTIME_ITEMS {
        return None;
    }
    (0..count).map(|_| f.u64()).collect()
}

fn server(f: &mut Fields) -> Option<FavoriteServer> {
    Some(FavoriteServer {
        app_id: f.u32()?,
        ip: f.u32()?,
        conn_port: port(f)?,
        query_port: port(f)?,
        flags: f.u32()?,
        last_played: f.u32()?,
    })
}

fn cloud_item(f: &mut Fields) -> Option<CloudItem> {
    let fields = f.u8()?;
    let mut item = CloudItem {
        file_type: f.u32()?,
        consumer_app: f.u32()?,
        ..CloudItem::default()
    };
    if fields & item_field::FILE != 0 {
        item.file = Some(text(f)?);
    }
    if fields & item_field::PREVIEW != 0 {
        item.preview = Some(text(f)?);
    }
    if fields & item_field::TITLE != 0 {
        item.title = Some(text(f)?);
    }
    if fields & item_field::DESCRIPTION != 0 {
        item.description = Some(text(f)?);
    }
    if fields & item_field::VISIBILITY != 0 {
        item.visibility = Some(f.u32()?);
    }
    if fields & item_field::TAGS != 0 {
        let count = f.u32().filter(|n| *n <= 100)?;
        item.tags = Some((0..count).map(|_| text(f)).collect::<Option<_>>()?);
    }
    Some(item)
}

/// Request body to a typed call.
pub fn parse(command: u8, body: &[u8]) -> Option<GameCall> {
    let mut reader = Fields::new(body);
    let f = &mut reader;
    let call = match command {
        cmd::STEAM_LEVEL => GameCall::SteamLevel,
        cmd::ACCOUNT_FACTS => GameCall::AccountFacts,
        cmd::STORE_AUTH_URL => GameCall::StoreAuthUrl(text(f)?),
        cmd::PLAYER_COUNT => GameCall::PlayerCount,
        cmd::ATTACH_UGC => GameCall::AttachLeaderboardUgc {
            board: f.i32()?,
            ugc: f.u64()?,
        },
        cmd::LOBBY_OWNER => GameCall::LobbyOwner {
            lobby: f.u64()?,
            owner: f.u64()?,
        },
        cmd::LOBBY_SERVER => GameCall::LobbyServer {
            lobby: f.u64()?,
            ip: f.u32()?,
            port: port(f)?,
            server: f.u64()?,
        },
        cmd::LOBBY_LINK => GameCall::LobbyLink {
            lobby: f.u64()?,
            other: f.u64()?,
        },
        cmd::SERVER_FAVORITES => GameCall::ServerFavorites,
        cmd::EDIT_FAVORITE => {
            let add = flag(f)?;
            let server = server(f)?;
            GameCall::EditServerFavorite(if add {
                FavoriteEdit::Add(server)
            } else {
                FavoriteEdit::Remove(server)
            })
        }
        cmd::SHARE_FILE => GameCall::ShareFile(text(f)?),
        cmd::DELETE_FILE => GameCall::DeleteCloudFile(text(f)?),
        cmd::SHARED_FILE => GameCall::SharedFile(f.u64()?),
        cmd::UGC_VOTE => GameCall::Vote {
            item: f.u64()?,
            up: flag(f)?,
        },
        cmd::UGC_USER_VOTE => GameCall::UserVote(f.u64()?),
        cmd::UGC_DELETE => GameCall::DeleteItem(f.u64()?),
        cmd::PLAYTIME_START => GameCall::StartPlaytime(ids(f)?),
        cmd::PLAYTIME_STOP => GameCall::StopPlaytime(ids(f)?),
        cmd::PLAYTIME_STOP_ALL => GameCall::StopAllPlaytime,
        cmd::UGC_CHILD => GameCall::ItemChild {
            add: flag(f)?,
            parent: f.u64()?,
            child: f.u64()?,
        },
        cmd::UGC_APP => GameCall::ItemApp {
            add: flag(f)?,
            item: f.u64()?,
            app: f.u32()?,
        },
        cmd::UGC_APPS => GameCall::ItemApps(f.u64()?),
        cmd::UGC_FAVORITE => GameCall::ItemFavorite {
            add: flag(f)?,
            item: f.u64()?,
            app: f.u32()?,
        },
        cmd::PUBLISH_CLOUD_ITEM => GameCall::PublishCloudItem(cloud_item(f)?),
        cmd::UPDATE_CLOUD_ITEM => GameCall::UpdateCloudItem {
            item: f.u64()?,
            changes: cloud_item(f)?,
        },
        cmd::PARTY_CREATE => GameCall::CreateBeacon {
            slots: f.u32()?,
            location_type: f.u32()?,
            location: f.u64()?,
            connect: text(f)?,
            metadata: text(f)?,
        },
        cmd::PARTY_JOIN => GameCall::JoinParty(f.u64()?),
        cmd::PARTY_SLOTS => GameCall::BeaconSlots {
            beacon: f.u64()?,
            slots: f.u32()?,
        },
        cmd::PARTY_DESTROY => GameCall::DestroyBeacon(f.u64()?),
        cmd::PARTY_JOINED => GameCall::BeaconJoined {
            beacon: f.u64()?,
            user: f.u64()?,
        },
        cmd::PARTY_CANCELLED => GameCall::BeaconCancelled {
            beacon: f.u64()?,
            user: f.u64()?,
        },
        cmd::FOLLOWER_COUNT => GameCall::FollowerCount(f.u64()?),
        cmd::IS_FOLLOWING => GameCall::IsFollowing(f.u64()?),
        cmd::FOLLOWING => GameCall::Following(f.u32()?),
        cmd::FRIEND_LEVEL => GameCall::FriendLevel(f.u64()?),
        cmd::USER_NAME => GameCall::UserName(f.u64()?),
        cmd::CLAN_OFFICERS => GameCall::ClanOfficers(f.u64()?),
        cmd::CLAN_ACTIVITY => GameCall::ClanActivity(ids(f)?),
        cmd::PLAYED_WITH => GameCall::PlayedWith(f.u64()?),
        cmd::PLAYED_WITH_LIST => GameCall::PlayedWithList,
        cmd::SERVER_LIST => GameCall::ServerList {
            app: f.u32()?,
            filter: text(f)?,
        },
        cmd::FRIEND_SERVERS => GameCall::FriendServers(ids(f)?),
        inventory::cmd::INVENTORY => GameCall::Inventory(inventory::parse(f)?),
        _ => return None,
    };
    reader.rest().is_empty().then_some(call)
}

/// Known command numbers.
pub fn known(command: u8) -> bool {
    (cmd::STEAM_LEVEL..=cmd::PLAYED_WITH_LIST).contains(&command)
        || (cmd::SERVER_LIST..=cmd::FRIEND_SERVERS).contains(&command)
        || command == inventory::cmd::INVENTORY
}

fn put_len(out: &mut Vec<u8>, n: usize) {
    out.extend_from_slice(&u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes());
}

/// `EResult`, then the reply fields.
pub fn reply_body(eresult: i32, reply: &GameReply) -> Vec<u8> {
    let mut out = eresult.to_le_bytes().to_vec();
    match reply {
        GameReply::Done => {}
        GameReply::Number(n) => out.extend_from_slice(&n.to_le_bytes()),
        GameReply::Text(t) => put_blob(&mut out, t.as_bytes()),
        GameReply::Facts(f) => {
            for fact in [
                f.phone_verified,
                f.two_factor,
                f.phone_identifying,
                f.phone_needs_verification,
            ] {
                out.push(u8::from(fact));
            }
        }
        GameReply::Servers(servers) => {
            put_len(&mut out, servers.len());
            for s in servers {
                for v in [
                    s.app_id,
                    s.ip,
                    u32::from(s.conn_port),
                    u32::from(s.query_port),
                    s.flags,
                    s.last_played,
                ] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        GameReply::Shared(file) => {
            put_blob(&mut out, file.url.as_bytes());
            out.extend_from_slice(&file.app_id.to_le_bytes());
            put_blob(&mut out, file.name.as_bytes());
            out.extend_from_slice(&file.owner.to_le_bytes());
            out.extend_from_slice(&file.size.to_le_bytes());
        }
        GameReply::Votes { up, down } => out.extend([u8::from(*up), u8::from(*down)]),
        GameReply::Apps(apps) => {
            put_len(&mut out, apps.len());
            for app in apps {
                out.extend_from_slice(&app.to_le_bytes());
            }
        }
        GameReply::Party { beacon, connect } => {
            out.extend_from_slice(&beacon.to_le_bytes());
            put_blob(&mut out, connect.as_bytes());
        }
        GameReply::Users { total, ids } => {
            out.extend_from_slice(&total.to_le_bytes());
            put_len(&mut out, ids.len());
            for id in ids {
                out.extend_from_slice(&id.to_le_bytes());
            }
        }
        GameReply::ClanActivity(clans) => {
            put_len(&mut out, clans.len());
            for c in clans {
                out.extend_from_slice(&c.clan.to_le_bytes());
                for v in [c.online, c.in_game, c.chatting] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        GameReply::PlayedWith(users) => {
            put_len(&mut out, users.len());
            for u in users {
                out.extend_from_slice(&u.steam_id.to_le_bytes());
                out.extend_from_slice(&u.time.to_le_bytes());
                out.extend_from_slice(&u.app_id.to_le_bytes());
            }
        }
        GameReply::Inventory(reply) => inventory::put_reply(&mut out, reply),
        GameReply::GameServers(servers) => {
            put_len(&mut out, servers.len());
            for s in servers {
                for v in [
                    s.ip,
                    u32::from(s.query_port),
                    u32::from(s.game_port),
                    s.app_id,
                    s.players,
                    s.max_players,
                    s.bots,
                    s.version,
                ] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
                out.extend_from_slice(&s.steam_id.to_le_bytes());
                out.push(u8::from(s.password) | u8::from(s.secure) << 1);
                for t in [&s.dir, &s.map, &s.name, &s.description, &s.tags] {
                    put_blob(&mut out, t.as_bytes());
                }
            }
        }
    }
    out
}
