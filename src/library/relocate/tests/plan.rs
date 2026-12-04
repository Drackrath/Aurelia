use super::super::plan::*;
use super::super::*;
use std::path::{Path, PathBuf};

const APP: u32 = 620;

/// Temp libraries: `main`, `src`, `dst`.
struct Libs {
    _tmp: tempfile::TempDir,
    main: PathBuf,
    src: PathBuf,
    dst: PathBuf,
}

impl Libs {
    /// Game installed in `home` ("main"/"src").
    fn new(home: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let lib = |name: &str| {
            let root = tmp.path().join(name);
            std::fs::create_dir_all(root.join("steamapps")).unwrap();
            root.canonicalize().unwrap()
        };
        let libs = Self {
            main: lib("main"),
            src: lib("src"),
            dst: lib("dst"),
            _tmp: tmp,
        };
        let steamapps = libs.root(home).join("steamapps");
        std::fs::create_dir_all(steamapps.join("common/Game/bin")).unwrap();
        std::fs::write(steamapps.join("common/Game/bin/game"), vec![1u8; 100]).unwrap();
        std::fs::write(steamapps.join(format!("appmanifest_{APP}.acf")), "acf").unwrap();
        libs
    }

    fn root(&self, name: &str) -> &Path {
        match name {
            "main" => &self.main,
            "src" => &self.src,
            _ => &self.dst,
        }
    }

    fn compat(&self, name: &str) -> PathBuf {
        crate::core::paths::compat_data_dir(self.root(name), APP)
    }

    /// Create a prefix with one link.
    fn add_prefix(&self, name: &str) {
        let pfx = self.compat(name).join("pfx");
        std::fs::create_dir_all(pfx.join("drive_c")).unwrap();
        std::fs::write(pfx.join("drive_c/save.dat"), vec![2u8; 50]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("drive_c", pfx.join("c:")).unwrap();
    }

    fn plan(
        &self,
        home: &str,
        prefix_dir: Option<&Path>,
        no_links: &[&str],
    ) -> anyhow::Result<MovePlan> {
        let manifest = self
            .root(home)
            .join("steamapps")
            .join(format!("appmanifest_{APP}.acf"));
        let bad: Vec<&Path> = no_links.iter().map(|n| self.root(n)).collect();
        plan_move(
            &MoveRequest {
                appid: APP,
                src_manifest: &manifest,
                installdir: "Game",
                dest_library: &self.dst,
                main_library: &self.main,
                prefix_dir,
                dest_registered: true,
                unify: None,
            },
            &|lib| !bad.contains(&lib),
        )
    }
}

#[test]
fn normal_move_carries_the_prefix_along() {
    let libs = Libs::new("src");
    libs.add_prefix("src");

    let plan = libs.plan("src", None, &[]).unwrap();
    assert!(plan.warnings.is_empty());
    assert_eq!(plan.prefix_dir, PrefixDirChange::Keep);
    assert_eq!(plan.steps.len(), 2);
    assert!(plan.steps.iter().all(|s| s.links == LinkMode::Keep));

    let mut last = 0;
    execute(&plan, |done, _| last = done).unwrap();
    assert_eq!(last, plan.total_bytes);
    assert!(libs.dst.join("steamapps/common/Game/bin/game").exists());
    assert!(libs.compat("dst").join("pfx/drive_c/save.dat").exists());
    assert!(!libs.src.join("steamapps/common/Game").exists());
    assert!(!libs.compat("src").exists());
    assert!(
        libs.dst
            .join(format!("steamapps/appmanifest_{APP}.acf"))
            .exists()
    );
    assert!(
        !libs
            .src
            .join(format!("steamapps/appmanifest_{APP}.acf"))
            .exists()
    );
}

#[cfg(unix)]
#[test]
fn symlinkless_destination_sends_prefix_to_main_library() {
    let libs = Libs::new("src");
    libs.add_prefix("src");
    let game = libs.src.join("steamapps/common/Game");
    std::os::unix::fs::symlink("bin/game", game.join("launcher")).unwrap();
    std::os::unix::fs::symlink("gone", game.join("dangling")).unwrap();

    let plan = libs.plan("src", None, &["dst"]).unwrap();
    assert_eq!((plan.links_copied, plan.links_skipped), (1, 1));
    assert_eq!(plan.prefix_dir, PrefixDirChange::Keep);
    assert_eq!(plan.prefix_path.as_deref(), Some(&*libs.compat("main")));
    assert_eq!(plan.warnings.len(), 1);
    let warning = &plan.warnings[0];
    assert!(warning.contains("cannot hold symlinks"), "{warning}");
    assert!(warning.contains("main library"), "{warning}");
    assert!(warning.contains("1 symlink(s)"), "{warning}");

    // Same-volume renames skip the copy.
    assert_eq!(plan.steps[0].links, LinkMode::Materialize);
    assert_eq!(plan.steps[1].links, LinkMode::Keep);

    execute(&plan, |_, _| {}).unwrap();
    assert!(libs.dst.join("steamapps/common/Game/bin/game").exists());
    // Prefix keeps its links, in main.
    let pfx = libs.compat("main").join("pfx");
    assert_eq!(
        std::fs::read_link(pfx.join("c:")).unwrap(),
        Path::new("drive_c")
    );
    assert!(!libs.compat("src").exists());
    assert!(!libs.compat("dst").exists());

    // Launch resolves the same place.
    let resolved =
        crate::core::paths::prefix_library_root(&libs.dst, &libs.main, |lib| lib != libs.dst);
    assert_eq!(resolved, libs.main);
}

#[test]
fn prefix_already_in_main_library_stays_put() {
    let libs = Libs::new("main");
    libs.add_prefix("main");

    let plan = libs.plan("main", None, &["dst"]).unwrap();
    assert_eq!(plan.steps.len(), 1, "only the game files move");
    assert_eq!(plan.steps[0].links, LinkMode::Materialize);
    assert_eq!(plan.prefix_dir, PrefixDirChange::Keep);

    execute(&plan, |_, _| {}).unwrap();
    assert!(libs.compat("main").join("pfx/drive_c/save.dat").exists());
}

#[test]
fn moving_back_brings_the_prefix_home() {
    // Game on "exFAT" src, prefix in main.
    let libs = Libs::new("src");
    libs.add_prefix("main");

    let plan = libs.plan("src", None, &["src"]).unwrap();
    assert!(plan.warnings.is_empty());
    assert_eq!(plan.steps.len(), 2);

    execute(&plan, |_, _| {}).unwrap();
    assert!(libs.compat("dst").join("pfx/drive_c/save.dat").exists());
    assert!(!libs.compat("main").exists());
}

#[test]
fn main_without_symlinks_pins_prefix_in_place() {
    let libs = Libs::new("src");
    libs.add_prefix("src");

    let plan = libs.plan("src", None, &["dst", "main"]).unwrap();
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.prefix_dir, PrefixDirChange::Set(libs.compat("src")));
    assert!(plan.warnings[0].contains("either"), "{}", plan.warnings[0]);

    // Moving on later releases the pin.
    let pinned = libs.compat("src");
    let back = libs.plan("src", Some(&pinned), &[]).unwrap();
    assert_eq!(back.prefix_dir, PrefixDirChange::Clear);
    assert_eq!(back.steps.len(), 2);
}

#[test]
fn custom_prefix_dir_is_left_alone() {
    let libs = Libs::new("src");
    libs.add_prefix("src");
    let custom = libs.main.join("my-prefix");

    let plan = libs.plan("src", Some(&custom), &["dst"]).unwrap();
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.prefix_dir, PrefixDirChange::Keep);
    assert_eq!(plan.prefix_path.as_deref(), Some(&*custom));
}

#[test]
fn bad_destinations_are_refused_before_anything_moves() {
    let libs = Libs::new("src");
    libs.add_prefix("src");

    // Occupied prefix slot.
    std::fs::create_dir_all(libs.compat("dst")).unwrap();
    let err = libs.plan("src", None, &[]).unwrap_err().to_string();
    assert!(err.contains("already exists"), "{err}");
    std::fs::remove_dir_all(libs.compat("dst")).unwrap();

    // Occupied game folder.
    std::fs::create_dir_all(libs.dst.join("steamapps/common/Game")).unwrap();
    let err = libs.plan("src", None, &[]).unwrap_err().to_string();
    assert!(err.contains("already exists"), "{err}");

    // Not a library.
    std::fs::remove_dir_all(libs.dst.join("steamapps")).unwrap();
    let err = libs.plan("src", None, &[]).unwrap_err().to_string();
    assert!(err.contains("not a Steam library"), "{err}");

    assert!(libs.src.join("steamapps/common/Game/bin/game").exists());
    assert!(libs.compat("src").exists());
}

#[test]
fn failed_step_restores_the_original_layout() {
    let libs = Libs::new("src");
    libs.add_prefix("src");
    let mut plan = libs.plan("src", None, &[]).unwrap();
    // Sabotage the prefix step.
    plan.steps[1].src = libs.src.join("absent");

    assert!(execute(&plan, |_, _| {}).is_err());
    assert!(libs.src.join("steamapps/common/Game/bin/game").exists());
    assert!(!libs.dst.join("steamapps/common/Game").exists());
    assert!(
        libs.src
            .join(format!("steamapps/appmanifest_{APP}.acf"))
            .exists()
    );
    assert!(
        !libs
            .dst
            .join(format!("steamapps/appmanifest_{APP}.acf"))
            .exists()
    );
}

#[cfg(unix)]
#[test]
fn main_library_reached_through_a_symlink_is_the_same_library() {
    // Like `~/.steam/steam` -> `~/.local/share/Steam`.
    let libs = Libs::new("main");
    libs.add_prefix("main");
    let alias = libs.main.parent().unwrap().join("alias");
    std::os::unix::fs::symlink(&libs.main, &alias).unwrap();
    let manifest = libs.main.join(format!("steamapps/appmanifest_{APP}.acf"));
    let request = |dest: &Path| {
        plan_move(
            &MoveRequest {
                appid: APP,
                src_manifest: &manifest,
                installdir: "Game",
                dest_library: dest,
                main_library: &alias,
                prefix_dir: None,
                dest_registered: true,
                unify: None,
            },
            &|lib| lib != libs.dst,
        )
    };

    // Prefix is already home: no conflict.
    let plan = request(&libs.dst).unwrap();
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.prefix_path.as_deref(), Some(&*libs.compat("main")));

    // The alias is not another library.
    let err = request(&alias).unwrap_err().to_string();
    assert!(err.contains("already in"), "{err}");
}

/// A second complete install in `dst`.
fn add_duplicate(libs: &Libs, build: u32) {
    let steamapps = libs.dst.join("steamapps");
    std::fs::create_dir_all(steamapps.join("common/Other Dir")).unwrap();
    std::fs::write(steamapps.join("common/Other Dir/game"), vec![3u8; 70]).unwrap();
    let acf = format!(
        "\"AppState\"\n{{\n\t\"appid\"\t\t\"{APP}\"\n\t\"StateFlags\"\t\t\"4\"\n\
         \t\"installdir\"\t\t\"Other Dir\"\n\t\"buildid\"\t\t\"{build}\"\n}}\n"
    );
    std::fs::write(steamapps.join(format!("appmanifest_{APP}.acf")), acf).unwrap();
}

fn unify_plan(libs: &Libs) -> anyhow::Result<MovePlan> {
    unify_with(libs, Unify::Destination)
}

fn unify_with(libs: &Libs, unify: Unify) -> anyhow::Result<MovePlan> {
    let manifest = libs.src.join(format!("steamapps/appmanifest_{APP}.acf"));
    plan_move(
        &MoveRequest {
            appid: APP,
            src_manifest: &manifest,
            installdir: "Game",
            dest_library: &libs.dst,
            main_library: &libs.main,
            prefix_dir: None,
            dest_registered: true,
            unify: Some(unify),
        },
        &|_| true,
    )
}

#[test]
fn duplicate_install_is_refused_unless_unifying() {
    let libs = Libs::new("src");
    add_duplicate(&libs, 7);

    let err = libs.plan("src", None, &[]).unwrap_err();
    assert_eq!(
        crate::core::error::classify(&err).kind,
        crate::core::error::ErrorKind::AlreadyInstalled
    );
    let err = err.to_string();
    assert!(err.contains("already installed in"), "{err}");
    assert!(err.contains("--unify"), "{err}");
    assert!(libs.src.join("steamapps/common/Game/bin/game").exists());
}

#[test]
fn unify_keeps_the_destination_copy_and_deletes_ours() {
    let libs = Libs::new("src");
    libs.add_prefix("src");
    add_duplicate(&libs, 7);

    let plan = unify_plan(&libs).unwrap();
    assert_eq!(plan.steps.len(), 1, "only the prefix moves");
    // Source manifest has no build id.
    assert!(plan.warnings[0].contains("build 7"), "{:?}", plan.warnings);

    execute(&plan, |_, _| {}).unwrap();
    let kept = libs.dst.join("steamapps");
    assert_eq!(
        std::fs::read(kept.join("common/Other Dir/game"))
            .unwrap()
            .len(),
        70
    );
    let manifest = std::fs::read_to_string(kept.join(format!("appmanifest_{APP}.acf"))).unwrap();
    assert!(manifest.contains("Other Dir"), "kept manifest untouched");
    assert!(!libs.src.join("steamapps/common/Game").exists());
    assert!(
        !libs
            .src
            .join(format!("steamapps/appmanifest_{APP}.acf"))
            .exists()
    );
    assert!(libs.compat("dst").join("pfx/drive_c/save.dat").exists());
}

#[test]
fn unify_leaves_both_prefixes_when_each_copy_has_one() {
    let libs = Libs::new("src");
    libs.add_prefix("src");
    libs.add_prefix("dst");
    add_duplicate(&libs, 0);

    let plan = unify_plan(&libs).unwrap();
    assert!(plan.steps.is_empty());
    assert!(plan.warnings.iter().any(|w| w.contains("left untouched")));

    execute(&plan, |_, _| {}).unwrap();
    assert!(libs.compat("src").exists());
    assert!(libs.compat("dst").exists());
}

#[test]
fn unify_refuses_an_incomplete_destination_copy() {
    let libs = Libs::new("src");
    add_duplicate(&libs, 7);
    std::fs::remove_dir_all(libs.dst.join("steamapps/common/Other Dir")).unwrap();

    let err = unify_plan(&libs).unwrap_err().to_string();
    assert!(err.contains("incomplete"), "{err}");
    assert!(libs.src.join("steamapps/common/Game/bin/game").exists());
}

#[test]
fn unify_to_source_replaces_the_destination_copy() {
    let libs = Libs::new("src");
    libs.add_prefix("src");
    add_duplicate(&libs, 7);

    let plan = unify_with(&libs, Unify::Source).unwrap();
    assert_eq!(plan.steps.len(), 2, "game and prefix move");
    assert!(plan.discard_source.is_none());

    execute(&plan, |_, _| {}).unwrap();
    let steamapps = libs.dst.join("steamapps");
    assert_eq!(
        std::fs::read(steamapps.join("common/Game/bin/game"))
            .unwrap()
            .len(),
        100
    );
    assert!(!steamapps.join("common/Other Dir").exists());
    let manifest =
        std::fs::read_to_string(steamapps.join(format!("appmanifest_{APP}.acf"))).unwrap();
    assert_eq!(manifest, "acf", "our manifest replaced theirs");
    // No backups left behind.
    let leftovers: Vec<_> = walkdir::WalkDir::new(&libs.dst)
        .into_iter()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("aurelia-replaced"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    assert!(!libs.src.join("steamapps/common/Game").exists());
}

#[test]
fn failed_unify_to_source_restores_the_destination_copy() {
    let libs = Libs::new("src");
    libs.add_prefix("src");
    add_duplicate(&libs, 7);
    let mut plan = unify_with(&libs, Unify::Source).unwrap();
    plan.steps[1].src = libs.src.join("absent");

    assert!(execute(&plan, |_, _| {}).is_err());
    let steamapps = libs.dst.join("steamapps");
    assert_eq!(
        std::fs::read(steamapps.join("common/Other Dir/game"))
            .unwrap()
            .len(),
        70
    );
    let manifest =
        std::fs::read_to_string(steamapps.join(format!("appmanifest_{APP}.acf"))).unwrap();
    assert!(manifest.contains("Other Dir"));
    assert!(!steamapps.join("common/Game").exists());
    assert!(libs.src.join("steamapps/common/Game/bin/game").exists());
}
