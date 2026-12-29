use super::super::{scout_libs_in, scout_tool_libs};
use crate::test_support::make_exec;
use std::path::Path;

fn add_libs(runtime: &Path) {
    for dir in ["lib/i386-linux-gnu", "usr/lib/i386-linux-gnu"] {
        std::fs::create_dir_all(runtime.join(dir)).unwrap();
    }
}

#[test]
fn complete_runtime_lists_its_library_folders() {
    let tmp = tempfile::tempdir().unwrap();
    add_libs(tmp.path());
    let root = tmp.path().display();
    assert_eq!(
        scout_libs_in(tmp.path()),
        Some(format!(
            "{root}/lib/i386-linux-gnu:{root}/usr/lib/i386-linux-gnu"
        ))
    );
}

#[test]
fn stub_of_the_64_bit_client_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    for dir in ["amd64/usr/bin", "usr/libexec/steam-runtime-tools-0"] {
        std::fs::create_dir_all(tmp.path().join(dir)).unwrap();
    }
    assert_eq!(scout_libs_in(tmp.path()), None);
}

#[test]
fn scout_tool_supplies_the_libraries() {
    let tmp = tempfile::tempdir().unwrap();
    let empty = tmp.path().join("empty");
    let library = tmp.path().join("library");
    let tool = library.join("steamapps/common/SteamLinuxRuntime");
    let roots = [empty, library];
    assert_eq!(scout_tool_libs(&roots), None);

    make_exec(&tool.join("scout-on-soldier-entry-point-v2"));
    add_libs(&tool.join("steam-runtime"));
    let libs = scout_tool_libs(&roots).unwrap();
    assert!(libs.starts_with(&*tool.join("steam-runtime").to_string_lossy()));
}
