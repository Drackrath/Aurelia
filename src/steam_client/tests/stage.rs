use super::super::*;
use super::platform_switch::file;
use crate::core::error::{ErrorKind, classify};
use crate::library::depot_browser::FLAG_DIRECTORY;
use platform_switch::SwitchFiles;
use stage::{ManifestSnapshot, Stage, SteamTakeover, location, skip_unreadable};
use steam_files::tests::hold::lease;

/// An install of `same.bin`, `changed.bin` and `gone.bin`, and an update that
/// changes one, moves one to `maps/moved.bin` and adds `fresh.bin`.
fn update() -> (tempfile::TempDir, SwitchFiles) {
    let steamapps = tempfile::tempdir().unwrap();
    let root = steamapps.path().join("common/Game");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("same.bin"), b"ssss").unwrap();
    std::fs::write(root.join("changed.bin"), b"aaaabbbb").unwrap();
    std::fs::write(root.join("gone.bin"), b"gggg").unwrap();
    let files = SwitchFiles {
        old: vec![
            file("same.bin", &[b"ssss"]),
            file("changed.bin", &[b"aaaa", b"bbbb"]),
            file("gone.bin", &[b"gggg"]),
        ],
        new: vec![
            file("same.bin", &[b"ssss"]),
            file("changed.bin", &[b"aaaa", b"cccc"]),
            file("maps/moved.bin", &[b"gggg"]),
            file("fresh.bin", &[b"ffff"]),
        ],
        ..Default::default()
    };
    (steamapps, files)
}

pub(super) fn acf(flags: u32, manifest: u64) -> String {
    format!(
        "\"AppState\"\n{{\n\t\"appid\"\t\t\"10\"\n\t\"StateFlags\"\t\t\"{flags}\"\n\
         \t\"InstalledDepots\"\n\t{{\n\t\t\"11\"\n\t\t{{\n\t\t\t\"manifest\"\t\t\"{manifest}\"\n\
         \t\t}}\n\t}}\n}}\n"
    )
}

/// `files` staged and downloaded, with depot 11 at manifest 100 recorded
/// under `flags`.
fn downloaded(steamapps: &Path, files: &SwitchFiles, flags: u32) -> Stage {
    let manifest_path = steamapps.join("appmanifest_10.acf");
    std::fs::write(&manifest_path, acf(flags, 100)).unwrap();
    let stage = Stage::build(
        steamapps.join("aurelia-staging/10"),
        steamapps.join("common/Game"),
        manifest_path.clone(),
        ManifestSnapshot::read(&manifest_path),
        Vec::new(),
        files,
        None,
    )
    .unwrap();
    std::fs::write(stage.dir.join("changed.bin"), b"aaaacccc").unwrap();
    std::fs::write(stage.dir.join("fresh.bin"), b"ffff").unwrap();
    stage
}

#[test]
fn stage_takes_only_changed_files_seeded_from_the_install() {
    let (steamapps, files) = update();
    let root = steamapps.path().join("common/Game");
    let dir = steamapps.path().join("aurelia-staging/10");
    let manifest_path = steamapps.path().join("appmanifest_10.acf");
    let build = || {
        let base = ManifestSnapshot::read(&manifest_path);
        let (dir, root) = (dir.clone(), root.clone());
        Stage::build(
            dir,
            root,
            manifest_path.clone(),
            base,
            Vec::new(),
            &files,
            None,
        )
        .unwrap()
    };
    // Downloaded by an earlier run.
    build();
    std::fs::write(dir.join("fresh.bin"), b"ffff").unwrap();

    let stage = build();

    assert_eq!(
        *stage.changed,
        ["changed.bin", "maps/moved.bin", "fresh.bin"]
            .map(String::from)
            .into_iter()
            .collect()
    );
    assert!(!dir.join("same.bin").exists());
    assert_eq!(
        std::fs::read(dir.join("changed.bin")).unwrap(),
        b"aaaa\0\0\0\0"
    );
    assert_eq!(std::fs::read(dir.join("maps/moved.bin")).unwrap(), b"gggg");
    assert_eq!(std::fs::read(dir.join("fresh.bin")).unwrap(), b"ffff");
    assert_eq!(
        std::fs::read(root.join("changed.bin")).unwrap(),
        b"aaaabbbb"
    );
    assert_eq!(stage.removed, ["gone.bin"]);
}

#[test]
fn a_path_old_depots_list_apart_is_staged() {
    let (steamapps, mut files) = update();
    // Another depot's override, which may be the one on disk.
    files.old.insert(0, file("same.bin", &[b"SSSS"]));

    let stage = downloaded(steamapps.path(), &files, 4);

    assert!(stage.changed.contains("same.bin"));
}

#[test]
fn only_the_recorded_build_is_current() {
    let steamapps = tempfile::tempdir().unwrap();
    let root = steamapps.path().join("common/Game");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("same.bin"), b"ssss").unwrap();
    let manifest_path = steamapps.path().join("appmanifest_10.acf");
    let recorded = acf(4, 100).replace(
        "\t\"StateFlags\"",
        "\t\"buildid\"\t\t\"7\"\n\t\"StateFlags\"",
    );
    std::fs::write(&manifest_path, recorded).unwrap();
    let mut maps = file("maps", &[]);
    maps.raw.flags = FLAG_DIRECTORY;
    std::fs::create_dir(root.join("maps")).unwrap();
    let build = |target, live: &[u8]| {
        std::fs::write(root.join("same.bin"), live).unwrap();
        let files = SwitchFiles {
            old: vec![file("same.bin", &[b"ssss"])],
            new: vec![file("same.bin", &[b"ssss"]), maps.clone()],
            ..Default::default()
        };
        Stage::build(
            steamapps.path().join("aurelia-staging/10"),
            root.clone(),
            manifest_path.clone(),
            ManifestSnapshot::read(&manifest_path),
            target,
            &files,
            None,
        )
        .unwrap()
    };

    assert!(build(vec![(11, 100)], b"ssss").current(Some("7")));
    assert!(!build(vec![(11, 100)], b"ssss").current(Some("8")));
    assert!(!build(vec![(11, 200)], b"ssss").current(Some("7")));
    // A file to repair.
    assert!(!build(vec![(11, 100)], b"s").current(Some("7")));
    // A folder to restore.
    std::fs::remove_dir(root.join("maps")).unwrap();
    assert!(!build(vec![(11, 100)], b"ssss").current(Some("7")));
}

#[test]
fn commit_refuses_once_steam_changed_the_game() {
    for change in ["updated", "updating", "downloading"] {
        let (steamapps, files) = update();
        let stage = downloaded(steamapps.path(), &files, 4);
        let manifest = steamapps.path().join("appmanifest_10.acf");
        match change {
            "updated" => std::fs::write(&manifest, acf(4, 200)).unwrap(),
            "updating" => std::fs::write(&manifest, acf(1028, 100)).unwrap(),
            _ => std::fs::create_dir_all(steamapps.path().join("downloading/10")).unwrap(),
        }

        let committed = stage.commit(&lease(), &[]);

        assert!(committed.is_err(), "{change}");
        let root = steamapps.path().join("common/Game");
        assert_eq!(
            std::fs::read(root.join("changed.bin")).unwrap(),
            b"aaaabbbb",
            "{change}"
        );
        // Kept for the next run.
        assert!(stage.dir.join("changed.bin").exists(), "{change}");
    }
}

#[test]
fn commit_goes_ahead_over_a_steam_update_unqueued_before_staging() {
    let (steamapps, files) = update();
    std::fs::create_dir_all(steamapps.path().join("downloading/10")).unwrap();
    let stage = downloaded(steamapps.path(), &files, 1540);
    // Steam flags the update as required, touching no file.
    let manifest = steamapps.path().join("appmanifest_10.acf");
    std::fs::write(&manifest, acf(1542, 100)).unwrap();

    stage.commit(&lease(), &[]).unwrap();

    let root = steamapps.path().join("common/Game");
    assert_eq!(
        std::fs::read(root.join("changed.bin")).unwrap(),
        b"aaaacccc"
    );
}

#[test]
fn stages_inside_an_install_are_kept_apart_per_app() {
    let root = tempfile::tempdir().unwrap();
    // A volume Aurelia can't tell, as on Windows.
    let manifest_path = root.path().join("unknown/appmanifest_10.acf");
    let dlc = location(&manifest_path, 11, root.path());
    assert_ne!(location(&manifest_path, 10, root.path()), dlc);

    let stage = Stage::build(
        dlc.clone(),
        root.path().to_path_buf(),
        manifest_path.clone(),
        ManifestSnapshot::read(&manifest_path),
        Vec::new(),
        &SwitchFiles::default(),
        None,
    )
    .unwrap();
    std::fs::create_dir_all(&dlc).unwrap();
    stage.discard();
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn unreadable_selections_skip_only_where_the_download_would() {
    let selection = |depot_id, required, pinned| ManifestSelection {
        app_id: 10,
        depot_id,
        manifest_id: 1,
        appinfo_vdf: String::new(),
        required,
        pinned,
    };
    let denied = |depot_id| {
        anyhow::Error::new(depots::DepotKeyError {
            depot_id,
            eresult: 15,
        })
    };
    let unreadable = HashMap::from([(12, denied(12)), (13, denied(13))]);
    let depots = |selections: &[ManifestSelection]| -> Vec<u32> {
        selections.iter().map(|s| s.depot_id).collect()
    };

    // A denied depot is skipped while required content is left.
    let mut selections = vec![selection(11, true, false), selection(12, true, false)];
    skip_unreadable(&mut selections, &unreadable, 10).unwrap();
    assert_eq!(depots(&selections), [11]);

    // Not once every required depot is denied.
    let mut selections = vec![selection(12, true, false), selection(14, false, false)];
    let err = skip_unreadable(&mut selections, &unreadable, 10).unwrap_err();
    assert_eq!(classify(&err).kind, ErrorKind::AccessDenied);

    // Nor when the user pinned it.
    let mut selections = vec![selection(11, true, false), selection(13, false, true)];
    assert!(skip_unreadable(&mut selections, &unreadable, 10).is_err());

    // Any other failure fails.
    let unreadable = HashMap::from([(12, anyhow!("timed out"))]);
    let mut selections = vec![selection(11, true, false), selection(12, false, false)];
    assert!(skip_unreadable(&mut selections, &unreadable, 10).is_err());
}

/// Depot 11 staged 100 to 200.
fn staged_for_200(steamapps: &Path, files: &SwitchFiles) -> Stage {
    std::fs::write(steamapps.join("appmanifest_10.acf"), acf(4, 100)).unwrap();
    staged_from_record(steamapps, files)
}

/// Staged from the current record, Steam running.
fn staged_from_record(steamapps: &Path, files: &SwitchFiles) -> Stage {
    let manifest_path = steamapps.join("appmanifest_10.acf");
    let mut stage = Stage::build(
        steamapps.join("aurelia-staging/10"),
        steamapps.join("common/Game"),
        manifest_path.clone(),
        ManifestSnapshot::read(&manifest_path),
        vec![(11, 200)],
        files,
        None,
    )
    .unwrap();
    stage.steam_running = || true;
    stage
}

#[test]
fn steam_finishing_an_update_is_a_takeover() {
    let (steamapps, files) = update();
    let stage = staged_for_200(steamapps.path(), &files);
    let manifest_path = steamapps.path().join("appmanifest_10.acf");
    assert_eq!(stage.steam_takeover(), None);
    std::fs::write(&manifest_path, acf(4, 200)).unwrap();
    assert_eq!(stage.steam_takeover(), Some(SteamTakeover::Installed));
    std::fs::write(&manifest_path, acf(4, 300)).unwrap();
    assert_eq!(stage.steam_takeover(), Some(SteamTakeover::InstalledOther));
}

#[test]
fn steam_downloading_is_a_takeover_but_unqueued_is_not() {
    let (steamapps, files) = update();
    let stage = staged_for_200(steamapps.path(), &files);
    let manifest_path = steamapps.path().join("appmanifest_10.acf");
    // Update-required alone changes nothing.
    std::fs::write(&manifest_path, acf(6, 100)).unwrap();
    assert_eq!(stage.steam_takeover(), None);
    // Queued or running.
    std::fs::write(&manifest_path, acf(1026, 100)).unwrap();
    assert_eq!(stage.steam_takeover(), Some(SteamTakeover::Downloading));
    std::fs::write(&manifest_path, acf(4 | 256, 100)).unwrap();
    assert_eq!(stage.steam_takeover(), Some(SteamTakeover::Downloading));
    // Removed from the queue.
    std::fs::write(&manifest_path, acf(1542, 100)).unwrap();
    assert_eq!(stage.steam_takeover(), None);
}

#[test]
fn a_closed_steams_download_record_is_no_takeover() {
    let (steamapps, files) = update();
    let mut stage = staged_for_200(steamapps.path(), &files);
    stage.steam_running = || false;
    let manifest_path = steamapps.path().join("appmanifest_10.acf");
    std::fs::write(&manifest_path, acf(1026, 100)).unwrap();
    assert_eq!(stage.steam_takeover(), None);
    assert!(stage::refuse_while(&manifest_path, "Game", || false).is_ok());
}

#[test]
fn cancelling_an_unqueued_steam_download_is_no_takeover() {
    let (steamapps, files) = update();
    let manifest_path = steamapps.path().join("appmanifest_10.acf");
    std::fs::write(&manifest_path, acf(1542, 100)).unwrap();
    let steam = steamapps.path().join("downloading/10");
    std::fs::create_dir_all(&steam).unwrap();
    let stage = staged_from_record(steamapps.path(), &files);
    // Steam drops its download.
    std::fs::remove_dir_all(&steam).unwrap();
    std::fs::write(&manifest_path, acf(4, 100)).unwrap();
    assert_eq!(stage.steam_takeover(), None);
}

#[test]
fn a_stale_steam_download_folder_blocks_nothing() {
    let (steamapps, _) = update();
    let manifest_path = steamapps.path().join("appmanifest_10.acf");
    std::fs::write(&manifest_path, acf(4, 100)).unwrap();
    std::fs::create_dir_all(steamapps.path().join("downloading/10")).unwrap();
    assert!(stage::refuse_while(&manifest_path, "Game", || true).is_ok());
    std::fs::write(&manifest_path, acf(1026, 100)).unwrap();
    let err = stage::refuse_while(&manifest_path, "Game", || true).unwrap_err();
    assert_eq!(classify(&err).kind, ErrorKind::SteamDownloading);
}

#[test]
fn stage_takes_files_steam_finished_downloading() {
    let (steamapps, files) = update();
    let steam = steamapps.path().join("downloading/10");
    std::fs::create_dir_all(&steam).unwrap();
    std::fs::write(steam.join("fresh.bin"), b"ffff").unwrap();
    // Preallocated, not yet written.
    std::fs::write(steam.join("changed.bin"), [0u8; 8]).unwrap();
    let stage = staged_for_200(steamapps.path(), &files);
    assert_eq!(std::fs::read(stage.dir.join("fresh.bin")).unwrap(), b"ffff");
    assert_ne!(
        std::fs::read(stage.dir.join("changed.bin")).unwrap(),
        [0u8; 8]
    );
    // Steam's copy stays.
    assert_eq!(std::fs::read(steam.join("fresh.bin")).unwrap(), b"ffff");
}

#[test]
fn no_room_copies_nothing_from_steam() {
    let (steamapps, files) = update();
    let steam = steamapps.path().join("downloading/10");
    std::fs::create_dir_all(&steam).unwrap();
    std::fs::write(steam.join("fresh.bin"), b"ffff").unwrap();
    let manifest_path = steamapps.path().join("appmanifest_10.acf");
    std::fs::write(&manifest_path, acf(4, 100)).unwrap();
    let dir = steamapps.path().join("aurelia-staging/10");
    let built = Stage::build(
        dir.clone(),
        steamapps.path().join("common/Game"),
        manifest_path.clone(),
        ManifestSnapshot::read(&manifest_path),
        vec![(11, 200)],
        &files,
        Some(0),
    );
    assert!(built.is_err());
    assert!(!dir.join("fresh.bin").exists());
}

#[test]
fn steam_toggling_other_depots_is_no_takeover() {
    let (steamapps, files) = update();
    let stage = staged_for_200(steamapps.path(), &files);
    let manifest_path = steamapps.path().join("appmanifest_10.acf");
    // A DLC depot appears; 11 stays.
    std::fs::write(&manifest_path, steam_record(4, &[(11, 100), (12, 500)])).unwrap();
    assert_eq!(stage.steam_takeover(), None);
}

/// App 10's appmanifest under `flags`.
fn steam_record(flags: u32, depots: &[(u32, u64)]) -> String {
    let depots: String = depots
        .iter()
        .map(|(d, m)| format!("\t\t\"{d}\"\n\t\t{{\n\t\t\t\"manifest\"\t\t\"{m}\"\n\t\t}}\n"))
        .collect();
    format!(
        "\"AppState\"\n{{\n\t\"appid\"\t\t\"10\"\n\t\"installdir\"\t\t\"Game\"\n\
         \t\"StateFlags\"\t\t\"{flags}\"\n\t\"InstalledDepots\"\n\t{{\n{depots}\t}}\n}}\n"
    )
}

/// Stage stamped for depots 11, 12.
fn stamped_stage(steamapps: &Path) -> (PathBuf, PathBuf) {
    std::fs::create_dir_all(steamapps.join("common/Game")).unwrap();
    let manifest_path = steamapps.join("appmanifest_10.acf");
    let dir = location(&manifest_path, 10, &steamapps.join("common/Game"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("big.bin"), b"staged").unwrap();
    std::fs::write(
        dir.with_extension("target"),
        format!("{:?}", vec![(11u32, 200u64), (12, 200)]),
    )
    .unwrap();
    (manifest_path, dir)
}

#[test]
fn stage_goes_once_steam_installed_its_build() {
    let steamapps = tempfile::tempdir().unwrap();
    let (manifest_path, dir) = stamped_stage(steamapps.path());
    std::fs::write(&manifest_path, steam_record(4, &[(11, 200), (12, 200)])).unwrap();
    assert!(stage::drop_stage_if_steam_installed(&manifest_path));
    assert!(!dir.exists());
    assert!(!dir.with_extension("target").exists());
}

#[test]
fn stage_stays_while_steam_only_partly_caught_up() {
    let steamapps = tempfile::tempdir().unwrap();
    let (manifest_path, dir) = stamped_stage(steamapps.path());
    // One depot behind.
    std::fs::write(&manifest_path, steam_record(4, &[(11, 200), (12, 100)])).unwrap();
    assert!(!stage::drop_stage_if_steam_installed(&manifest_path));
    // Still downloading.
    std::fs::write(&manifest_path, steam_record(1030, &[(11, 200), (12, 200)])).unwrap();
    assert!(!stage::drop_stage_if_steam_installed(&manifest_path));
    assert!(dir.join("big.bin").exists());
}

#[test]
fn stamps_read_back_as_pairs() {
    let stamp = format!(
        "{:?}",
        vec![
            (2694491u32, 4287748435545914155u64),
            (2694492, 4089744711399854023)
        ]
    );
    assert_eq!(
        stage::stamped_target(&stamp),
        vec![
            (2694491, 4287748435545914155),
            (2694492, 4089744711399854023)
        ]
    );
    assert!(stage::stamped_target("[(1, 2), (3").is_empty());
}

/// Depot to manifest map.
fn depots(pairs: &[(u64, u64)]) -> HashMap<u64, u64> {
    pairs.iter().copied().collect()
}

#[test]
fn a_stage_steam_outdated_goes() {
    // Staged 200; Steam went 200, then 300.
    let target = [(11, 200), (12, 200)];
    let installed = depots(&[(11, 300), (12, 300)]);
    let remote = depots(&[(11, 300), (12, 300)]);
    assert!(stage::stage_obsolete(
        &target,
        &installed,
        Some(&remote),
        true
    ));
}

#[test]
fn a_stage_its_update_still_needs_stays() {
    let target = [(11, 200)];
    let installed = depots(&[(11, 100)]);
    let remote = depots(&[(11, 200)]);
    assert!(!stage::stage_obsolete(
        &target,
        &installed,
        Some(&remote),
        true
    ));
    // Offline: unknown, so kept.
    assert!(!stage::stage_obsolete(&target, &installed, None, true));
}

#[test]
fn a_stage_for_a_depot_switch_stays() {
    // A language depot not installed yet.
    let target = [(13, 200)];
    let installed = depots(&[(11, 300)]);
    let remote = depots(&[(11, 300), (13, 200)]);
    assert!(!stage::stage_obsolete(
        &target,
        &installed,
        Some(&remote),
        true
    ));
}

#[test]
fn a_stopped_downgrade_stays_until_steam_updates() {
    let target = [(11, 50)];
    let installed = depots(&[(11, 300)]);
    let remote = depots(&[(11, 300)]);
    assert!(!stage::stage_obsolete(
        &target,
        &installed,
        Some(&remote),
        false
    ));
    assert!(stage::stage_obsolete(
        &target,
        &installed,
        Some(&remote),
        true
    ));
}

#[test]
fn an_unreadable_stamp_keeps_the_stage() {
    assert!(!stage::stage_obsolete(
        &[],
        &depots(&[(11, 300)]),
        None,
        true
    ));
}

#[tokio::test]
async fn offline_sweep_drops_only_installed_builds() {
    let library = tempfile::tempdir().unwrap();
    let steamapps = library.path().join("steamapps");
    let (manifest_path, dir) = stamped_stage(&steamapps);
    std::fs::write(&manifest_path, steam_record(4, &[(11, 300), (12, 300)])).unwrap();
    // One library listed twice.
    let roots = [library.path().to_path_buf(), library.path().join(".")];
    let found = stage::find_stages(&roots);
    assert_eq!(found.len(), 1);
    // Superseded, but no remote: kept.
    assert!(!stage::drop_stage_if_unneeded(None, &found[0]).await);
    std::fs::write(&manifest_path, steam_record(4, &[(11, 200), (12, 200)])).unwrap();
    assert!(stage::drop_stage_if_unneeded(None, &found[0]).await);
    assert!(!dir.exists());
}

#[test]
fn applying_waits_while_steam_downloads_the_game() {
    let (steamapps, _) = update();
    let manifest_path = steamapps.path().join("appmanifest_10.acf");
    std::fs::write(&manifest_path, acf(1026, 100)).unwrap();
    let err = stage::refuse_to_apply(&manifest_path, "Game is downloaded", || true).unwrap_err();
    assert_eq!(classify(&err).kind, ErrorKind::SteamDownloading);
    // Closed Steam downloads nothing.
    assert!(stage::refuse_to_apply(&manifest_path, "Game is downloaded", || false).is_ok());
    std::fs::write(&manifest_path, acf(4, 100)).unwrap();
    assert!(stage::refuse_to_apply(&manifest_path, "Game is downloaded", || true).is_ok());
}

#[tokio::test]
async fn a_stage_steam_uninstalled_goes() {
    let library = tempfile::tempdir().unwrap();
    // No appmanifest: Steam uninstalled the game.
    let dir = library.path().join("steamapps/aurelia-staging/10");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(dir.with_extension("old")).unwrap();
    std::fs::write(dir.with_extension("target"), "[(11, 200)]").unwrap();
    let found = stage::find_stages(&[library.path().to_path_buf()]);
    assert_eq!(found.len(), 1);
    assert!(stage::drop_stage_if_unneeded(None, &found[0]).await);
    assert!(!dir.exists());
    assert!(!dir.with_extension("old").exists());
    assert!(!dir.with_extension("target").exists());
}

#[test]
fn a_stage_crash_leftover_is_found_without_the_stage() {
    let library = tempfile::tempdir().unwrap();
    let staging = library.path().join("steamapps/aurelia-staging");
    std::fs::create_dir_all(staging.join("10.old")).unwrap();
    let found = stage::find_stages(&[library.path().to_path_buf()]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].app_id, 10);
}

#[test]
fn steam_records_cover_every_library_once() {
    let target = PathBuf::from("/a/steamapps/appmanifest_10.acf");
    let roots = [PathBuf::from("/a"), PathBuf::from("/b")];
    assert_eq!(
        stage::steam_records(&target, 10, &roots),
        vec![
            target.clone(),
            PathBuf::from("/b/steamapps/appmanifest_10.acf")
        ]
    );
}
