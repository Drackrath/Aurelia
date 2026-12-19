use super::super::friends::{Friend, RELATIONSHIP_FRIEND, Roster, apply_friends_list};
use super::*;
use steam_vent_proto::steammessages_clientserver::cmsg_client_clan_state::{NameInfo, UserCounts};
use steam_vent_proto::steammessages_clientserver_friends::{
    CMsgClientFriendsList, cmsg_client_friends_list,
};

const CLAN: u64 = 103_582_791_429_521_408;
const USER: u64 = 76_561_197_960_287_930;

fn state(clan: u64, name: &str) -> CMsgClientClanState {
    let mut msg = CMsgClientClanState::new();
    msg.set_steamid_clan(clan);
    let mut info = NameInfo::new();
    info.set_clan_name(name.into());
    msg.name_info = Some(info).into();
    msg
}

fn roster() -> Roster {
    let mut msg = CMsgClientFriendsList::new();
    for id in [CLAN, USER] {
        let mut f = cmsg_client_friends_list::Friend::new();
        f.set_ulfriendid(id);
        f.set_efriendrelationship(RELATIONSHIP_FRIEND);
        msg.friends.push(f);
    }
    let mut roster = Roster::new();
    apply_friends_list(&mut roster, &msg);
    roster
}

#[test]
fn account_type_tells_groups() {
    assert!(is_clan(CLAN));
    assert!(!is_clan(USER));
    assert!(!is_clan(0));
}

#[test]
fn groups_are_not_friends() {
    let friends: Vec<u64> = roster()
        .values()
        .filter(|f: &&Friend| f.is_friend())
        .map(|f| f.steam_id)
        .collect();
    assert_eq!(friends, [USER]);
}

#[test]
fn names_only_listed_groups() {
    let mut roster = roster();
    apply_clan_state(&mut roster, &state(CLAN, "Rustaceans"));
    apply_clan_state(&mut roster, &state(CLAN, ""));
    apply_clan_state(&mut roster, &state(CLAN + 1, "Strangers"));
    assert_eq!(roster[&CLAN].persona_name.as_deref(), Some("Rustaceans"));
    assert_eq!(roster.len(), 2);
}

#[test]
fn counts_need_the_counts_field() {
    let mut msg = state(CLAN, "x");
    assert_eq!(counts_from(&msg), None);
    let mut counts = UserCounts::new();
    counts.set_online(5);
    counts.set_in_game(2);
    counts.set_chatting(1);
    msg.user_counts = Some(counts).into();
    let expected = ClanCounts {
        clan: CLAN,
        online: 5,
        in_game: 2,
        chatting: 1,
    };
    assert_eq!(counts_from(&msg), Some(expected));
}
