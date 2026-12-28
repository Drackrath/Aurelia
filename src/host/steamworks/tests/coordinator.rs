use super::*;
use gc::cmd::GC_SEND;

fn body(kind: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = kind.to_le_bytes().to_vec();
    put_blob(&mut out, payload);
    out
}

#[tokio::test]
async fn games_reach_only_their_coordinator() {
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    // A foreign app id is ignored.
    let (code, _) = game
        .ask_for(1, 440, GC_SEND, &body(0x8000_0FA6, b"hi"))
        .await;
    assert_eq!(code, status::OK);
    let sent = GcMessage {
        kind: 0x8000_0FA6,
        payload: b"hi".to_vec(),
    };
    assert_eq!(*fake.gc_sent.lock().unwrap(), [(480, sent.clone())]);
    assert_eq!(game.ask(2, GC_SEND, &[1, 2]).await.0, status::MALFORMED);

    let tx = fake.gc_tx.lock().unwrap().clone().unwrap();
    tx.send(sent.clone()).unwrap();
    let (kind, payload) = game.next().await;
    assert_eq!((kind, payload), (proto::C_SW_PUSH, gc::payload(&sent)));
    game.hang_up().await;
}

#[tokio::test]
async fn offline_coordinator_is_unreachable() {
    let fake = offline(&[(480, vec![0xCC])]);
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    let (code, _) = game.ask(1, GC_SEND, &body(1, b"")).await;
    assert_eq!(code, status::NO_SESSION);
    assert!(fake.gc_sent.lock().unwrap().is_empty());
    game.hang_up().await;
}
