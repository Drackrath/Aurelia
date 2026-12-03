use super::super::*;
use super::platform_switch::file;
use super::stage::acf;
use crate::library::depot_browser::{FLAG_DIRECTORY, FLAG_EXECUTABLE};
use depot_files::ListedFile;
use platform_switch::SwitchFiles;
use stage::{ManifestSnapshot, Stage};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use steam_files::tests::hold::lease;

/// A build entry: a file of chunks, a folder, or a symlink to a target.
#[derive(Clone, Copy)]
enum E {
    F(&'static str, &'static [&'static [u8]]),
    /// An executable file.
    X(&'static str, &'static [&'static [u8]]),
    D(&'static str),
    L(&'static str, &'static str),
}

fn listed(build: &[E]) -> Vec<ListedFile> {
    build
        .iter()
        .map(|e| match *e {
            E::F(path, chunks) => file(path, chunks),
            E::X(path, chunks) => {
                let mut f = file(path, chunks);
                f.raw.flags = FLAG_EXECUTABLE;
                f
            }
            E::D(path) => {
                let mut f = file(path, &[]);
                f.raw.flags = FLAG_DIRECTORY;
                f
            }
            E::L(path, target) => {
                let mut f = file(path, &[]);
                f.raw.link_target = target.into();
                f
            }
        })
        .collect()
}

/// Lay `build` out at `root` as the download does: folders and links in
/// order, then the files `write` takes.
fn lay_out(root: &Path, build: &[E], write: impl Fn(&str) -> bool) {
    let at = |path: &str| {
        let at = root.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        at
    };
    for e in build {
        match *e {
            E::D(path) => std::fs::create_dir_all(at(path)).unwrap(),
            E::L(path, target) => {
                let at = at(path);
                let _ = std::fs::remove_file(&at);
                std::os::unix::fs::symlink(target, at).unwrap();
            }
            _ => {}
        }
    }
    for e in build {
        let (E::F(path, chunks) | E::X(path, chunks)) = *e else {
            continue;
        };
        if write(path) {
            let (at, bytes) = (at(path), chunks.concat());
            // The download never truncates an existing empty file.
            if !bytes.is_empty() || !at.is_file() {
                std::fs::write(&at, bytes).unwrap();
            }
            if let E::X(..) = e {
                std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }
}

#[derive(Debug, PartialEq)]
enum Node {
    /// Its bytes, and whether it is executable.
    File(Vec<u8>, bool),
    Dir,
    Link(PathBuf),
}

/// Every entry under `root`, without following links.
fn tree(root: &Path) -> BTreeMap<String, Node> {
    let mut out = BTreeMap::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            let node = if meta.is_symlink() {
                Node::Link(std::fs::read_link(&path).unwrap())
            } else if meta.is_dir() {
                todo.push(path);
                Node::Dir
            } else {
                let exec = meta.permissions().mode() & 0o111 != 0;
                Node::File(std::fs::read(&path).unwrap(), exec)
            };
            out.insert(rel, node);
        }
    }
    out
}

/// An update from `old` to `new`, and how its first run goes wrong.
#[derive(Default)]
struct Row {
    name: &'static str,
    old: &'static [E],
    new: &'static [E],
    /// The depot of these paths is skipped at download.
    skip: &'static str,
    /// The folder of the last file moved in is read-only.
    read_only: bool,
    /// In the install but no build, as a user leaves them.
    live: &'static [E],
    /// Refused on every run, with the install left alone.
    refused: bool,
    /// Left in the stage by an earlier run for another build.
    staged: &'static [E],
    /// Left beside the stage by a commit that died.
    aside: &'static [E],
    /// The only files staged, when set.
    fetched: &'static [&'static str],
}

/// Stage, download and commit each row's update, then check the install is
/// what a fresh install of the new build lays out, and nothing else changed.
#[test]
fn stage_converges_on_the_new_build() {
    use E::*;
    let rows = [
        Row {
            name: "changed, moved, added and removed",
            old: &[
                F("same", &[b"ssss"]),
                F("changed", &[b"aaaa", b"bbbb"]),
                F("gone", &[b"gggg"]),
            ],
            new: &[
                F("same", &[b"ssss"]),
                F("changed", &[b"aaaa", b"cccc"]),
                F("maps/moved", &[b"gggg"]),
                F("fresh", &[b"ffff"]),
                F("empty", &[]),
            ],
            ..Default::default()
        },
        Row {
            name: "a file two depots share",
            old: &[F("a", &[b"aaaa"])],
            new: &[F("a", &[b"bbbb"]), F("a", &[b"bbbb"])],
            ..Default::default()
        },
        Row {
            name: "file to link and back",
            old: &[
                F("lib.so", &[b"elf0"]),
                L("run", "lib.so"),
                F("lib.so.1", &[b"elf1"]),
            ],
            new: &[
                L("lib.so", "lib.so.1"),
                F("lib.so.1", &[b"elf1"]),
                F("run", &[b"#!sh"]),
            ],
            ..Default::default()
        },
        Row {
            name: "folder to link",
            old: &[D("assets"), F("assets/a", &[b"aaaa"])],
            new: &[D("v2"), F("v2/a", &[b"aaaa"]), L("assets", "v2")],
            ..Default::default()
        },
        Row {
            name: "a link retargeted to a new folder",
            old: &[D("v1"), F("v1/game.dat", &[b"aaaa"]), L("current", "v1")],
            new: &[D("v2"), F("v2/game.dat", &[b"bbbb"]), L("current", "v2")],
            ..Default::default()
        },
        Row {
            name: "a depot skipped at download",
            old: &[F("base", &[b"bbbb"]), F("dlc/extra", &[b"aaaa", b"bbbb"])],
            new: &[F("base", &[b"cccc"]), F("dlc/extra", &[b"aaaa", b"cccc"])],
            skip: "dlc/",
            ..Default::default()
        },
        Row {
            name: "a path through ./",
            old: &[F("bin/game", &[b"aaaa"])],
            new: &[F("./bin/game", &[b"bbbb"])],
            ..Default::default()
        },
        Row {
            name: "a move that fails midway",
            old: &[
                F("a/x", &[b"aaaa"]),
                F("b/x", &[b"bbbb"]),
                F("c/x", &[b"cccc"]),
            ],
            new: &[
                F("a/x", &[b"AAAA"]),
                F("b/x", &[b"BBBB"]),
                F("c/x", &[b"CCCC"]),
            ],
            read_only: true,
            ..Default::default()
        },
        Row {
            name: "a link over a folder holding the user's files",
            // Each kind of step a commit takes, before the link fails.
            old: &[F("gone/x", &[b"gggg"]), F("d", &[b"dddd"]), D("cache")],
            new: &[D("d"), F("cache", &[b"cccc"]), L("saves", "cloud")],
            live: &[F("saves/slot", &[b"ssss"])],
            refused: true,
            ..Default::default()
        },
        Row {
            name: "file or link to folder",
            old: &[
                F("a", &[b"aaaa"]),
                L("b", "v1"),
                D("v1"),
                F("v1/x", &[b"xxxx"]),
                L("c", "v2"),
                D("v2"),
                F("v2/y", &[b"yyyy"]),
            ],
            // `c` has no folder entry.
            new: &[
                D("a"),
                F("a/x", &[b"xxxx"]),
                D("b"),
                F("b/x", &[b"xxxx"]),
                F("c/y", &[b"yyyy"]),
            ],
            ..Default::default()
        },
        Row {
            name: "empty folder to file or link, or dropped",
            old: &[D("cache"), D("lib"), D("tmp/logs")],
            new: &[F("cache", &[b"cccc"]), L("lib", "cache")],
            ..Default::default()
        },
        Row {
            name: "a link the user made out of the install",
            old: &[F("data/config", &[b"aaaa"])],
            new: &[F("data/config", &[b"bbbb"])],
            live: &[L("data", "../../outside")],
            refused: true,
            ..Default::default()
        },
        Row {
            name: "an old file behind a link the user made out of the install",
            old: &[D("data"), F("data/obsolete", &[b"oooo"])],
            new: &[D("data")],
            live: &[L("data", "../../outside")],
            ..Default::default()
        },
        Row {
            name: "a link the new build makes a folder, with an old file behind it",
            old: &[F("a/obsolete", &[b"oooo"])],
            new: &[D("a"), D("b")],
            live: &[D("b"), L("a", "b")],
            ..Default::default()
        },
        Row {
            name: "a folder a dead commit set aside where this one sets a file",
            old: &[F("a", &[b"aaaa"])],
            new: &[F("a", &[b"bbbb"])],
            aside: &[D("0")],
            ..Default::default()
        },
        Row {
            name: "a stage left for another build",
            old: &[F("a", &[b"aaaa"])],
            new: &[
                F("a", &[b"aaaa"]),
                F("marker", &[]),
                F("assets", &[b"ssss"]),
            ],
            staged: &[F("marker", &[b"mmmm"]), D("assets")],
            ..Default::default()
        },
        Row {
            name: "an old build whose listing is unread",
            live: &[F("same", &[b"ssss"]), F("changed", &[b"aaaa"])],
            new: &[F("same", &[b"ssss"]), F("changed", &[b"bbbb"])],
            fetched: &["changed"],
            ..Default::default()
        },
        Row {
            name: "unchanged bytes made executable",
            old: &[F("run", &[b"#!sh"]), X("tool", &[b"elf0"])],
            new: &[X("run", &[b"#!sh"]), X("tool", &[b"elf0"])],
            fetched: &["run"],
            ..Default::default()
        },
        Row {
            name: "a game file named like the stage's stamp",
            old: &[F("a", &[b"aaaa"])],
            new: &[F("a", &[b"aaaa"]), F(".aurelia-target", &[])],
            ..Default::default()
        },
    ];
    for row in &rows {
        let steamapps = tempfile::tempdir().unwrap();
        let fresh = tempfile::tempdir().unwrap();
        let root = steamapps.path().join("common/Game");
        std::fs::create_dir_all(steamapps.path().join("outside")).unwrap();
        lay_out(&root, row.live, |_| true);
        lay_out(&root, row.old, |_| true);
        lay_out(fresh.path(), row.new, |_| true);
        let old = tree(&root);
        let manifest_path = steamapps.path().join("appmanifest_10.acf");
        std::fs::write(&manifest_path, acf(4, 100)).unwrap();
        let outside = || {
            let mut all = tree(steamapps.path());
            all.retain(|path, _| !path.starts_with("common/Game"));
            all
        };
        let before = outside();
        let files = SwitchFiles {
            old: listed(row.old),
            new: listed(row.new),
            // What no listing names may be an unread old build's.
            old_unread: !row.live.is_empty(),
            ..Default::default()
        };

        let dir = steamapps.path().join("aurelia-staging/10");
        if !row.staged.is_empty() {
            lay_out(&dir, row.staged, |_| true);
        }
        lay_out(&dir.with_extension("old"), row.aside, |_| true);
        // Each failure converges on the rerun.
        for rerun in [false, true] {
            let stage = Stage::build(
                dir.clone(),
                root.clone(),
                manifest_path.clone(),
                ManifestSnapshot::read(&manifest_path),
                vec![(11, 1), (12, 1)],
                &files,
                None,
            )
            .unwrap();
            if !row.fetched.is_empty() && !rerun {
                let mut fetched: Vec<_> = stage.changed.iter().collect();
                fetched.sort();
                assert_eq!(fetched, row.fetched, "{}", row.name);
            }
            let skipped = |path: &str| !rerun && !row.skip.is_empty() && path.starts_with(row.skip);
            lay_out(&stage.dir, row.new, |path| {
                stage.changed.contains(path) && !skipped(path)
            });
            // Depot 12 holds the skipped paths.
            let downloaded: Vec<_> = [(11, 1, 0), (12, 1, 0)]
                .into_iter()
                .filter(|&(depot, ..)| depot == 11 || !skipped(row.skip))
                .collect();
            // Commit moves files in the set's order.
            let last = stage.changed.iter().last().map(|path| root.join(path));
            let locked = last
                .as_deref()
                .and_then(Path::parent)
                .filter(|_| row.read_only && !rerun);
            let chmod = |mode| {
                if let Some(dir) = locked {
                    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
                }
            };
            let staged = tree(&stage.dir);
            chmod(0o555);
            let committed = stage.commit(&lease(), &downloaded);
            chmod(0o755);
            // A failure puts everything back, ready for the rerun.
            if committed.is_err() {
                assert_eq!(tree(&root), old, "{}", row.name);
                assert_eq!(tree(&stage.dir), staged, "{}", row.name);
            }
            match committed {
                Ok(()) => {
                    assert!(!row.refused, "{}", row.name);
                    stage.discard();
                    break;
                }
                Err(e) if rerun => {
                    assert!(row.refused, "{}: {e:#}", row.name);
                    stage.discard();
                }
                Err(e) => {
                    let fails = !row.skip.is_empty() || row.read_only || row.refused;
                    assert!(fails, "{}: {e:#}", row.name);
                }
            }
        }

        let want = if row.refused { old } else { tree(fresh.path()) };
        assert_eq!(tree(&root), want, "{}", row.name);
        assert_eq!(outside(), before, "{}", row.name);
    }
}
