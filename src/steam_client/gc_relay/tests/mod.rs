use super::*;

/// Protobuf flag on message types.
const PROTOBUF: u32 = 0x8000_0000;

fn message() -> GcMessage {
    GcMessage {
        kind: PROTOBUF | 4006,
        payload: vec![1, 2, 3],
    }
}

#[test]
fn envelope_carries_app_and_type() {
    let msg = outgoing(440, message());
    assert_eq!((msg.appid(), msg.msgtype()), (440, PROTOBUF | 4006));
    assert_eq!(incoming(&msg, 440), Some(message()));
}

#[test]
fn other_apps_are_ignored() {
    assert_eq!(incoming(&outgoing(570, message()), 440), None);
}

#[test]
fn directions_use_their_own_kind() {
    assert_eq!(ToGc::KIND, EMsg::k_EMsgClientToGC);
    assert_eq!(FromGc::KIND, EMsg::k_EMsgClientFromGC);
    let mut bytes = Vec::new();
    ToGc(outgoing(440, message())).write(&mut bytes).unwrap();
    let back = FromGc::parse(&mut bytes.as_slice()).unwrap();
    assert_eq!(incoming(&back.0, 440), Some(message()));
}
