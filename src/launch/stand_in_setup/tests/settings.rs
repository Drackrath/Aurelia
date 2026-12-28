use super::super::*;

#[test]
fn modes_survive_the_config() {
    let mut config = LauncherConfig::default();
    for mode in [StandInMode::On, StandInMode::Auto, StandInMode::Off] {
        mode.apply(&mut config);
        assert_eq!(StandInMode::of(&config), mode);
    }
}

#[test]
fn allowed_games_stay_sorted_and_unique() {
    let mut config = LauncherConfig::default();
    for id in [30, 10, 30] {
        allow_protected(&mut config, id, true);
    }
    assert_eq!(config.aureliaworks_allowed_protected, [10, 30]);
    allow_protected(&mut config, 10, false);
    assert_eq!(config.aureliaworks_allowed_protected, [30]);
}
