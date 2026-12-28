use super::*;

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn encode_matches_binary_keyvalues() {
    let bytes = encode_kv(&pairs(&[("status", "In menu")]));
    let mut expected = vec![0];
    expected.extend_from_slice(b"RP\0");
    expected.push(1);
    expected.extend_from_slice(b"status\0In menu\0");
    expected.extend_from_slice(&[8, 8]);
    assert_eq!(bytes, expected);
    assert_eq!(encode_kv(&[]), b"\0RP\0\x08\x08");
}

#[test]
fn decode_round_trips_and_flattens() {
    let list = pairs(&[
        ("status", "Lobby"),
        ("steam_display", "#Menu"),
        ("connect", "+connect 1.2.3.4"),
    ]);
    assert_eq!(decode_kv(&encode_kv(&list)), Some(list));

    let mut nested = vec![0];
    nested.extend_from_slice(b"RP\0");
    nested.push(0);
    nested.extend_from_slice(b"inner\0");
    nested.push(2);
    nested.extend_from_slice(b"score\0");
    nested.extend_from_slice(&(-5i32).to_le_bytes());
    nested.push(8);
    nested.push(7);
    nested.extend_from_slice(b"big\0");
    nested.extend_from_slice(&7u64.to_le_bytes());
    nested.extend_from_slice(&[8, 8]);
    assert_eq!(
        decode_kv(&nested),
        Some(pairs(&[("score", "-5"), ("big", "7")]))
    );
}

#[test]
fn decode_rejects_garbage() {
    assert_eq!(decode_kv(&[]), Some(Vec::new()));
    assert_eq!(decode_kv(&[1, b'x']), None);
    let full = encode_kv(&pairs(&[("a", "b")]));
    assert_eq!(decode_kv(&full[..full.len() - 2]), None);
    assert_eq!(decode_kv(b"\0RP\0\x09x\0\x08"), None);
}

#[test]
fn prefix_reports_document_length() {
    let doc = encode_kv(&pairs(&[("a", "b")]));
    let mut two = doc.clone();
    two.extend_from_slice(&doc);
    let (first, used) = binary_kv::decode_prefix(&two).unwrap();
    assert_eq!(used, doc.len());
    assert_eq!(first, pairs(&[("a", "b")]));
}

#[test]
fn app_routed_sets_the_routing_app() {
    let mut header = NetMessageHeader::default();
    let msg = CMsgClientRichPresenceRequest::new();
    AppRouted { msg, app_id: 480 }.process_header(&mut header);
    assert_eq!(header.source_app_id, Some(480));
}

#[test]
fn presence_for_another_app_is_ignored() {
    use steam_vent_proto::steammessages_clientserver_2::cmsg_client_rich_presence_info::RichPresence;
    let mut rp = RichPresence::new();
    rp.set_steamid_user(76561198000000001);
    let mut info = CMsgClientRichPresenceInfo::new();
    info.rich_presence.push(rp);
    let mut body = Vec::new();
    info.write_body(&mut body).unwrap();
    let routed = |source_app_id| {
        let header = NetMessageHeader {
            source_app_id,
            ..Default::default()
        };
        PresenceAnswer::read_body(body.as_slice().into(), &header).unwrap()
    };
    assert_eq!(routed(Some(480)).info, info);
    assert!(routed(Some(480)).is_for(480));
    assert!(!routed(Some(620)).is_for(480));
    // Unrouted answers still count.
    assert!(routed(None).is_for(480));
    assert!(routed(Some(0)).is_for(480));
}

#[test]
fn presence_reads_pairs_and_old_blob() {
    use steam_vent_proto::steammessages_clientserver_2::cmsg_client_rich_presence_info::KV;
    let old = pairs(&[("status", "old")]);
    let mut rp = RichPresence::new();
    assert_eq!(presence_pairs(&rp), Some(Vec::new()));
    rp.mut_special_fields()
        .mut_unknown_fields()
        .add_length_delimited(RP_KV_FIELD, encode_kv(&old));
    assert_eq!(presence_pairs(&rp), Some(old));
    let mut kv = KV::new();
    kv.set_key("status".into());
    kv.set_value("new".into());
    rp.rich_presense.push(kv);
    assert_eq!(presence_pairs(&rp), Some(pairs(&[("status", "new")])));
}
