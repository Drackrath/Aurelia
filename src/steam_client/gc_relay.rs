//! Game Coordinator messages of one app.
//!
//! Payloads pass through unread.
use std::io::{Read, Write};

use super::rich_presence::AppRouted;
use super::*;
use steam_vent_proto::enums_clientserver::EMsg;
use steam_vent_proto::steammessages_clientserver_2::CMsgGCClient;
use steam_vent_proto_common::{RpcMessage, RpcMessageWithKind};
use tokio::sync::mpsc;
use tokio_stream::StreamExt;

/// Largest message relayed.
pub const MAX_PAYLOAD: usize = 4 * 1024 * 1024;

/// One message, type bits included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GcMessage {
    pub kind: u32,
    pub payload: Vec<u8>,
}

/// `CMsgGCClient` in one direction.
macro_rules! gc_envelope {
    ($name:ident, $kind:ident) => {
        #[derive(Debug, Default)]
        struct $name(CMsgGCClient);

        impl RpcMessage for $name {
            fn parse(reader: &mut dyn Read) -> ::protobuf::Result<Self> {
                <CMsgGCClient as RpcMessage>::parse(reader).map(Self)
            }
            fn write(&self, writer: &mut dyn Write) -> ::protobuf::Result<()> {
                RpcMessage::write(&self.0, writer)
            }
            fn encode_size(&self) -> usize {
                RpcMessage::encode_size(&self.0)
            }
        }
        impl RpcMessageWithKind for $name {
            type KindEnum = EMsg;
            const KIND: Self::KindEnum = EMsg::$kind;
        }
    };
}

gc_envelope!(ToGc, k_EMsgClientToGC);
gc_envelope!(FromGc, k_EMsgClientFromGC);

/// Envelope for the app's coordinator.
fn outgoing(app_id: u32, message: GcMessage) -> CMsgGCClient {
    let mut msg = CMsgGCClient::new();
    msg.set_appid(app_id);
    msg.set_msgtype(message.kind);
    msg.set_payload(message.payload);
    msg
}

/// Message if it is for `app_id`.
fn incoming(msg: &CMsgGCClient, app_id: u32) -> Option<GcMessage> {
    (msg.appid() == app_id).then(|| GcMessage {
        kind: msg.msgtype(),
        payload: msg.payload().to_vec(),
    })
}

impl SteamClient {
    /// Sends to the app's coordinator.
    pub async fn send_gc(&self, app_id: u32, message: GcMessage) -> Result<()> {
        let msg = ToGc(outgoing(app_id, message));
        self.require_connection()?
            .send(AppRouted { msg, app_id })
            .await
            .map_err(|e| anyhow!("coordinator message not sent: {e}"))
    }

    /// Coordinator messages for one app.
    pub fn gc_messages(&self, app_id: u32) -> Result<mpsc::UnboundedReceiver<GcMessage>> {
        let connection = self.require_connection_owned()?;
        let mut messages = connection.on::<FromGc>();
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let item = tokio::select! {
                    item = messages.next() => item,
                    () = tx.closed() => return,
                };
                match item {
                    Some(Ok(msg)) => {
                        if let Some(message) = incoming(&msg.0, app_id)
                            && tx.send(message).is_err()
                        {
                            return;
                        }
                    }
                    Some(Err(e)) => tracing::warn!(app_id, "coordinator messages lost: {e}"),
                    None => return,
                }
            }
        });
        Ok(rx)
    }
}

#[cfg(test)]
mod tests;
