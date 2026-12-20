use super::super::*;

fn resolve(xdg: Option<&Path>, old: &Path) -> PathBuf {
    resolve_config_dir(xdg.map(|p| p.into()), Ok(old.to_path_buf())).unwrap()
}

#[test]
fn xdg_config_home_wins_over_home() {
    let tmp = tempfile::tempdir().unwrap();
    let (xdg, old) = (tmp.path().join("xdg"), tmp.path().join("home/Aurelia"));
    assert_eq!(resolve(Some(&xdg), &old), xdg.join("Aurelia"));
    let no_home = resolve_config_dir(Some(xdg.clone().into()), Err(anyhow::anyhow!("no home")));
    assert_eq!(no_home.unwrap(), xdg.join("Aurelia"));
}

#[test]
fn unset_empty_or_relative_falls_back() {
    let old = Path::new("/home/u/.config/Aurelia");
    for xdg in [None, Some(Path::new("")), Some(Path::new("rel/dir"))] {
        assert_eq!(resolve(xdg, old), old);
    }
}

#[test]
fn existing_home_dir_is_kept_until_moved() {
    let tmp = tempfile::tempdir().unwrap();
    let (xdg, old) = (tmp.path().join("xdg"), tmp.path().join("home/Aurelia"));
    std::fs::create_dir_all(&old).unwrap();
    assert_eq!(resolve(Some(&xdg), &old), old);
    std::fs::create_dir_all(xdg.join("Aurelia")).unwrap();
    assert_eq!(resolve(Some(&xdg), &old), xdg.join("Aurelia"));
}
