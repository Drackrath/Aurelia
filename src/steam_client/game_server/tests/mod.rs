use super::transport::{ANON_GAME_SERVER, GAME_SERVER, over, rewrite};
use super::*;
use bytes::BytesMut;
use protobuf::Enum as _;
use steam_vent::{NetMessageHeader, RawNetMessage, SendableMessage};
use steam_vent_core::RawSteamId;
use steam_vent_proto::steammessages_clientserver_login::{
    CMsgClientHello, CMsgClientLogon, CMsgClientLogonResponse,
};

const APP: u32 = 480;
const SERVER: u64 = ANON_GAME_SERVER | 77;

fn frame<M: SendableMessage>(steam_id: u64, message: M) -> BytesMut {
    let header = NetMessageHeader {
        steam_id: RawSteamId::new(steam_id),
        session_id: 4242,
        ..NetMessageHeader::default()
    };
    RawNetMessage::from_message(header, message)
        .unwrap()
        .into_bytes()
}

fn logon(token: Option<&str>) -> ServerLogon {
    ServerLogon {
        app_id: APP,
        token: token.map(str::to_string),
    }
}

/// Kind, header id and body.
fn decode(bytes: BytesMut) -> (i32, u64, Vec<u8>) {
    let raw = RawNetMessage::read(bytes).unwrap();
    (raw.kind.0, raw.header.steam_id.id(), raw.data.to_vec())
}

#[test]
fn logon_frame_becomes_a_server_logon() {
    let mut client = CMsgClientLogon::new();
    client.set_account_name("anonymous".into());
    client.set_protocol_version(65580);
    let before = frame(0, client);

    let (kind, id, body) = decode(rewrite(before.clone(), &logon(None)));
    assert_eq!(kind, EMsg::k_EMsgClientLogonGameServer.value());
    assert_eq!(id, ANON_GAME_SERVER);
    let msg = CMsgClientLogon::parse_from_bytes(&body).unwrap();
    assert_eq!(msg.game_server_app_id(), 480);
    assert_eq!(msg.protocol_version(), 65580);
    assert!(!msg.has_account_name() && !msg.has_game_server_token());

    let (_, id, body) = decode(rewrite(before, &logon(Some("TOKEN"))));
    assert_eq!(id, GAME_SERVER);
    let msg = CMsgClientLogon::parse_from_bytes(&body).unwrap();
    assert_eq!(msg.game_server_token(), "TOKEN");
}

#[test]
fn other_frames_stay_untouched() {
    let hello = frame(5, CMsgClientHello::new());
    assert_eq!(rewrite(hello.clone(), &logon(Some("T"))), hello);
    let junk = BytesMut::from(&b"junk"[..]);
    assert_eq!(rewrite(junk.clone(), &logon(None)), junk);
}

fn state(revision: u32, flags: u32) -> ServerState {
    ServerState {
        revision,
        flags,
        game_port: 27015,
        query_port: 27016,
        max_players: 16,
        name: "Test".into(),
        map: "arena".into(),
        game_dir: "spacewar".into(),
        version: "1.0.0.0".into(),
        players: vec![11, 12],
        ..ServerState::default()
    }
}

#[test]
fn list_entry_carries_the_state() {
    use flags::*;
    let s = state(1, ACTIVE | DEDICATED | LINUX | PASSWORDED);
    let data = server_data(APP, &s, 9);
    assert_eq!((data.revision(), data.app_id()), (9, APP));
    assert_eq!((data.game_port(), data.query_port()), (27015, 27016));
    assert!(data.dedicated() && data.password() && !data.secure());
    assert_eq!((data.os(), data.server_name()), ("l", "Test"));
    let players: Vec<u64> = data.players.iter().map(|p| p.steam_id()).collect();
    assert_eq!(players, [11, 12]);
    // Unset texts are not sent.
    assert!(!data.has_region() && !data.has_spectator_server_name());
    let kind = server_type(APP, &s);
    assert_eq!((kind.app_id_served(), kind.flags()), (APP, s.flags));
}

/// In-memory CM: sent frames, feeder.
struct FakeCm {
    sent: mpsc::UnboundedReceiver<BytesMut>,
    feed: Option<mpsc::UnboundedSender<Result<BytesMut, steam_vent::NetworkError>>>,
}

impl FakeCm {
    async fn next(&mut self) -> (i32, u64, Vec<u8>) {
        let wait = tokio::time::timeout(Duration::from_secs(5), self.sent.recv());
        decode(wait.await.expect("frame in time").expect("open"))
    }

    fn push<M: SendableMessage>(&self, message: M) {
        let feed = self.feed.as_ref().unwrap();
        feed.send(Ok(frame(SERVER, message))).unwrap();
    }
}

async fn server() -> (GameServer, FakeCm, mpsc::UnboundedReceiver<ServerEvent>) {
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let (in_tx, in_rx) = mpsc::unbounded_channel();
    let sink = futures_util::sink::unfold(out_tx, |tx, bytes: BytesMut| async move {
        let _ = tx.send(bytes);
        Ok(tx)
    });
    let (lost_tx, lost_rx) = oneshot::channel();
    let stream = tokio_stream::wrappers::UnboundedReceiverStream::new(in_rx);
    let stream = transport::until_lost(stream, lost_tx);
    let mut cm = FakeCm {
        sent: out_rx,
        feed: Some(in_tx),
    };
    let work = tokio::spawn(over(sink, stream, logon(None)));
    assert_eq!(cm.next().await.0, EMsg::k_EMsgClientHello.value());
    assert_eq!(cm.next().await.0, EMsg::k_EMsgClientLogonGameServer.value());
    let mut reply = CMsgClientLogonResponse::new();
    reply.set_eresult(1);
    reply.set_heartbeat_seconds(60);
    cm.push(reply);
    let connection = work.await.unwrap().unwrap();
    let (tx, events) = mpsc::unbounded_channel();
    (GameServer::over(connection, lost_rx, APP, tx), cm, events)
}

#[tokio::test]
async fn states_reach_steam_and_delisting_works() {
    use flags::*;
    let (server, mut cm, _events) = server().await;
    assert_eq!(server.steam_id(), SERVER);
    assert!(server.update(state(2, DEDICATED)));
    // Not listed: registration only.
    let (kind, id, _) = cm.next().await;
    assert_eq!((kind, id), (EMsg::k_EMsgGSServerType.value(), SERVER));
    assert!(!server.update(state(1, DEDICATED)), "outdated");

    assert!(server.update(state(3, DEDICATED | ACTIVE)));
    assert_eq!(cm.next().await.0, EMsg::k_EMsgGSServerType.value());
    let (kind, _, body) = cm.next().await;
    assert_eq!(kind, EMsg::k_EMsgAMGameServerUpdate.value());
    let data = CMsgGameServerData::parse_from_bytes(&body).unwrap();
    assert_eq!(data.server_name(), "Test");

    assert!(server.update(state(4, DEDICATED)));
    assert_eq!(cm.next().await.0, EMsg::k_EMsgGSServerType.value());
    assert_eq!(cm.next().await.0, EMsg::k_EMsgAMGameServerRemove.value());
    server.log_off().await;
    assert_eq!(cm.next().await.0, EMsg::k_EMsgClientLogOff.value());
}

#[tokio::test]
async fn steam_news_and_a_dead_socket_are_reported() {
    let (_server, mut cm, mut events) = server().await;
    let mut status = CMsgGSStatusReply::new();
    status.set_is_secure(true);
    cm.push(status);
    assert_eq!(events.recv().await, Some(ServerEvent::Secure(true)));
    cm.feed = None;
    let lost = tokio::time::timeout(Duration::from_secs(5), events.recv()).await;
    assert_eq!(lost.unwrap(), Some(ServerEvent::Lost(3)));
}

#[tokio::test]
async fn logoff_by_steam_carries_the_reason() {
    let (_server, cm, mut events) = server().await;
    let mut off = CMsgClientLoggedOff::new();
    off.set_eresult(34);
    cm.push(off);
    assert_eq!(events.recv().await, Some(ServerEvent::Lost(34)));
}

#[test]
fn websocket_errors_keep_their_cause() {
    use super::transport::network_error;
    use crate::core::error::{ErrorKind, classify};
    use tokio_tungstenite::tungstenite::Error;

    let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
    let err = anyhow::Error::new(network_error(Error::Io(refused)));
    assert_eq!(classify(&err).kind, ErrorKind::NetworkTimeout);

    let closed = network_error(Error::ConnectionClosed);
    assert_eq!(closed.to_string(), Error::ConnectionClosed.to_string());
}
