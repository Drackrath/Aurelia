use super::*;
use launcher::{LauncherCommand, cmd::LAUNCHER_EVENT, push};

/// Event with one text and number.
fn event(name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    put_blob(&mut out, name.as_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    put_blob(&mut out, b"dialog");
    out.push(0);
    put_blob(&mut out, b"Friends");
    put_blob(&mut out, b"app_id");
    out.push(1);
    out.extend_from_slice(&70u64.to_le_bytes());
    out
}

#[tokio::test]
async fn events_reach_the_attached_launcher() {
    let router: Arc<Router> = Arc::default();
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake, router.clone(), hello(480), None).await;
    let body = event("overlay");
    // Nobody listens: the game falls back.
    assert_eq!(
        game.ask(1, LAUNCHER_EVENT, &body).await,
        (status::OK, vec![0])
    );
    let (id, mut rx) = router.launchers.attach(480);
    let (_other, mut silent) = router.launchers.attach(70);
    assert_eq!(
        game.ask(2, LAUNCHER_EVENT, &body).await,
        (status::OK, vec![1])
    );
    let want = serde_json::json!({ "event": "overlay", "dialog": "Friends", "app_id": 70 });
    assert_eq!(rx.recv().await, Some(want));
    assert!(silent.try_recv().is_err(), "other game's launcher");
    let (code, _) = game.ask(3, LAUNCHER_EVENT, &event("ready")).await;
    assert_eq!(code, status::MALFORMED, "reserved names");

    router.launchers.set_overlay(id, true);
    assert!(router.launchers.has_overlay(480));
    assert!(router.launchers.detach(id));
    assert!(!router.launchers.has_overlay(480));
    game.hang_up().await;
}

#[tokio::test]
async fn late_games_learn_about_the_overlay() {
    let router: Arc<Router> = Arc::default();
    let (id, _rx) = router.launchers.attach(480);
    router.launchers.set_overlay(id, true);
    // Offline games have launchers too.
    let fake = offline(&[(480, vec![0xCC])]);
    let (mut game, _) = Game::connect(fake, router.clone(), hello(480), None).await;
    let enabled = vec![push::LAUNCHER, push::OVERLAY_ENABLED, 1];
    assert_eq!(game.next().await, (proto::C_SW_PUSH, enabled));
    game.hang_up().await;
}

#[test]
fn launcher_lines_parse() {
    let parse = |line: &str| serde_json::from_str::<LauncherCommand>(line);
    let text = parse(r#"{"command":"text_input","submitted":true,"text":"hi"}"#).unwrap();
    let mut want = vec![push::LAUNCHER, push::TEXT_INPUT, 1];
    put_blob(&mut want, b"hi");
    assert_eq!(text.payload(), Some(want));
    let shown = parse(r#"{"command":"shown"}"#).unwrap().payload();
    assert_eq!(shown, Some(vec![push::LAUNCHER, push::OVERLAY_SHOWN, 1]));
    let invite = parse(r#"{"command":"invite","friend":"7","lobby":8}"#).unwrap();
    assert_eq!(
        invite,
        LauncherCommand::Invite {
            friend: 7,
            lobby: 8
        }
    );
    assert!(parse(r#"{"command":"format_disk"}"#).is_err());
}
