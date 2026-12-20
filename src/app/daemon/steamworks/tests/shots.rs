use super::*;
use screenshots::cmd::SCREENSHOT;

#[tokio::test]
async fn shots_are_stored_offline_too() {
    let fake = offline(&[(480, vec![0xCC])]);
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    let mut body = vec![0u8];
    for side in [2u32, 1] {
        body.extend_from_slice(&side.to_le_bytes());
    }
    put_blob(&mut body, &[9; 6]);
    // The request's app id is ignored.
    let (code, _) = game.ask_for(1, 70, SCREENSHOT, &body).await;
    assert_eq!(code, status::OK);
    let raw = Shot::Rgb {
        width: 2,
        height: 1,
        data: vec![9; 6],
    };
    let mut body = vec![1u8];
    put_blob(&mut body, b"jpg");
    put_blob(&mut body, b"");
    assert_eq!(game.ask(2, SCREENSHOT, &body).await.0, status::OK);
    let file = Shot::File {
        image: b"jpg".to_vec(),
        thumbnail: None,
    };
    assert_eq!(
        *fake.shots.lock().unwrap(),
        [(SID, 480, raw), (SID, 480, file)]
    );
    assert_eq!(game.ask(3, SCREENSHOT, &[7]).await.0, status::MALFORMED);
    game.hang_up().await;
}
