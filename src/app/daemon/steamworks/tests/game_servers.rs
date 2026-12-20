//! Game servers over IPC.

use super::auth_sessions::{PEER, begun, valid};
use super::*;
use crate::app::daemon::steamworks_servers::{cmd::GAME_SERVER, news, op, parse_state};
use aurelia::steam_client::game_server::ServerState;

const SERVER: u64 = 90_071_992_547_409_921;
/// Player handle the fake gives.
const PLAYER: u32 = 0x4000_0001;

type Log = Arc<Mutex<Vec<String>>>;

#[derive(Default)]
pub struct Hosting {
    log: Log,
    events: Mutex<Option<mpsc::UnboundedSender<ServerEvent>>>,
}

pub struct FakeServer(Log);

impl FakeServer {
    fn note(&self, what: impl Into<String>) {
        self.0.lock().unwrap().push(what.into());
    }
}

pub fn log_on(
    fake: &Fake,
    logon: ServerLogon,
    events: mpsc::UnboundedSender<ServerEvent>,
) -> Result<FakeServer, i32> {
    let token = logon.token.unwrap_or_default();
    if token == "bad" {
        return Err(5);
    }
    let server = FakeServer(Arc::clone(&fake.hosting.log));
    server.note(format!("logon {} {token}", logon.app_id));
    *fake.hosting.events.lock().unwrap() = Some(events);
    Ok(server)
}

impl ServerSession for FakeServer {
    fn steam_id(&self) -> u64 {
        SERVER
    }
    fn public_ip(&self) -> u32 {
        0x0102_0304
    }
    fn update(&self, state: ServerState) {
        self.note(format!("state {} {:?}", state.name, state.players));
    }
    async fn begin_auth(
        &self,
        app_id: u32,
        _pipe: u32,
        peer: u64,
        _auth_part: Vec<u8>,
    ) -> Result<PeerSession> {
        self.note(format!("begin {app_id} {peer}"));
        Ok(PeerSession {
            handle: PLAYER,
            acknowledged: true,
        })
    }
    async fn end_auth(&self, handle: u32) -> Result<bool> {
        self.note(format!("end {handle}"));
        Ok(true)
    }
    async fn create_ticket(&self, app_id: u32, _pipe: u32) -> Result<AuthSessionTicket> {
        Ok(AuthSessionTicket {
            handle: 9,
            app_id,
            crc: 1,
            ticket: vec![7; 4],
            acknowledged: true,
        })
    }
    async fn cancel_ticket(&self, handle: u32) -> Result<bool> {
        self.note(format!("cancel {handle}"));
        Ok(true)
    }
    async fn user_stats(&self, app_id: u32, player: u64) -> Result<UserStats> {
        self.note(format!("stats {app_id} {player}"));
        Ok(UserStats {
            eresult: 1,
            crc: 5,
            stats: Vec::new(),
            achievements: Vec::new(),
        })
    }
    async fn store_stats(
        &self,
        _app_id: u32,
        player: u64,
        (crc, _, changes): (u32, bool, StatChanges),
    ) -> Result<StoreOutcome> {
        self.note(format!("store {player} {crc} {changes:?}"));
        Ok(StoreOutcome {
            eresult: 1,
            crc: 6,
            reverted: Vec::new(),
        })
    }
    async fn log_off(&self) {
        self.note("logoff");
    }
}

fn request(op: u8, fields: &[u8]) -> Vec<u8> {
    let mut out = vec![op];
    out.extend_from_slice(fields);
    out
}

fn logon(token: &str) -> Vec<u8> {
    let mut out = vec![op::LOG_ON];
    put_blob(&mut out, token.as_bytes());
    out
}

fn state(players: &[u64]) -> Vec<u8> {
    let mut out = Vec::new();
    for number in [1u32, 5, 27015, 27016, 0, 16, 2] {
        out.extend_from_slice(&number.to_le_bytes());
    }
    for text in [
        "dir", "1.0", "prod", "desc", "", "Name", "map", "tags", "", "",
    ] {
        put_blob(&mut out, text.as_bytes());
    }
    out.extend_from_slice(&u32::try_from(players.len()).unwrap().to_le_bytes());
    for id in players {
        out.extend_from_slice(&id.to_le_bytes());
    }
    out
}

#[test]
fn states_parse_strictly() {
    let body = state(&[1, 2]);
    let parsed = parse_state(&mut Fields::new(&body)).unwrap();
    assert_eq!((parsed.revision, parsed.flags), (1, 5));
    assert_eq!((parsed.game_port, parsed.query_port), (27015, 27016));
    assert_eq!((parsed.max_players, parsed.bots), (16, 2));
    assert_eq!((parsed.name.as_str(), parsed.map.as_str()), ("Name", "map"));
    assert_eq!(parsed.players, [1, 2]);
    let mut long = body.clone();
    long.push(0);
    assert_eq!(parse_state(&mut Fields::new(&long)), None);
    let short = &body[..body.len() - 1];
    assert_eq!(parse_state(&mut Fields::new(short)), None);
}

#[tokio::test]
async fn a_server_lives_with_its_game() {
    let fake = Arc::new(Fake {
        steam_id: Mutex::new(Some(SID)),
        writes: true,
        ..Fake::default()
    });
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    let (code, _) = game
        .ask(1, GAME_SERVER, &request(op::UPDATE, &state(&[])))
        .await;
    assert_eq!(code, status::NO_SESSION, "not logged on yet");

    let (_, refused) = game.ask(2, GAME_SERVER, &logon("bad")).await;
    assert_eq!(refused[..4], 5i32.to_le_bytes());
    let (code, reply) = game.ask(3, GAME_SERVER, &logon("")).await;
    assert_eq!(code, status::OK);
    let mut f = Fields::new(&reply);
    let parts = (f.i32(), f.u64(), f.u32());
    assert_eq!(parts, (Some(1), Some(SERVER), Some(0x0102_0304)));

    game.ask(4, GAME_SERVER, &request(op::UPDATE, &state(&[PEER])))
        .await;
    let begin = request(
        op::BEGIN_AUTH,
        &crate::app::daemon::steamworks_sessions::begin_request(PEER, &valid(480)),
    );
    let (_, reply) = game.ask(5, GAME_SERVER, &begin).await;
    assert_eq!(begun(&reply), (0, PLAYER, 1, vec![1001]));
    let (_, again) = game.ask(6, GAME_SERVER, &begin).await;
    assert_eq!(begun(&again).0, begin_result::DUPLICATE_REQUEST);
    // The user's own session is untouched.
    assert!(fake.begun.lock().unwrap().is_empty());

    let player = PEER.to_le_bytes();
    game.ask(7, GAME_SERVER, &request(op::USER_STATS, &player))
        .await;
    let mut store = player.to_vec();
    for number in [5u32, 0] {
        store.extend_from_slice(&number.to_le_bytes()[..if number == 0 { 1 } else { 4 }]);
    }
    for number in [1u32, 3, 4] {
        store.extend_from_slice(&number.to_le_bytes());
    }
    let (code, _) = game
        .ask(8, GAME_SERVER, &request(op::STORE_STATS, &store))
        .await;
    assert_eq!(code, status::OK);
    let (_, found) = game
        .ask(9, GAME_SERVER, &request(op::END_AUTH, &player))
        .await;
    assert_eq!(found, [1]);

    let (_, ticket) = game.ask(10, GAME_SERVER, &[op::CREATE_TICKET]).await;
    assert_eq!(ticket[..4], 9u32.to_le_bytes());
    let foreign = request(op::CANCEL_TICKET, &8u32.to_le_bytes());
    assert_eq!(game.ask(11, GAME_SERVER, &foreign).await.1, [0]);
    let ours = request(op::CANCEL_TICKET, &9u32.to_le_bytes());
    assert_eq!(game.ask(12, GAME_SERVER, &ours).await.1, [1]);

    game.hang_up().await;
    let want = [
        "logon 480 ".to_string(),
        format!("state Name [{PEER}]"),
        format!("begin 480 {PEER}"),
        format!("stats 480 {PEER}"),
        format!("store {PEER} 5 [(3, 4)]"),
        format!("end {PLAYER}"),
        "cancel 9".to_string(),
        "logoff".to_string(),
    ];
    assert_eq!(*fake.hosting.log.lock().unwrap(), want);
}

#[tokio::test]
async fn server_news_reach_the_game() {
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    game.ask(1, GAME_SERVER, &logon("GSLT")).await;
    let send = |event| {
        let events = fake.hosting.events.lock().unwrap();
        events.as_ref().unwrap().send(event).unwrap();
    };
    send(ServerEvent::Secure(true));
    let (kind, push) = game.next().await;
    assert_eq!(kind, proto::C_SW_PUSH);
    assert_eq!(push, [GAME_SERVER, news::SECURE, 1]);
    let verdict = TicketAuthEvent {
        handle: Some(PLAYER),
        steam_id: PEER,
        owner_steam_id: PEER,
        game_id: 480,
        ticket_crc: 1,
        estate: 1,
        response: 2,
    };
    send(ServerEvent::Ticket(verdict.clone()));
    assert_eq!(game.next().await.1, ticket_auth_payload(PLAYER, &verdict));
    send(ServerEvent::Lost(3));
    assert_eq!(game.next().await.1, [GAME_SERVER, news::LOST, 3, 0, 0, 0]);
    game.hang_up().await;
}

#[tokio::test]
async fn player_stats_wait_for_the_stats_switch() {
    let fake = Fake::logged_in();
    let (mut game, _) = Game::connect(fake.clone(), Arc::default(), hello(480), None).await;
    game.ask(1, GAME_SERVER, &logon("")).await;
    let mut store = PEER.to_le_bytes().to_vec();
    store.extend_from_slice(&[0; 9]);
    let (code, why) = game
        .ask(2, GAME_SERVER, &request(op::STORE_STATS, &store))
        .await;
    assert_eq!(
        (code, why.as_slice()),
        (status::FAILED, &b"stats writes are off"[..])
    );
    game.hang_up().await;
}
