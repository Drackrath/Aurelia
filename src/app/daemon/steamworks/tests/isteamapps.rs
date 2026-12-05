//! Purchase time, betas and DLC toggles.

use super::*;

/// DLC the fake account owns.
pub const OWNED_DLC: u32 = 1100;
/// Fake purchase time of 480.
pub const BOUGHT: u32 = 1_600_000_000;

pub fn branches() -> Vec<BetaBranch> {
    vec![
        BetaBranch {
            name: "public".into(),
            build_id: 9,
            time_updated: 1_700_000_000,
            description: String::new(),
        },
        BetaBranch {
            name: "experimental".into(),
            build_id: 12,
            time_updated: 1_700_000_500,
            description: "Next".into(),
        },
    ]
}

fn blob(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    put_blob(&mut out, text.as_bytes());
    out
}

fn dlc_body(dlc: u32, enable: bool) -> Vec<u8> {
    let mut out = dlc.to_le_bytes().to_vec();
    out.push(u8::from(enable));
    out
}

#[tokio::test]
async fn purchase_time_for_any_app() {
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake, Arc::default(), hello(480), None).await;
    assert_eq!(
        game.ask(1, apps::cmd::PURCHASE_TIME, &[]).await,
        (status::OK, BOUGHT.to_le_bytes().to_vec())
    );
    assert_eq!(
        game.ask_for(2, 70, apps::cmd::PURCHASE_TIME, &[]).await,
        (status::OK, vec![0; 4]),
        "unknown is zero"
    );
    game.hang_up().await;
}

#[tokio::test]
async fn betas_flag_the_selected_branch() {
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake, Arc::default(), hello(480), None).await;
    let (code, body) = game.ask(1, apps::cmd::BETAS, &[]).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&body);
    assert_eq!(f.u32(), Some(2));
    let mut rows = Vec::new();
    for _ in 0..2 {
        let name = String::from_utf8(f.blob().unwrap().to_vec()).unwrap();
        let (flags, build, time) = (f.u32().unwrap(), f.u32().unwrap(), f.u32().unwrap());
        let desc = String::from_utf8(f.blob().unwrap().to_vec()).unwrap();
        rows.push((name, flags, build, time, desc));
    }
    assert!(f.rest().is_empty());
    use apps::beta_flag::*;
    assert_eq!(
        rows[0],
        (
            "public".into(),
            DEFAULT | AVAILABLE,
            9,
            1_700_000_000,
            String::new()
        )
    );
    assert_eq!(
        rows[1],
        (
            "experimental".into(),
            AVAILABLE | SELECTED | INSTALLED,
            12,
            1_700_000_500,
            "Next".into()
        )
    );
    game.hang_up().await;
}

#[tokio::test]
async fn set_beta_only_for_own_app() {
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    let (code, _) = game
        .ask_for(1, 70, apps::cmd::SET_BETA, &blob("public"))
        .await;
    assert_eq!(code, status::OK);
    assert_eq!(
        game.ask(2, apps::cmd::SET_BETA, &blob("nope")).await.0,
        status::FAILED
    );
    assert_eq!(
        game.ask(3, apps::cmd::SET_BETA, &blob("")).await.0,
        status::MALFORMED
    );
    assert_eq!(
        *fake.branch_sets.lock().unwrap(),
        [(480, "public".to_string())],
        "request app ignored"
    );
    game.hang_up().await;
}

#[tokio::test]
async fn set_dlc_needs_ownership_to_enable() {
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    let ask = |id, dlc, on| (id, dlc_body(dlc, on));
    let (id, body) = ask(1, OWNED_DLC, true);
    assert_eq!(
        game.ask(id, apps::cmd::SET_DLC, &body).await,
        (status::OK, Vec::new())
    );
    let (id, body) = ask(2, 1200, true);
    let (code, why) = game.ask(id, apps::cmd::SET_DLC, &body).await;
    assert_eq!(code, status::FAILED);
    assert!(String::from_utf8_lossy(&why).contains("DLC 1200 not owned"));
    let (id, body) = ask(3, 1200, false);
    assert_eq!(game.ask(id, apps::cmd::SET_DLC, &body).await.0, status::OK);
    assert_eq!(
        game.ask(4, apps::cmd::SET_DLC, &[1]).await.0,
        status::MALFORMED
    );
    assert_eq!(
        *fake.dlc_sets.lock().unwrap(),
        [(480, OWNED_DLC, true), (480, 1200, false)]
    );
    game.hang_up().await;
}

#[tokio::test]
async fn apps_commands_need_a_session() {
    let fake = offline(&[(480, vec![0xCC])]);
    let (mut game, _) = Game::connect(fake, Arc::default(), hello(480), None).await;
    for command in [apps::cmd::PURCHASE_TIME, apps::cmd::BETAS] {
        assert_eq!(game.ask(1, command, &[]).await.0, status::NO_SESSION);
    }
    game.hang_up().await;
}

#[test]
fn wire_parsers_reject_junk() {
    assert_eq!(apps::parse_set_beta(&blob("beta")), Some("beta".into()));
    let mut trailing = blob("beta");
    trailing.push(0);
    assert_eq!(apps::parse_set_beta(&trailing), None);
    assert_eq!(apps::parse_set_beta(&blob(&"x".repeat(256))), None);
    assert_eq!(apps::parse_set_dlc(&dlc_body(5, true)), Some((5, true)));
    assert_eq!(apps::parse_set_dlc(&dlc_body(0, true)), None);
}
