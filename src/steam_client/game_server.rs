//! Game servers hosted by stand-in games.
//!
//! Each runs its own Steam session.
use std::io::{Read, Write};
use std::sync::Mutex;

use super::auth_ticket::{self, TicketAuthEvent};
use super::*;
use steam_vent::LoginError;
use steam_vent_proto::enums_clientserver::EMsg;
use steam_vent_proto::steammessages_clientserver_gameservers::{
    CMsgGSServerType, CMsgGSStatusReply, CMsgGameServerData, CMsgGameServerRemove,
    cmsg_game_server_data,
};
use steam_vent_proto::steammessages_clientserver_login::{CMsgClientLogOff, CMsgClientLoggedOff};
use steam_vent_proto_common::{RpcMessage, RpcMessageWithKind};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_stream::StreamExt;

pub mod transport;

pub use transport::ServerLogon;

/// How often the list entry is renewed.
const HEARTBEAT: Duration = Duration::from_secs(30);
/// Ticket verdict polling.
const VERDICT_POLL: Duration = Duration::from_millis(250);
/// Waiting for a first CM answer.
const LOGON_TIMEOUT: Duration = Duration::from_secs(15);
const LOGON_ATTEMPTS: usize = 3;

/// `EResult` values reported here.
pub mod eresult {
    pub const NO_CONNECTION: i32 = 3;
    pub const INVALID_PASSWORD: i32 = 5;
    pub const RATE_LIMITED: i32 = 84;
}

/// `EServerFlags` of the server browser.
pub mod flags {
    pub const ACTIVE: u32 = 0x01;
    pub const SECURE: u32 = 0x02;
    pub const DEDICATED: u32 = 0x04;
    pub const LINUX: u32 = 0x08;
    pub const PASSWORDED: u32 = 0x10;
}

/// What the game says about itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerState {
    /// Newer states win.
    pub revision: u32,
    pub flags: u32,
    pub game_port: u32,
    pub query_port: u32,
    pub spectator_port: u32,
    pub max_players: u32,
    pub bots: u32,
    pub game_dir: String,
    pub version: String,
    pub product: String,
    pub description: String,
    pub region: String,
    pub name: String,
    pub map: String,
    pub tags: String,
    pub game_data: String,
    pub spectator_name: String,
    pub players: Vec<u64>,
}

impl ServerState {
    fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }

    /// Wants a server list entry.
    pub fn listed(&self) -> bool {
        self.has(flags::ACTIVE)
    }
}

/// Registration of the server itself.
pub fn server_type(app_id: u32, s: &ServerState) -> CMsgGSServerType {
    let mut msg = CMsgGSServerType::new();
    msg.set_app_id_served(app_id);
    msg.set_flags(s.flags);
    msg.set_game_port(s.game_port);
    msg.set_game_query_port(s.query_port);
    msg.set_game_dir(s.game_dir.clone());
    msg.set_game_version(s.version.clone());
    msg
}

/// Entry for the server list.
pub fn server_data(app_id: u32, s: &ServerState, revision: u32) -> CMsgGameServerData {
    let some = |text: &str| (!text.is_empty()).then(|| text.to_string());
    let mut msg = CMsgGameServerData::new();
    msg.set_revision(revision);
    msg.set_app_id(app_id);
    msg.set_game_port(s.game_port);
    msg.set_query_port(s.query_port);
    if s.spectator_port != 0 {
        msg.set_spectator_port(s.spectator_port);
        msg.spectator_server_name = some(&s.spectator_name);
    }
    msg.set_gamedir(s.game_dir.clone());
    msg.set_version(s.version.clone());
    msg.set_product(s.product.clone());
    msg.region = some(&s.region);
    msg.server_name = some(&s.name);
    msg.map = some(&s.map);
    msg.game_type = some(&s.tags);
    msg.game_data = some(&s.game_data);
    msg.game_description = some(&s.description);
    msg.set_max_players(s.max_players);
    msg.set_bot_count(s.bots);
    msg.set_password(s.has(flags::PASSWORDED));
    msg.set_secure(s.has(flags::SECURE));
    msg.set_dedicated(s.has(flags::DEDICATED));
    msg.set_os(if s.has(flags::LINUX) { "l" } else { "w" }.to_string());
    msg.players = s
        .players
        .iter()
        .map(|&id| {
            let mut player = cmsg_game_server_data::Player::new();
            player.set_steam_id(id);
            player
        })
        .collect();
    msg
}

/// Gives a message its EMsg.
macro_rules! with_kind {
    ($name:ident, $msg:ty, $kind:ident) => {
        #[derive(Debug, Default)]
        struct $name($msg);

        impl RpcMessage for $name {
            fn parse(reader: &mut dyn Read) -> ::protobuf::Result<Self> {
                <$msg>::parse_from_reader(reader).map(Self)
            }
            fn write(&self, writer: &mut dyn Write) -> ::protobuf::Result<()> {
                self.0.write_to_writer(writer)
            }
            fn encode_size(&self) -> usize {
                usize::try_from(self.0.compute_size()).unwrap_or(0)
            }
        }
        impl RpcMessageWithKind for $name {
            type KindEnum = EMsg;
            const KIND: Self::KindEnum = EMsg::$kind;
        }
    };
}

with_kind!(DataUpdate, CMsgGameServerData, k_EMsgAMGameServerUpdate);
with_kind!(DataRemove, CMsgGameServerRemove, k_EMsgAMGameServerRemove);

/// News for the hosting game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerEvent {
    /// Session gone, with its `EResult`.
    Lost(i32),
    /// VAC state from Steam.
    Secure(bool),
    Ticket(TicketAuthEvent),
}

/// `EResult` for a failed logon.
pub fn logon_eresult(error: &ConnectionError) -> i32 {
    match error {
        ConnectionError::LoginError(LoginError::Unknown(code)) => *code as i32,
        ConnectionError::LoginError(LoginError::RateLimited) => eresult::RATE_LIMITED,
        ConnectionError::LoginError(_) => eresult::INVALID_PASSWORD,
        _ => eresult::NO_CONNECTION,
    }
}

/// State shared with the session task.
#[derive(Debug, Default)]
struct Listing {
    state: Mutex<Option<ServerState>>,
    changed: Notify,
}

impl Listing {
    /// False for an outdated state.
    fn replace(&self, new: ServerState) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .as_ref()
            .is_some_and(|old| old.revision >= new.revision)
        {
            return false;
        }
        *state = Some(new);
        drop(state);
        self.changed.notify_one();
        true
    }

    fn current(&self) -> Option<ServerState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// One logged-on game server.
pub struct GameServer {
    client: SteamClient,
    app_id: u32,
    session: i32,
    listing: Arc<Listing>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for GameServer {
    fn drop(&mut self) {
        for task in self.tasks.drain(..) {
            task.abort();
        }
        auth_ticket::remove_server_session(self.session);
    }
}

impl GameServer {
    /// Logs on; Err holds the `EResult`.
    pub async fn log_on(
        servers: &ServerList,
        logon: ServerLogon,
        events: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<Self, i32> {
        let mut result = eresult::NO_CONNECTION;
        for attempt in 1..=LOGON_ATTEMPTS {
            let work = transport::connect(servers, logon.clone());
            match tokio::time::timeout(LOGON_TIMEOUT, work).await {
                Ok(Ok((connection, lost))) => {
                    return Ok(Self::over(connection, lost, logon.app_id, events));
                }
                Ok(Err(e)) => {
                    tracing::warn!(attempt, "game server logon failed: {e}");
                    result = logon_eresult(&e);
                    // Steam said no; do not insist.
                    if matches!(e, ConnectionError::LoginError(_)) {
                        break;
                    }
                }
                Err(_) => tracing::warn!(attempt, "game server logon timed out"),
            }
        }
        Err(result)
    }

    /// Runs on a logged-on connection.
    pub fn over(
        connection: Connection,
        lost: oneshot::Receiver<()>,
        app_id: u32,
        events: mpsc::UnboundedSender<ServerEvent>,
    ) -> Self {
        let session = connection.session_id();
        auth_ticket::add_server_session(session);
        let listing = Arc::new(Listing::default());
        let client = SteamClient::from_shared(connection.clone());
        let tickets = client.clone();
        let watcher = tokio::spawn(async move {
            if let Err(e) = tickets.run_auth_ticket_watcher().await {
                tracing::warn!("game server tickets not watched: {e:#}");
            }
        });
        let worker = tokio::spawn(run(
            client.clone(),
            connection,
            lost,
            app_id,
            Arc::clone(&listing),
            events,
        ));
        Self {
            client,
            app_id,
            session,
            listing,
            tasks: vec![watcher, worker],
        }
    }

    /// Same Steam calls as a client.
    pub fn client(&self) -> &SteamClient {
        &self.client
    }

    pub fn steam_id(&self) -> u64 {
        self.client.steam_id().unwrap_or(0)
    }

    /// Public address, host byte order.
    pub fn public_ip(&self) -> u32 {
        let ip = self.client.connection().map(|c| c.public_ip());
        ip.map_or(0, |ip| u32::from(auth_ticket::header_ip(ip)))
    }

    /// Sent soon; outdated states are dropped.
    pub fn update(&self, state: ServerState) -> bool {
        self.listing.replace(state)
    }

    /// Delists, then ends the session.
    pub async fn log_off(&self) {
        let Some(connection) = self.client.connection() else {
            return;
        };
        if let Some(state) = self.listing.current().filter(ServerState::listed) {
            let _ = connection.send(removal(self.steam_id(), &state)).await;
        }
        if let Err(e) = connection.send(CMsgClientLogOff::new()).await {
            tracing::debug!(app_id = self.app_id, "game server logoff not sent: {e}");
        }
    }
}

fn removal(steam_id: u64, state: &ServerState) -> DataRemove {
    let mut msg = CMsgGameServerRemove::new();
    msg.set_legacy_steam_id_gs(steam_id);
    msg.set_legacy_query_port(state.query_port);
    DataRemove(msg)
}

/// Sends states; reports events.
async fn run(
    client: SteamClient,
    connection: Connection,
    lost: oneshot::Receiver<()>,
    app_id: u32,
    listing: Arc<Listing>,
    events: mpsc::UnboundedSender<ServerEvent>,
) {
    let mut logged_off = connection.on::<CMsgClientLoggedOff>();
    let mut status = connection.on::<CMsgGSStatusReply>();
    // Registration always goes first.
    let first = tokio::time::Instant::now() + HEARTBEAT;
    let mut heartbeat = tokio::time::interval_at(first, HEARTBEAT);
    let mut verdicts = tokio::time::interval(VERDICT_POLL);
    let mut sent: Option<ServerState> = None;
    let mut revision = 0u32;
    tokio::pin!(lost);
    loop {
        let news = tokio::select! {
            _ = &mut lost => ServerEvent::Lost(eresult::NO_CONNECTION),
            Some(item) = logged_off.next() => match item {
                Ok(msg) => ServerEvent::Lost(msg.eresult()),
                Err(_) => continue,
            },
            Some(item) = status.next() => match item {
                Ok(msg) => ServerEvent::Secure(msg.is_secure()),
                Err(_) => continue,
            },
            _ = verdicts.tick() => {
                for event in client.take_ticket_auth_events() {
                    let _ = events.send(ServerEvent::Ticket(event));
                }
                continue;
            }
            _ = heartbeat.tick() => {
                let Some(state) = sent.as_ref().filter(|s| s.listed()) else { continue };
                revision += 1;
                let data = DataUpdate(server_data(app_id, state, revision));
                match connection.send(data).await {
                    Ok(()) => continue,
                    Err(_) => ServerEvent::Lost(eresult::NO_CONNECTION),
                }
            }
            () = listing.changed.notified() => {
                let Some(state) = listing.current() else { continue };
                let outcome = publish(&connection, app_id, sent.as_ref(), &state, &mut revision).await;
                sent = Some(state);
                match outcome {
                    Ok(()) => continue,
                    Err(_) => ServerEvent::Lost(eresult::NO_CONNECTION),
                }
            }
        };
        let over = matches!(news, ServerEvent::Lost(_));
        if events.send(news).is_err() || over {
            return;
        }
    }
}

/// Sends what changed since `before`.
async fn publish(
    connection: &Connection,
    app_id: u32,
    before: Option<&ServerState>,
    now: &ServerState,
    revision: &mut u32,
) -> Result<(), steam_vent::NetworkError> {
    let kind = server_type(app_id, now);
    if before.is_none_or(|old| server_type(app_id, old) != kind) {
        connection.send(kind).await?;
    }
    if now.listed() {
        *revision += 1;
        let data = DataUpdate(server_data(app_id, now, *revision));
        connection.send(data).await?;
    } else if let Some(old) = before.filter(|old| old.listed()) {
        let steam_id = u64::from(connection.steam_id());
        connection.send(removal(steam_id, old)).await?;
    }
    Ok(())
}

impl SteamClient {
    /// CM servers, found if needed.
    pub async fn cm_servers(&mut self) -> Result<ServerList> {
        self.resolve_server_list().await
    }
}

#[cfg(test)]
mod tests;
