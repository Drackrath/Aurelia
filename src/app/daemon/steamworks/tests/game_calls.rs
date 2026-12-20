use super::*;
use calls::cmd as call;

use aurelia::steam_client::clans::ClanCounts;
use aurelia::steam_client::coplay::Coplay;
use aurelia::steam_client::game_calls::{CloudItem, GameReply};
use aurelia::steam_client::server_browser::GameServer;
use aurelia::steam_client::server_favorites::{FavoriteEdit, FavoriteServer};

/// Canned answers per call.
pub(super) fn scripted(call: &GameCall) -> Result<Outcome> {
    Ok(match call {
        GameCall::SteamLevel => (1, GameReply::Number(42)),
        GameCall::JoinParty(beacon) => (
            1,
            GameReply::Party {
                beacon: *beacon,
                connect: "+join".into(),
            },
        ),
        GameCall::PlayerCount => bail!("Steam timed out"),
        GameCall::LobbyOwner { .. } => (15, GameReply::Done),
        _ => (1, GameReply::Done),
    })
}

fn u64s(values: &[u64]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

#[tokio::test]
async fn answers_carry_result_then_body() {
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    // Another app id is ignored.
    let (code, body) = game.ask_for(1, 70, call::STEAM_LEVEL, &[]).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!((f.i32(), f.u64()), (Some(1), Some(42)));
    assert_eq!(fake.game_calls.lock().unwrap()[0].0, 480);

    let (_, body) = game.ask(2, call::PARTY_JOIN, &u64s(&[9])).await;
    let mut f = Fields::new(&body);
    assert_eq!((f.i32(), f.u64()), (Some(1), Some(9)));
    assert_eq!(f.blob(), Some(&b"+join"[..]));

    let (code, body) = game.ask(3, call::LOBBY_OWNER, &u64s(&[5, 6])).await;
    assert_eq!((code, body), (status::OK, 15i32.to_le_bytes().to_vec()));
    let (code, _) = game.ask(4, call::PLAYER_COUNT, &[]).await;
    assert_eq!(code, status::FAILED);
    game.hang_up().await;
}

#[tokio::test]
async fn bad_bodies_never_reach_steam() {
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    for (command, body) in [
        (call::PARTY_JOIN, vec![1, 2]),
        (call::STEAM_LEVEL, vec![0]),
        (call::PLAYTIME_START, 0u32.to_le_bytes().to_vec()),
        (call::PLAYTIME_START, u32::MAX.to_le_bytes().to_vec()),
    ] {
        let (code, _) = game.ask(1, command, &body).await;
        assert_eq!(code, status::MALFORMED, "{command}");
    }
    for unknown in [249, 250] {
        assert_eq!(game.ask(1, unknown, &[]).await.0, status::UNSUPPORTED);
    }
    assert!(fake.game_calls.lock().unwrap().is_empty());
    game.hang_up().await;
}

#[tokio::test]
async fn writes_wait_for_their_switch() {
    let mut attach = 7i32.to_le_bytes().to_vec();
    attach.extend_from_slice(&8u64.to_le_bytes());
    let delete = u64s(&[3]);
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    let (code, why) = game.ask(1, call::ATTACH_UGC, &attach).await;
    assert_eq!(
        (code, &why[..]),
        (status::FAILED, &b"stats writes are off"[..])
    );
    let (code, _) = game.ask(2, call::UGC_DELETE, &delete).await;
    assert_eq!(code, status::FAILED);
    assert!(fake.game_calls.lock().unwrap().is_empty());
    game.hang_up().await;

    let fake = Arc::new(Fake {
        steam_id: Mutex::new(Some(SID)),
        writes: true,
        publish: true,
        ..Fake::default()
    });
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    assert_eq!(game.ask(1, call::ATTACH_UGC, &attach).await.0, status::OK);
    assert_eq!(game.ask(2, call::UGC_DELETE, &delete).await.0, status::OK);
    let want = [
        (480, GameCall::AttachLeaderboardUgc { board: 7, ugc: 8 }),
        (480, GameCall::DeleteItem(3)),
    ];
    assert_eq!(*fake.game_calls.lock().unwrap(), want);
    game.hang_up().await;
}

#[tokio::test]
async fn offline_games_get_no_steam_calls() {
    let fake = offline(&[(480, vec![0xCC])]);
    let (mut game, _) = Game::connect(fake, Arc::default(), hello(480), None).await;
    let (code, _) = game.ask(1, call::STEAM_LEVEL, &[]).await;
    assert_eq!(code, status::NO_SESSION);
    game.hang_up().await;
}

#[test]
fn group_and_coplay_calls() {
    let mut body = 2u32.to_le_bytes().to_vec();
    body.extend(u64s(&[7, 8]));
    assert_eq!(
        calls::parse(call::CLAN_ACTIVITY, &body),
        Some(GameCall::ClanActivity(vec![7, 8]))
    );
    assert_eq!(
        calls::parse(call::PLAYED_WITH, &u64s(&[9])),
        Some(GameCall::PlayedWith(9))
    );
    let counts = ClanCounts {
        clan: 7,
        online: 3,
        in_game: 2,
        chatting: 1,
    };
    let body = calls::reply_body(1, &GameReply::ClanActivity(vec![counts]));
    assert_eq!(body.len(), 4 + 4 + 20);
    assert_eq!(body[16..], [3, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0]);
    let user = Coplay {
        steam_id: 9,
        app_id: 480,
        time: 100,
    };
    let body = calls::reply_body(1, &GameReply::PlayedWith(vec![user]));
    assert_eq!(body.len(), 4 + 4 + 16);
    assert_eq!(body[16..20], 100u32.to_le_bytes());
}

#[test]
fn favorites_and_items_parse() {
    let mut body = vec![1u8];
    for v in [440u32, 0x0A00_0001, 27015, 27016, 1, 99] {
        body.extend_from_slice(&v.to_le_bytes());
    }
    let server = FavoriteServer {
        app_id: 440,
        ip: 0x0A00_0001,
        conn_port: 27015,
        query_port: 27016,
        flags: 1,
        last_played: 99,
    };
    assert_eq!(
        calls::parse(call::EDIT_FAVORITE, &body),
        Some(GameCall::EditServerFavorite(FavoriteEdit::Add(server)))
    );
    // Ports stay sixteen bits.
    body[9..13].copy_from_slice(&70_000u32.to_le_bytes());
    assert_eq!(calls::parse(call::EDIT_FAVORITE, &body), None);

    let mut body = vec![calls::item_field::TITLE | calls::item_field::TAGS];
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&480u32.to_le_bytes());
    put_blob(&mut body, b"Map");
    body.extend_from_slice(&1u32.to_le_bytes());
    put_blob(&mut body, b"fun");
    let item = CloudItem {
        title: Some("Map".into()),
        tags: Some(vec!["fun".into()]),
        consumer_app: 480,
        ..CloudItem::default()
    };
    assert_eq!(
        calls::parse(call::PUBLISH_CLOUD_ITEM, &body),
        Some(GameCall::PublishCloudItem(item))
    );
}

#[test]
fn lobby_server_push_layout() {
    let event = LobbyEvent::GameServer {
        lobby: 1,
        ip: 2,
        port: 3,
        server: 4,
    };
    let payload = lobby::event_payload(&event);
    let mut f = Fields::new(&payload);
    assert_eq!(f.u8(), Some(lobby::push::GAME_SERVER));
    assert_eq!((f.u64(), f.u64()), (Some(1), Some(4)));
    assert_eq!((f.u32(), f.u32()), (Some(2), Some(3)));
}

#[test]
fn cloud_deletes_parse() {
    let mut body = Vec::new();
    put_blob(&mut body, b"old.sav");
    assert_eq!(
        calls::parse(call::DELETE_FILE, &body),
        Some(GameCall::DeleteCloudFile("old.sav".into()))
    );
}

#[test]
fn server_list_calls() {
    let mut body = 440u32.to_le_bytes().to_vec();
    put_blob(&mut body, b"\\map\\x");
    assert_eq!(
        calls::parse(call::SERVER_LIST, &body),
        Some(GameCall::ServerList {
            app: 440,
            filter: "\\map\\x".into()
        })
    );
    let server = GameServer {
        ip: 5,
        query_port: 27015,
        secure: true,
        tags: "ctf".into(),
        ..GameServer::default()
    };
    let out = calls::reply_body(1, &GameReply::GameServers(vec![server]));
    let mut f = Fields::new(&out);
    assert_eq!(
        (f.i32(), f.u32(), f.u32(), f.u32()),
        (Some(1), Some(1), Some(5), Some(27015))
    );
    // Six numbers, then SteamID, flags.
    (0..6).for_each(|_| assert_eq!(f.u32(), Some(0)));
    assert_eq!((f.u64(), f.u8()), (Some(0), Some(2)));
    (0..4).for_each(|_| assert_eq!(f.blob(), Some(&[][..])));
    assert_eq!(f.blob(), Some(&b"ctf"[..]));
    assert!(f.rest().is_empty());
}

#[tokio::test]
async fn calls_outside_the_main_range_arrive() {
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    let mut list = 480u32.to_le_bytes().to_vec();
    put_blob(&mut list, b"\\secure\\1");
    let mut friends = 1u32.to_le_bytes().to_vec();
    friends.extend_from_slice(&u64s(&[SID + 1]));
    let inventory = vec![inventory_wire::op::ALL];
    for (command, body) in [
        (inventory_wire::cmd::INVENTORY, inventory),
        (call::SERVER_LIST, list),
        (call::FRIEND_SERVERS, friends),
    ] {
        let (code, why) = game.ask(1, command, &body).await;
        assert_eq!(code, status::OK, "{command}: {why:?}");
    }
    assert_eq!(fake.game_calls.lock().unwrap().len(), 3);
    game.hang_up().await;
}
