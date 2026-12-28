//! Websocket for game server logons.
//!
//! steam-vent only knows anonymous servers
//! without an app; we edit that frame.
use std::future::ready;

use bytes::BytesMut;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use steam_vent::connection::UnAuthenticatedConnection;
use steam_vent::{Connection, ConnectionError, NetworkError, RawNetMessage, ServerList};
use steam_vent_core::{RawSteamId, ReceivableMessage};
use steam_vent_proto::enums_clientserver::EMsg;
use steam_vent_proto::steammessages_clientserver_login::CMsgClientLogon;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

/// Public universe, `GameServer` account type.
pub const GAME_SERVER: u64 = (1 << 56) | (3 << 52);
/// Same for `AnonGameServer`.
pub const ANON_GAME_SERVER: u64 = (1 << 56) | (4 << 52);

/// What the logon names.
#[derive(Clone)]
pub struct ServerLogon {
    pub app_id: u32,
    /// Game server login token, if any.
    pub token: Option<String>,
}

/// Turns a client logon into ours.
pub fn rewrite(frame: BytesMut, logon: &ServerLogon) -> BytesMut {
    server_frame(frame.clone(), logon).unwrap_or(frame)
}

fn server_frame(frame: BytesMut, server: &ServerLogon) -> Option<BytesMut> {
    let raw = RawNetMessage::read(frame).ok()?;
    if raw.kind != <CMsgClientLogon as ReceivableMessage>::KIND {
        return None;
    }
    let (mut header, mut logon) = raw.into_header_and_message::<CMsgClientLogon>().ok()?;
    logon.account_name = None;
    logon.anon_user_target_account_name = None;
    logon.set_game_server_app_id(server.app_id.cast_signed());
    let account = match &server.token {
        Some(token) => {
            logon.set_game_server_token(token.clone());
            GAME_SERVER
        }
        None => ANON_GAME_SERVER,
    };
    header.steam_id = RawSteamId::new(account);
    let kind = EMsg::k_EMsgClientLogonGameServer;
    let message = RawNetMessage::from_message_with_kind(header, logon, kind, true).ok()?;
    Some(message.into_bytes())
}

/// Reports the end of a stream.
pub fn until_lost<S, T, E>(stream: S, lost: oneshot::Sender<()>) -> impl Stream<Item = Result<T, E>>
where
    S: Stream<Item = Result<T, E>>,
{
    // Dropped with the stream: also lost.
    stream.inspect(move |item| {
        let _keep = &lost;
        if item.is_err() {
            tracing::debug!("game server connection failed");
        }
    })
}

/// Logs a game server on.
///
/// The receiver ends with the socket.
pub async fn connect(
    servers: &ServerList,
    logon: ServerLogon,
) -> Result<(Connection, oneshot::Receiver<()>), ConnectionError> {
    let (socket, _) = tokio_tungstenite::connect_async(servers.pick_ws())
        .await
        .map_err(network_error)?;
    let (write, read) = socket.split();
    let (lost_tx, lost_rx) = oneshot::channel();
    let connection = over(sink(write), messages(until_lost(read, lost_tx)), logon).await?;
    Ok((connection, lost_rx))
}

/// steam-vent wraps an older tungstenite.
pub fn network_error(error: WsError) -> NetworkError {
    match error {
        WsError::Io(e) => NetworkError::IO(e),
        e => NetworkError::IO(std::io::Error::other(e)),
    }
}

fn sink<S>(write: S) -> impl Sink<BytesMut, Error = NetworkError>
where
    S: Sink<Message, Error = WsError>,
{
    write
        .with(|bytes: BytesMut| ready(Ok(Message::binary(bytes))))
        .sink_map_err(network_error)
}

fn messages<S>(read: S) -> impl Stream<Item = Result<BytesMut, NetworkError>>
where
    S: Stream<Item = Result<Message, WsError>>,
{
    read.map(|item| {
        item.map(|message| BytesMut::from(message.into_data()))
            .map_err(network_error)
    })
}

/// Logon over any transport.
pub async fn over<W, R>(
    sender: W,
    receiver: R,
    logon: ServerLogon,
) -> Result<Connection, ConnectionError>
where
    W: Sink<BytesMut, Error = NetworkError> + Send + 'static,
    R: Stream<Item = Result<BytesMut, NetworkError>> + Send + 'static,
{
    let sender = sender.with(move |frame: BytesMut| ready(Ok(rewrite(frame, &logon))));
    UnAuthenticatedConnection::from_sender_receiver(sender, receiver)
        .await?
        .anonymous_server()
        .await
}
