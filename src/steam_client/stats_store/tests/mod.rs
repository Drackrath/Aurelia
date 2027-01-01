use super::user_stats::{Achievement, Stat};
use super::*;

const ACCOUNT: u64 = 76_561_197_960_287_930;

fn achievement(bit: u8, unlock_time: u32) -> Achievement {
    Achievement {
        block: 10,
        bit,
        name: format!("A{bit}"),
        display_name: String::new(),
        description: String::new(),
        hidden: false,
        unlock_time,
    }
}

/// One counter, three achievements, first unlocked.
fn stats() -> UserStats {
    UserStats {
        eresult: 1,
        crc: 5,
        stats: vec![Stat {
            id: 1,
            name: "kills".into(),
            kind: 1,
            value: 7,
        }],
        achievements: vec![achievement(0, 50), achievement(1, 0), achievement(2, 0)],
    }
}

fn store(dir: &tempfile::TempDir) -> StatsStore {
    StatsStore::new(dir.path(), ACCOUNT)
}

#[test]
fn offline_changes_show_up_in_reads() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    assert!(!store.enqueue(480, &[(1, 9)]).unwrap(), "unknown game");
    store.save(480, &stats()).unwrap();
    assert!(store.enqueue(480, &[(1, 9), (10, 0b011)]).unwrap());
    let seen = store.load(480).unwrap();
    assert_eq!(seen.stats[0].value, 9);
    assert_eq!(seen.achievements[0].unlock_time, 50, "keeps its time");
    assert_ne!(seen.achievements[1].unlock_time, 0);
    assert_eq!(store.waiting(), [480]);
}

#[test]
fn last_value_wins_over_first_base() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store.save(480, &stats()).unwrap();
    store.enqueue(480, &[(10, 0b011)]).unwrap();
    store.enqueue(480, &[(10, 0b111)]).unwrap();
    let change = store.queue(480).unwrap().changes[&10];
    assert_eq!((change.value, change.base), (0b111, 0b001));
}

#[test]
fn merge_keeps_unlocks_from_elsewhere() {
    let mut fresh = stats();
    // Another device unlocked the third.
    fresh.achievements[2].unlock_time = 99;
    let mut queue = Queue::default();
    let change = Change {
        value: 0b011,
        base: 0b001,
    };
    queue.changes.insert(10, change);
    queue.changes.insert(1, Change { value: 7, base: 3 });
    assert_eq!(merge(&fresh, &queue), [(10, 0b111)], "known values skipped");
}

#[test]
fn raw_block_keeps_bits_without_dates() {
    let mut fresh = stats();
    fresh.stats.push(Stat {
        id: 10,
        name: "block".into(),
        kind: 4,
        value: 0b1001,
    });
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store.save(480, &fresh).unwrap();
    store.enqueue(480, &[(10, 0b1011)]).unwrap();
    let queue = store.queue(480).unwrap();
    assert_eq!(queue.changes[&10].base, 0b1001);
    assert_eq!(merge(&fresh, &queue), [(10, 0b1011)], "bit 3 kept");
    let seen = store.load(480).unwrap();
    assert_eq!(seen.stats[1].value, 0b1011);
}

#[test]
fn refusals_end_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store.save(480, &stats()).unwrap();
    store.enqueue(480, &[(1, 9)]).unwrap();
    let sent = store.queue(480).unwrap();
    for _ in 1..MAX_TRIES {
        assert!(!store.refused(480, &sent).unwrap());
    }
    assert!(store.refused(480, &sent).unwrap());
    assert!(store.waiting().is_empty());
}

#[test]
fn copy_follows_online_stores() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store.save(480, &stats()).unwrap();
    let outcome = StoreOutcome {
        eresult: 1,
        crc: 6,
        reverted: vec![(1, 8)],
    };
    store.stored(480, &[(1, 100), (10, 0b101)], &outcome, 70);
    let copy = store.load(480).unwrap();
    assert_eq!((copy.crc, copy.stats[0].value), (6, 8));
    assert_eq!(copy.achievements[2].unlock_time, 70);
}

#[test]
fn accounts_do_not_mix() {
    let dir = tempfile::tempdir().unwrap();
    store(&dir).save(480, &stats()).unwrap();
    let other = StatsStore::new(dir.path(), ACCOUNT + 1);
    assert!(other.load(480).is_none());
}

#[test]
fn changes_made_while_sending_stay_queued() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store.save(480, &stats()).unwrap();
    store.enqueue(480, &[(1, 9), (10, 0b011)]).unwrap();
    let sent = store.queue(480).unwrap();
    store.enqueue(480, &[(10, 0b111)]).unwrap();
    store.done(480, &sent);
    let left = store.queue(480).unwrap().changes;
    assert_eq!(left.len(), 1, "sent stat is gone");
    assert_eq!((left[&10].value, left[&10].base), (0b111, 0b011));
    store.done(480, &store.queue(480).unwrap());
    assert!(store.waiting().is_empty());
}

#[test]
fn online_stores_replace_queued_ones() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store.save(480, &stats()).unwrap();
    store.enqueue(480, &[(1, 9), (10, 0b011)]).unwrap();
    store.superseded(480, &[(1, 12)]);
    let left = store.queue(480).unwrap().changes;
    assert!(!left.contains_key(&1) && left.contains_key(&10));
}
