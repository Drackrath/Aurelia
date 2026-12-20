//! Game Coordinator relay, wire side.

use aurelia::steam_client::gc_relay::{GcMessage, MAX_PAYLOAD};

use super::steamworks::{Fields, put_blob};

pub mod cmd {
    /// Type and payload for the coordinator.
    pub const GC_SEND: u8 = 201;
}

/// Push kind: message from the coordinator.
pub const PUSH_GC: u8 = 201;

pub fn parse(body: &[u8]) -> Option<GcMessage> {
    let mut f = Fields::new(body);
    let message = GcMessage {
        kind: f.u32()?,
        payload: f.blob()?.to_vec(),
    };
    (f.rest().is_empty() && message.payload.len() <= MAX_PAYLOAD).then_some(message)
}

pub fn payload(message: &GcMessage) -> Vec<u8> {
    let mut out = vec![PUSH_GC];
    out.extend_from_slice(&message.kind.to_le_bytes());
    put_blob(&mut out, &message.payload);
    out
}
