use super::super::*;
use aurelia::core::error::classify;

#[test]
fn skips_only_that_games_replays() {
    let (_first, first) = ReplayGuard::register(9_001);
    let (_second, second) = ReplayGuard::register(9_001);
    let (_other, other) = ReplayGuard::register(9_002);
    assert!(skip(9_001, |_| true));
    assert!(first.is_cancelled() && second.is_cancelled());
    assert!(!other.is_cancelled());
}

#[test]
fn a_launch_past_its_replay_is_left_alone() {
    let (_guard, cancel) = ReplayGuard::register(9_003);
    let err = cmd_shaders_skip(9_003, true).unwrap_err();
    assert_eq!(classify(&err).kind, ErrorKind::NotFound);
    assert!(!cancel.is_cancelled());
}

#[test]
fn finished_commands_are_forgotten() {
    let (guard, cancel) = ReplayGuard::register(9_004);
    drop(guard);
    assert!(!skip(9_004, |_| true));
    assert!(!cancel.is_cancelled());
}
