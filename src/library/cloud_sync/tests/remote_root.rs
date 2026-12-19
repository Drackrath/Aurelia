use super::super::*;

#[test]
fn remote_files_only_when_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("remote");
    std::fs::create_dir_all(root.join("saves")).unwrap();
    std::fs::write(root.join("saves/slot1.sav"), b"x").unwrap();
    std::fs::write(root.join("cfg.ini"), b"y").unwrap();
    std::fs::write(root.join("cfg.ini.aurelia-tmp"), b"z").unwrap();
    let resolver = CloudPathResolver::new(root.clone(), None);
    assert!(resolver.remote_files().is_empty());
    let mut found = resolver.with_remote_uploads(true).remote_files();
    found.sort();
    assert_eq!(
        found,
        vec![
            ("cfg.ini".to_string(), root.join("cfg.ini")),
            ("saves/slot1.sav".to_string(), root.join("saves/slot1.sav")),
        ]
    );
}

#[cfg(unix)]
#[test]
fn remote_files_skip_symlinks() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("remote");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("real.sav"), b"x").unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret"), b"s").unwrap();
    symlink(outside.join("secret"), root.join("link.sav")).unwrap();
    symlink(&outside, root.join("dir")).unwrap();
    let found = CloudPathResolver::new(root.clone(), None)
        .with_remote_uploads(true)
        .remote_files();
    assert_eq!(found, vec![("real.sav".to_string(), root.join("real.sav"))]);
}

/// Downloads stay inside.
#[cfg(unix)]
#[test]
fn remote_root_paths_refuse_links() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("remote");
    std::fs::create_dir_all(&root).unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    symlink(&outside, root.join("saves")).unwrap();
    symlink(outside.join("victim"), root.join("cfg.ini")).unwrap();
    let resolver = CloudPathResolver::new(root.clone(), None);
    for name in ["saves/slot1.sav", "cfg.ini"] {
        let err = resolver.resolve(name).unwrap_err();
        assert!(format!("{err:#}").contains("symlink"), "{name}: {err:#}");
    }
    assert_eq!(resolver.resolve("new.sav").unwrap(), root.join("new.sav"));
    assert!(resolver.is_remote(&root.join("new.sav")));
    assert!(!resolver.is_remote(&outside.join("x")));
    assert_eq!(
        first_link_below(&root, &root.join("saves/slot1.sav")),
        Some(root.join("saves"))
    );
    assert_eq!(first_link_below(&root, &root.join("new.sav")), None);
}

#[cfg(unix)]
#[test]
fn fresh_writes_never_follow_links() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let victim = dir.path().join("victim");
    std::fs::write(&victim, b"keep").unwrap();
    // Link at the target: replaced.
    let target = dir.path().join("save.sav");
    symlink(&victim, &target).unwrap();
    write_fresh(&target, b"data").unwrap();
    assert!(
        !std::fs::symlink_metadata(&target)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"data");
    // Planted temp link: not followed.
    let other = dir.path().join("other.sav");
    symlink(&victim, dir.path().join("other.sav.aurelia-tmp")).unwrap();
    write_fresh(&other, b"x").unwrap();
    assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
    assert_eq!(std::fs::read(&other).unwrap(), b"x");
}

/// Swap after resolve.
#[cfg(unix)]
#[cfg(unix)]
#[test]
fn link_swapped_in_after_resolve_is_not_followed() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("remote");
    std::fs::create_dir_all(root.join("saves")).unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let resolver = CloudPathResolver::new(root.clone(), None);
    let path = resolver.resolve("saves/s.sav").unwrap();
    // Swap the dir for a link.
    std::fs::remove_dir(root.join("saves")).unwrap();
    symlink(&outside, root.join("saves")).unwrap();
    let strict = resolver.strict_root(&path).unwrap();
    assert!(write_under(&strict, &path, b"data").is_err());
    assert!(!outside.join("s.sav").exists());
    assert!(!outside.join("s.sav.aurelia-tmp").exists());
}

#[cfg(unix)]
#[cfg(unix)]
#[test]
fn write_under_creates_dirs_and_replaces_links() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("remote");
    // Root created when missing.
    write_under(&root, &root.join("a/b/c.sav"), b"one").unwrap();
    assert_eq!(std::fs::read(root.join("a/b/c.sav")).unwrap(), b"one");
    // Final link replaced, temp link ignored.
    let victim = dir.path().join("victim");
    std::fs::write(&victim, b"keep").unwrap();
    symlink(&victim, root.join("a/b/d.sav")).unwrap();
    symlink(&victim, root.join("a/b/e.sav.aurelia-tmp")).unwrap();
    write_under(&root, &root.join("a/b/d.sav"), b"two").unwrap();
    write_under(&root, &root.join("a/b/e.sav"), b"three").unwrap();
    assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
    assert!(
        !std::fs::symlink_metadata(root.join("a/b/d.sav"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(std::fs::read(root.join("a/b/e.sav")).unwrap(), b"three");
    // Outside the root: refused.
    assert!(write_under(&root, &dir.path().join("x.sav"), b"x").is_err());
}

#[test]
fn game_file_names_stay_below_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert_eq!(
        file_below(root, "a/save.dat").unwrap(),
        root.join("a/save.dat")
    );
    for bad in ["", "/etc/x", "../x", "a/../../x", "a//b", "a\\b", "C:x"] {
        assert!(file_below(root, bad).is_err(), "{bad}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc", root.join("link")).unwrap();
        assert!(file_below(root, "link/passwd").is_err());
    }
}
