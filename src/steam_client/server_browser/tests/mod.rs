use super::*;
use ::protobuf::MessageField;

fn listed(ip: u32) -> Server {
    let mut s = Server::new();
    s.set_deprecated_server_ip(ip);
    s.set_query_port(27016);
    s
}

#[test]
fn defaults_and_strings_fill_gaps() {
    let mut shared = Server::new();
    shared.set_app_id(440);
    shared.set_max_players(24);
    shared.set_flags(FLAG_SECURE);
    shared.set_gamedir_str("tf".into());
    let mut own = listed(0x0102_0304);
    own.set_game_port(27015);
    own.set_map_strindex(1);
    own.set_name_str("One".into());
    own.set_flags(FLAG_PASSWORD);
    // Out of range: stays empty.
    own.set_gametype_strindex(9);
    let mut reply = CMsgGMSClientServerQueryResponse::new();
    reply.servers = vec![own, listed(0), listed(7)];
    reply.default_server_data = MessageField::some(shared);
    reply.server_strings = vec!["a".into(), "ctf_2fort".into()];
    let servers = servers_from(&reply);
    assert_eq!(servers.len(), 2, "no address, no server");
    let want = GameServer {
        ip: 0x0102_0304,
        query_port: 27016,
        game_port: 27015,
        app_id: 440,
        max_players: 24,
        password: true,
        dir: "tf".into(),
        map: "ctf_2fort".into(),
        name: "One".into(),
        ..GameServer::default()
    };
    assert_eq!(servers[0], want);
    assert!(servers[1].secure && !servers[1].password);
    assert_eq!(servers[1].game_port, 27016);
}

#[test]
fn newer_address_field_wins() {
    let mut s = listed(1);
    let mut address = CMsgIPAddress::new();
    address.set_v4(2);
    s.server_ip = MessageField::some(address);
    assert_eq!(server_from(&s, None, &[]).unwrap().ip, 2);
}

#[test]
fn friends_without_a_server_are_kept_apart() {
    let mut on = cmsg_client_persona_state::Friend::new();
    on.set_friendid(1);
    on.set_game_server_ip(5);
    on.set_game_server_port(27015);
    on.set_game_played_app_id(440);
    let mut off = cmsg_client_persona_state::Friend::new();
    off.set_friendid(2);
    let mut state = CMsgClientPersonaState::new();
    state.friends = vec![on, off];
    let found = friend_servers(&state);
    assert_eq!(found[1], (2, None));
    let server = found[0].1.as_ref().unwrap();
    assert_eq!(
        (server.ip, server.query_port, server.app_id),
        (5, 27015, 440)
    );
}
