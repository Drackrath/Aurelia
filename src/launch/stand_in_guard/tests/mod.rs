use crate::compat::anticheat::AntiCheat;
use crate::core::config::{GameConfig, GameRunner, LauncherConfig};
use crate::launch::stand_in_guard::*;

fn stand_in_on() -> LauncherConfig {
    LauncherConfig {
        aureliaworks: true,
        ..Default::default()
    }
}

#[test]
fn vac_category_is_protection() {
    assert_eq!(protections(Some(&[2, 8, 36]), &[]), vec![Protection::Vac]);
    assert!(protections(Some(&[2, 36]), &[]).is_empty());
    assert!(protections(Some(&[]), &[]).is_empty());
}

#[test]
fn unreadable_categories_fail_closed() {
    assert_eq!(protections(None, &[]), vec![Protection::Unknown]);
}

#[test]
fn installed_anticheats_are_protections() {
    let found = protections(Some(&[2]), &[AntiCheat::EasyAntiCheat, AntiCheat::BattlEye]);
    assert_eq!(found, vec![Protection::EasyAntiCheat, Protection::BattlEye]);
}

#[test]
fn protected_game_is_refused_unless_allowed() {
    let mut config = stand_in_on();
    assert_eq!(evaluate(10, Vec::new(), &config), Verdict::Clear);
    assert_eq!(
        evaluate(10, vec![Protection::Vac], &config),
        Verdict::Refused(vec![Protection::Vac])
    );
    config.aureliaworks_allowed_protected = vec![10];
    assert_eq!(
        evaluate(10, vec![Protection::Vac], &config),
        Verdict::Allowed(vec![Protection::Vac])
    );
    assert_eq!(
        evaluate(11, vec![Protection::BattlEye], &config),
        Verdict::Refused(vec![Protection::BattlEye])
    );
}

#[test]
fn guard_only_applies_in_stand_in_mode() {
    let off = LauncherConfig::default();
    assert!(!stand_in_applies(&off, 10, false));
    let on = stand_in_on();
    assert_eq!(stand_in_applies(&on, 10, false), os_supported());
    assert!(!stand_in_applies(&on, 10, true));
}

#[test]
fn luxtorpeda_games_skip_the_guard() {
    let mut config = stand_in_on();
    config.luxtorpeda_enabled = true;
    config.game_configs.insert(
        10,
        GameConfig {
            runner: GameRunner::Luxtorpeda,
            ..Default::default()
        },
    );
    assert!(!stand_in_applies(&config, 10, false));
    assert_eq!(stand_in_applies(&config, 11, false), os_supported());
}

#[test]
fn refusal_names_ban_risk_and_way_out() {
    let msg = refusal_message(730, "Game", &[Protection::Vac, Protection::EasyAntiCheat]);
    assert!(msg.contains("Game (730)"));
    assert!(msg.contains("VAC, EasyAntiCheat"));
    assert!(msg.contains("ban your real Steam account"));
    assert!(msg.contains("unmodified"));
    assert!(msg.contains("--allow 730"));
    assert!(msg.contains("aureliaworks off"));
}

#[test]
fn allow_prompt_warns_about_ban() {
    let prompt = allow_prompt(730);
    assert!(prompt.contains("app 730"));
    assert!(prompt.contains("ban your real Steam account"));
    assert!(prompt.trim_end().ends_with("[y/N]"));
}

#[test]
fn allowed_warning_mentions_multiplayer() {
    let msg = allowed_warning(5, "G", &[Protection::BattlEye]);
    assert!(msg.contains("BattlEye"));
    assert!(msg.contains("Multiplayer needs Valve's Steam client"));
}

#[test]
fn categories_parse_from_text_appinfo() {
    let vdf = "\"appinfo\"\n{\n\t\"appid\"\t\"5\"\n\t\"common\"\n\t{\n\t\t\"name\"\t\"G\"\n\
               \t\t\"category\"\n\t\t{\n\t\t\t\"category_8\"\t\"1\"\n\t\t\t\"category_2\"\t\"1\"\n\
               \t\t}\n\t}\n}\n";
    let ids = crate::steam_client::category_ids_from_pics(vdf.as_bytes()).unwrap();
    assert_eq!(ids, vec![2, 8]);
}

#[test]
fn categories_missing_common_is_unknown() {
    let vdf = "\"appinfo\"\n{\n\t\"appid\"\t\"5\"\n}\n";
    assert_eq!(
        crate::steam_client::category_ids_from_pics(vdf.as_bytes()),
        None
    );
}

#[test]
fn stand_in_drops_every_valve_steam_start() {
    // flag, owned, stand-in -> start Steam
    let rows = [
        (false, true, false, false),
        (true, true, false, true),
        (false, false, false, true),
        (true, true, true, false),
        (false, false, true, false),
        (true, false, true, false),
    ];
    for (flag, owned, stand_in, want) in rows {
        assert_eq!(
            wants_valve_steam(flag, owned, stand_in),
            want,
            "{flag} {owned} {stand_in}"
        );
    }
    assert!(REPLACES_STEAM_NOTE.contains("stand-in"));
}

#[cfg(target_os = "linux")]
#[test]
fn guard_drops_the_stand_in_for_refused_games() {
    // Protected, not allowed: off.
    let mut cfg = stand_in_on();
    assert!(apply_to_config(&mut cfg, 730, vec![Protection::Vac]));
    assert!(!cfg.aureliaworks);
    // Allowed or clean: stays on.
    let mut cfg = stand_in_on();
    cfg.aureliaworks_allowed_protected.push(730);
    assert!(!apply_to_config(&mut cfg, 730, vec![Protection::Vac]));
    assert!(cfg.aureliaworks);
    let mut cfg = stand_in_on();
    assert!(!apply_to_config(&mut cfg, 480, Vec::new()));
    assert!(cfg.aureliaworks);
    // Unknown categories fail closed.
    let mut cfg = stand_in_on();
    assert!(apply_to_config(&mut cfg, 480, protections(None, &[])));
    assert!(!cfg.aureliaworks);
}

/// T-183/T-185: Cloud follows the launch.
#[cfg(target_os = "linux")]
#[test]
fn refused_auto_game_uses_the_compat_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let master = dir.path().join("master_steam_prefix/pfx");
    std::fs::create_dir_all(master.join("drive_c/Program Files (x86)/Steam")).unwrap();
    let compat = dir.path().join("lib/steamapps/compatdata/730/pfx");
    let mut cfg = LauncherConfig {
        aureliaworks_auto: true,
        ..LauncherConfig::default()
    };
    crate::launch::stand_in_auto::apply(
        &mut cfg,
        || false,
        |_| crate::launch::stand_in_auto::Library::Ready,
    );
    assert!(cfg.aureliaworks);
    let before = crate::core::paths::stand_in_save_prefix(&cfg, None, &compat, None, &master);
    assert_eq!(before, Some(master.clone()));
    apply_to_config(&mut cfg, 730, vec![Protection::EasyAntiCheat]);
    let after = crate::core::paths::stand_in_save_prefix(&cfg, None, &compat, None, &master);
    assert_eq!(after, None, "falls back to the normal prefix rules");
}

#[test]
fn warns_about_switches_turned_off() {
    let mut config = LauncherConfig::default();
    assert_eq!(switched_off_warning(&config), None);
    config.aureliaworks_stats_writes = false;
    config.aureliaworks_cloud_write = false;
    let warning = switched_off_warning(&config).unwrap();
    assert!(warning.contains("unstable"), "{warning}");
    assert!(
        warning.ends_with("aurelia config aureliaworks --stats-writes on --cloud-write on"),
        "{warning}"
    );
    assert!(!warning.contains("--ticket-check"), "{warning}");
}
