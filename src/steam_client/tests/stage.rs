use super::super::*;
use super::platform_switch::file;
use platform_switch::SwitchFiles;
use stage::{ManifestSnapshot, Stage, skip_unreadable};
use steam_files::tests::hold::lease;

/// An install of `same.bin`, `changed.bin` and `gone.bin` in `common/Game`, and
/// an update that changes `changed.bin`, moves `gone.bin` to `maps/moved.bin`
/// and adds `fresh.bin`.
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

fn acf(flags: u32, manifest: u64) -> String {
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
    // Downloaded by an earlier run.
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fresh.bin"), b"ffff").unwrap();

    let manifest_path = steamapps.path().join("appmanifest_10.acf");
    let base = ManifestSnapshot::read(&manifest_path);
    let stage = Stage::build(dir.clone(), root.clone(), manifest_path, base, &files, None).unwrap();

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
fn commit_moves_changed_files_in_and_deletes_old_ones() {
    let (steamapps, files) = update();
    let root = steamapps.path().join("common/Game");
    let stage = downloaded(steamapps.path(), &files, 4);

    stage.commit(&lease()).unwrap();
    stage.discard();

    for (path, content) in [
        ("same.bin", &b"ssss"[..]),
        ("changed.bin", b"aaaacccc"),
        ("maps/moved.bin", b"gggg"),
        ("fresh.bin", b"ffff"),
    ] {
        assert_eq!(std::fs::read(root.join(path)).unwrap(), content, "{path}");
    }
    assert!(!root.join("gone.bin").exists());
    assert!(!steamapps.path().join("aurelia-staging").exists());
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

        let committed = stage.commit(&lease());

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
fn commit_goes_ahead_over_a_steam_update_paused_before_staging() {
    let (steamapps, files) = update();
    std::fs::create_dir_all(steamapps.path().join("downloading/10")).unwrap();
    let stage = downloaded(steamapps.path(), &files, 1540);
    // Steam flags the update as required, touching no file.
    let manifest = steamapps.path().join("appmanifest_10.acf");
    std::fs::write(&manifest, acf(1542, 100)).unwrap();

    stage.commit(&lease()).unwrap();

    let root = steamapps.path().join("common/Game");
    assert_eq!(
        std::fs::read(root.join("changed.bin")).unwrap(),
        b"aaaacccc"
    );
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
    assert!(skip_unreadable(&mut selections, &unreadable, 10).is_err());

    // Nor when the user pinned it.
    let mut selections = vec![selection(11, true, false), selection(13, false, true)];
    assert!(skip_unreadable(&mut selections, &unreadable, 10).is_err());

    // Any other failure fails.
    let unreadable = HashMap::from([(12, anyhow!("timed out"))]);
    let mut selections = vec![selection(11, true, false), selection(12, false, false)];
    assert!(skip_unreadable(&mut selections, &unreadable, 10).is_err());
}
