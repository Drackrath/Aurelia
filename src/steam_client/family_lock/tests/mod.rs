use super::*;
use steam_vent_proto::steammessages_familygroups_steamclient::cfamily_groups_client_notify_running_apps_notification::{
    PlayingMember, RunningApp,
};

const ME: u64 = 76_561_197_960_287_930;
const LENDER: u64 = 76_561_197_960_288_000;

#[test]
fn own_games_report_no_owner() {
    assert_eq!(borrow_owner(1, ME, Some(ME), None).unwrap(), None);
    assert_eq!(borrow_owner(1, ME, None, None).unwrap(), None);
}

#[test]
fn borrowed_games_name_the_lender() {
    let lender = account_id(LENDER);
    assert_eq!(
        borrow_owner(1, ME, Some(LENDER), None).unwrap(),
        Some(lender)
    );
    // Played by us: fine.
    let ours = LibraryLocks {
        locked: vec![(1, lender, account_id(ME))],
    };
    assert_eq!(
        borrow_owner(1, ME, Some(LENDER), Some(&ours)).unwrap(),
        Some(lender)
    );
    // Other lenders' copies and other games: ignored.
    let other = LibraryLocks {
        locked: vec![(1, lender + 1, 99), (2, lender, 99)],
    };
    assert!(borrow_owner(1, ME, Some(LENDER), Some(&other)).is_ok());
}

#[test]
fn library_in_use_fails_closed() {
    let locks = LibraryLocks {
        locked: vec![(945_360, account_id(LENDER), 77)],
    };
    let err = borrow_owner(945_360, ME, Some(LENDER), Some(&locks)).unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("in use by account 77"), "{msg}");
    let typed = err.downcast_ref::<LibraryInUse>().unwrap();
    assert_eq!((typed.app_id, typed.by), (945_360, 77));
}

#[test]
fn running_apps_are_recorded_per_session() {
    let mut msg = CFamilyGroupsClient_NotifyRunningApps_Notification::new();
    let mut app = RunningApp::new();
    app.set_appid(945_360);
    let mut member = PlayingMember::new();
    member.set_owner_steamid(LENDER);
    member.set_member_steamid(ME);
    app.playing_members.push(member);
    // No player: not locked.
    let mut idle = PlayingMember::new();
    idle.set_owner_steamid(LENDER);
    app.playing_members.push(idle);
    msg.running_apps.push(app);
    record_running_apps(-42, &msg);
    let stored = LOCKS.lock().unwrap().clone();
    assert_eq!(
        stored,
        Some((
            -42,
            LibraryLocks {
                locked: vec![(945_360, account_id(LENDER), account_id(ME))],
            }
        ))
    );
    assert_eq!(account_id(LENDER), (LENDER & 0xFFFF_FFFF) as u32);
}

#[test]
fn running_apps_are_requested_for_the_family() {
    let request = running_apps_request(12);
    assert_eq!(request.family_groupid(), 12);
    assert!(request.send_running_apps());
}
