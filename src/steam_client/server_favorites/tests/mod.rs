use super::*;

const FILE: &str = "\"Filters\"\n{\n\t\"favorites\"\n\t{\n\t\t\"1\"\n\t\t{\n\t\t\t\"name\"\t\t\"My \\\"best\\\" server\"\n\t\t\t\"address\"\t\t\"10.0.0.1:27015\"\n\t\t\t\"LastPlayed\"\t\t\"5\"\n\t\t\t\"appid\"\t\t\"440\"\n\t\t\t\"accountid\"\t\t\"0\"\n\t\t}\n\t}\n\t\"history\"\n\t{\n\t\t\"1\"\n\t\t{\n\t\t\t\"address\"\t\t\"10.0.0.1:27015\"\n\t\t\t\"appid\"\t\t\"440\"\n\t\t}\n\t}\n\t\"other\"\t\t\"kept\"\n}\n";

fn server(port: u16, flags: u32) -> FavoriteServer {
    FavoriteServer {
        app_id: 440,
        ip: 0x0A00_0001,
        conn_port: port,
        query_port: port + 1,
        flags,
        last_played: 99,
    }
}

#[test]
fn round_trip_keeps_the_file() {
    let list = ServerList::parse(FILE).unwrap();
    assert_eq!(list.to_text(), FILE);
}

#[test]
fn servers_merge_favorite_and_history() {
    let servers = ServerList::parse(FILE).unwrap().servers();
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].flags, FAVORITE | HISTORY);
    assert_eq!(servers[0].ip, 0x0A00_0001);
    assert_eq!(
        (servers[0].conn_port, servers[0].query_port),
        (27015, 27015)
    );
    assert_eq!(servers[0].last_played, 5);
}

#[test]
fn add_and_remove_touch_one_entry() {
    let mut list = ServerList::parse(FILE).unwrap();
    assert!(
        list.apply(&FavoriteEdit::Add(server(27016, FAVORITE)))
            .unwrap()
    );
    let text = list.to_text();
    assert!(text.contains("My \\\"best\\\" server"), "{text}");
    assert!(text.contains("\"other\"\t\t\"kept\""), "{text}");
    let mut again = ServerList::parse(&text).unwrap();
    let added = again.servers()[1];
    assert_eq!(added, server(27016, FAVORITE));
    // Adding twice changes nothing.
    assert!(
        !again
            .apply(&FavoriteEdit::Add(server(27016, FAVORITE)))
            .unwrap()
    );
    assert!(
        again
            .apply(&FavoriteEdit::Remove(server(27016, FAVORITE)))
            .unwrap()
    );
    assert_eq!(again.to_text(), FILE);
    // Wrong flag removes nothing.
    assert!(
        !again
            .apply(&FavoriteEdit::Remove(server(27099, HISTORY)))
            .unwrap()
    );
}

#[test]
fn empty_file_starts_a_list() {
    let mut list = ServerList::parse("").unwrap();
    assert!(list.servers().is_empty());
    list.apply(&FavoriteEdit::Add(server(1, HISTORY))).unwrap();
    assert_eq!(
        ServerList::parse(&list.to_text()).unwrap().servers(),
        [server(1, HISTORY)]
    );
}

#[test]
fn damaged_files_are_refused() {
    for bad in [
        "\"Filters\"",
        "\"Filters\" {",
        "\"x\" { }",
        "{",
        "\"Filters\" { \"a",
    ] {
        assert!(ServerList::parse(bad).is_err(), "{bad}");
    }
    let deep = format!("\"Filters\" {}", "{ \"a\" ".repeat(100));
    assert!(ServerList::parse(&deep).is_err());
}
