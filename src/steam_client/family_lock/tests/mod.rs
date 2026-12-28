use super::*;
use steam_vent_proto::steammessages_clientserver_2::cmsg_client_shared_library_lock_status::LockedLibrary;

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
    // Locked by us: fine.
    let ours = LibraryLocks {
        locked: vec![(lender, account_id(ME))],
        own_locked_by: 0,
    };
    assert_eq!(
        borrow_owner(1, ME, Some(LENDER), Some(&ours)).unwrap(),
        Some(lender)
    );
    // Other lenders' locks: ignored.
    let other = LibraryLocks {
        locked: vec![(lender + 1, 99)],
        own_locked_by: 0,
    };
    assert!(borrow_owner(1, ME, Some(LENDER), Some(&other)).is_ok());
}

#[test]
fn library_in_use_fails_closed() {
    let locks = LibraryLocks {
        locked: vec![(account_id(LENDER), 77)],
        own_locked_by: 0,
    };
    let err = borrow_owner(945_360, ME, Some(LENDER), Some(&locks)).unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("in use by account 77"), "{msg}");
    let typed = err.downcast_ref::<LibraryInUse>().unwrap();
    assert_eq!((typed.app_id, typed.by), (945_360, 77));
}

#[test]
fn lock_status_is_recorded_per_session() {
    let mut msg = CMsgClientSharedLibraryLockStatus::new();
    let mut lib = LockedLibrary::new();
    lib.set_owner_id(5);
    lib.set_locked_by(6);
    msg.locked_library.push(lib);
    msg.set_own_library_locked_by(7);
    record_lock_status(-42, &msg);
    let stored = LOCKS.lock().unwrap().clone();
    assert_eq!(
        stored,
        Some((
            -42,
            LibraryLocks {
                locked: vec![(5, 6)],
                own_locked_by: 7
            }
        ))
    );
    assert_eq!(account_id(LENDER), (LENDER & 0xFFFF_FFFF) as u32);
}

#[test]
fn lock_push_decodes_with_its_kind() {
    let mut msg = CMsgClientSharedLibraryLockStatus::new();
    msg.set_own_library_locked_by(7);
    let bytes = msg.write_to_bytes().unwrap();
    let got = LockStatus::read_body(bytes[..].into(), &NetMessageHeader::default()).unwrap();
    assert_eq!(got.0, msg);
    assert_eq!(LockStatus::KIND.enum_value(), 9405);
}
