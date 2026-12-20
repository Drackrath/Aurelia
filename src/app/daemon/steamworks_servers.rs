//! Game servers of stand-in games.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use aurelia::steam_client::SteamClient;
use aurelia::steam_client::auth_ticket::{AuthSessionTicket, PeerSession, TicketKind};
use aurelia::steam_client::game_server::{GameServer, ServerEvent, ServerLogon, ServerState};
use aurelia::steam_client::peer_ticket::{self, begin_result};
use aurelia::steam_client::ticket_cache::now_rtime;
use aurelia::steam_client::user_stats::{StoreOutcome, UserStats};
use tokio::sync::mpsc;

use super::steamworks::{
    Backend, Conn, Fields, StatChanges, auth_ticket_body, parse_store_request, status,
    store_outcome_body, ticket_auth_payload, user_stats_body,
};
use super::steamworks_sessions as sessions;

pub mod cmd {
    /// Operation byte, then its fields.
    pub const GAME_SERVER: u8 = 217;
}

/// Operations inside the command.
pub mod op {
    /// blob token, empty when anonymous.
    pub const LOG_ON: u8 = 0;
    pub const LOG_OFF: u8 = 1;
    /// Full server state.
    pub const UPDATE: u8 = 2;
    /// u64 peer, blob ticket.
    pub const BEGIN_AUTH: u8 = 3;
    /// u64 peer.
    pub const END_AUTH: u8 = 4;
    pub const CREATE_TICKET: u8 = 5;
    /// u32 handle.
    pub const CANCEL_TICKET: u8 = 6;
    /// u64 player.
    pub const USER_STATS: u8 = 7;
    /// u64 player, store request.
    pub const STORE_STATS: u8 = 8;
}

/// Kind byte of a server push.
pub mod news {
    /// i32 `EResult`.
    pub const LOST: u8 = 0;
    /// u8 VAC state.
    pub const SECURE: u8 = 1;
}

const MAX_TOKEN: usize = 256;
const MAX_TEXT: usize = 8 * 1024;
const MAX_PLAYERS: u32 = 4096;

/// One hosted server at Steam.
pub trait ServerSession: Send + Sync + 'static {
    fn steam_id(&self) -> u64;
    /// Host byte order.
    fn public_ip(&self) -> u32;
    fn update(&self, state: ServerState);
    fn begin_auth(
        &self,
        app_id: u32,
        pipe: u32,
        peer: u64,
        auth_part: Vec<u8>,
    ) -> impl Future<Output = Result<PeerSession>> + Send;
    fn end_auth(&self, handle: u32) -> impl Future<Output = Result<bool>> + Send;
    fn create_ticket(
        &self,
        app_id: u32,
        pipe: u32,
    ) -> impl Future<Output = Result<AuthSessionTicket>> + Send;
    fn cancel_ticket(&self, handle: u32) -> impl Future<Output = Result<bool>> + Send;
    fn user_stats(
        &self,
        app_id: u32,
        player: u64,
    ) -> impl Future<Output = Result<UserStats>> + Send;
    fn store_stats(
        &self,
        app_id: u32,
        player: u64,
        request: (u32, bool, StatChanges),
    ) -> impl Future<Output = Result<StoreOutcome>> + Send;
    fn log_off(&self) -> impl Future<Output = ()> + Send;
}

impl ServerSession for GameServer {
    fn steam_id(&self) -> u64 {
        Self::steam_id(self)
    }

    fn public_ip(&self) -> u32 {
        Self::public_ip(self)
    }

    fn update(&self, state: ServerState) {
        Self::update(self, state);
    }

    async fn begin_auth(
        &self,
        app_id: u32,
        pipe: u32,
        peer: u64,
        auth_part: Vec<u8>,
    ) -> Result<PeerSession> {
        let client = self.client();
        client
            .begin_auth_session(app_id, pipe, peer, auth_part)
            .await
    }

    async fn end_auth(&self, handle: u32) -> Result<bool> {
        self.client().end_auth_session(handle).await
    }

    async fn create_ticket(&self, app_id: u32, pipe: u32) -> Result<AuthSessionTicket> {
        self.client()
            .create_auth_ticket(app_id, pipe, TicketKind::Session)
            .await
    }

    async fn cancel_ticket(&self, handle: u32) -> Result<bool> {
        self.client().cancel_auth_ticket(handle).await
    }

    async fn user_stats(&self, app_id: u32, player: u64) -> Result<UserStats> {
        self.client()
            .user_stats(app_id, Some(player), "english")
            .await
    }

    async fn store_stats(
        &self,
        app_id: u32,
        player: u64,
        (crc, reset, changes): (u32, bool, StatChanges),
    ) -> Result<StoreOutcome> {
        self.client()
            .store_stats_for(app_id, player, crc, reset, &changes)
            .await
    }

    async fn log_off(&self) {
        Self::log_off(self).await;
    }
}

/// Logs a real server on.
pub async fn log_on(
    mut client: SteamClient,
    logon: ServerLogon,
    events: mpsc::UnboundedSender<ServerEvent>,
) -> Result<GameServer, i32> {
    use aurelia::steam_client::game_server::eresult::NO_CONNECTION;
    let servers = client.cm_servers().await.map_err(|e| {
        tracing::warn!("no CM servers for the game server: {e:#}");
        NO_CONNECTION
    })?;
    GameServer::log_on(&servers, logon, events).await
}

/// A game's server and its tickets.
pub struct Hosted<S: ServerSession> {
    session: S,
    /// Peer SteamID to AuthList handle.
    peers: Mutex<HashMap<u64, u32>>,
    tickets: Mutex<HashSet<u32>>,
    pump: tokio::task::JoinHandle<()>,
}

impl<S: ServerSession> Drop for Hosted<S> {
    fn drop(&mut self) {
        self.pump.abort();
    }
}

/// The server slot of one game.
pub type Slot<S> = tokio::sync::Mutex<Option<Arc<Hosted<S>>>>;

/// Push for one server event.
fn event_payload(event: &ServerEvent) -> Option<Vec<u8>> {
    Some(match event {
        ServerEvent::Lost(eresult) => {
            let mut out = vec![cmd::GAME_SERVER, news::LOST];
            out.extend_from_slice(&eresult.to_le_bytes());
            out
        }
        ServerEvent::Secure(on) => vec![cmd::GAME_SERVER, news::SECURE, u8::from(*on)],
        ServerEvent::Ticket(event) => ticket_auth_payload(event.handle?, event),
    })
}

pub fn parse_state(f: &mut Fields) -> Option<ServerState> {
    fn text(f: &mut Fields) -> Option<String> {
        let bytes = f.blob().filter(|b| b.len() <= MAX_TEXT)?;
        // Games send any encoding.
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
    let state = ServerState {
        revision: f.u32()?,
        flags: f.u32()?,
        game_port: f.u32()?,
        query_port: f.u32()?,
        spectator_port: f.u32()?,
        max_players: f.u32()?,
        bots: f.u32()?,
        game_dir: text(f)?,
        version: text(f)?,
        product: text(f)?,
        description: text(f)?,
        region: text(f)?,
        name: text(f)?,
        map: text(f)?,
        tags: text(f)?,
        game_data: text(f)?,
        spectator_name: text(f)?,
        players: {
            let count = f.u32().filter(|n| *n <= MAX_PLAYERS)?;
            (0..count).map(|_| f.u64()).collect::<Option<_>>()?
        },
    };
    f.rest().is_empty().then_some(state)
}

type Answer = (u8, Vec<u8>);

fn malformed() -> Answer {
    (status::MALFORMED, b"bad game server request".to_vec())
}

fn failed(e: &anyhow::Error) -> Answer {
    (status::FAILED, format!("{e:#}").into_bytes())
}

/// Logon outcome: EResult, SteamID, IP.
fn logon_body(outcome: Result<(u64, u32), i32>) -> Vec<u8> {
    const OK: i32 = 1;
    let (eresult, (steam_id, ip)) = match outcome {
        Ok(session) => (OK, session),
        Err(eresult) => (eresult, (0, 0)),
    };
    let mut out = eresult.to_le_bytes().to_vec();
    out.extend_from_slice(&steam_id.to_le_bytes());
    out.extend_from_slice(&ip.to_le_bytes());
    out
}

/// Ends the server of this game.
pub async fn close<B: Backend>(conn: &Conn<B>) -> bool {
    let hosted = conn.server.lock().await.take();
    let Some(hosted) = hosted else { return false };
    hosted.session.log_off().await;
    true
}

async fn open<B: Backend>(conn: &Conn<B>, token: Option<String>) -> Answer {
    // Held: one logon at a time.
    let mut slot = conn.server.lock().await;
    if let Some(old) = slot.take() {
        old.session.log_off().await;
    }
    let (events_tx, mut events) = mpsc::unbounded_channel();
    let anonymous = token.is_none();
    let logon = ServerLogon {
        app_id: conn.app_id,
        token,
    };
    let session = match conn.backend.log_on_server(logon, events_tx).await {
        Ok(session) => session,
        Err(eresult) => return (status::OK, logon_body(Err(eresult))),
    };
    let (steam_id, ip) = (session.steam_id(), session.public_ip());
    tracing::info!(
        app_id = conn.app_id,
        steam_id,
        anonymous,
        "steamworks: game server logged on"
    );
    let tx = conn.push_tx.clone();
    let pump = tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if let Some(payload) = event_payload(&event)
                && tx.send(payload).is_err()
            {
                return;
            }
        }
    });
    *slot = Some(Arc::new(Hosted {
        session,
        peers: Mutex::default(),
        tickets: Mutex::default(),
        pump,
    }));
    (status::OK, logon_body(Ok((steam_id, ip))))
}

async fn begin_auth<B: Backend>(
    conn: &Conn<B>,
    hosted: &Hosted<B::Server>,
    pipe: u32,
    peer: u64,
    ticket: &[u8],
) -> Vec<u8> {
    let key = conn.backend.ticket_key();
    let checked = match peer_ticket::check(ticket, peer, conn.app_id, now_rtime(), &key) {
        Ok(checked) => checked,
        Err(result) => return sessions::begin_body(result, 0, false, &[]),
    };
    {
        let mut peers = hosted.peers.lock().unwrap();
        if peers.contains_key(&peer) {
            return sessions::begin_body(begin_result::DUPLICATE_REQUEST, 0, false, &[]);
        }
        // Placeholder until Steam lists it.
        peers.insert(peer, 0);
    }
    let listed = hosted
        .session
        .begin_auth(conn.app_id, pipe, peer, checked.auth_part)
        .await;
    let (handle, acknowledged) = match listed {
        Ok(session) => (session.handle, session.acknowledged),
        Err(e) => {
            tracing::warn!(peer, "steamworks: player ticket not listed: {e:#}");
            (0, false)
        }
    };
    if let Some(slot) = hosted.peers.lock().unwrap().get_mut(&peer) {
        *slot = handle;
    }
    sessions::begin_body(begin_result::OK, handle, acknowledged, &checked.dlcs)
}

/// One `GAME_SERVER` request.
pub async fn answer<B: Backend>(conn: &Conn<B>, pipe: i32, body: &[u8]) -> Answer {
    let mut f = Fields::new(body);
    let Some(op) = f.u8() else { return malformed() };
    match op {
        op::LOG_ON => {
            let Some(token) = f.blob().filter(|t| t.len() <= MAX_TOKEN) else {
                return malformed();
            };
            let Ok(token) = std::str::from_utf8(token) else {
                return malformed();
            };
            return open(conn, (!token.is_empty()).then(|| token.to_string())).await;
        }
        op::LOG_OFF => return (status::OK, vec![u8::from(close(conn).await)]),
        _ => {}
    }
    let hosted = conn.server.lock().await.clone();
    let Some(hosted) = hosted else {
        return (status::NO_SESSION, b"no game server session".to_vec());
    };
    let pipe = u32::try_from(pipe).unwrap_or(0);
    let session = &hosted.session;
    match op {
        op::UPDATE => {
            let Some(state) = parse_state(&mut f) else {
                return malformed();
            };
            session.update(state);
            (status::OK, Vec::new())
        }
        op::BEGIN_AUTH => {
            let (Some(peer), Some(ticket)) = (f.u64(), f.blob()) else {
                return malformed();
            };
            let body = begin_auth(conn, &hosted, pipe, peer, ticket).await;
            (status::OK, body)
        }
        op::END_AUTH => {
            let Some(peer) = f.u64() else {
                return malformed();
            };
            let handle = hosted.peers.lock().unwrap().remove(&peer);
            if let Some(handle) = handle.filter(|h| *h != 0)
                && let Err(e) = session.end_auth(handle).await
            {
                tracing::warn!(peer, "steamworks: player session end failed: {e:#}");
            }
            (status::OK, vec![u8::from(handle.is_some())])
        }
        op::CREATE_TICKET => match session.create_ticket(conn.app_id, pipe).await {
            Ok(ticket) => {
                hosted.tickets.lock().unwrap().insert(ticket.handle);
                (status::OK, auth_ticket_body(&ticket))
            }
            Err(e) => failed(&e),
        },
        op::CANCEL_TICKET => {
            let Some(handle) = f.u32() else {
                return malformed();
            };
            // Only this server's tickets.
            if !hosted.tickets.lock().unwrap().remove(&handle) {
                return (status::OK, vec![0]);
            }
            match session.cancel_ticket(handle).await {
                Ok(found) => (status::OK, vec![u8::from(found)]),
                Err(e) => failed(&e),
            }
        }
        op::USER_STATS => {
            let Some(player) = f.u64().filter(|id| *id != 0) else {
                return malformed();
            };
            match session.user_stats(conn.app_id, player).await {
                Ok(stats) => {
                    let writes = conn.backend.stats_writes().await;
                    (status::OK, user_stats_body(&stats, writes))
                }
                Err(e) => failed(&e),
            }
        }
        op::STORE_STATS => {
            if !conn.backend.stats_writes().await {
                return (status::FAILED, b"stats writes are off".to_vec());
            }
            let player = f.u64().filter(|id| *id != 0);
            let (Some(player), Some(request)) = (player, parse_store_request(f.rest())) else {
                return malformed();
            };
            match session.store_stats(conn.app_id, player, request).await {
                Ok(outcome) => (status::OK, store_outcome_body(&outcome)),
                Err(e) => failed(&e),
            }
        }
        _ => malformed(),
    }
}
