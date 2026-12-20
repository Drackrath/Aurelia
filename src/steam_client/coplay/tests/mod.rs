use super::*;

fn user(steam_id: u64, time: u32) -> Coplay {
    Coplay {
        steam_id,
        app_id: 480,
        time,
    }
}

#[test]
fn newest_user_comes_first() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config/coplay_1.vdf");
    assert!(load(&path).unwrap().is_empty());
    record(&path, user(10, 100)).unwrap();
    record(&path, user(20, 200)).unwrap();
    record(&path, user(10, 300)).unwrap();
    assert_eq!(load(&path).unwrap(), [user(10, 300), user(20, 200)]);
}

#[test]
fn broken_file_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coplay_1.vdf");
    std::fs::write(&path, "\"coplay\" { \"0").unwrap();
    assert!(record(&path, user(10, 100)).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "\"coplay\" { \"0");
}

#[test]
fn list_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coplay_1.vdf");
    for i in 0..=MAX_USERS as u32 {
        record(&path, user(u64::from(i) + 1, i + 1)).unwrap();
    }
    let users = load(&path).unwrap();
    assert_eq!(users.len(), MAX_USERS);
    assert_eq!(users[0].steam_id, MAX_USERS as u64 + 1);
}

#[test]
fn path_is_per_account() {
    let path = coplay_path(76_561_197_960_287_930).unwrap();
    assert!(path.ends_with("userdata/22202/config/coplay_76561197960287930.vdf"));
}
