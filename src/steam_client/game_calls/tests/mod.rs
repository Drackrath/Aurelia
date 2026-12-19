use super::*;
use steam_vent_proto::steammessages_clientserver_2::cmsg_client_fsget_friends_steam_levels_response::Friend;

#[test]
fn writes_need_their_switch() {
    let gates = [
        (GameCall::SteamLevel, Gate::Open),
        (GameCall::Vote { item: 1, up: true }, Gate::Open),
        (
            GameCall::AttachLeaderboardUgc { board: 1, ugc: 2 },
            Gate::Stats,
        ),
        (GameCall::ShareFile("a".into()), Gate::Cloud),
        (
            GameCall::EditServerFavorite(FavoriteEdit::Add(FavoriteServer::default())),
            Gate::Cloud,
        ),
        (GameCall::DeleteItem(1), Gate::Publish),
        (
            GameCall::PublishCloudItem(CloudItem::default()),
            Gate::Publish,
        ),
    ];
    for (call, gate) in gates {
        assert_eq!(call.gate(), gate, "{call:?}");
    }
}

#[test]
fn level_is_for_the_asked_account() {
    let mut reply = CMsgClientFSGetFriendsSteamLevelsResponse::new();
    for (id, level) in [(5, 10), (6, 42)] {
        let mut friend = Friend::new();
        friend.set_accountid(id);
        friend.set_level(level);
        reply.friends.push(friend);
    }
    assert_eq!(level_from(&reply, 6), Some(42));
    assert_eq!(level_from(&reply, 7), None);
}

#[test]
fn following_list_reads_both_encodings() {
    // Result 1, total 3, two ids.
    let mut plain = vec![0x08, 1, 0x10, 3];
    for id in [7u64, 9] {
        plain.push(0x19);
        plain.extend_from_slice(&id.to_le_bytes());
    }
    let mut packed = vec![0x08, 1, 0x10, 3, 0x1A, 16];
    for id in [7u64, 9] {
        packed.extend_from_slice(&id.to_le_bytes());
    }
    for bytes in [plain, packed] {
        let (eresult, reply) = following_from(&read_wire(&bytes).unwrap());
        assert_eq!(eresult, OK);
        let want = GameReply::Users {
            total: 3,
            ids: vec![7, 9],
        };
        assert_eq!(reply, want);
    }
    // Empty answers count as failed.
    assert_eq!(following_from(&[]).0, FAIL);
    assert!(read_wire(&[0x08]).is_err());
}

#[test]
fn refusals_keep_their_result() {
    let err = Err::<(), _>(NetworkError::ApiError(steam_vent::EResult::AccessDenied));
    let got = outcome("x", err, |()| GameReply::Done).unwrap();
    assert_eq!(got, (15, GameReply::Done));
    let lost = Err::<(), _>(NetworkError::Timeout);
    assert!(outcome("x", lost, |()| GameReply::Done).is_err());
}

#[test]
fn cloud_item_updates_send_only_changes() {
    let changes = CloudItem {
        title: Some("New".into()),
        ..CloudItem::default()
    };
    let msg = update_request(480, 9, changes);
    assert_eq!((msg.appid(), msg.publishedfileid()), (480, 9));
    assert_eq!(msg.title(), "New");
    assert!(!msg.has_filename() && !msg.has_visibility() && msg.tags.is_empty());
}

#[test]
fn steam_id_request_is_fixed64() {
    let fields = read_wire(&steam_id_field(SID)).unwrap();
    assert_eq!(fields, [(1, Wire::Number(SID))]);
    let fields = read_wire(&start_field(300).unwrap()).unwrap();
    assert_eq!(fields, [(1, Wire::Number(300))]);
}

const SID: u64 = 76_561_197_960_287_930;

#[test]
fn shared_and_published_files_upload_first() {
    let files = |call: GameCall| call.cloud_files();
    assert_eq!(files(GameCall::ShareFile("a.sav".into())), ["a.sav"]);
    let item = CloudItem {
        file: Some("map.bin".into()),
        preview: Some("map.png".into()),
        ..CloudItem::default()
    };
    assert_eq!(
        files(GameCall::PublishCloudItem(item)),
        ["map.bin", "map.png"]
    );
    assert!(files(GameCall::DeleteCloudFile("a.sav".into())).is_empty());
    assert_eq!(
        GameCall::DeleteCloudFile("a.sav".into()).gate(),
        Gate::Cloud
    );
}
