//! Rich presence upload and lookup.
use super::*;
use crate::steam_client::binary_kv;
use protobuf::{Message, UnknownValueRef};
use std::io::Write;
use steam_vent::NetMessageHeader;
use steam_vent_core::{DecodableMessage, EncodableMessage, ReceivableMessage};
use steam_vent_proto::steammessages_clientserver_2::cmsg_client_rich_presence_info::RichPresence;
use steam_vent_proto::steammessages_clientserver_2::{
    CMsgClientRichPresenceInfo, CMsgClientRichPresenceRequest, CMsgClientRichPresenceUpload,
};
use steam_vent_proto_common::RpcMessageWithKind;
use tokio_stream::StreamExt;

/// Top section name Steam uses.
pub const RP_SECTION: &str = "RP";
/// Wait for a friend's answer.
const RP_WAIT: Duration = Duration::from_secs(10);

/// Binary KeyValues `RP` section.
pub fn encode_kv(pairs: &[(String, String)]) -> Vec<u8> {
    binary_kv::encode(RP_SECTION, pairs)
}

/// Key/value pairs; None when malformed.
pub fn decode_kv(bytes: &[u8]) -> Option<Vec<(String, String)>> {
    binary_kv::decode(bytes)
}

/// Old binary field, dropped upstream.
const RP_KV_FIELD: u32 = 2;

/// Plain pairs, else the blob.
fn presence_pairs(rp: &RichPresence) -> Option<Vec<(String, String)>> {
    if !rp.rich_presense.is_empty() {
        let pairs = rp.rich_presense.iter();
        return Some(
            pairs
                .map(|kv| (kv.key().to_owned(), kv.value().to_owned()))
                .collect(),
        );
    }
    let fields = rp.special_fields().unknown_fields();
    let blob = fields.iter().find_map(|(n, value)| match value {
        UnknownValueRef::LengthDelimited(b) if n == RP_KV_FIELD => Some(b),
        _ => None,
    });
    decode_kv(blob.unwrap_or_default())
}

/// Message sent with a routing app.
#[derive(Debug)]
pub(crate) struct AppRouted<M> {
    pub(crate) msg: M,
    pub(crate) app_id: u32,
}

impl<M: RpcMessageWithKind + Send> EncodableMessage for AppRouted<M> {
    fn write_body<W: Write>(&self, writer: W) -> std::io::Result<()> {
        self.msg.write_body(writer)
    }

    fn encode_size(&self) -> usize {
        self.msg.encode_size()
    }

    fn process_header(&self, header: &mut NetMessageHeader) {
        header.source_app_id = Some(self.app_id);
    }
}

impl<M: RpcMessageWithKind + Send> steam_vent::SendableMessage for AppRouted<M> {
    type KindEnum = M::KindEnum;

    fn kind(&self) -> Self::KindEnum {
        M::KIND
    }

    fn is_protobuf(&self) -> bool {
        true
    }
}

/// Presence answer with its routing app.
#[derive(Debug)]
struct PresenceAnswer {
    info: CMsgClientRichPresenceInfo,
    app_id: Option<u32>,
}

impl PresenceAnswer {
    /// False when routed to another app.
    fn is_for(&self, app_id: u32) -> bool {
        self.app_id.is_none_or(|id| id == 0 || id == app_id)
    }
}

impl DecodableMessage for PresenceAnswer {
    fn read_body(data: bytes::BytesMut, header: &NetMessageHeader) -> std::io::Result<Self> {
        Ok(Self {
            info: DecodableMessage::read_body(data, header)?,
            app_id: header.source_app_id,
        })
    }
}

impl ReceivableMessage for PresenceAnswer {
    type KindEnum = <CMsgClientRichPresenceInfo as RpcMessageWithKind>::KindEnum;
    const KIND: Self::KindEnum = <CMsgClientRichPresenceInfo as RpcMessageWithKind>::KIND;
    const IS_PROTOBUF: bool = true;
}

impl SteamClient {
    /// Replace the app's rich presence.
    pub async fn upload_rich_presence(
        &self,
        app_id: u32,
        pairs: &[(String, String)],
    ) -> Result<()> {
        let connection = self.require_connection()?;
        let mut msg = CMsgClientRichPresenceUpload::new();
        msg.set_rich_presence_kv(encode_kv(pairs));
        connection
            .send(AppRouted { msg, app_id })
            .await
            .map_err(|e| anyhow!("rich presence upload failed: {e}"))
    }

    /// A user's rich presence, from Steam.
    pub async fn friend_rich_presence(
        &self,
        app_id: u32,
        steam_id: u64,
    ) -> Result<Vec<(String, String)>> {
        let connection = self.require_connection()?;
        let mut answers = connection.on::<PresenceAnswer>().filter_map(Result::ok);
        let mut req = CMsgClientRichPresenceRequest::new();
        req.steamid_request.push(steam_id);
        connection
            .send(AppRouted { msg: req, app_id })
            .await
            .map_err(|e| anyhow!("rich presence request failed: {e}"))?;
        let wait = async {
            while let Some(answer) = answers.next().await {
                if !answer.is_for(app_id) {
                    continue;
                }
                let found = answer
                    .info
                    .rich_presence
                    .iter()
                    .find(|rp| rp.steamid_user() == steam_id);
                if let Some(rp) = found {
                    return presence_pairs(rp)
                        .ok_or_else(|| anyhow!("malformed rich presence from Steam"));
                }
            }
            bail!("connection closed before rich presence arrived")
        };
        tokio::time::timeout(RP_WAIT, wait)
            .await
            .map_err(|_| anyhow!("Steam sent no rich presence for {steam_id}"))?
    }
}

#[cfg(test)]
mod tests;
