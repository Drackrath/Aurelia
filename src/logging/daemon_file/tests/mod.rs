use super::*;

fn write(file: &RotatingFile, text: &str) {
    use tracing_subscriber::fmt::MakeWriter;
    file.make_writer().write_all(text.as_bytes()).unwrap();
}

#[test]
fn rotates_at_the_cap_and_keeps_two() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("logs/daemon.log");
    let file = RotatingFile::new(path.clone(), 10, 2);
    for line in ["aaaaaaaa\n", "bbbbbbbb\n", "cccccccc\n", "dddddddd\n"] {
        write(&file, line);
    }
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
    assert_eq!(read(&path), "dddddddd\n");
    assert_eq!(read(&rotated(&path, 1)), "cccccccc\n");
    assert_eq!(read(&rotated(&path, 2)), "bbbbbbbb\n");
    assert!(!rotated(&path, 3).exists(), "oldest dropped");
}

#[test]
fn appends_until_full_and_resumes_size() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("daemon.log");
    std::fs::write(&path, "old\n").unwrap();
    let file = RotatingFile::new(path.clone(), 10, 1);
    write(&file, "new\n");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old\nnew\n");
    // 8 + 4 > 10: rotates.
    write(&file, "xyz\n");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "xyz\n");
    assert_eq!(
        std::fs::read_to_string(rotated(&path, 1)).unwrap(),
        "old\nnew\n"
    );
}

#[test]
fn oversized_line_still_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("daemon.log");
    let file = RotatingFile::new(path.clone(), 4, 2);
    write(&file, "0123456789\n");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "0123456789\n");
}

#[test]
fn steam_crates_capped_at_every_verbosity() {
    for v in [0, 1, 3] {
        let d = directives(v);
        for target in ["steam_vent", "steam_vent_core", "aurelia_steam_vent_chat"] {
            assert!(d.contains(&format!("{target}=warn")), "{d}");
        }
    }
    assert!(directives(0).starts_with("info"));
}

#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[test]
fn log_and_rotated_files_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("logs/daemon.log");
    // Old 0644 file is tightened.
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(rotated(&path, 2), "older\n").unwrap();
    std::fs::set_permissions(rotated(&path, 2), std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::write(&path, "old\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let file = RotatingFile::new(path.clone(), 10, 3);
    // Appends; open tightens it.
    write(&file, "aaaaaaaa\n");
    assert_eq!(mode(&path), 0o600);
    // Rotates: log to .1, older to .3.
    write(&file, "bbbbbbbb\n");
    for p in [path.clone(), rotated(&path, 1), rotated(&path, 3)] {
        assert_eq!(mode(&p), 0o600, "{}", p.display());
    }
}

#[test]
fn steam_vent_info_never_reaches_the_file() {
    use tracing_subscriber::layer::SubscriberExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("daemon.log");
    let file = RotatingFile::new(path.clone(), MAX_BYTES, KEEP);
    for v in [0, 1] {
        let sub = tracing_subscriber::registry().with(file_layer(file.clone(), v));
        tracing::subscriber::with_default(sub, || {
            tracing::info!(target: "steam_vent::connection", "vent-secret");
            tracing::info!(target: "steam_vent_core::message", "core-secret");
            tracing::info!(target: "aurelia_steam_vent_chat", "chat-secret");
            tracing::warn!(target: "steam_vent::connection", "vent-warning");
            tracing::info!(target: "aurelia::daemon", "daemon-info");
        });
    }
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("secret"), "{text}");
    assert_eq!(text.matches("vent-warning").count(), 2, "{text}");
    assert_eq!(text.matches("daemon-info").count(), 2, "{text}");
}
