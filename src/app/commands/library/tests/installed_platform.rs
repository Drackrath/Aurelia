use super::super::*;

fn platform(files: &[&str]) -> Option<String> {
    let dir = tempfile::tempdir().unwrap();
    for file in files {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }
    detect_installed_platform(dir.path().to_str().unwrap())
}

#[test]
fn app_bundle_is_macos() {
    let files = [
        "Balatro.app/Contents/Info.plist",
        "Balatro.app/Contents/MacOS/love",
    ];
    assert_eq!(platform(&files).as_deref(), Some("macos"));
}

#[test]
fn exe_inside_a_bundle_stays_macos() {
    let files = [
        "Game.app/Contents/Info.plist",
        "Game.app/Contents/MacOS/Game.exe",
    ];
    assert_eq!(platform(&files).as_deref(), Some("macos"));
}

/// A macOS install also holds the depots without an OS limit, `.exe` included.
#[test]
fn top_level_bundle_beats_exe_on_macos_only() {
    let expected = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "windows"
    };
    assert_eq!(
        platform(&["Game.EXE", "Game.app/Contents/Info.plist"]).as_deref(),
        Some(expected)
    );
}

#[test]
fn exe_is_windows_and_anything_else_linux() {
    assert_eq!(platform(&["Game.EXE"]).as_deref(), Some("windows"));
    assert_eq!(
        platform(&["Game.EXE", "Tools/Other.app/Contents/Info.plist"]).as_deref(),
        Some("windows")
    );
    assert_eq!(
        platform(&["game.x86_64", "Contents/Info.plist"]).as_deref(),
        Some("linux")
    );
}
