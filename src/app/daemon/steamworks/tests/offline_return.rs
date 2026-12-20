use super::*;
use link::PUSH_CONNECTION;

/// Offline game with one saved stats copy.
fn offline_with_stats(writes: bool) -> Arc<Fake> {
    let dir = tempfile::tempdir().unwrap();
    let store = StatsStore::new(dir.path(), SID);
    store.save(480, &sample_stats(SID)).unwrap();
    Arc::new(Fake {
        offline_id: Some(SID),
        cached: [(480, vec![0xCC])].into(),
        writes,
        stats_dir: Some(dir),
        ..Fake::default()
    })
}

/// Next push, replies not expected.
async fn pushed(game: &mut Game) -> Vec<u8> {
    let next = tokio::time::timeout(Duration::from_secs(5), game.next());
    let (kind, payload) = next.await.expect("a push");
    assert_eq!(kind, proto::C_SW_PUSH);
    payload
}

#[tokio::test]
async fn offline_stats_come_from_the_copy() {
    let fake = offline_with_stats(false);
    let (mut game, _) = Game::connect(fake, Arc::default(), hello(480), None).await;
    let (code, body) = game.ask(1, cmd::USER_STATS, &0u64.to_le_bytes()).await;
    assert_eq!(code, status::OK);
    assert_eq!(body, user_stats_body(&sample_stats(SID), false));
    let friend = 76_561_197_960_287_999u64.to_le_bytes();
    let (code, _) = game.ask(2, cmd::USER_STATS, &friend).await;
    assert_eq!(code, status::NO_SESSION);
    // Writes still need the switch.
    let (code, _) = game
        .ask(3, cmd::STORE_STATS, &store_body(1, false, &[(1, 5)]))
        .await;
    assert_eq!(code, status::FAILED);
    game.hang_up().await;
}

#[tokio::test]
async fn offline_store_reaches_steam_on_return() {
    let fake = offline_with_stats(true);
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    let body = store_body(0xC0, false, &[(1, 55)]);
    let (code, _) = game.ask(1, cmd::STORE_STATS, &body).await;
    assert_eq!(code, status::OK);
    assert!(fake.stored.lock().unwrap().is_empty());
    assert!(fake.started.lock().unwrap().is_empty());

    *fake.steam_id.lock().unwrap() = Some(SID);
    assert_eq!(pushed(&mut game).await, [PUSH_CONNECTION, 1]);
    assert_eq!(
        *fake.stored.lock().unwrap(),
        [(480, 0xC0, false, vec![(1, 55)])]
    );
    assert!(fake.stats_store(SID).unwrap().waiting().is_empty());
    assert_eq!(fake.started.lock().unwrap().len(), 1, "launch reported now");
    let (code, _) = game.ask(2, call_level(), &[]).await;
    assert_eq!(code, status::OK);
    game.hang_up().await;
    assert_eq!(*fake.stopped.lock().unwrap(), [7]);
}

fn call_level() -> u8 {
    calls::cmd::STEAM_LEVEL
}

#[tokio::test]
async fn lost_session_is_announced_and_restored() {
    let fake = Arc::new(Fake {
        steam_id: Mutex::new(Some(SID)),
        ..Fake::default()
    });
    let router: Arc<Router> = Arc::default();
    let (mut game, _) = Game::connect(fake.clone(), router.clone(), hello(480), None).await;
    *fake.steam_id.lock().unwrap() = None;
    assert_eq!(pushed(&mut game).await, [PUSH_CONNECTION, 0]);
    // Another account never takes over.
    *fake.steam_id.lock().unwrap() = Some(SID + 1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    *fake.steam_id.lock().unwrap() = Some(SID);
    assert_eq!(pushed(&mut game).await, [PUSH_CONNECTION, 1]);
    assert_eq!(fake.started.lock().unwrap().len(), 1, "still one launch");
    assert_eq!(router.push_to_app(480, &[0]), 1, "registered once");
    game.next().await;
    game.hang_up().await;
}

#[tokio::test]
async fn online_answers_refresh_the_copy() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake {
        steam_id: Mutex::new(Some(SID)),
        writes: true,
        stats_dir: Some(dir),
        ..Fake::default()
    });
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    game.ask(1, cmd::USER_STATS, &0u64.to_le_bytes()).await;
    game.ask(2, cmd::STORE_STATS, &store_body(0xC0, false, &[(1, 66)]))
        .await;
    let copy = fake.stats_store(SID).unwrap().load(480).unwrap();
    assert_eq!(copy.stats[0].value, 66);
    game.hang_up().await;
}
