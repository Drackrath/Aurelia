use super::super::steam_required::{pe_section_names, steam_wanted_reason};
use std::fs;

/// Minimal PE with these sections.
fn pe(sections: &[&str]) -> Vec<u8> {
    let mut bytes = vec![0u8; 0x80];
    bytes[..2].copy_from_slice(b"MZ");
    bytes[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    bytes.extend_from_slice(b"PE\0\0");
    let mut coff = [0u8; 20];
    coff[2..4].copy_from_slice(&(sections.len() as u16).to_le_bytes());
    coff[16..18].copy_from_slice(&0xf0u16.to_le_bytes());
    bytes.extend_from_slice(&coff);
    bytes.extend_from_slice(&[0u8; 0xf0]);
    for name in sections {
        let mut header = [0u8; 40];
        header[..name.len()].copy_from_slice(name.as_bytes());
        bytes.extend_from_slice(&header);
    }
    bytes
}

#[test]
fn reads_pe_section_names() {
    assert_eq!(
        pe_section_names(&pe(&[".text", ".bind"])),
        vec![".text", ".bind"]
    );
    assert!(pe_section_names(b"not a PE file").is_empty());
    // Truncated table stops early.
    let mut cut = pe(&[".text", ".bind"]);
    cut.truncate(cut.len() - 36);
    assert_eq!(pe_section_names(&cut), vec![".text"]);
}

#[test]
fn steamworks_library_wants_steam() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("Game/Binaries/Win64");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("Game.exe"), pe(&[".text"])).unwrap();
    assert_eq!(steam_wanted_reason(tmp.path()), None);

    fs::write(bin.join("Steam_API64.dll"), b"").unwrap();
    assert_eq!(steam_wanted_reason(tmp.path()), Some("steamworks"));
}

#[test]
fn native_steamworks_library_wants_steam() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("libsteam_api.so"), b"").unwrap();
    assert_eq!(steam_wanted_reason(tmp.path()), Some("steamworks"));
}

#[test]
fn steamstub_exe_wants_steam() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("game.exe"), pe(&[".text", ".bind"])).unwrap();
    assert_eq!(steam_wanted_reason(tmp.path()), Some("steamstub"));
}

#[test]
fn missing_dir_wants_nothing() {
    assert_eq!(
        steam_wanted_reason(std::path::Path::new("/nonexistent/game")),
        None
    );
}
